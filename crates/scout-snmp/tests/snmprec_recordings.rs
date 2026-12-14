//! Walk-fidelity tests against real snmpsim recordings.
//!
//! Gated `#[ignore]`: requires `snmpsim-command-responder` on PATH
//! (`pip install snmpsim`). Run with:
//!
//! ```text
//! cargo test -p scout-snmp --test snmprec_recordings -- --ignored
//! ```
//!
//! The recordings live in `tests/data/snmprec/` (vendored from
//! DataDog/integrations-core, BSD 3-Clause — see the README there).
//! Each test copies its recording to a temp dir (snmpsim writes its
//! `.idx` cache next to the data file), spawns a responder on an
//! ephemeral port with community = filename stem, then walks the whole
//! tree through `SnmpEngine` — the real wire path, not the mock.
//!
//! These lock in the two silent-truncation fixes found by sweeping the
//! full Datadog corpus: EndOfMibView padding mid-response (arista) and
//! Counter64 values >= 2^63 (arista, via snmp2 0.5.3).

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use scout_snmp::{ResultSet, SnmpEngine, SnmpValue, Target, VariableBinding, WalkBatchSender};

/// Builds a runtime shaped like the app's: 8MB worker stacks.
fn app_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(8 * 1024 * 1024)
        .enable_all()
        .build()
        .expect("failed to build test runtime")
}

#[derive(Default)]
struct Collector {
    bindings: Mutex<Vec<VariableBinding>>,
    complete: Mutex<Option<ResultSet>>,
}

impl WalkBatchSender for Collector {
    fn send_binding(&self, binding: &VariableBinding) -> bool {
        self.bindings.lock().unwrap().push(binding.clone());
        true
    }

    fn send_complete(&self, result: &ResultSet) {
        *self.complete.lock().unwrap() = Some(result.clone());
    }
}

/// A running responder plus its temp data dir; both are torn down on
/// drop (including on test-panic unwinding).
struct Responder {
    child: Child,
    dir: PathBuf,
    port: u16,
}

impl Responder {
    fn start(stem: &str) -> Responder {
        let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data/snmprec")
            .join(format!("{stem}.snmprec"));
        let dir =
            std::env::temp_dir().join(format!("scout-snmprec-{}-{}", std::process::id(), stem));
        let cache = dir.join("cache");
        std::fs::create_dir_all(&cache).expect("create responder temp dir");
        std::fs::copy(&src, dir.join(format!("{stem}.snmprec")))
            .expect("copy recording to temp dir; is tests/data/snmprec present?");

        let port = free_port();
        // Module form first: the console script is a pip shim that is not
        // always on PATH (same fallback order as scripts/snmpsim-test.py).
        let spawn = |prog: &str, args: Vec<String>| -> Child {
            Command::new(prog)
                .args(&args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("snmpsim not installed? pip install snmpsim")
        };
        let snmpsim_args = vec![
            "-m".to_string(),
            "snmpsim.commands.responder".to_string(),
            "--data-dir".to_string(),
            dir.display().to_string(),
            "--agent-udpv4-endpoint".to_string(),
            format!("127.0.0.1:{port}"),
            "--cache-dir".to_string(),
            cache.display().to_string(),
            "--logging-method".to_string(),
            "null".to_string(),
            "--log-level".to_string(),
            "error".to_string(),
        ];
        let child = spawn("python3", snmpsim_args);
        let responder = Responder { child, dir, port };
        responder.probe_ready(stem);
        responder
    }

    fn probe_ready(&self, community: &str) {
        // Index builds take ~1s per thousand records; poll GET sysObjectID.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let port = self.port;
        rt.block_on(async {
            let addr: std::net::SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                if let Ok(mut sess) =
                    snmp2::AsyncSession::new_v2c(addr, community.as_bytes(), 0).await
                {
                    let oid: snmp2::Oid = "1.3.6.1.2.1.1.2.0".parse().unwrap();
                    if sess.get(&oid).await.is_ok() {
                        return;
                    }
                }
                assert!(
                    Instant::now() < deadline,
                    "responder for {community} never became ready on port {port}"
                );
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        })
    }

    fn walk(&self, community: &str, port: u16) -> (Vec<VariableBinding>, ResultSet) {
        let rt = app_runtime();
        let collector = Arc::new(Collector::default());
        let target = Target::v2c("127.0.0.1", port, community);
        let sender = collector.clone();
        let join = rt.block_on(async move {
            let engine = SnmpEngine::new();
            let handle = tokio::runtime::Handle::current();
            engine.bulk_walk_streaming(&handle, &target, "1", sender, None)
        });
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(60), join)
                .await
                .expect("walk timed out")
                .expect("walk task panicked");
        });
        let bindings = collector.bindings.lock().unwrap().clone();
        let rs = collector
            .complete
            .lock()
            .unwrap()
            .take()
            .expect("walk produced no result set");
        (bindings, rs)
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn free_port() -> u16 {
    let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    s.local_addr().unwrap().port()
}

fn assert_clean(rs: &ResultSet) {
    assert!(
        !rs.partial,
        "walk reported partial: warnings={:?}",
        rs.warnings
    );
    assert!(
        rs.warnings.is_empty(),
        "walk reported warnings: {:?}",
        rs.warnings
    );
}

#[test]
#[ignore] // requires snmpsim (pip install snmpsim)
fn walk_arista_recording_is_complete() {
    // 75 records. snmpsim pads GetBulk response tails with EndOfMibView
    // mid-walk and serves a Counter64 above i64::MAX; before the padding
    // resume and the snmp2 0.5.3 unsigned decode, this walk silently
    // returned 55 of 75 with no warning.
    let responder = Responder::start("arista");
    let (bindings, rs) = responder.walk("arista", responder.port);

    assert_eq!(bindings.len(), 75, "arista recording must walk complete");
    assert_clean(&rs);

    let big = bindings
        .iter()
        .find(|b| b.oid == "1.3.6.1.4.1.30065.3.6.1.2.1.4.28.22.1")
        .expect("Counter64 >= 2^63 record must be present");
    match &big.value {
        SnmpValue::Counter64(v) => assert_eq!(*v, 15636900873813563248),
        other => panic!("expected Counter64, got {other:?}"),
    }
}

#[test]
#[ignore] // requires snmpsim (pip install snmpsim)
fn walk_apc_ups_recording_is_complete() {
    // 613 records, clean mixed-type walk: counters, gauges, strings,
    // IPs, and multi-part table indexes over many GetBulk responses.
    let responder = Responder::start("apc_ups");
    let (bindings, rs) = responder.walk("apc_ups", responder.port);

    assert_eq!(bindings.len(), 613, "apc_ups recording must walk complete");
    assert_clean(&rs);
}
