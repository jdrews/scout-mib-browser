//! Engine integration tests against the in-process MockSnmpServer.
//!
//! These run entirely over localhost UDP with no external dependencies:
//! the mock server binds an ephemeral port and speaks SNMPv2c.
//!
//! All engine work is spawned on a multi-threaded runtime with 8MB worker
//! stacks, mirroring the app crate: snmp2's connection code can recurse
//! deeply and overflow default (2MB) thread stacks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use scout_snmp::{
    IndexColumnSpec, IndexEncoding, MockSnmpServer, ResultSet, SetValue, SnmpEngine, SnmpValue,
    TableComplete, TableResult, TableRow, TableRowSender, Target, VariableBinding, WalkBatchSender,
};

/// Builds a runtime shaped like the app's: 8MB worker stacks.
fn app_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(8 * 1024 * 1024)
        .enable_all()
        .build()
        .expect("failed to build test runtime")
}

/// Collects streamed bindings and the final result set.
#[derive(Default)]
struct TestSender {
    bindings: Mutex<Vec<VariableBinding>>,
    complete: Mutex<Option<ResultSet>>,
}

impl WalkBatchSender for TestSender {
    fn send_binding(&self, binding: &VariableBinding) -> bool {
        self.bindings.lock().unwrap().push(binding.clone());
        true
    }

    fn send_complete(&self, result: &ResultSet) {
        *self.complete.lock().unwrap() = Some(result.clone());
    }
}

/// A sender that requests cancellation as soon as the first binding arrives.
struct CancellingSender {
    inner: Arc<TestSender>,
    cancel: Arc<AtomicBool>,
}

impl WalkBatchSender for CancellingSender {
    fn send_binding(&self, binding: &VariableBinding) -> bool {
        self.inner.send_binding(binding);
        self.cancel.store(true, Ordering::Release);
        true
    }

    fn send_complete(&self, result: &ResultSet) {
        self.inner.send_complete(result);
    }
}

fn start_server() -> (MockSnmpServer, Target) {
    let server = MockSnmpServer::new(0);
    let target = Target::v2c("127.0.0.1", server.addr.port(), "public");
    (server, target)
}

#[test]
fn engine_get_returns_value() {
    let rt = app_runtime();
    let (_server, target) = start_server();

    // Spawn onto an 8MB-stack worker; block_on itself only awaits the join.
    let rs = rt
        .block_on(rt.spawn(async move {
            let engine = SnmpEngine::new();
            let oids = vec!["1.3.6.1.2.1.1.1.0".to_string()];
            tokio::time::timeout(Duration::from_secs(5), engine.get(&target, &oids))
                .await
                .expect("get timed out")
                .expect("get failed")
        }))
        .expect("get task panicked");

    assert_eq!(rs.bindings.len(), 1);
    assert_eq!(rs.bindings[0].oid, "1.3.6.1.2.1.1.1.0");
    assert_eq!(
        rs.bindings[0].value,
        SnmpValue::OctetString(b"Linux router".to_vec())
    );
    assert!(!rs.partial);
}

#[test]
fn engine_get_resolves_hostname_target() {
    // The UI and docs accept "Hostname or IP" — DNS names must resolve at
    // connect time, not just IP literals (launch-beta/03).
    let rt = app_runtime();
    let (_server, target) = start_server();
    let target = Target::v2c("localhost", target.port, "public");

    let rs = rt
        .block_on(rt.spawn(async move {
            let engine = SnmpEngine::new();
            let oids = vec!["1.3.6.1.2.1.1.1.0".to_string()];
            tokio::time::timeout(Duration::from_secs(5), engine.get(&target, &oids))
                .await
                .expect("get timed out")
                .expect("get failed")
        }))
        .expect("get task panicked");

    assert_eq!(rs.bindings.len(), 1);
    assert_eq!(
        rs.bindings[0].value,
        SnmpValue::OctetString(b"Linux router".to_vec())
    );
}

#[test]
fn engine_get_next_from_bare_arc_returns_first_entry() {
    // GetNext from a single-subidentifier OID ("1", the iso node) is
    // normalized to "1.0" before parsing — a bare arc isn't BER-encodable —
    // and returns the first entry of the Target's MIB view.
    let rt = app_runtime();
    let (server, target) = start_server();

    let rs = rt
        .block_on(rt.spawn(async move {
            let engine = SnmpEngine::new();
            let oids = vec!["1".to_string()];
            tokio::time::timeout(Duration::from_secs(5), engine.get_next(&target, &oids))
                .await
                .expect("get_next timed out")
                .expect("get_next failed")
        }))
        .expect("get_next task panicked");

    assert_eq!(rs.bindings.len(), 1);
    assert_eq!(rs.bindings[0].oid, "1.3.6.1.2.1.1.1.0");
    assert_eq!(
        rs.bindings[0].value,
        SnmpValue::OctetString(b"Linux router".to_vec())
    );
    assert!(!rs.partial);
    // The request actually reached the Target (as "1.0") instead of failing
    // client-side.
    assert!(server.request_count() >= 1);
}

#[test]
fn engine_get_next_rejects_invalid_oid() {
    // A genuinely unparseable OID fails fast with a clear client-side error —
    // no request is sent, so it must not surface as an ASN.1 response failure.
    let rt = app_runtime();
    let (server, target) = start_server();

    let err = rt
        .block_on(rt.spawn(async move {
            let engine = SnmpEngine::new();
            let oids = vec!["not.an-oid".to_string()];
            tokio::time::timeout(Duration::from_secs(5), engine.get_next(&target, &oids))
                .await
                .expect("get_next timed out")
                .expect_err("invalid OID must fail")
        }))
        .expect("get_next task panicked");

    assert!(err.contains("Invalid OID 'not.an-oid'"), "got: {err}");
    assert!(!err.to_lowercase().contains("asn.1"), "got: {err}");
    // No request was ever sent to the Target.
    assert_eq!(server.request_count(), 0);
}

#[test]
fn engine_walk_streams_bindings() {
    let rt = app_runtime();
    let (_server, target) = start_server();

    let sender = Arc::new(TestSender::default());
    let sender_for_task = sender.clone();
    rt.block_on(rt.spawn(async move {
        let engine = SnmpEngine::new();
        let handle = tokio::runtime::Handle::current();

        // Walk the ifDescr column — exactly three entries in the mock MIB.
        let join = engine.walk_streaming(
            &handle,
            &target,
            "1.3.6.1.2.1.2.2.1.2",
            sender_for_task,
            None,
        );
        tokio::time::timeout(Duration::from_secs(10), join)
            .await
            .expect("walk timed out")
            .expect("walk task panicked");
    }))
    .expect("test task panicked");

    let bindings = sender.bindings.lock().unwrap().clone();
    let oids: Vec<&str> = bindings.iter().map(|b| b.oid.as_str()).collect();
    assert_eq!(
        oids,
        vec![
            "1.3.6.1.2.1.2.2.1.2.1",
            "1.3.6.1.2.1.2.2.1.2.2",
            "1.3.6.1.2.1.2.2.1.2.3"
        ]
    );
    let complete = sender.complete.lock().unwrap().take();
    assert!(complete.is_some(), "complete result was not sent");
}

#[test]
fn engine_bulk_walk_streams_bindings() {
    let rt = app_runtime();
    let (_server, target) = start_server();

    let sender = Arc::new(TestSender::default());
    let sender_for_task = sender.clone();
    rt.block_on(rt.spawn(async move {
        let engine = SnmpEngine::new();
        let handle = tokio::runtime::Handle::current();

        let join = engine.bulk_walk_streaming(
            &handle,
            &target,
            "1.3.6.1.2.1.2.2.1.2",
            sender_for_task,
            None,
        );
        tokio::time::timeout(Duration::from_secs(10), join)
            .await
            .expect("bulk walk timed out")
            .expect("bulk walk task panicked");
    }))
    .expect("test task panicked");

    let bindings = sender.bindings.lock().unwrap().clone();
    let oids: Vec<&str> = bindings.iter().map(|b| b.oid.as_str()).collect();
    assert_eq!(
        oids,
        vec![
            "1.3.6.1.2.1.2.2.1.2.1",
            "1.3.6.1.2.1.2.2.1.2.2",
            "1.3.6.1.2.1.2.2.1.2.3"
        ]
    );
    assert!(sender.complete.lock().unwrap().is_some());
}

#[test]
fn engine_bulk_walk_resumes_after_end_of_mib_padding() {
    // An agent that caps response size answers GetBulk with fewer data
    // varbinds than max-repetitions and pads the response tail with
    // EndOfMibView (RFC 3416 4.2.3) *while more data remains*. The walk
    // must consume the data varbinds and resume from the last one —
    // terminating at the padding silently truncates the subtree.
    let rt = app_runtime();
    let (server, target) = start_server();

    let base = "1.3.6.1.4.1.99999.1.1";
    for i in 1..=10 {
        server.set_value(&format!("{}.{}", base, i), MockSnmpServer::ber_integer(i));
    }
    server.set_bulk_padding(4);

    let sender = Arc::new(TestSender::default());
    let sender_for_task = sender.clone();
    rt.block_on(rt.spawn(async move {
        let engine = SnmpEngine::new();
        let handle = tokio::runtime::Handle::current();
        let join = engine.bulk_walk_streaming(&handle, &target, base, sender_for_task, None);
        tokio::time::timeout(Duration::from_secs(10), join)
            .await
            .expect("bulk walk timed out")
            .expect("bulk walk task panicked");
    }))
    .expect("test task panicked");

    let bindings = sender.bindings.lock().unwrap().clone();
    let oids: Vec<&str> = bindings.iter().map(|b| b.oid.as_str()).collect();
    let expected: Vec<String> = (1..=10).map(|i| format!("{}.{}", base, i)).collect();
    assert_eq!(oids, expected, "walk truncated at EndOfMibView padding");

    let complete = sender.complete.lock().unwrap().clone();
    let rs = complete.expect("complete result was not sent");
    assert!(!rs.partial, "padded walk must complete clean, not partial");
    assert!(
        rs.warnings.is_empty(),
        "padded walk must not warn: {:?}",
        rs.warnings
    );
}

#[test]
fn engine_walk_nosuchname_end_is_not_a_warning() {
    // Some agents (e.g. certain Cisco IOS devices) signal end-of-walk with a
    // noSuchName PDU error rather than an endOfMibView value. A walk that
    // collected bindings and then hit noSuchName is a *complete* walk — the
    // error is the normal termination signal, not a fault. It must not be
    // surfaced as a pdu-error warning nor mark the result partial.
    let rt = app_runtime();
    let server = MockSnmpServer::new(0);
    let target = Target::v2c("127.0.0.1", server.addr.port(), "public");
    server.set_canned_walk_error(2, 1); // noSuchName

    let sender = Arc::new(TestSender::default());
    let sender_for_task = sender.clone();
    rt.block_on(rt.spawn(async move {
        let engine = SnmpEngine::new();
        let handle = tokio::runtime::Handle::current();
        // Walk the whole snmpMIB subtree so the walk runs to the end of the
        // mock's data map and hits the armed noSuchName (not the is_subtree_of
        // "passed root" termination, which would short-circuit first).
        let join = engine.walk_streaming(&handle, &target, "1.3.6.1.2.1", sender_for_task, None);
        tokio::time::timeout(Duration::from_secs(10), join)
            .await
            .expect("walk timed out")
            .expect("walk task panicked");
    }))
    .expect("test task panicked");

    let bindings = sender.bindings.lock().unwrap().clone();
    assert_eq!(bindings.len(), 11, "expected the full 11-entry mock MIB");
    let complete = sender
        .complete
        .lock()
        .unwrap()
        .take()
        .expect("complete result was not sent");
    assert!(
        complete.warnings.is_empty(),
        "noSuchName end-of-walk must not be surfaced as a warning: {:?}",
        complete.warnings
    );
    assert!(
        !complete.partial,
        "a walk that terminated via noSuchName is complete, not partial"
    );
}

#[test]
fn engine_walk_stops_on_non_advancing_agent() {
    // A buggy agent that answers GetNext with the *requested* OID (classic
    // firmware bug) must not spin the walk forever: the engine stops at the
    // first non-advancing response, marks the result partial, and warns.
    let rt = app_runtime();
    let server = MockSnmpServer::new(0);
    let target = Target::v2c("127.0.0.1", server.addr.port(), "public");
    server.set_stuck_walk(true);

    let sender = Arc::new(TestSender::default());
    let sender_for_task = sender.clone();
    rt.block_on(rt.spawn(async move {
        let engine = SnmpEngine::new();
        let handle = tokio::runtime::Handle::current();
        let join = engine.walk_streaming(&handle, &target, "1.3.6.1.2.1", sender_for_task, None);
        tokio::time::timeout(Duration::from_secs(5), join)
            .await
            .expect("walk did not terminate against a non-advancing agent")
            .expect("walk task panicked");
    }))
    .expect("test task panicked");

    let complete = sender
        .complete
        .lock()
        .unwrap()
        .take()
        .expect("complete result was not sent");
    assert!(
        complete.warnings.iter().any(|w| w.kind == "agent-stuck"),
        "expected an agent-stuck warning, got: {:?}",
        complete.warnings
    );
    assert!(complete.partial, "a non-advancing walk is partial");
    assert!(
        server.request_count() <= 4,
        "engine must stop requesting, sent {} requests",
        server.request_count()
    );
}

#[test]
fn engine_bulk_walk_stops_on_non_advancing_agent() {
    // Same guard as Walk, exercised in GetBulk mode.
    let rt = app_runtime();
    let server = MockSnmpServer::new(0);
    let target = Target::v2c("127.0.0.1", server.addr.port(), "public");
    server.set_stuck_walk(true);

    let sender = Arc::new(TestSender::default());
    let sender_for_task = sender.clone();
    rt.block_on(rt.spawn(async move {
        let engine = SnmpEngine::new();
        let handle = tokio::runtime::Handle::current();
        let join =
            engine.bulk_walk_streaming(&handle, &target, "1.3.6.1.2.1", sender_for_task, None);
        tokio::time::timeout(Duration::from_secs(5), join)
            .await
            .expect("bulk walk did not terminate against a non-advancing agent")
            .expect("bulk walk task panicked");
    }))
    .expect("test task panicked");

    let complete = sender
        .complete
        .lock()
        .unwrap()
        .take()
        .expect("complete result was not sent");
    assert!(
        complete.warnings.iter().any(|w| w.kind == "agent-stuck"),
        "expected an agent-stuck warning, got: {:?}",
        complete.warnings
    );
    assert!(complete.partial);
    assert!(server.request_count() <= 4);
}

#[test]
fn engine_walk_binding_cap_truncates_with_warning() {
    // A walk that reaches the binding cap stops, marks the result partial,
    // and warns — bounding memory against an agent that answers with an
    // effectively unbounded subtree (launch-beta/02).
    let rt = app_runtime();
    let (_server, target) = start_server();

    let sender = Arc::new(TestSender::default());
    let sender_for_task = sender.clone();
    rt.block_on(rt.spawn(async move {
        let engine = SnmpEngine::new();
        let handle = tokio::runtime::Handle::current();
        // The mock MIB has 11 entries under 1.3.6.1.2.1; cap at 5.
        let join = engine.walk_streaming_with_limit(
            &handle,
            &target,
            "1.3.6.1.2.1",
            sender_for_task,
            None,
            5,
        );
        tokio::time::timeout(Duration::from_secs(10), join)
            .await
            .expect("walk timed out")
            .expect("walk task panicked");
    }))
    .expect("test task panicked");

    let bindings = sender.bindings.lock().unwrap().clone();
    assert_eq!(bindings.len(), 5, "cap must stop at exactly 5 bindings");
    let complete = sender
        .complete
        .lock()
        .unwrap()
        .take()
        .expect("complete result was not sent");
    assert!(
        complete.warnings.iter().any(|w| w.kind == "truncated"),
        "expected a truncated warning, got: {:?}",
        complete.warnings
    );
    assert!(complete.partial, "a capped walk is partial");
}

#[test]
fn engine_get_fails_fast_on_unresolvable_host() {
    // A typo'd hostname must fail immediately with an actionable, named-host
    // message — not four retry attempts ending in the string "Receive"
    // (launch-beta/03). ".invalid" is reserved for NXDOMAIN (RFC 6761).
    let rt = app_runtime();
    let target = Target::v2c("no-such-host.invalid", 161, "public");

    let result = rt
        .block_on(rt.spawn(async move {
            let engine = SnmpEngine::new();
            let oids = vec!["1.3.6.1.2.1.1.1.0".to_string()];
            tokio::time::timeout(Duration::from_secs(2), engine.get(&target, &oids))
                .await
                .expect("get must fail fast, not spin the retry loop")
        }))
        .expect("task panicked");

    let err = result.expect_err("an unresolvable host must be an error");
    assert!(
        err.contains("no-such-host.invalid") && err.to_lowercase().contains("resolve"),
        "error must name the host and say it could not resolve: {err}"
    );
}

#[test]
fn engine_network_failure_message_is_human_and_consistent() {
    // A dead port (ICMP port-unreachable → no response) must surface the
    // same actionable sentence in Get and GetNext — not `Debug` enum names
    // like "Receive" (launch-beta/03).
    let rt = app_runtime();
    // Bind then drop a UDP socket to claim a port with no SNMP agent.
    let dead_port = {
        let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        s.local_addr().unwrap().port()
    };
    let target = Target::v2c("127.0.0.1", dead_port, "public");
    let oids = vec!["1.3.6.1.2.1.1.1.0".to_string()];

    let (get_err, getnext_rs) = rt
        .block_on(rt.spawn(async move {
            let engine = SnmpEngine::new();
            let get_err = engine
                .get(&target, &oids)
                .await
                .expect_err("get against a dead port must fail");
            let getnext_rs = engine
                .get_next(&target, &oids)
                .await
                .expect("get_next reports failure as warnings, not Err");
            (get_err, getnext_rs)
        }))
        .expect("task panicked");

    let expected = "No response received from Target (timeout or network error)";
    assert_eq!(
        get_err, expected,
        "Get terminal failure must be the actionable message, not a Debug enum name"
    );
    assert!(
        getnext_rs.partial,
        "get_next against a dead port is partial"
    );
    assert!(
        getnext_rs.warnings.iter().any(|w| w.message == expected),
        "GetNext must carry the same message: {:?}",
        getnext_rs.warnings
    );
}

#[test]
fn engine_walk_cancel_stops_early() {
    let rt = app_runtime();
    let (_server, target) = start_server();

    let sender = Arc::new(TestSender::default());
    let cancel = Arc::new(AtomicBool::new(false));
    let cancelling = Arc::new(CancellingSender {
        inner: sender.clone(),
        cancel: cancel.clone(),
    });
    rt.block_on(rt.spawn(async move {
        let engine = SnmpEngine::new();
        let handle = tokio::runtime::Handle::current();

        // The full managed subtree has 11 OIDs; cancelling after the first
        // binding must stop the walk well short of that.
        let join = engine.walk_streaming(
            &handle,
            &target,
            "1.3.6.1.2.1",
            cancelling,
            Some(cancel.clone()),
        );
        tokio::time::timeout(Duration::from_secs(10), join)
            .await
            .expect("walk timed out")
            .expect("walk task panicked");
    }))
    .expect("test task panicked");

    let bindings = sender.bindings.lock().unwrap().clone();
    assert_eq!(
        bindings.len(),
        1,
        "cancel should stop after the first binding"
    );
    let complete = sender.complete.lock().unwrap().take();
    assert!(complete.is_some(), "complete result was not sent");
    assert!(
        complete.unwrap().partial,
        "cancelled walk must be marked partial"
    );
}

#[test]
fn engine_get_table_stops_on_non_advancing_agent() {
    // Get Table collects through the same walk loop; a non-advancing agent
    // must stop the collection with the agent-stuck warning on the grid,
    // not spin the backend collecting forever.
    let rt = app_runtime();
    let (server, target, table_oid, column_oids) = start_table_server();
    server.set_stuck_walk(true);

    let sender = Arc::new(TestTableSender::default());
    let sender_for_task = sender.clone();
    rt.block_on(rt.spawn(async move {
        let engine = SnmpEngine::new();
        let handle = tokio::runtime::Handle::current();
        let join = engine.get_table_streaming(
            &handle,
            &target,
            &table_oid,
            column_oids,
            vec![],
            sender_for_task,
            None,
        );
        tokio::time::timeout(Duration::from_secs(5), join)
            .await
            .expect("get table did not terminate against a non-advancing agent")
            .expect("get table task panicked");
    }))
    .expect("test task panicked");

    let grid = sender.grid();
    assert!(
        grid.warnings.iter().any(|w| w.kind == "agent-stuck"),
        "expected an agent-stuck warning, got: {:?}",
        grid.warnings
    );
    assert!(grid.partial, "a non-advancing table walk is partial");
    assert!(server.request_count() <= 4);
}

/// Collects streamed row batches, progress updates, and the final grid meta.
#[derive(Default)]
struct TestTableSender {
    progress: Mutex<Vec<usize>>,
    batches: Mutex<Vec<Vec<TableRow>>>,
    complete: Mutex<Option<TableComplete>>,
}

impl TableRowSender for TestTableSender {
    fn send_progress(&self, count: usize) -> bool {
        self.progress.lock().unwrap().push(count);
        true
    }

    fn send_rows(&self, rows: &[TableRow]) -> bool {
        self.batches.lock().unwrap().push(rows.to_vec());
        true
    }

    fn send_complete(&self, meta: &TableComplete) {
        *self.complete.lock().unwrap() = Some(meta.clone());
    }
}

impl TestTableSender {
    /// Reconstructs the grid the client would assemble from the stream:
    /// all row batches in order plus the complete meta.
    fn grid(&self) -> TableResult {
        let rows: Vec<TableRow> = self
            .batches
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .cloned()
            .collect();
        let meta = self
            .complete
            .lock()
            .unwrap()
            .take()
            .expect("complete meta was not sent");
        TableResult {
            table_oid: meta.table_oid,
            columns: meta.columns,
            rows,
            total_rows: meta.total_rows,
            missing_cells: meta.missing_cells,
            warnings: meta.warnings,
            partial: meta.partial,
        }
    }

    fn batch_sizes(&self) -> Vec<usize> {
        self.batches
            .lock()
            .unwrap()
            .iter()
            .map(|b| b.len())
            .collect()
    }
}

/// A table sender that declares the client gone once `count` bindings have
/// been reported — exercises the stop-on-client-gone path.
struct GoneAtTableSender {
    inner: Arc<TestTableSender>,
    gone_at: usize,
}

impl TableRowSender for GoneAtTableSender {
    fn send_progress(&self, count: usize) -> bool {
        self.inner.send_progress(count);
        count < self.gone_at
    }

    fn send_rows(&self, rows: &[TableRow]) -> bool {
        self.inner.send_rows(rows)
    }

    fn send_complete(&self, meta: &TableComplete) {
        self.inner.send_complete(meta);
    }
}

/// Populates a fresh mock server with a 12-row table (5 columns on an integer
/// index) plus a nested sub-table whose row suffixes collide with the outer
/// rows. Returns the server, target, table root OID, and column OIDs.
fn start_table_server() -> (MockSnmpServer, Target, String, Vec<String>) {
    let (server, target) = start_server();
    let table_oid = "1.3.6.1.4.1.99997.5".to_string();

    for row in 1..=12u32 {
        for col in 1..=5u32 {
            server.set_value(
                &format!("{table_oid}.1.{col}.{row}"),
                MockSnmpServer::ber_integer(row as i32 * col as i32),
            );
        }
    }
    // Nested sub-table under the same table subtree — must not appear in the
    // grid, even though its suffixes ("9", "10") match outer row IDs.
    server.set_value(
        &format!("{table_oid}.3.1.1.9"),
        MockSnmpServer::ber_integer(999),
    );
    server.set_value(
        &format!("{table_oid}.3.1.1.10"),
        MockSnmpServer::ber_integer(998),
    );

    let column_oids: Vec<String> = (1..=5).map(|c| format!("{table_oid}.1.{c}")).collect();
    (server, target, table_oid, column_oids)
}

#[test]
fn engine_get_table_single_pass_grid() {
    let rt = app_runtime();
    let (server, target, table_oid, column_oids) = start_table_server();

    let col1 = column_oids[0].clone();
    let sender = Arc::new(TestTableSender::default());
    let sender_for_task = sender.clone();
    rt.block_on(rt.spawn(async move {
        let engine = SnmpEngine::new();
        let handle = tokio::runtime::Handle::current();

        // 12 rows on an integer index, decoded per-component.
        let index_columns = vec![IndexColumnSpec {
            name: "rowId".to_string(),
            implied: false,
            encoding: IndexEncoding::Integer,
        }];
        let join = engine.get_table_streaming(
            &handle,
            &target,
            &table_oid,
            column_oids,
            index_columns,
            sender_for_task,
            None,
        );
        tokio::time::timeout(Duration::from_secs(15), join)
            .await
            .expect("get table timed out")
            .expect("get table task panicked");
    }))
    .expect("test task panicked");

    let grid = sender.grid();

    // G3 regression: rows in walk order — 2 before 10, no string sorting.
    assert_eq!(grid.total_rows, 12);
    let ids: Vec<&str> = grid.rows.iter().map(|r| r.instance_id.as_str()).collect();
    assert_eq!(ids, (1..=12).map(|i| i.to_string()).collect::<Vec<_>>());

    // Index values decoded per component.
    assert_eq!(grid.rows[0].index_values, vec![Some("1".to_string())]);
    assert_eq!(grid.rows[9].index_values, vec![Some("10".to_string())]);

    // Every selected column has data for every row.
    assert_eq!(grid.missing_cells, 0);
    assert_eq!(
        grid.rows[3]
            .cells
            .get(&col1)
            .and_then(|c| c.value.as_ref())
            .map(|v| v.value.clone()),
        Some(SnmpValue::Integer(4)) // row 4, column 1: value = row * col
    );

    // Nested sub-table data is excluded from the grid (G4) — its values
    // (999/998) can never come from the outer columns (max row*col = 60).
    for row in &grid.rows {
        for cell in row.cells.values() {
            if let Some(v) = &cell.value {
                assert_ne!(v.value, SnmpValue::Integer(999), "nested sub-table leaked");
                assert_ne!(v.value, SnmpValue::Integer(998), "nested sub-table leaked");
            }
        }
    }

    // Single pass: one walk chain over the whole subtree (not one per column).
    assert_eq!(server.walk_chain_count(), 1, "expected a single walk chain");
    assert!(server.request_count() >= 60, "all bindings must be fetched");

    // Progress streamed during the walk.
    let progress = sender.progress.lock().unwrap().clone();
    assert!(!progress.is_empty(), "no progress updates were sent");
    assert!(
        progress.windows(2).all(|w| w[0] < w[1]),
        "progress must increase"
    );

    assert!(!grid.partial);
}

#[test]
fn engine_get_table_client_gone_stops_early() {
    let rt = app_runtime();
    let (_server, target, table_oid, column_oids) = start_table_server();

    // 60 bindings total; declare the client gone at the first progress tick
    // (10 bindings — column-major, so rows 1-10 only). The walk must stop
    // promptly and report partial results.
    let inner = Arc::new(TestTableSender::default());
    let sender = Arc::new(GoneAtTableSender {
        inner: inner.clone(),
        gone_at: 10,
    });
    rt.block_on(rt.spawn(async move {
        let engine = SnmpEngine::new();
        let handle = tokio::runtime::Handle::current();

        let join = engine.get_table_streaming(
            &handle,
            &target,
            &table_oid,
            column_oids,
            Vec::new(),
            sender,
            None,
        );
        tokio::time::timeout(Duration::from_secs(15), join)
            .await
            .expect("get table timed out (hang on client-gone?)")
            .expect("get table task panicked");
    }))
    .expect("test task panicked");

    let grid = inner.grid();
    assert!(grid.partial, "client-gone stop must be marked partial");
    assert!(
        grid.total_rows < 12,
        "walk should have stopped before all rows arrived"
    );
}

#[test]
fn engine_get_table_binding_cap_returns_partial() {
    // The collection cap (ticket 02) applied to Get Table must produce
    // partial results with a truncated warning — never a hard failure
    // (launch-beta/06).
    let rt = app_runtime();
    let (_server, target, table_oid, column_oids) = start_table_server(); // 62 bindings

    let sender = Arc::new(TestTableSender::default());
    let sender_for_task = sender.clone();
    rt.block_on(rt.spawn(async move {
        let engine = SnmpEngine::new();
        let handle = tokio::runtime::Handle::current();
        let join = engine.get_table_streaming_with_limit(
            &handle,
            &target,
            &table_oid,
            column_oids,
            vec![],
            sender_for_task,
            None,
            25,
        );
        tokio::time::timeout(Duration::from_secs(15), join)
            .await
            .expect("capped get table did not terminate")
            .expect("get table task panicked");
    }))
    .expect("test task panicked");

    let grid = sender.grid();
    assert!(
        grid.warnings.iter().any(|w| w.kind == "truncated"),
        "expected a truncated warning, got: {:?}",
        grid.warnings
    );
    assert!(grid.partial, "a capped collection is partial");
    // Column-major walk: the cap lands mid-table, so the grid is non-empty
    // but incomplete (60 data bindings existed).
    assert!(grid.total_rows > 0, "partial results must be delivered");
    let cells: usize = grid.rows.iter().map(|r| r.cells.len()).sum();
    assert!(cells < 60, "cap must stop before all bindings arrive");
}

#[test]
fn engine_get_table_huge_sparse_table_is_bounded() {
    // 1200 rows × 3 columns, column 2 populated only for row 1. The pivot
    // must stay linear (cells == bindings, no rows×columns backfill) and
    // rows must stream in bounded batches — no single multi-MB IPC message
    // (launch-beta/06).
    let rt = app_runtime();
    let (server, target) = start_server();
    let table_oid = "1.3.6.1.4.1.99997.6".to_string();
    let column_oids: Vec<String> = (1..=3u32).map(|c| format!("{table_oid}.1.{c}")).collect();
    for row in 1..=1200u32 {
        server.set_value(
            &format!("{table_oid}.1.1.{row}"),
            MockSnmpServer::ber_integer(row as i32),
        );
        if row == 1 {
            server.set_value(
                &format!("{table_oid}.1.2.{row}"),
                MockSnmpServer::ber_integer(7),
            );
        }
        server.set_value(
            &format!("{table_oid}.1.3.{row}"),
            MockSnmpServer::ber_integer(row as i32 * 3),
        );
    }

    let sender = Arc::new(TestTableSender::default());
    let sender_for_task = sender.clone();
    rt.block_on(rt.spawn(async move {
        let engine = SnmpEngine::new();
        let handle = tokio::runtime::Handle::current();
        let join = engine.get_table_streaming(
            &handle,
            &target,
            &table_oid,
            column_oids,
            vec![],
            sender_for_task,
            None,
        );
        tokio::time::timeout(Duration::from_secs(60), join)
            .await
            .expect("huge table did not terminate")
            .expect("get table task panicked");
    }))
    .expect("test task panicked");

    let grid = sender.grid();
    assert_eq!(grid.total_rows, 1200);
    assert_eq!(grid.rows.len(), 1200);
    assert_eq!(
        grid.rows.iter().map(|r| r.cells.len()).sum::<usize>(),
        2401,
        "cells == bindings: sparse gaps, no 1199-cell backfill"
    );
    assert_eq!(grid.missing_cells, 1199, "gaps counted arithmetically");

    let batches = sender.batch_sizes();
    assert!(
        batches.len() >= 3,
        "rows must stream in multiple batches, got {batches:?}"
    );
    assert!(
        batches.iter().all(|n| *n <= scout_snmp::TABLE_ROW_BATCH),
        "batch {batches:?} exceeds TABLE_ROW_BATCH",
    );

    assert!(
        grid.warnings.iter().any(|w| w.kind == "inconsistent-rows"),
        "sparse column must warn, got: {:?}",
        grid.warnings
    );
    assert!(grid.partial, "a table with gaps is partial");
}

#[test]
fn engine_set_pdu_error_surfaces_immediately() {
    // A non-zero PDU error status is a definitive agent verdict: the engine
    // must return it at once (no backoff sleep) with one pdu-error warning.
    let rt = app_runtime();
    let (server, target) = start_server();
    server.set_canned_set_error(10, 0); // wrongValue

    let rs = rt
        .block_on(rt.spawn(async move {
            let engine = SnmpEngine::new();
            let start = std::time::Instant::now();
            let rs = tokio::time::timeout(
                Duration::from_secs(5),
                engine.set(
                    &target,
                    "1.3.6.1.2.1.1.5.0",
                    SetValue::OctetString(b"nope".to_vec()),
                ),
            )
            .await
            .expect("set timed out")
            .expect("set failed");
            // A single backoff sleep is >= 1s; a PDU error must not trigger one.
            assert!(
                start.elapsed() < Duration::from_millis(900),
                "PDU error consumed the backoff loop (elapsed {:?})",
                start.elapsed()
            );
            rs
        }))
        .expect("set task panicked");

    assert!(rs.partial, "PDU-error set must be marked partial");
    assert!(rs.bindings.is_empty(), "rejected set carries no bindings");
    assert_eq!(rs.warnings.len(), 1);
    let w = &rs.warnings[0];
    assert_eq!(w.kind, "pdu-error");
    assert!(w.message.contains("wrongValue"), "got: {}", w.message);
    assert!(w.message.contains("status 10"), "got: {}", w.message);
    assert!(w.message.contains("varbind 0"), "got: {}", w.message);
    assert_eq!(w.oid.as_deref(), Some("1.3.6.1.2.1.1.5.0"));
}

#[test]
fn engine_set_roundtrip() {
    let rt = app_runtime();
    let (_server, target) = start_server();

    let rs = rt
        .block_on(rt.spawn(async move {
            let engine = SnmpEngine::new();

            let set = tokio::time::timeout(
                Duration::from_secs(5),
                engine.set(
                    &target,
                    "1.3.6.1.2.1.1.5.0",
                    SetValue::OctetString(b"renamed".to_vec()),
                ),
            )
            .await
            .expect("set timed out")
            .expect("set failed");
            assert_eq!(set.bindings.len(), 1);

            // The mock stores the value; a follow-up Get must return it.
            let oids = vec!["1.3.6.1.2.1.1.5.0".to_string()];
            tokio::time::timeout(Duration::from_secs(5), engine.get(&target, &oids))
                .await
                .expect("get timed out")
                .expect("get failed")
        }))
        .expect("set task panicked");

    assert_eq!(
        rs.bindings[0].value,
        SnmpValue::OctetString(b"renamed".to_vec())
    );
}

// ── Cancellation (launch-beta/08) ───────────────────────────────────────────

/// An ephemeral port nobody listens on: UDP to it fails fast with an ICMP
/// refusal (a retryable network error), so the engine climbs the backoff
/// ladder (1+2+4 s sleeps) — the mid-flight cancel tests cancel inside a
/// sleep. A bound, silent socket would give a true timeout, but snmp2's
/// session timeout is far too long for a test to reach a check point.
fn start_dead_port() -> u16 {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind ephemeral port");
    socket.local_addr().unwrap().port()
}

#[test]
fn engine_get_cancelled_before_send() {
    let rt = app_runtime();
    let (server, target) = start_server();
    let cancel = Arc::new(AtomicBool::new(true));

    let err = rt
        .block_on(rt.spawn(async move {
            let engine = SnmpEngine::new();
            let oids = vec!["1.3.6.1.2.1.1.1.0".to_string()];
            engine
                .get_with_cancel(&target, &oids, Some(cancel.as_ref()))
                .await
                .expect_err("a pre-cancelled Get must not run")
        }))
        .expect("task panicked");

    assert_eq!(err, "Cancelled by user");
    assert_eq!(
        server.request_count(),
        0,
        "a cancelled Get must send no requests"
    );
}

#[test]
fn engine_get_cancelled_mid_retry_reports_cancel() {
    // Against an unresponsive target the engine climbs the retry ladder for
    // ~15 s; cancelling during a backoff sleep must surface the cancel at the
    // sleep boundary, not the eventual terminal error.
    let rt = app_runtime();
    let target = Target::v2c("127.0.0.1", start_dead_port(), "public");
    let cancel = Arc::new(AtomicBool::new(false));

    let (err, elapsed) = rt
        .block_on(rt.spawn(async move {
            let engine = SnmpEngine::new();
            let oids = vec!["1.3.6.1.2.1.1.1.0".to_string()];
            let token = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(150)).await;
                token.store(true, Ordering::Release);
            });
            let started = std::time::Instant::now();
            let err = engine
                .get_with_cancel(&target, &oids, Some(cancel.as_ref()))
                .await
                .expect_err("a cancelled Get must not report success");
            (err, started.elapsed())
        }))
        .expect("task panicked");

    assert_eq!(err, "Cancelled by user");
    assert!(
        elapsed < Duration::from_secs(5),
        "cancel must cut the retry ladder short, took {elapsed:?}"
    );
}

#[test]
fn engine_get_next_cancelled_before_first_oid() {
    // GetNext reports failure as warnings, not Err — a cancel does too, and
    // the collected (empty) bindings survive.
    let rt = app_runtime();
    let (server, target) = start_server();
    let cancel = Arc::new(AtomicBool::new(true));

    let rs = rt
        .block_on(rt.spawn(async move {
            let engine = SnmpEngine::new();
            let oids = vec!["1.3.6.1.2.1.1.1.0".to_string()];
            engine
                .get_next_with_cancel(&target, &oids, Some(cancel.as_ref()))
                .await
                .expect("get_next reports cancellation as a warning, not Err")
        }))
        .expect("task panicked");

    assert!(rs.partial, "a cancelled GetNext is partial");
    assert!(
        rs.warnings.iter().any(|w| w.kind == "cancelled"),
        "must carry a cancelled warning: {:?}",
        rs.warnings
    );
    assert_eq!(rs.bindings.len(), 0);
    assert_eq!(
        server.request_count(),
        0,
        "a cancelled GetNext must send no requests"
    );
}

#[test]
fn engine_get_next_cancelled_mid_sequence_keeps_partial_results() {
    // The cancelled blackhole call must cut its ladder short, and a sequence
    // over [live, dead] must retain the binding collected before the cancel.
    let rt = app_runtime();
    let dead = Target::v2c("127.0.0.1", start_dead_port(), "public");
    let cancel = Arc::new(AtomicBool::new(false));

    let rs = rt
        .block_on(rt.spawn(async move {
            let engine = SnmpEngine::new();
            let token = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(250)).await;
                token.store(true, Ordering::Release);
            });
            let started = std::time::Instant::now();
            let rs = engine
                .get_next_with_cancel(
                    &dead,
                    &["1.3.6.1.2.1.1.3.0".to_string()],
                    Some(cancel.as_ref()),
                )
                .await
                .expect("get_next reports cancellation as a warning, not Err");
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "cancel must cut the per-OID ladder short, took {:?}",
                started.elapsed()
            );
            rs
        }))
        .expect("task panicked");

    assert_eq!(
        rs.bindings.len(),
        0,
        "the cancelled blackhole OID contributes no bindings"
    );
    assert!(rs.partial);
    assert!(
        rs.warnings.iter().any(|w| w.kind == "cancelled"),
        "must carry a cancelled warning: {:?}",
        rs.warnings
    );

    // The kept-results half: the frontend runs one OID per GetNext call with
    // a cursor, so the user-visible guarantee is that cancelling the second
    // call leaves the first call's binding in the composed result — the
    // cancelled call returns Ok, never discards, and carries the warning.
    let rt2 = app_runtime();
    let (server2, live) = start_server();
    let dead = Target::v2c("127.0.0.1", start_dead_port(), "public");
    let cancel = Arc::new(AtomicBool::new(false));
    let rs = rt2
        .block_on(rt2.spawn(async move {
            let engine = SnmpEngine::new();
            let token = cancel.clone();
            tokio::spawn(async move {
                // Fires during the dead call's first backoff sleep.
                tokio::time::sleep(Duration::from_millis(50)).await;
                token.store(true, Ordering::Release);
            });
            let mut rs = engine
                .get_next_with_cancel(
                    &live,
                    &["1.3.6.1.2.1.1.1.0".to_string()],
                    Some(cancel.as_ref()),
                )
                .await
                .expect("first get_next failed");
            let rs2 = engine
                .get_next_with_cancel(
                    &dead,
                    &["1.3.6.1.2.1.1.3.0".to_string()],
                    Some(cancel.as_ref()),
                )
                .await
                .expect("get_next reports cancellation as a warning, not Err");
            rs.bindings.extend(rs2.bindings);
            rs.warnings.extend(rs2.warnings);
            rs.partial |= rs2.partial;
            rs
        }))
        .expect("task panicked");
    assert_eq!(
        rs.bindings.len(),
        1,
        "bindings collected before the cancel must survive: {:?}",
        rs.bindings
    );
    // GetNext answers with the *next* OID in the chain, not the requested one.
    assert_eq!(rs.bindings[0].oid, "1.3.6.1.2.1.1.2.0");
    assert!(rs.partial);
    assert!(
        rs.warnings.iter().any(|w| w.kind == "cancelled"),
        "must carry a cancelled warning: {:?}",
        rs.warnings
    );
    assert!(
        server2.request_count() <= 1,
        "the cancel must stop later attempts: {} requests",
        server2.request_count()
    );
}

#[test]
fn engine_set_cancelled_before_send() {
    let rt = app_runtime();
    let (server, target) = start_server();
    let cancel = Arc::new(AtomicBool::new(true));

    let err = rt
        .block_on(rt.spawn(async move {
            let engine = SnmpEngine::new();
            engine
                .set_with_cancel(
                    &target,
                    "1.3.6.1.2.1.1.5.0",
                    SetValue::OctetString(b"renamed".to_vec()),
                    Some(cancel.as_ref()),
                )
                .await
                .expect_err("a pre-cancelled Set must not run")
        }))
        .expect("task panicked");

    assert_eq!(err, "Cancelled by user");
    assert_eq!(
        server.request_count(),
        0,
        "a cancelled Set must send no requests"
    );
}
