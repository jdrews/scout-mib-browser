//! Headless scout walk: dumps a full subtree walk to TSV for corpus QA.
//!
//! Usage: walk_dump <out.tsv> <host:port> <community> [root-oid]
//!
//! Uses the production SnmpEngine (v2c bulk walk). Output columns:
//! `oid  type  display  hexval` — `hexval` is the lossless byte-level
//! rendering used to compare against snmpsim `.snmprec` recordings.
//! Walk warnings/partial/retries go to stderr; exit 1 on walk failure.

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use scout_snmp::{ResultSet, SnmpEngine, Target, WalkBatchSender};

struct Collector {
    bindings: Mutex<Vec<scout_snmp::VariableBinding>>,
    complete: Mutex<Option<ResultSet>>,
    count: AtomicUsize,
}

impl WalkBatchSender for Collector {
    fn send_binding(&self, binding: &scout_snmp::VariableBinding) -> bool {
        self.count.fetch_add(1, Ordering::Relaxed);
        self.bindings.lock().unwrap().push(binding.clone());
        true
    }

    fn send_complete(&self, result: &ResultSet) {
        *self.complete.lock().unwrap() = Some(result.clone());
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Type labels mirroring the (test-only) `SnmpValue::type_label`.
fn type_label(v: &scout_snmp::SnmpValue) -> &'static str {
    use scout_snmp::SnmpValue::*;
    match v {
        Integer(_) => "INTEGER",
        Unsigned(_) => "UNSIGNED32",
        Counter32(_) => "COUNTER32",
        Counter64(_) => "COUNTER64",
        OctetString(_) => "OCTET STRING",
        ObjectIdentifier(_) => "OBJECT IDENTIFIER",
        IpAddress(_) => "IPADDRESS",
        TimeTicks(_) => "TIMETICKS",
        TruthValue(_) => "TRUTHVALUE",
        Null => "NULL",
        Raw { .. } => "RAW",
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        eprintln!("usage: walk_dump <out.tsv> <host:port> <community> [root-oid]");
        std::process::exit(2);
    }
    let out_path = &args[1];
    let (host, port) = args[2].split_once(':').ok_or("host:port expected")?;
    let community = args[3].clone();
    let root_oid = args.get(4).cloned().unwrap_or_else(|| "1.3.6.1".into());

    // Engine info logs (walk termination reasons) to stderr, opt-out with
    // SCOUT_LOG=off.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let target = Target::v2c(host, port.parse()?, community);
    let runtime = tokio::runtime::Runtime::new()?;
    let engine = SnmpEngine::new();
    let collector = Arc::new(Collector {
        bindings: Mutex::new(Vec::new()),
        complete: Mutex::new(None),
        count: AtomicUsize::new(0),
    });

    let start = std::time::Instant::now();
    let handle = engine.bulk_walk_streaming(
        &runtime.handle(),
        &target,
        &root_oid,
        collector.clone(),
        None,
    );
    runtime.block_on(handle)?;

    let elapsed = start.elapsed();
    let bindings = collector.bindings.lock().unwrap();
    let mut out = std::io::BufWriter::new(std::fs::File::create(out_path)?);
    writeln!(out, "oid\ttype\tdisplay\thexval")?;
    for b in bindings.iter() {
        use scout_snmp::SnmpValue as V;
        let (display, hexval) = match &b.value {
            V::OctetString(bytes) => (String::from_utf8_lossy(bytes).to_string(), hex(bytes)),
            V::Raw { data, .. } => (hex(data), hex(data)),
            V::Integer(v) => (v.to_string(), v.to_string()),
            V::Unsigned(v) | V::Counter32(v) | V::TimeTicks(v) => (v.to_string(), v.to_string()),
            V::Counter64(v) => (v.to_string(), v.to_string()),
            V::ObjectIdentifier(oid) => (oid.clone(), oid.clone()),
            V::IpAddress(ip) => (ip.clone(), ip.clone()),
            V::TruthValue(v) => (v.to_string(), v.to_string()),
            V::Null => ("NULL".into(), "NULL".into()),
        };
        writeln!(
            out,
            "{}\t{}\t{}\t{}",
            b.oid,
            type_label(&b.value),
            // Escape every control char: OctetString values ending in \r
            // (0x0d) would split a row, and the TSV parser drops short rows.
            display
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>(),
            hexval
        )?;
    }
    out.flush()?;

    let complete = collector.complete.lock().unwrap();
    let rs = complete.as_ref().ok_or("walk produced no completion")?;
    eprintln!(
        "bindings={} warnings={} partial={} retries={} elapsed={:.2}s",
        collector.count.load(Ordering::Relaxed),
        rs.warnings.len(),
        rs.partial,
        rs.retries,
        elapsed.as_secs_f64()
    );
    for w in &rs.warnings {
        eprintln!("warning: {} {} {:?}", w.kind, w.message, w.oid);
    }
    if bindings.is_empty() && !rs.warnings.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}
