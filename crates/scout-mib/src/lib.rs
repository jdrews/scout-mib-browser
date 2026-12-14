mod fallback;
mod loader;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tracing::{error, info, warn};

/// Reads a MIB file as text: a UTF-8 BOM is stripped, strict UTF-8 is tried
/// first, then a windows-1252 decode (Latin-1 family vendor exports pass the
/// text sniff and fail UTF-8 in both parsers). Returns the text plus the
/// fallback encoding name when one was needed.
///
/// `annotate` logs the encoding fallback. The per-file pass owns the
/// user-visible warning; the family pass re-reads every file and stays
/// quiet, so a Latin-1 file is not logged twice per change.
pub(crate) fn read_mib_text(
    path: &Path,
    annotate: bool,
) -> Result<(String, Option<String>), String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("Cannot read {}: {}", path.display(), e))?;
    // A BOM is valid UTF-8, so the strict path accepts it and hands the
    // U+FEFF character to the parsers — and mib-rs's lexer rejects it, which
    // would push a BOM-prefixed vendor export (a normal Windows export) onto
    // the regex fallback with no annotation.
    let bytes = bytes.strip_prefix("\u{FEFF}".as_bytes()).unwrap_or(&bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok((text.to_string(), None)),
        Err(_) => {
            let (decoded, _, _) = encoding_rs::WINDOWS_1252.decode(bytes);
            if annotate {
                warn!(
                    "MIB file {} is not valid UTF-8 — decoded as windows-1252 (encoding fallback)",
                    path.display()
                );
            }
            Ok((decoded.into_owned(), Some("windows-1252".to_string())))
        }
    }
}

/// The OID form of a fallback placeholder (`.unknown.<parent>.<n>`,
/// `.fallback.<name>`): an unresolvable node that must never render as a
/// queryable tree row (see the Unresolved group in `build_tree`).
fn is_placeholder_oid(oid: &str) -> bool {
    oid.starts_with(".unknown.") || oid.starts_with(".fallback.")
}

pub use fallback::FallbackExtractor;
pub use loader::{FamilyLoad, MibRsLoader, UnresolvedRef};

static MODULE_NAME_RE: OnceLock<regex::Regex> = OnceLock::new();
fn module_name_re() -> &'static regex::Regex {
    MODULE_NAME_RE.get_or_init(|| {
        regex::Regex::new(r"(?i)\b([A-Za-z][A-Za-z0-9_-]*)\s+DEFINITIONS\s*::=").unwrap()
    })
}

/// Strips SMI comments (`--` through end of line) for header detection.
///
/// Vendor MIBs split the module name and `DEFINITIONS` across lines with
/// comment lines between (`NAME\n--REVISION 0.01\n\nDEFINITIONS ::=`), and
/// the bare regex then captures a comment token — a revision year, an
/// `agent` word, a `ComMibError` function name — as the module name. A
/// bogus name poisons the load: mib-rs requests it, never finds the parsed
/// module, and fails the entire module family pass.
fn strip_smi_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        match line.find("--") {
            Some(i) => out.push_str(&line[..i]),
            None => out.push_str(line),
        }
        out.push('\n');
    }
    out
}

pub fn detect_module_name(content: &str) -> String {
    detect_module_name_original(content).to_uppercase()
}

/// Detects the MIB module name from file content, preserving the original
/// case as written in the `DEFINITIONS` header.
///
/// Comments are stripped before matching, and the captured name must start
/// with a letter (an SMI identifier rule), so tokens inside comments —
/// years, prose, macro names — are never returned as a module name.
///
/// Use this (rather than [`detect_module_name`]) when the name is passed to
/// mib-rs, which matches module names case-sensitively against the parsed
/// source.
pub fn detect_module_name_original(content: &str) -> String {
    let header = strip_smi_comments(content);
    if let Some(captures) = module_name_re().captures(&header) {
        if let Some(name_match) = captures.get(1) {
            return name_match.as_str().to_string();
        }
    }
    String::new()
}

/// SNMP syntax type derived from a MIB node's SYNTAX clause.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize)]
pub enum SyntaxType {
    Integer32,
    OctetString,
    ObjectIdentifier,
    Counter32,
    Counter64,
    Gauge32,
    TimeTicks,
    IpAddress,
    Unsigned32,
    TruthValue,
    Bits,
    Sequence,
    /// SMI TABLE container (SYNTAX SEQUENCE OF Entry). Not directly queryable.
    Table,
    /// SMI ROW entry. Not directly queryable — contains column definitions.
    TableRow,
    Unknown(String),
}

impl SyntaxType {
    /// Human-readable label for display in the UI.
    pub fn label(&self) -> &str {
        match self {
            SyntaxType::Integer32 => "Integer32",
            SyntaxType::OctetString => "OctetString",
            SyntaxType::ObjectIdentifier => "ObjectIdentifier",
            SyntaxType::Counter32 => "Counter32",
            SyntaxType::Counter64 => "Counter64",
            SyntaxType::Gauge32 => "Gauge32",
            SyntaxType::TimeTicks => "TimeTicks",
            SyntaxType::IpAddress => "IpAddress",
            SyntaxType::Unsigned32 => "Unsigned32",
            SyntaxType::TruthValue => "TruthValue",
            SyntaxType::Bits => "BITS",
            SyntaxType::Sequence => "SEQUENCE",
            SyntaxType::Table => "TABLE",
            SyntaxType::TableRow => "ROW",
            SyntaxType::Unknown(s) => s.as_str(),
        }
    }
}

/// How an index component's value maps to OID sub-identifiers (RFC 2578 §7.7).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum IndexEncoding {
    /// Single sub-identifier holding the integer value.
    Integer,
    /// Four sub-identifiers, one per IPv4 octet.
    IpAddress,
    /// Exactly `n` sub-identifiers (SIZE-constrained string), no length prefix.
    FixedString(usize),
    /// Variable-length or undetermined — the component cannot be split
    /// deterministically and is treated as opaque.
    Variable,
}

/// One component of a table's INDEX clause.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexColumn {
    /// Name from the INDEX clause (e.g., `"ifIndex"`).
    pub name: String,
    /// Column OID of the index object (empty for bare-type indexes).
    pub oid: String,
    /// Whether the component is declared `IMPLIED`.
    pub implied: bool,
    /// How the component's value maps to sub-identifiers.
    pub encoding: IndexEncoding,
}

/// Metadata about a Table parsed from its INDEX/AUGMENTS clauses.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableInfo {
    /// Dotted-decimal OID of the table.
    pub table_oid: String,
    /// Table name (e.g., `"ifTable"`).
    pub name: String,
    /// Row entry OIDs: the base entry plus any augmented entries.
    pub row_entry_oids: Vec<String>,
    /// Index columns in INDEX clause order.
    pub index_columns: Vec<IndexColumn>,
    /// All column OIDs (including augmented), in OID order.
    pub column_oids: Vec<String>,
}

/// A named value from a MIB type definition (INTEGER enum or BITS bit).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedValueInfo {
    /// Textual label as written in the MIB (e.g., `"up"`).
    pub label: String,
    /// Integer value associated with the label.
    pub value: i64,
}

/// A named entry in a MIB schema file.
///
/// Represents what *could* be queried, not live data. Has an OID, name,
/// SYNTAX type, and the MIB module it was defined in. The optional detail
/// fields are populated when the parser provides them (always for mib-rs
/// loads; best-effort for regex-fallback MIBs).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MibNode {
    /// Dotted-decimal OID (e.g., `"1.3.6.1.2.1.1.1"`).
    pub oid: String,
    /// Human-readable name (e.g., `"sysDescr"`).
    pub name: String,
    /// SYNTAX type from the MIB definition.
    pub syntax_type: SyntaxType,
    /// Name of the MIB module that defines this node.
    pub mib_name: String,
    /// Whether this node is an SMI TABLE container.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_table: bool,
    /// DESCRIPTION clause text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// MAX-ACCESS (or SMIv1 ACCESS) label, e.g. `"read-only"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
    /// STATUS label, e.g. `"current"` or `"deprecated"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// UNITS clause text (e.g., `"seconds"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<String>,
    /// DEFVAL as written in the MIB source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
    /// REFERENCE clause text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Effective DISPLAY-HINT for the type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_hint: Option<String>,
    /// Value constraints from the SYNTAX clause (ranges and/or SIZE),
    /// e.g. `"1..255"` or `"SIZE (0..32)"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraints: Option<String>,
    /// Named INTEGER values (enum) for the type, in declaration order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enums: Vec<NamedValueInfo>,
    /// Named BITS values for the type, in declaration order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bits: Vec<NamedValueInfo>,
}

impl Default for MibNode {
    fn default() -> Self {
        Self {
            oid: String::new(),
            name: String::new(),
            syntax_type: SyntaxType::Unknown("unknown".to_string()),
            mib_name: String::new(),
            is_table: false,
            description: None,
            access: None,
            status: None,
            units: None,
            default_value: None,
            reference: None,
            display_hint: None,
            constraints: None,
            enums: Vec::new(),
            bits: Vec::new(),
        }
    }
}

/// Everything the UI inspector needs to know about one MIB node: its
/// identity, parsed clauses, and — when applicable — the table metadata it
/// owns (TABLE) or the index columns of the table it is a row entry of.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeDetails {
    /// Dotted-decimal OID of the resolved node.
    pub oid: String,
    /// Human-readable name.
    pub name: String,
    /// MIB module that defines the node.
    pub mib_name: String,
    /// SYNTAX type label (e.g., `"OctetString"`, `"TABLE"`).
    pub syntax_type: String,
    /// Whether this node is an SMI TABLE container.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_table: bool,
    /// DESCRIPTION clause text.
    pub description: Option<String>,
    /// MAX-ACCESS label.
    pub access: Option<String>,
    /// STATUS label.
    pub status: Option<String>,
    /// UNITS clause text.
    pub units: Option<String>,
    /// DEFVAL as written in the MIB source.
    pub default_value: Option<String>,
    /// REFERENCE clause text.
    pub reference: Option<String>,
    /// Effective DISPLAY-HINT.
    pub display_hint: Option<String>,
    /// Value constraints (ranges and/or SIZE).
    pub constraints: Option<String>,
    /// Named INTEGER values (enum).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub enums: Vec<NamedValueInfo>,
    /// Named BITS values.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bits: Vec<NamedValueInfo>,
    /// Table metadata, present when the node is a TABLE container.
    pub table: Option<TableInfo>,
    /// Index columns of the table this node is a row entry of.
    pub index_columns: Option<Vec<IndexColumn>>,
}

impl From<&MibNode> for NodeDetails {
    /// Copies the node's identity and clause fields. `syntax_type` becomes its
    /// display label (the UI shows text, not the enum). Table metadata and
    /// index columns are attached separately by [`Resolver::node_details`].
    fn from(node: &MibNode) -> Self {
        Self {
            oid: node.oid.clone(),
            name: node.name.clone(),
            mib_name: node.mib_name.clone(),
            syntax_type: node.syntax_type.label().to_string(),
            is_table: node.is_table,
            description: node.description.clone(),
            access: node.access.clone(),
            status: node.status.clone(),
            units: node.units.clone(),
            default_value: node.default_value.clone(),
            reference: node.reference.clone(),
            display_hint: node.display_hint.clone(),
            constraints: node.constraints.clone(),
            enums: node.enums.clone(),
            bits: node.bits.clone(),
            table: None,
            index_columns: None,
        }
    }
}

/// Result of loading a single MIB file.
#[derive(Debug)]
pub struct LoadResult {
    /// Nodes extracted from the file.
    pub nodes: Vec<MibNode>,
    /// Table metadata extracted from INDEX/AUGMENTS clauses (empty when none).
    pub tables: Vec<TableInfo>,
    /// Whether the primary (mib-rs) loader succeeded.
    pub primary_success: bool,
    /// MIB module name the file was loaded as (may be empty when undetermined).
    pub module_name: String,
    /// Encoding used when the file was not valid UTF-8 (e.g. `"windows-1252"`).
    pub encoding_fallback: Option<String>,
}

/// Single node in the hierarchical MIB tree for UI rendering.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeNode {
    /// Dotted-decimal OID.
    pub oid: String,
    /// Human-readable name.
    pub name: String,
    /// SYNTAX type label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub syntax_type: Option<String>,
    /// MIB module name.
    pub mib_name: String,
    /// Whether this node is an SMI TABLE container.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_table: bool,
    /// MAX-ACCESS label (e.g. `"read-write"`); None when the MIB omits it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
    /// Whether this node has children (for lazy loading).
    #[serde(skip_serializing_if = "is_false")]
    pub has_children: bool,
    /// Child nodes (populated only when explicitly requested via `get_children`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<TreeNode>,
}

fn is_false(v: &bool) -> bool {
    !v
}

/// Metadata about a loaded MIB file for the Manage MIBs dialog.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadedMibInfo {
    /// MIB module name (e.g., `"SNMPv2-MIB"`).
    pub mib_name: String,
    /// File path that was loaded.
    pub file_path: String,
    /// Number of nodes contributed by this file.
    pub node_count: usize,
    /// Whether the file was loaded via regex fallback.
    pub is_fallback: bool,
    /// Encoding name when the file was decoded with an encoding fallback
    /// (e.g. `"windows-1252"` for Latin-1 vendor exports).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoding_fallback: Option<String>,
    /// Module has references that stayed unresolved (missing sibling
    /// module) — loaded degraded, gaps named in the System Log.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub degraded: bool,
}

/// File change-detection stamp: modification time plus size. A file whose
/// stamp is unchanged since the last load is served from the parse cache
/// without being re-read or re-parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    /// (seconds since UNIX epoch, sub-second nanos) of the last modification.
    pub mtime: (u64, u32),
    /// File size in bytes.
    pub size: u64,
}

/// Tree and lookup indexes derived from `oid_index`, built lazily on the
/// first tree/resolve operation (launch-beta/07). The snapshot records the
/// node count it was built from and is rebuilt whenever the index size
/// changes; production mutators (`rebuild_indexes`, `unload_mib`) invalidate
/// it explicitly so same-size replacements are caught too.
#[derive(Default, Clone)]
struct Derived {
    /// Indexed-OID count the snapshot was built from (staleness check).
    node_count: usize,
    /// Parent OID -> direct child OIDs.
    children: HashMap<String, Vec<String>>,
    /// Indexed OIDs with at least one proper indexed descendant.
    has_descendants: HashSet<String>,
    /// Indexed ancestor OID -> descendants under it whose own parent is not
    /// indexed (the tree renders these under the ancestor when it has no
    /// direct children). Each orphan is listed under every indexed ancestor.
    orphan_children: HashMap<String, Vec<String>>,
    /// Root-level orphans: non-empty parent, no indexed ancestor at all.
    orphan_roots: Vec<String>,
    /// Numeric-arc prefix trie for O(depth) longest-prefix `resolve`.
    trie: OidTrie,
    /// Indexed OIDs with non-numeric arcs. `resolve` matches these with
    /// string-prefix semantics (rare — vendor odds and ends).
    prefix_fallback: Vec<String>,
    /// Placeholder (unresolved) OIDs bucketed by MIB name. The tree groups
    /// them per MIB; bucketing here keeps that O(nodes) per build instead of
    /// a full index scan per MIB.
    unresolved_by_mib: std::collections::BTreeMap<String, Vec<String>>,
}

/// Prefix trie over numeric OID arcs; terminal nodes carry the indexed OID.
/// Arc-prefix equality is exactly the old `oid.starts_with(format!("{prefix}."))`
/// dot-boundary semantics.
#[derive(Default, Clone)]
struct OidTrie {
    nodes: Vec<TrieNode>,
}

#[derive(Default, Clone)]
struct TrieNode {
    children: HashMap<u64, usize>,
    terminal: Option<String>,
}

impl OidTrie {
    fn insert(&mut self, oid: &str, arcs: &[u64]) {
        if self.nodes.is_empty() {
            self.nodes.push(TrieNode::default());
        }
        let mut cur = 0usize;
        for &arc in arcs {
            let next = match self.nodes[cur].children.get(&arc) {
                Some(&n) => n,
                None => {
                    self.nodes.push(TrieNode::default());
                    let n = self.nodes.len() - 1;
                    self.nodes[cur].children.insert(arc, n);
                    n
                }
            };
            cur = next;
        }
        self.nodes[cur].terminal = Some(oid.to_string());
    }

    /// The indexed OID whose arcs form the longest prefix of `arcs`.
    fn longest_prefix(&self, arcs: &[u64]) -> Option<&str> {
        if self.nodes.is_empty() {
            return None;
        }
        let mut cur = 0usize;
        let mut best: Option<&str> = None;
        for &arc in arcs {
            match self.nodes[cur].children.get(&arc) {
                Some(&next) => {
                    cur = next;
                    if let Some(oid) = self.nodes[cur].terminal.as_deref() {
                        best = Some(oid);
                    }
                }
                None => break,
            }
        }
        best
    }
}

/// Cached parse result for one MIB file. Kept per file so that unchanged
/// files survive across `load` calls without re-parsing.
#[derive(Debug, Clone)]
struct FileEntry {
    stamp: FileStamp,
    /// MIB module name the file was loaded as (empty when undetermined).
    module_name: String,
    /// Whether the file was loaded via regex fallback.
    is_fallback: bool,
    /// Encoding name when the file needed an encoding fallback.
    encoding_fallback: Option<String>,
    /// Nodes extracted from the file.
    nodes: Vec<MibNode>,
    /// Table metadata extracted from the file.
    tables: Vec<TableInfo>,
}

/// Outcome of one directory load pass.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoadStats {
    /// Files (re)parsed this pass.
    pub parsed: usize,
    /// Files served from the parse cache (unchanged since the last load).
    pub cached: usize,
}

/// Scan+parse results for one load pass, computed outside the resolver lock
/// by [`Resolver::scan_and_parse`]; apply with [`Resolver::apply_load`]
/// (launch-beta/07 — no full-resolver clone under the lock).
pub struct LoadPlan {
    /// Files (re)parsed and files served from cache.
    pub stats: LoadStats,
    /// Freshly parsed entries for new/changed files.
    entries: BTreeMap<String, FileEntry>,
    /// Every file present on disk with its stamp — cache entries for
    /// vanished files are dropped on apply.
    present: BTreeMap<String, FileStamp>,
    /// Fresh module family pass results, present only when the file set
    /// changed (`None` keeps the resolver's cached family results).
    family: Option<FamilyLoad>,
}

/// Unified MIB resolver that loads files from directories using mib-rs as the
/// primary parser and a regex-based fallback for malformed vendor MIBs.
///
/// Parser errors are logged but never block loading other MIBs. Partially
/// parsed MIBs contribute whatever data was extracted.
#[derive(Default)]
pub struct Resolver {
    /// OID -> MibNode (mib-rs results take precedence).
    oid_index: HashMap<String, MibNode>,
    /// Name -> OID (reverse lookup).
    name_index: HashMap<String, String>,
    /// Names of MIB modules that were loaded via regex fallback.
    fallback_mibs: HashSet<String>,
    /// MIB module name -> encoding name for modules read with an encoding
    /// fallback (Latin-1 vendor exports).
    encoding_fallbacks: HashMap<String, String>,
    /// Names of modules with references that stayed unresolved after the
    /// module family pass (missing sibling modules).
    degraded_mibs: HashSet<String>,
    /// Cached results of the last module family pass (see
    /// [`Resolver::family_pass`]); recomputed whenever the file set changes.
    family_cache: Option<FamilyLoad>,
    /// File path -> MIB module name mapping for tracking loaded files.
    loaded_files: BTreeMap<String, String>,
    /// Table OID -> table metadata (mib-rs results take precedence).
    table_index: HashMap<String, TableInfo>,
    /// Table OID -> MIB module name that contributed its metadata.
    table_mibs: HashMap<String, String>,
    /// File path -> cached parse result (change detection across loads).
    file_cache: BTreeMap<String, FileEntry>,
    /// Lazy tree/lookup indexes derived from `oid_index` (see [`Derived`]).
    derived: Mutex<Option<Arc<Derived>>>,
}

impl Clone for Resolver {
    /// Copies the indexes; the derived cache starts cold on the clone (std
    /// `Mutex` is not `Clone`, and a cold cache is always correct).
    fn clone(&self) -> Self {
        Self {
            oid_index: self.oid_index.clone(),
            name_index: self.name_index.clone(),
            fallback_mibs: self.fallback_mibs.clone(),
            encoding_fallbacks: self.encoding_fallbacks.clone(),
            degraded_mibs: self.degraded_mibs.clone(),
            family_cache: self.family_cache.clone(),
            loaded_files: self.loaded_files.clone(),
            table_index: self.table_index.clone(),
            table_mibs: self.table_mibs.clone(),
            file_cache: self.file_cache.clone(),
            derived: Mutex::new(None),
        }
    }
}

impl Resolver {
    /// Loads MIB files from the given directories **plus** the given explicit
    /// files, incrementally.
    ///
    /// Files are keyed by path with an mtime+size stamp; a file whose stamp
    /// is unchanged since the last load is served from the parse cache without
    /// being re-read or re-parsed. Changed and new files are parsed (mib-rs
    /// first, regex fallback for what it cannot close), and files that
    /// disappeared from disk drop out of the index. Binary and non-text files
    /// are pre-filtered before any parse attempt; mib-rs results take
    /// precedence in the merged index.
    ///
    /// Directories are live sources (a new file dropped into one is picked up
    /// on reload); explicit files are a persistent source type — they survive
    /// reloads and startup as long as they are passed again. An explicit file
    /// that also lives in a configured directory is the same file (deduped by
    /// path); a deleted explicit file drops out on the next load.
    pub fn load(&mut self, directories: &[String], files: &[String]) -> LoadStats {
        let stamps = self.file_stamps();
        let plan = Self::scan_and_parse(&stamps, directories, files);
        let stats = self.apply_load(plan);

        info!(
            "Resolver loaded {} nodes ({} tables, {} fallback MIBs, {} tracked files; {} parsed, {} cached)",
            self.oid_index.len(),
            self.table_index.len(),
            self.fallback_mibs.len(),
            self.loaded_files.len(),
            stats.parsed,
            stats.cached
        );

        stats
    }

    /// Snapshot of the parse-cache stamps — cheap, safe to take under a
    /// short read lock. Feed to [`Self::scan_and_parse`].
    pub fn file_stamps(&self) -> BTreeMap<String, FileStamp> {
        self.file_cache
            .iter()
            .map(|(path, entry)| (path.clone(), entry.stamp))
            .collect()
    }

    /// Scans the directories/files and parses everything new or changed,
    /// **without touching resolver state** — the expensive part of a load,
    /// designed to run on a blocking pool outside the resolver lock (see
    /// launch-beta/07). Apply the result with [`Self::apply_load`].
    pub fn scan_and_parse(
        stamps: &BTreeMap<String, FileStamp>,
        directories: &[String],
        files: &[String],
    ) -> LoadPlan {
        // Collect candidate files across all directories, deduped by path.
        // `present` is keyed by the path as configured (the UI shows it, and
        // `unload_mibs_by_paths` keys its lookup map by it); `by_key` dedupes
        // on the resolved path, so one file cannot enter twice under two
        // spellings.
        let mut present: BTreeMap<String, (PathBuf, FileStamp)> = BTreeMap::new();
        let mut by_key: HashMap<String, String> = HashMap::new();
        for dir_str in directories {
            let dir = Path::new(dir_str);
            if !dir.is_dir() {
                warn!("MIB directory does not exist: {}", dir_str);
                continue;
            }

            info!("Scanning MIB directory: {}", dir_str);
            let files = Self::collect_mib_files(dir);
            info!("Found {} candidate files in {}", files.len(), dir.display());

            for path in files {
                match file_stamp(&path) {
                    Some(stamp) => Self::remember_candidate(&mut present, &mut by_key, path, stamp),
                    None => warn!("Cannot stat MIB file: {}", path.display()),
                }
            }
        }

        // Explicit files join the same candidate set; a file that also lives in
        // a configured directory dedupes to one entry (the directory spelling
        // wins, directories being scanned first).
        for file_str in files {
            let path = Path::new(file_str);
            if !path.is_file() {
                warn!("MIB file does not exist: {}", file_str);
                continue;
            }
            match file_stamp(path) {
                Some(stamp) => {
                    Self::remember_candidate(&mut present, &mut by_key, path.to_path_buf(), stamp);
                }
                None => warn!("Cannot stat MIB file: {}", path.display()),
            }
        }

        // Parse only new or changed files; unchanged ones keep their cache entry.
        let mut stats = LoadStats::default();
        let mut entries: BTreeMap<String, FileEntry> = BTreeMap::new();
        for (path_str, (path, stamp)) in &present {
            if stamps.get(path_str).is_some_and(|s| *s == *stamp) {
                stats.cached += 1;
                continue;
            }
            stats.parsed += 1;
            entries.insert(path_str.clone(), Self::parse_file(path, *stamp));
        }

        let present: BTreeMap<String, FileStamp> =
            present.into_iter().map(|(p, (_, s))| (p, s)).collect();

        // The module family pass reads and parses every file, so it runs
        // only when the file set changed — a new/changed file, or one that
        // vanished (present no longer matching the cache stamps). Steady
        // reloads reuse the resolver's cached family results (None).
        let family = if stats.parsed > 0 || present != *stamps {
            Some(Self::family_pass(&present))
        } else {
            None
        };

        LoadPlan {
            stats,
            entries,
            present,
            family,
        }
    }

    /// Loads every MIB module in scope as one mib-rs source set, so
    /// cross-module `IMPORTS` between vendor MIBs resolve (launch-beta/18).
    ///
    /// Files are re-read from disk (a decode, not a parse — the family pass
    /// runs only when the file set changed, and the mib-rs parse it performs
    /// is the cost of the pass). Files that fail to decode, carry no module
    /// header, or duplicate a module name are skipped: they keep their
    /// per-file results.
    fn family_pass(present: &BTreeMap<String, FileStamp>) -> FamilyLoad {
        let mut sources: Vec<(String, Vec<u8>)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for path_str in present.keys() {
            let path = Path::new(path_str);
            if !is_text_file(path) {
                continue;
            }
            let Ok((text, _)) = read_mib_text(path, false) else {
                continue;
            };
            let name = detect_module_name_original(&text);
            if name.is_empty() || !seen.insert(name.clone()) {
                continue;
            }
            sources.push((name, text.into_bytes()));
        }

        match MibRsLoader::new().load_family(&sources) {
            Ok(family) => family,
            Err(e) => {
                warn!("MIB module family pass failed: {e}");
                FamilyLoad::default()
            }
        }
    }

    /// Adds one candidate to the deduped set. First spelling wins, so a file
    /// listed explicitly that also lives in a scanned directory keeps its
    /// directory path: that is the path the settings UI shows for it.
    fn remember_candidate(
        present: &mut BTreeMap<String, (PathBuf, FileStamp)>,
        by_key: &mut HashMap<String, String>,
        path: PathBuf,
        stamp: FileStamp,
    ) {
        let key = Self::path_key(&path);
        if by_key
            .insert(key, path.to_string_lossy().to_string())
            .is_some()
        {
            return;
        }
        present.insert(path.to_string_lossy().to_string(), (path, stamp));
    }

    /// Comparison key for one MIB path: the path as the filesystem resolves it.
    ///
    /// The same file reaches the resolver under more than one spelling, and on
    /// Windows the spellings differ in ways string comparison cannot see. A
    /// hand-edited config writes `mibs/IF-MIB` (forward slashes are legal in a
    /// Win32 path), the directory scan yields `mibs\IF-MIB`, and a config
    /// written by a POSIX tool may carry `..` segments. Comparing the strings
    /// counted such a file twice, so its module loaded twice and appeared twice
    /// in the MIB list (the first Windows smoke-lane run, `left: 2, right: 1`).
    ///
    /// `canonicalize` is what makes the comparison mean identity: it resolves
    /// separators, `.`/`..`, symlinks, mount points and the on-disk letter case,
    /// and it leaves a case-sensitive volume (Windows Dev Drive, APFS case
    /// sensitive) distinguishing `Foo` from `foo`, as it should. Only the
    /// verbatim-path prefix Windows adds is trimmed, since it is not part of the
    /// location. Used for comparison only: `loaded_files` keeps the path as
    /// configured, which the UI shows, and `unload_mibs_by_paths` resolves
    /// both sides through this key.
    fn path_key(path: &Path) -> String {
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|e| {
            // Comparison falls back to the spelling as written, which is exactly
            // the behavior that loaded one file twice. Say so: a duplicate in
            // the MIB list is the symptom, this is the cause.
            warn!(
                "Cannot canonicalize MIB path {}; dedup compares it as written: {e}",
                path.display()
            );
            path.to_path_buf()
        });
        let mut text = resolved.to_string_lossy().to_string();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            text = format!(r"\\{rest}");
        } else if let Some(rest) = text.strip_prefix(r"\\?\") {
            text = rest.to_string();
        }
        if cfg!(windows) {
            text = text.replace('\\', "/");
        }
        text
    }

    /// Applies a scan+parse plan: merges freshly parsed entries into the
    /// parse cache, drops entries for vanished files, and rebuilds the
    /// merged indexes. Takes only the final (write-locked) step of `load`.
    pub fn apply_load(&mut self, plan: LoadPlan) -> LoadStats {
        let LoadPlan {
            stats,
            entries,
            present,
            family,
        } = plan;
        for (path, entry) in entries {
            self.file_cache.insert(path, entry);
        }
        if let Some(family) = family {
            self.family_cache = Some(family);
        }

        // Drop cache entries for files that no longer exist.
        self.file_cache
            .retain(|path_str, _| present.contains_key(path_str));

        // Rebuild the merged indexes from the per-file cache.
        self.rebuild_indexes();

        stats
    }

    /// Parses one MIB file into a cache entry: mib-rs first, regex fallback
    /// for what it cannot close. A file that yields nothing (binary, no
    /// module name, or both parsers empty) still gets an entry so the next
    /// load skips re-attempting it while its stamp is unchanged.
    fn parse_file(path: &Path, stamp: FileStamp) -> FileEntry {
        if !is_text_file(path) {
            return FileEntry {
                stamp,
                module_name: String::new(),
                is_fallback: false,
                encoding_fallback: None,
                nodes: Vec::new(),
                tables: Vec::new(),
            };
        }

        match MibRsLoader::new().load_file(path) {
            Ok(result) if result.primary_success => FileEntry {
                stamp,
                module_name: result.module_name,
                is_fallback: false,
                encoding_fallback: result.encoding_fallback,
                nodes: result.nodes,
                tables: result.tables,
            },
            Ok(_) => {
                info!(
                    "Running regex fallback for (mib-rs did not produce results): {}",
                    path.display()
                );
                Self::fallback_entry(path, stamp)
            }
            Err(e) => {
                error!("Failed to load MIB file {}: {}", path.display(), e);
                // mib-rs could not read the file; the fallback gets one try too.
                Self::fallback_entry(path, stamp)
            }
        }
    }

    /// Regex-fallback cache entry; empty when the extractor finds nothing.
    fn fallback_entry(path: &Path, stamp: FileStamp) -> FileEntry {
        let mut extractor = FallbackExtractor::new();
        match extractor.extract_from_file(path) {
            Ok((nodes, tables)) if !nodes.is_empty() || !tables.is_empty() => FileEntry {
                stamp,
                module_name: extractor.last_mib_name().to_string(),
                is_fallback: true,
                encoding_fallback: extractor.last_encoding_fallback(),
                nodes,
                tables,
            },
            Ok(_) => FileEntry {
                stamp,
                module_name: String::new(),
                is_fallback: false,
                encoding_fallback: None,
                nodes: Vec::new(),
                tables: Vec::new(),
            },
            Err(e) => {
                warn!("Regex fallback also failed for {}: {}", path.display(), e);
                FileEntry {
                    stamp,
                    module_name: String::new(),
                    is_fallback: false,
                    encoding_fallback: None,
                    nodes: Vec::new(),
                    tables: Vec::new(),
                }
            }
        }
    }

    /// Rebuilds all merged indexes from the per-file parse cache.
    ///
    /// Primary (mib-rs) entries take precedence; fallback entries fill gaps.
    /// Entries are visited in path order, so the merge is deterministic.
    fn rebuild_indexes(&mut self) {
        let mut merged_oid: HashMap<String, MibNode> = HashMap::new();
        // Table metadata from successful mib-rs loads, paired with their module.
        let mut primary_tables: Vec<(String, TableInfo)> = Vec::new();
        // Track file -> MIB module name for loaded files management.
        let mut file_mib_map: BTreeMap<String, String> = BTreeMap::new();
        let mut fallback_entries: Vec<(&String, &FileEntry)> = Vec::new();

        for (path, entry) in &self.file_cache {
            if entry.is_fallback {
                if !entry.nodes.is_empty() || !entry.tables.is_empty() {
                    fallback_entries.push((path, entry));
                }
                continue;
            }
            // Track file -> MIB name so modules that contribute no queryable
            // nodes (e.g. pure TEXTUAL-CONVENTION MIBs) still show up in
            // Manage MIBs.
            if !entry.module_name.is_empty() {
                file_mib_map.insert(path.clone(), entry.module_name.clone());
            }
            primary_tables.extend(
                entry
                    .tables
                    .iter()
                    .cloned()
                    .map(|t| (entry.module_name.clone(), t)),
            );
            for node in &entry.nodes {
                merged_oid.insert(node.oid.clone(), node.clone());
            }
        }

        // The module family pass takes precedence over per-file loads: its
        // OIDs resolve across module boundaries, where a per-file load
        // cannot see its sibling modules (launch-beta/18). Family tables are
        // added last, so they win the table_index merge.
        if let Some(family) = &self.family_cache {
            for (module, (nodes, tables)) in &family.results {
                for node in nodes {
                    merged_oid.insert(node.oid.clone(), node.clone());
                }
                primary_tables.extend(tables.iter().cloned().map(|t| (module.clone(), t)));
            }
        }

        let mut merged_name: HashMap<String, String> = HashMap::new();
        for node in merged_oid.values() {
            merged_name.insert(node.name.clone(), node.oid.clone());
        }

        // Fallback nodes fill gaps (only if OID not already present).
        for (path, entry) in &fallback_entries {
            file_mib_map.insert((*path).clone(), entry.module_name.clone());
            for node in &entry.nodes {
                if !merged_oid.contains_key(&node.oid) {
                    merged_oid.insert(node.oid.clone(), node.clone());
                } else {
                    info!(
                        "Skipping fallback node {} (OID {}) — mib-rs already has it",
                        node.name, node.oid
                    );
                }

                // Index by name too (only if name not already present).
                if !merged_name.contains_key(&node.name) {
                    merged_name.insert(node.name.clone(), node.oid.clone());
                }
            }
        }

        // Merge table metadata: primary first (takes precedence), then fallback fills gaps.
        let mut table_index: HashMap<String, TableInfo> = HashMap::new();
        let mut table_mibs: HashMap<String, String> = HashMap::new();
        for (mib_name, table) in &primary_tables {
            table_mibs.insert(table.table_oid.clone(), mib_name.clone());
            table_index.insert(table.table_oid.clone(), table.clone());
        }
        for (_, entry) in &fallback_entries {
            for table in &entry.tables {
                if !table_index.contains_key(&table.table_oid) {
                    table_mibs.insert(table.table_oid.clone(), entry.module_name.clone());
                    table_index.insert(table.table_oid.clone(), table.clone());
                }
            }
        }

        let mut fallback_mibs: HashSet<String> = HashSet::new();
        for (_, entry) in &fallback_entries {
            fallback_mibs.insert(entry.module_name.clone());
        }

        let encoding_fallbacks: HashMap<String, String> = self
            .file_cache
            .values()
            .filter(|e| !e.module_name.is_empty())
            .filter_map(|e| {
                e.encoding_fallback
                    .clone()
                    .map(|enc| (e.module_name.clone(), enc))
            })
            .collect();

        self.oid_index = merged_oid;
        self.name_index = merged_name;
        self.loaded_files = file_mib_map;
        self.table_index = table_index;
        self.table_mibs = table_mibs;
        self.fallback_mibs = fallback_mibs;
        self.encoding_fallbacks = encoding_fallbacks;
        self.degraded_mibs = self
            .family_cache
            .as_ref()
            .map(|family| family.unresolved.iter().map(|u| u.module.clone()).collect())
            .unwrap_or_default();
        self.invalidate_derived();
    }

    /// Drops the derived indexes so the next tree/resolve op rebuilds them
    /// from `oid_index`. Call after any mutation the node-count staleness
    /// check cannot detect (e.g., a same-size index replacement).
    fn invalidate_derived(&self) {
        *self.derived.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Derived tree/lookup indexes: built lazily from `oid_index` on first
    /// use, rebuilt whenever the indexed node count changes. The returned
    /// `Arc` detaches from the lock — concurrent readers share one snapshot.
    fn derived(&self) -> Arc<Derived> {
        let mut guard = self.derived.lock().unwrap_or_else(|e| e.into_inner());
        let stale = guard
            .as_ref()
            .is_none_or(|d| d.node_count != self.oid_index.len());
        if stale {
            *guard = Some(Arc::new(self.build_derived()));
        }
        guard
            .as_ref()
            .expect("derived index is ensured above")
            .clone()
    }

    /// Rebuilds the derived indexes from the current `oid_index`.
    fn build_derived(&self) -> Derived {
        let mut d = Derived {
            node_count: self.oid_index.len(),
            ..Default::default()
        };
        for oid in self.oid_index.keys() {
            // Direct children: parent -> child.
            let parent = Self::parent_oid(oid);
            d.children.entry(parent).or_default().push(oid.clone());

            // Descendant marks: every indexed proper prefix has descendants.
            let mut prefix = oid.as_str();
            while let Some(dot) = prefix.rfind('.') {
                prefix = &prefix[..dot];
                if self.oid_index.contains_key(prefix) {
                    d.has_descendants.insert(prefix.to_string());
                }
            }

            // Numeric arcs go into the resolve trie; anything else keeps the
            // string-prefix fallback.
            let arcs: Option<Vec<u64>> = oid.split('.').map(|p| p.parse().ok()).collect();
            match arcs {
                Some(arcs) if !arcs.is_empty() => d.trie.insert(oid, &arcs),
                _ => d.prefix_fallback.push(oid.clone()),
            }

            // Unresolved placeholders bucketed by MIB (one pass; see
            // `Derived::unresolved_by_mib`).
            if is_placeholder_oid(oid) {
                let mib = &self.oid_index[oid].mib_name;
                d.unresolved_by_mib
                    .entry(mib.clone())
                    .or_default()
                    .push(oid.clone());
            }
        }

        // Orphaned nodes (parent not indexed) render under every indexed
        // ancestor above them; only with no indexed ancestor at all do they
        // become roots (the old pass rooted them alongside the ancestor
        // listing, duplicating each orphan in the tree).
        for oid in self.oid_index.keys() {
            let parent = Self::parent_oid(oid);
            if parent.is_empty() || self.oid_index.contains_key(&parent) {
                continue;
            }
            let mut attached = false;
            let mut ancestor: &str = parent.as_str();
            loop {
                if ancestor.is_empty() {
                    if !attached {
                        d.orphan_roots.push(oid.clone());
                    }
                    break;
                }
                if self.oid_index.contains_key(ancestor) {
                    d.orphan_children
                        .entry(ancestor.to_string())
                        .or_default()
                        .push(oid.clone());
                    attached = true;
                }
                ancestor = Self::parent_prefix(ancestor);
            }
        }
        d
    }

    /// Returns table metadata for the given table OID, if known.
    pub fn get_table_info(&self, table_oid: &str) -> Option<&TableInfo> {
        self.table_index.get(table_oid)
    }

    /// Builds full inspector details for the given OID.
    ///
    /// Uses longest-prefix resolution like [`resolve`], so instance OIDs
    /// (e.g. `…ifIndex.1`) report on their base object. Table metadata is
    /// attached when the resolved node is a TABLE container; index columns
    /// are attached when it is a row entry of a known table. Returns `None`
    /// for OIDs with no matching node.
    pub fn node_details(&self, oid: &str) -> Option<NodeDetails> {
        let node = self.resolve(oid)?;
        let mut details = NodeDetails::from(node);

        // TABLE container: attach its parsed metadata (INDEX/AUGMENTS/columns).
        let is_table_container = node.is_table || matches!(node.syntax_type, SyntaxType::Table);
        if is_table_container {
            details.table = self.table_index.get(&node.oid).cloned();
        } else {
            // Row entry: the index columns of the table it belongs to (base row
            // or an augmented one — both appear in `row_entry_oids`).
            details.index_columns = self
                .table_index
                .values()
                .find(|t| t.row_entry_oids.iter().any(|r| r == &node.oid))
                .map(|t| t.index_columns.clone());
        }

        Some(details)
    }

    /// Returns information about all currently loaded MIB modules.
    pub fn loaded_mibs(&self) -> Vec<LoadedMibInfo> {
        let mut mib_node_counts: HashMap<String, usize> = HashMap::new();
        for node in self.oid_index.values() {
            *mib_node_counts.entry(node.mib_name.clone()).or_default() += 1;
        }

        // Build from tracked files first.
        let mut result = Vec::new();
        for (file_path, mib_name) in &self.loaded_files {
            result.push(LoadedMibInfo {
                mib_name: mib_name.clone(),
                file_path: file_path.clone(),
                node_count: *mib_node_counts.get(mib_name).unwrap_or(&0),
                is_fallback: self.fallback_mibs.contains(mib_name),
                encoding_fallback: self.encoding_fallbacks.get(mib_name).cloned(),
                degraded: self.degraded_mibs.contains(mib_name),
            });
        }

        // Add any MIB modules not yet tracked by file.
        let tracked_names: HashSet<_> = self.loaded_files.values().cloned().collect();
        for (mib_name, count) in &mib_node_counts {
            if !tracked_names.contains(mib_name) {
                result.push(LoadedMibInfo {
                    mib_name: mib_name.clone(),
                    file_path: format!("<{}>", mib_name),
                    node_count: *count,
                    is_fallback: self.fallback_mibs.contains(mib_name),
                    encoding_fallback: self.encoding_fallbacks.get(mib_name).cloned(),
                    degraded: self.degraded_mibs.contains(mib_name),
                });
            }
        }

        result.sort_by(|a, b| a.mib_name.cmp(&b.mib_name));
        result
    }

    /// Unloads all nodes belonging to the given MIB module name.
    pub fn unload_mib(&mut self, mib_name: &str) {
        let oids_to_remove: Vec<String> = self
            .oid_index
            .iter()
            .filter(|(_, n)| n.mib_name == mib_name)
            .map(|(oid, _)| oid.clone())
            .collect();

        for oid in &oids_to_remove {
            if let Some(node) = self.oid_index.remove(oid) {
                self.name_index.retain(|name, _| name != &node.name);
            }
        }

        // Remove from loaded files tracking.
        self.loaded_files.retain(|_, mn| mn != mib_name);

        // Drop the parse cache for this module so the next load re-parses its
        // file(s) (mirrors the previous full-reload resurrection behavior).
        self.file_cache.retain(|_, e| e.module_name != mib_name);

        // Drop table metadata contributed by this module.
        let tables_to_remove: Vec<String> = self
            .table_mibs
            .iter()
            .filter(|(_, mn)| *mn == mib_name)
            .map(|(oid, _)| oid.clone())
            .collect();
        for oid in &tables_to_remove {
            self.table_index.remove(oid);
            self.table_mibs.remove(oid);
        }

        if oids_to_remove.is_empty() {
            self.fallback_mibs.remove(mib_name);
        }

        info!(
            "Unloaded MIB module '{}': removed {} nodes",
            mib_name,
            oids_to_remove.len()
        );
        self.invalidate_derived();
    }

    /// Unloads the modules that the given file paths resolve to, reusing the
    /// per-module removal.
    ///
    /// Path-based: each path resolves to a module name through `loaded_files`
    /// by [`Self::path_key`], not by string — the requested spelling (a
    /// hand-edited config) may differ from the stored one the same way two
    /// config entries can, and the load path already treats them as one file.
    /// Paths that resolve to the same module (a duplicate-module pair) unload
    /// the whole merged module once — the node index tags nodes by module
    /// name only, so per-file precision is not available for shared modules.
    /// Unknown paths are skipped. Returns the number of modules unloaded.
    pub fn unload_mibs_by_paths(&mut self, paths: &[String]) -> usize {
        // One canonicalize pass over the stored paths per call, N being a few
        // hundred files — nothing next to the index swap each unload triggers.
        let by_key: HashMap<String, &String> = self
            .loaded_files
            .iter()
            .map(|(stored, name)| (Self::path_key(Path::new(stored)), name))
            .collect();
        let mut names: Vec<String> = Vec::new();
        for path in paths {
            if let Some(name) = by_key.get(&Self::path_key(Path::new(path))) {
                if !names.iter().any(|n| n == *name) {
                    names.push((*name).clone());
                }
            }
        }
        for name in &names {
            self.unload_mib(name);
        }
        names.len()
    }

    /// Root-level nodes (direct roots + orphaned nodes whose parent is not
    /// indexed) — shared by `build_tree` and `get_children("__other__")`.
    /// Direct roots sort first; orphan order is irrelevant (both callers
    /// sort their rendered entries by name).
    fn roots(&self) -> Vec<&MibNode> {
        let derived = self.derived();
        let mut roots: Vec<&MibNode> = Vec::new();
        if let Some(direct) = derived.children.get("") {
            let nodes: Vec<&MibNode> = direct
                .iter()
                .filter(|oid| !is_placeholder_oid(oid))
                .filter_map(|oid| self.oid_index.get(oid))
                .collect();
            roots.extend(self.sort_nodes(&nodes));
        }
        roots.extend(
            derived
                .orphan_roots
                .iter()
                .filter(|oid| !is_placeholder_oid(oid))
                .filter_map(|oid| self.oid_index.get(oid)),
        );
        roots
    }

    /// Unresolved nodes: the fallback placeholder nodes of one MIB, as
    /// shallow rows sorted by name. Rendered under the per-MIB "Unresolved"
    /// group — never as queryable rows.
    fn unresolved_group(&self, mib_name: &str) -> Vec<TreeNode> {
        let derived = self.derived();
        let mut nodes: Vec<&MibNode> = derived
            .unresolved_by_mib
            .get(mib_name)
            .into_iter()
            .flatten()
            .filter_map(|oid| self.oid_index.get(oid))
            .collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        nodes
            .iter()
            .map(|n| self.build_tree_node_shallow(n, false))
            .collect()
    }

    /// MIB names that carry unresolved placeholder nodes, sorted.
    fn mibs_with_unresolved(&self) -> Vec<String> {
        self.derived().unresolved_by_mib.keys().cloned().collect()
    }

    /// Builds a hierarchical tree of all loaded MIB nodes (shallow — no children).
    ///
    /// The tree is organized by OID hierarchy: each node's parent is determined
    /// by removing the last numeric segment from its OID. Root-level OIDs become
    /// top-level tree entries. Children are NOT included — use `get_children()`
    /// to fetch them lazily when a node is expanded.
    ///
    /// Runs of empty folders (nodes whose children are all subfolders) are
    /// collapsed into dot-joined entries — see `render_entries`.
    ///
    /// Root-level leaf nodes (no children) are grouped into an "other" folder
    /// at the bottom to reduce clutter.
    pub fn build_tree(&self) -> Vec<TreeNode> {
        if self.oid_index.is_empty() {
            return Vec::new();
        }

        let roots = self.roots();

        // Split into subtrees (have children/descendants) and leaves. Each root
        // renders through empty-folder collapse, which may contribute several
        // dot-joined entries in place of one nested folder.
        let mut subtrees: Vec<TreeNode> = Vec::new();
        let mut leaves: Vec<TreeNode> = Vec::new();
        for node in &roots {
            for entry in self.render_entries(node, "") {
                if entry.has_children {
                    subtrees.push(entry);
                } else {
                    leaves.push(entry);
                }
            }
        }

        subtrees.sort_by(|a, b| a.name.cmp(&b.name));

        // If there are leaf nodes at the root level, group them under "other".
        if !leaves.is_empty() {
            leaves.sort_by(|a, b| a.name.cmp(&b.name));
            subtrees.push(TreeNode {
                oid: "__other__".to_string(),
                name: "other".to_string(),
                syntax_type: None,
                mib_name: "".to_string(),
                is_table: false,
                access: None,
                has_children: true,
                children: leaves,
            });
        }

        // Unresolved nodes: placeholder OIDs are never queryable rows, so
        // they group under one "Unresolved" node per MIB, at the bottom.
        for mib in self.mibs_with_unresolved() {
            let children = self.unresolved_group(&mib);
            if children.is_empty() {
                continue;
            }
            subtrees.push(TreeNode {
                oid: format!("__unresolved__:{}", mib),
                name: "unresolved".to_string(),
                syntax_type: None,
                mib_name: mib,
                is_table: false,
                access: None,
                has_children: true,
                children,
            });
        }

        subtrees
    }

    /// Searches for MIB nodes matching the given query string.
    ///
    /// Matches are returned if:
    /// - The OID starts with the query (case-insensitive prefix match)
    /// - The node name contains the query (case-insensitive substring match)
    ///
    /// Returns at most 50 results, sorted by relevance (exact matches first).
    pub fn search(&self, query: &str) -> Vec<MibNode> {
        if query.is_empty() {
            return Vec::new();
        }

        let query_lower = query.to_lowercase();
        let mut matches: Vec<(usize, MibNode)> = Vec::new();

        for node in self.oid_index.values() {
            let oid_lower = node.oid.to_lowercase();
            let name_lower = node.name.to_lowercase();

            let score = if oid_lower == query_lower || name_lower == query_lower {
                0 // Exact match — highest priority
            } else if name_lower.starts_with(&query_lower) {
                1 // Name prefix match
            } else if oid_lower.starts_with(&query_lower) {
                2 // OID prefix match
            } else if name_lower.contains(&query_lower) {
                3 // Name substring match
            } else {
                continue;
            };

            matches.push((score, node.clone()));
        }

        matches.sort_by_key(|(score, _)| *score);
        matches.into_iter().map(|(_, n)| n).take(50).collect()
    }

    /// Returns the parent OID by removing the last numeric segment.
    fn parent_oid(oid: &str) -> String {
        if let Some(last_dot) = oid.rfind('.') {
            oid[..last_dot].to_string()
        } else {
            String::new()
        }
    }

    /// Parent OID as a slice of `oid` (empty when there is no dot).
    fn parent_prefix(oid: &str) -> &str {
        match oid.rfind('.') {
            Some(dot) => &oid[..dot],
            None => "",
        }
    }

    /// Builds a shallow TreeNode (no children populated) for lazy loading.
    fn build_tree_node_shallow(&self, node: &MibNode, has_children: bool) -> TreeNode {
        let syntax_label = if node.syntax_type != SyntaxType::ObjectIdentifier {
            Some(node.syntax_type.label().to_string())
        } else {
            None
        };

        TreeNode {
            oid: node.oid.clone(),
            name: node.name.clone(),
            syntax_type: syntax_label,
            mib_name: node.mib_name.clone(),
            is_table: node.is_table,
            access: node.access.clone(),
            has_children,
            children: Vec::new(),
        }
    }

    /// The direct children a node would render in the tree: indexed nodes whose
    /// parent is `oid` (excluding self-references), or — when there are none —
    /// orphaned descendants (indexed nodes under `oid` whose own parent is not
    /// indexed). Mirrors how `get_children` populates a level.
    fn effective_children(&self, oid: &str) -> Vec<&MibNode> {
        let derived = self.derived();
        if let Some(children) = derived.children.get(oid) {
            let direct: Vec<&MibNode> = children
                .iter()
                .filter_map(|child_oid| self.oid_index.get(child_oid))
                .filter(|c| c.oid != oid)
                .collect();
            if !direct.is_empty() {
                return direct;
            }
        }
        if oid.is_empty() {
            return Vec::new();
        }
        if self.oid_index.contains_key(oid) {
            // Precomputed: descendants of `oid` whose own parent is not indexed.
            return derived
                .orphan_children
                .get(oid)
                .map(|kids| {
                    kids.iter()
                        .filter_map(|child_oid| self.oid_index.get(child_oid))
                        .collect()
                })
                .unwrap_or_default();
        }
        // Unindexed prefix (never a tree path — rendered nodes carry indexed
        // OIDs): the descendants whose own parent is not indexed, as before.
        let child_prefix = format!("{}.", oid);
        self.oid_index
            .values()
            .filter(|n| {
                n.oid.starts_with(&child_prefix)
                    && !self.oid_index.contains_key(&Self::parent_oid(&n.oid))
            })
            .collect()
    }

    /// Expands one node into its rendered tree entries, collapsing runs of empty
    /// folders: a node whose effective children are all subfolders is absorbed
    /// into them — each child takes the parent's place with a dot-joined display
    /// name ("parent.child"). Absorption only happens at the start of a run
    /// (`name_prefix` empty), so a rendered row carries at most two name parts:
    /// longer runs merge their front pair and keep the rest as nested rows,
    /// which keeps meaningful tail names (tables, objects) fully visible.
    /// Surviving entries keep the innermost real node's OID, so selection, the
    /// inspector, and lazy child loading behave as if that node were rendered
    /// directly.
    fn render_entries(&self, node: &MibNode, name_prefix: &str) -> Vec<TreeNode> {
        let kids = self.effective_children(&node.oid);
        // TABLE containers are first-class rows (Get Table targets them by OID)
        // — never absorb one into its row entry. An empty run *above* a table
        // still merges into it ("grp.myTable").
        let is_table_container = node.is_table || matches!(node.syntax_type, SyntaxType::Table);
        // Only absorb at the start of a run: with a non-empty prefix the merged
        // row would exceed two name parts, so render this node as its own row.
        let all_folders = name_prefix.is_empty()
            && !is_table_container
            && !kids.is_empty()
            && kids
                .iter()
                .all(|c| self.node_has_descendants(c.oid.as_str()));
        if !all_folders {
            let mut entry =
                self.build_tree_node_shallow(node, self.node_has_descendants(&node.oid));
            if !name_prefix.is_empty() {
                entry.name = format!("{}{}", name_prefix, node.name);
            }
            return vec![entry];
        }
        let mut out = Vec::new();
        for child in self.sort_nodes(&kids) {
            let prefix = format!("{}{}.", name_prefix, node.name);
            out.extend(self.render_entries(child, &prefix));
        }
        out
    }

    /// Returns direct children of the given OID for lazy loading. Each child
    /// renders through empty-folder collapse, so a run of subfolder-only nodes
    /// arrives as dot-joined entries carrying the innermost real node's OID.
    /// For the special "__other__" folder, returns its root-level leaf rows —
    /// the same entries `build_tree` pre-populates, recomputed so a frontend
    /// refetch after a tree rebuild restores them instead of wiping them.
    pub fn get_children(&self, parent_oid: &str) -> Vec<TreeNode> {
        if parent_oid == "__other__" {
            let mut leaves: Vec<TreeNode> = Vec::new();
            for node in &self.roots() {
                for entry in self.render_entries(node, "") {
                    if !entry.has_children {
                        leaves.push(entry);
                    }
                }
            }
            leaves.sort_by(|a, b| a.name.cmp(&b.name));
            return leaves;
        }

        if let Some(mib) = parent_oid.strip_prefix("__unresolved__:") {
            return self.unresolved_group(mib);
        }

        let mut result: Vec<TreeNode> = Vec::new();
        for child in self.sort_nodes(&self.effective_children(parent_oid)) {
            result.extend(self.render_entries(child, ""));
        }
        result
    }

    /// Returns all indexed nodes that are proper descendants of the given OID,
    /// in numeric OID order (parents before children, siblings by value).
    ///
    /// Works for any OID prefix — including OIDs that are not themselves
    /// indexed (e.g. an intermediate subtree) — and never includes the root
    /// OID itself.
    pub fn get_subtree(&self, oid: &str) -> Vec<TreeNode> {
        let prefix = format!("{}.", oid);
        let mut descendants: Vec<&MibNode> = self
            .oid_index
            .values()
            .filter(|n| n.oid.starts_with(&prefix))
            .collect();

        if descendants.is_empty() {
            return Vec::new();
        }

        // Numeric OID order keeps each node's subtree contiguous right after
        // the node itself, so "has children" is a single lookahead per node.
        descendants.sort_by(|a, b| oid_numeric_cmp(&a.oid, &b.oid));

        let mut result = Vec::with_capacity(descendants.len());
        for (i, node) in descendants.iter().enumerate() {
            let has_children = descendants
                .get(i + 1)
                .is_some_and(|next| next.oid.starts_with(&format!("{}.", node.oid)));
            result.push(self.build_tree_node_shallow(node, has_children));
        }
        result
    }

    /// Checks whether a node has any descendants (direct children or deeper).
    /// The derived set marks every indexed OID that is a proper prefix of
    /// another indexed OID — exactly the old direct-children ∪ deep-scan test.
    fn node_has_descendants(&self, oid: &str) -> bool {
        self.derived().has_descendants.contains(oid)
    }

    /// Sorts nodes by a stable order: OBJECT IDENTIFIER subtrees first (alphabetical),
    /// then leaf objects (alphabetical). TABLE and ROW are treated as subtrees.
    fn sort_nodes<'s, 'e>(&'s self, nodes: &[&'e MibNode]) -> Vec<&'e MibNode> {
        let mut sorted: Vec<_> = nodes.to_vec();
        sorted.sort_by(|a, b| {
            let a_is_subtree = matches!(
                a.syntax_type,
                SyntaxType::ObjectIdentifier | SyntaxType::Table | SyntaxType::TableRow
            );
            let b_is_subtree = matches!(
                b.syntax_type,
                SyntaxType::ObjectIdentifier | SyntaxType::Table | SyntaxType::TableRow
            );
            match (a_is_subtree, b_is_subtree) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => a.name.cmp(&b.name),
            }
        });
        sorted
    }

    /// Resolves a dotted-decimal OID to its name, MIB module, and syntax type.
    ///
    /// Returns `None` if the OID is not in the index. Uses longest-prefix
    /// matching: if an exact match isn't found, returns the deepest ancestor
    /// node that matches a prefix of the given OID. The derived arc trie makes
    /// this O(depth) instead of an O(N) scan with per-candidate allocation
    /// (launch-beta/07 — resolve runs per-OID on every Get).
    pub fn resolve(&self, oid: &str) -> Option<&MibNode> {
        // Exact match first.
        if let Some(node) = self.oid_index.get(oid) {
            return Some(node);
        }

        let derived = self.derived();
        let mut best: Option<&str> = None;

        // Numeric-arc trie: the deepest terminal is the longest prefix.
        // Descent stops at the first non-numeric arc, so a numeric prefix of a
        // mixed query still matches ("1.3.6" for "1.3.6.foo.1").
        let arcs: Vec<u64> = oid.split('.').map_while(|p| p.parse().ok()).collect();
        if let Some(cand) = derived.trie.longest_prefix(&arcs) {
            best = Some(cand);
        }

        // Non-numeric indexed OIDs keep string-prefix semantics (rare).
        for cand in &derived.prefix_fallback {
            if oid.len() > cand.len()
                && oid.as_bytes()[cand.len()] == b'.'
                && oid.starts_with(cand.as_str())
                && best.is_none_or(|b| cand.len() > b.len())
            {
                best = Some(cand);
            }
        }

        best.and_then(|best_oid| self.oid_index.get(best_oid))
    }

    /// Looks up a MIB node name and returns its OID.
    pub fn reverse_lookup(&self, name: &str) -> Option<&str> {
        self.name_index.get(name).map(|s| s.as_str())
    }

    /// Returns column OIDs for a TABLE node.
    ///
    /// Prefers parsed table metadata (exact column set, including augmented
    /// columns and excluding nested sub-tables). Falls back to the leaf-object
    /// heuristic when no metadata exists or it carries no columns (fallback-MIB
    /// tables), where every indexed leaf under the subtree is treated as a
    /// column: an OID-syntax node is only excluded when it actually has
    /// indexed descendants — a leaf object whose SYNTAX is OBJECT IDENTIFIER
    /// (e.g. ifSpecific) is a column.
    pub fn get_table_columns(&self, table_oid: &str) -> Vec<String> {
        if let Some(info) = self.table_index.get(table_oid) {
            if !info.column_oids.is_empty() {
                return info.column_oids.clone();
            }
        }

        let mut columns = Vec::new();
        for node in self.oid_index.values() {
            // Must be under the table's subtree
            if !node.oid.starts_with(&format!("{}.", table_oid)) && node.oid != table_oid {
                continue;
            }
            // Skip TABLE and ROW containers — they're not queryable columns
            if matches!(node.syntax_type, SyntaxType::Table | SyntaxType::TableRow) {
                continue;
            }
            // Intermediate OBJECT IDENTIFIER subtrees are not queryable columns.
            // A subtree is an OID-syntax node that has indexed descendants; a leaf
            // OID-syntax object (e.g. ifSpecific) is a regular column.
            if node.syntax_type == SyntaxType::ObjectIdentifier
                && self.node_has_descendants(&node.oid)
            {
                continue;
            }
            columns.push(node.oid.clone());
        }
        columns.sort();
        columns
    }

    /// Returns the total number of indexed nodes.
    pub fn node_count(&self) -> usize {
        self.oid_index.len()
    }

    /// Returns all OID → name pairs for frontend resolution.
    pub fn oid_name_map(&self) -> Vec<(String, String)> {
        self.oid_index
            .values()
            .map(|node| (node.oid.clone(), node.name.clone()))
            .collect()
    }

    /// Returns names of MIB modules that were loaded via regex fallback.
    pub fn fallback_mib_names(&self) -> impl Iterator<Item = &String> {
        self.fallback_mibs.iter()
    }

    /// Collects all MIB candidate files recursively from a directory.
    fn collect_mib_files(dir: &Path) -> Vec<std::path::PathBuf> {
        walkdir::WalkDir::new(dir)
            .max_depth(3)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .map(|e| e.path().to_path_buf())
            .collect()
    }
}

/// Compares two dotted-decimal OIDs numerically, sub-identifier by
/// sub-identifier (so `2` sorts before `10`, unlike string order).
pub(crate) fn oid_numeric_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let key = |oid: &str| -> Vec<u64> { oid.split('.').filter_map(|p| p.parse().ok()).collect() };
    key(a).cmp(&key(b))
}

/// Returns the file's mtime+size stamp for change detection, or `None` when
/// the metadata is unavailable.
fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    let since_epoch = mtime
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Some(FileStamp {
        mtime: (since_epoch.as_secs(), since_epoch.subsec_nanos()),
        size: meta.len(),
    })
}

/// Checks whether a file appears to be a text file by reading the first 8KB
/// and looking for null bytes and control-character density.
///
/// High-bit bytes (0x80–0xFF) are NOT treated as binary: they are ordinary
/// text in UTF-8, Latin-1, windows-1252 and GBK. CJK vendor MIBs (bdcom,
/// fscom, maipu, raisecom, ruijie, d-link DES7200, nec, eltex) carry dense
/// Chinese comment headers where most of the first 8KB is high-bit bytes; a
/// rule that counted them as non-text rejected the whole file before any
/// parse, so it never even reached the regex fallback. Binary is signalled
/// by null bytes and by control bytes (below 0x20, excluding tab/newline/
/// carriage-return), which real text MIBs do not contain in quantity.
fn is_text_file(path: &Path) -> bool {
    use std::io::Read;

    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            warn!("Cannot read file {} for text check: {}", path.display(), e);
            return false;
        }
    };

    let mut buf = [0u8; 8192];
    let len = match file.read(&mut buf) {
        Ok(n) => n,
        Err(e) => {
            warn!("Cannot read file {} for text check: {}", path.display(), e);
            return false;
        }
    };

    if len == 0 {
        return false;
    }

    let chunk = &buf[..len];

    // Check for null bytes (strong indicator of binary).
    if chunk.contains(&0u8) {
        return false;
    }

    // Control bytes (below 0x20, excluding tab/newline/CR) are the binary
    // signal. High-bit bytes are valid text in UTF-8/Latin-1/GBK and must
    // not count here, or CJK vendor MIBs are rejected as binary (see the
    // function doc).
    let non_text = chunk
        .iter()
        .filter(|&&b| b < 0x20 && b != b'\n' && b != b'\r' && b != b'\t')
        .count();

    // Allow up to 5% control bytes (handles minor encoding quirks).
    non_text * 100 / chunk.len() < 5
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inserts a minimal MibNode into the resolver's index.
    fn insert(resolver: &mut Resolver, oid: &str, name: &str, syntax: SyntaxType) {
        insert_named(resolver, oid, name, syntax, "TEST-MIB");
    }

    /// Inserts a minimal MibNode tagged with the given module name.
    fn insert_named(
        resolver: &mut Resolver,
        oid: &str,
        name: &str,
        syntax: SyntaxType,
        mib_name: &str,
    ) {
        resolver.oid_index.insert(
            oid.to_string(),
            MibNode {
                oid: oid.to_string(),
                name: name.to_string(),
                syntax_type: syntax,
                mib_name: mib_name.to_string(),
                is_table: false,
                ..Default::default()
            },
        );
        resolver.invalidate_derived();
    }

    /// Writes a minimal single-object MIB module to `path` (the same shape
    /// as the `incremental_load` integration fixtures).
    fn write_mib_file(path: &std::path::Path, module: &str, enterprise: u32) {
        let ident = format!("{}Mib", module.to_lowercase().replace('-', ""));
        std::fs::write(
            path,
            format!(
                r#"{module} DEFINITIONS ::= BEGIN
IMPORTS
    MODULE-IDENTITY, OBJECT-TYPE, Integer32, enterprises
        FROM SNMPv2-SMI;

{ident} MODULE-IDENTITY
    LAST-UPDATED "202601010000Z"
    ORGANIZATION "Test"
    CONTACT-INFO "test@test.com"
    DESCRIPTION "A test module."
    ::= {{ enterprises {enterprise} }}

{ident}Objects OBJECT IDENTIFIER ::= {{ {ident} 1 }}

{ident}Thing OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "A test object."
    ::= {{ {ident}Objects 1 }}
END
"#
            ),
        )
        .unwrap();
    }

    /// Temp fixture: `dir-a/A-MIB` (directory source) and `dir-b/B-MIB`
    /// (explicit-file source, outside any configured directory).
    fn load_fixture(tag: &str) -> (Vec<String>, Vec<String>, std::path::PathBuf) {
        let tmp = std::env::temp_dir().join(format!("scout_mib_load_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let dir_a = tmp.join("dir-a");
        let dir_b = tmp.join("dir-b");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        write_mib_file(&dir_a.join("A-MIB"), "A-MIB", 99010);
        write_mib_file(&dir_b.join("B-MIB"), "B-MIB", 99011);
        let dirs = vec![dir_a.display().to_string()];
        let files = vec![dir_b.join("B-MIB").display().to_string()];
        (dirs, files, tmp)
    }

    #[test]
    fn resolver_load_resolves_cross_module_imports() {
        // Vendor family on disk: VENDOR-B-MIB imports the vendor root from
        // VENDOR-A-MIB. The module family pass must index B's objects under
        // their full numeric OIDs (the per-file pass drops them).
        let tmp = std::env::temp_dir().join(format!("scout_family_load_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join("VENDOR-A-MIB"),
            r#"VENDOR-A-MIB DEFINITIONS ::= BEGIN
IMPORTS
    MODULE-IDENTITY, enterprises
        FROM SNMPv2-SMI;

vendorA MODULE-IDENTITY
    LAST-UPDATED "202601010000Z"
    ORGANIZATION "Vendor"
    CONTACT-INFO "v@v.com"
    DESCRIPTION "Vendor A root."
    ::= { enterprises 99993 }

vendorAObjects OBJECT IDENTIFIER ::= { vendorA 1 }
END
"#,
        )
        .unwrap();
        std::fs::write(
            tmp.join("VENDOR-B-MIB"),
            r#"VENDOR-B-MIB DEFINITIONS ::= BEGIN
IMPORTS
    MODULE-IDENTITY, OBJECT-TYPE, Integer32
        FROM SNMPv2-SMI
    vendorAObjects
        FROM VENDOR-A-MIB;

vendorB MODULE-IDENTITY
    LAST-UPDATED "202601010000Z"
    ORGANIZATION "Vendor"
    CONTACT-INFO "v@v.com"
    DESCRIPTION "Vendor B root."
    ::= { vendorAObjects 1 }

vendorBThing OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Object under a cross-module parent."
    ::= { vendorB 1 }
END
"#,
        )
        .unwrap();

        let mut resolver = Resolver::default();
        resolver.load(&[tmp.display().to_string()], &[]);
        let _ = std::fs::remove_dir_all(&tmp);

        let node = resolver.resolve("1.3.6.1.4.1.99993.1.1.1");
        assert!(
            node.is_some(),
            "the cross-module object must be indexed under its full OID"
        );
        assert_eq!(node.unwrap().name, "vendorBThing");

        let b = resolver
            .loaded_mibs()
            .into_iter()
            .find(|m| m.mib_name == "VENDOR-B-MIB")
            .expect("VENDOR-B-MIB tracked");
        assert!(!b.degraded, "a family-resolved module is not degraded");
    }

    #[test]
    fn detect_module_name_ignores_comment_tokens() {
        // Vendor exports split the module name and `DEFINITIONS` across
        // lines with comments between. The bare regex then captured a
        // comment token — a revision year, a prose word, a macro name —
        // as the module name, and the bogus name failed the per-file load
        // and poisoned the whole family pass (Observium corpus: cisco,
        // dell, seagate, ribbon, nortel, vertiv).
        let year = "CISCO-SIBU-MIB\n--REVISION 0.01\n\nDEFINITIONS ::= BEGIN\nEND\n";
        assert_eq!(detect_module_name_original(year), "CISCO-SIBU-MIB");

        let prose = "-- MIB definition for snmpv1 agent\n\n    DEFINITIONS ::= BEGIN\nEND\n";
        assert_eq!(detect_module_name_original(prose), "");

        let macro_ = "    SONUS-SMI\n--NEXT_FUNC  ComMibError\n\n    DEFINITIONS ::= BEGIN\nEND\n";
        assert_eq!(detect_module_name_original(macro_), "SONUS-SMI");

        // A commented-out header must not beat the real one.
        let commented = "--  VEC-MIBvX DEFINITIONS ::=\nVEC-MIB DEFINITIONS ::= BEGIN\nEND\n";
        assert_eq!(detect_module_name_original(commented), "VEC-MIB");

        // The plain header still works, and case is preserved.
        let plain = "SNMPv2-SMI DEFINITIONS ::= BEGIN\nEND\n";
        assert_eq!(detect_module_name_original(plain), "SNMPv2-SMI");
        assert_eq!(detect_module_name(plain), "SNMPV2-SMI");
    }

    #[test]
    fn family_pass_survives_duplicate_module_names() {
        // Spec risk: duplicate module names across files (they already exist
        // in the curated set). The family pass must not crash, and exactly
        // one file's text must win — deterministically, so the merged index
        // cannot flip between rebuilds.
        let tmp = std::env::temp_dir().join(format!("scout_family_dup_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join("A-DUP-MIB"),
            r#"DUP-MIB DEFINITIONS ::= BEGIN
IMPORTS
    MODULE-IDENTITY, OBJECT-TYPE, Integer32, enterprises
        FROM SNMPv2-SMI;

dupRoot MODULE-IDENTITY
    LAST-UPDATED "202601010000Z"
    ORGANIZATION "Vendor"
    CONTACT-INFO "v@v.com"
    DESCRIPTION "Duplicate-named root, A file."
    ::= { enterprises 99989 }

dupObjA OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Only in the A file."
    ::= { dupRoot 1 }
END
"#,
        )
        .unwrap();
        std::fs::write(
            tmp.join("B-DUP-MIB"),
            r#"DUP-MIB DEFINITIONS ::= BEGIN
IMPORTS
    MODULE-IDENTITY, OBJECT-TYPE, Integer32, enterprises
        FROM SNMPv2-SMI;

dupRoot MODULE-IDENTITY
    LAST-UPDATED "202601010000Z"
    ORGANIZATION "Vendor"
    CONTACT-INFO "v@v.com"
    DESCRIPTION "Duplicate-named root, B file."
    ::= { enterprises 99988 }

dupObjB OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Only in the B file."
    ::= { dupRoot 1 }
END
"#,
        )
        .unwrap();

        let mut resolver = Resolver::default();
        resolver.load(&[tmp.display().to_string()], &[]);

        // One text per module name, path order: the A file wins the family
        // pass, so its object is indexed under the A arc.
        assert_eq!(
            resolver
                .resolve("1.3.6.1.4.1.99989.1")
                .map(|n| n.name.as_str()),
            Some("dupObjA"),
            "the path-first file must win the duplicate module name"
        );
        assert_eq!(
            resolver
                .loaded_mibs()
                .iter()
                .filter(|m| m.mib_name == "DUP-MIB")
                .count(),
            2,
            "both files stay tracked: Manage MIBs lists files, and both \
             declare the same module name"
        );

        // Stability: a second load (unchanged files, cached family results)
        // resolves the same way.
        resolver.load(&[tmp.display().to_string()], &[]);
        assert_eq!(
            resolver
                .resolve("1.3.6.1.4.1.99989.1")
                .map(|n| n.name.as_str()),
            Some("dupObjA"),
            "the winner must not flip between loads"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolver_load_marks_missing_sibling_degraded() {
        // A module importing from a module nobody loaded: it loads degraded,
        // the gap is named in the System Log, and Manage MIBs can badge it.
        let tmp =
            std::env::temp_dir().join(format!("scout_family_degraded_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join("VENDOR-C-MIB"),
            r#"VENDOR-C-MIB DEFINITIONS ::= BEGIN
IMPORTS
    MODULE-IDENTITY, OBJECT-TYPE, Integer32
        FROM SNMPv2-SMI
    missingRoot
        FROM MISSING-MIB;

vendorC MODULE-IDENTITY
    LAST-UPDATED "202601010000Z"
    ORGANIZATION "Vendor"
    CONTACT-INFO "v@v.com"
    DESCRIPTION "Vendor C root."
    ::= { enterprises 99992 }

vendorCThing OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Object with a clean parent."
    ::= { vendorC 1 }
END
"#,
        )
        .unwrap();

        let mut resolver = Resolver::default();
        resolver.load(&[tmp.display().to_string()], &[]);
        let _ = std::fs::remove_dir_all(&tmp);

        let c = resolver
            .loaded_mibs()
            .into_iter()
            .find(|m| m.mib_name == "VENDOR-C-MIB")
            .expect("VENDOR-C-MIB tracked");
        assert!(c.degraded, "missing sibling must mark the module degraded");
        // Degraded, not dropped: the resolvable object is indexed.
        assert!(resolver
            .resolve("1.3.6.1.4.1.99992.1")
            .is_some_and(|n| n.name == "vendorCThing"));
    }

    #[test]
    fn fallback_vendor_chain_yields_clean_queryable_tree() {
        // Ticket 17 acceptance, end to end: a vendor MIB the parser rejects
        // (regex fallback) whose nesting is vendorMib -> vendorObjects ->
        // devTable must load with real, queryable OIDs — no placeholder
        // rows in the tree, queryable table columns.
        let tmp = std::env::temp_dir().join(format!("scout_fallback_tree_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join("VENDOR-F-MIB"),
            r#"123
VENDOR-F-MIB DEFINITIONS ::= BEGIN
IMPORTS
    OBJECT-TYPE, enterprises FROM SNMPv2-SMI;

vendorMib MODULE-IDENTITY
    ::= { enterprises 99991 }

vendorObjects OBJECT IDENTIFIER ::= { vendorMib 1 }

devTable OBJECT-TYPE
    SYNTAX SEQUENCE OF DevEntry
    MAX-ACCESS not-accessible
    STATUS current
    DESCRIPTION "A device table."
    ::= { vendorObjects 2 }

DevEntry ::= SEQUENCE {
    devIndex INTEGER,
    devName DisplayString
}

devEntry OBJECT-TYPE
    SYNTAX DevEntry
    MAX-ACCESS not-accessible
    STATUS current
    DESCRIPTION "A device row."
    INDEX { devIndex }
    ::= { devTable 1 }

devIndex OBJECT-TYPE
    SYNTAX INTEGER
    MAX-ACCESS not-accessible
    STATUS current
    DESCRIPTION "Row index."
    ::= { devEntry 1 }

devName OBJECT-TYPE
    SYNTAX DisplayString (SIZE (0..32))
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Device name."
    ::= { devEntry 2 }

END
"#,
        )
        .unwrap();

        let mut resolver = Resolver::default();
        resolver.load(&[tmp.display().to_string()], &[]);
        let _ = std::fs::remove_dir_all(&tmp);

        // The full chain resolves through the file-local parent links.
        let table = resolver
            .resolve("1.3.6.1.4.1.99991.1.2")
            .expect("devTable under its full chain");
        assert_eq!(table.name, "devTable");
        let column = resolver
            .resolve("1.3.6.1.4.1.99991.1.2.1.2")
            .expect("devName column is queryable");
        assert_eq!(column.name, "devName");

        // The tree carries the MIB as a real subtree, and no placeholder
        // rows leak anywhere — the vendor chain fully resolved. The empty
        // folder run (vendorMib -> vendorObjects) collapses into one row.
        let tree = resolver.build_tree();
        assert_eq!(
            tree.iter()
                .map(|n| (n.oid.as_str(), n.name.as_str()))
                .collect::<Vec<_>>(),
            vec![("1.3.6.1.4.1.99991.1", "vendorMib.vendorObjects")],
            "the vendor MIB must render as one collapsed subtree row, and \
             nothing else (no placeholder rows, no other folder)"
        );
        let kids = resolver.get_children("1.3.6.1.4.1.99991.1");
        assert!(
            kids.iter()
                .any(|c| c.oid == "1.3.6.1.4.1.99991.1.2" && c.name == "devTable"),
            "devTable must render under the collapsed run: {:?}",
            kids.iter().map(|c| (&c.oid, &c.name)).collect::<Vec<_>>()
        );
        for row in &tree {
            assert!(
                !row.oid.starts_with(".unknown.") && !row.oid.starts_with(".fallback."),
                "placeholder row at the tree top level: {}",
                row.oid
            );
        }
        assert!(
            !tree.iter().any(|n| n.oid.starts_with("__unresolved__:")),
            "a fully resolved fallback MIB must not get an unresolved group"
        );
        // This load contains only this MIB, so nothing belongs in the
        // root-leaf folder at all (asserting on its children would be
        // vacuously true when the folder is absent).
        assert!(
            !tree.iter().any(|n| n.oid == "__other__"),
            "a fully resolved MIB must leave the other folder empty"
        );
    }

    #[test]
    fn is_text_file_rejects_binary() {
        let tmp = std::env::temp_dir().join("scout_mib_test_bin");
        std::fs::write(&tmp, [0x00, 0x01, 0x02, 0xFF]).unwrap();
        assert!(!is_text_file(&tmp));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn is_text_file_accepts_ascii() {
        let tmp = std::env::temp_dir().join("scout_mib_test_txt");
        std::fs::write(&tmp, "MY-MIB DEFINITIONS ::= BEGIN\nEND\n").unwrap();
        assert!(is_text_file(&tmp));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn is_text_file_accepts_high_bit_text() {
        // GBK-encoded Chinese comment headers (bdcom, maipu, raisecom…):
        // every character is two high-bit bytes, so the first 8KB is far
        // more than 5% high-bit. Counting high-bit bytes as non-text made
        // the binary sniff reject these files before any parse.
        let tmp = std::env::temp_dir().join("scout_mib_test_gbk");
        let mut content =
            String::from("-- \u{4e2d}\u{56fd}\u{516c}\u{53f8} MIB \u{6ce8}\u{91ca}\n");
        content = content.repeat(600);
        content.push_str("X-MIB DEFINITIONS ::= BEGIN\nEND\n");
        std::fs::write(&tmp, content.as_bytes()).unwrap();
        assert!(is_text_file(&tmp), "UTF-8/CJK text must pass the sniff");
        let _ = std::fs::remove_file(&tmp);

        // Raw GBK bytes (invalid UTF-8, windows-1252-decoded by the reader).
        let tmp = std::env::temp_dir().join("scout_mib_test_gbk_raw");
        let content: Vec<u8> = (0..8192u32).map(|i| 0x80 + (i % 128) as u8).collect();
        std::fs::write(&tmp, &content).unwrap();
        assert!(is_text_file(&tmp), "high-bit bytes alone are not binary");
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn is_text_file_rejects_empty() {
        let tmp = std::env::temp_dir().join("scout_mib_test_empty");
        std::fs::write(&tmp, "").unwrap();
        assert!(!is_text_file(&tmp));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn is_text_file_only_inspects_first_8kb() {
        // A null byte past the 8KB inspection window does not disqualify the
        // file (the check reads only the first 8KB, not the whole file).
        let tmp = std::env::temp_dir().join("scout_mib_test_long");
        let mut content = vec![b'a'; 10 * 1024];
        content[9000] = 0x00;
        std::fs::write(&tmp, &content).unwrap();
        assert!(is_text_file(&tmp));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn resolve_exact_match() {
        let mut resolver = Resolver::default();
        resolver.oid_index.insert(
            "1.3.6.1.2.1.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1.1".to_string(),
                name: "sysDescr".to_string(),
                syntax_type: SyntaxType::OctetString,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );
        resolver
            .name_index
            .insert("sysDescr".to_string(), "1.3.6.1.2.1.1.1".to_string());

        let node = resolver.resolve("1.3.6.1.2.1.1.1").unwrap();
        assert_eq!(node.name, "sysDescr");
    }

    #[test]
    fn resolve_longest_prefix_match() {
        let mut resolver = Resolver::default();
        resolver.oid_index.insert(
            "1.3.6.1.2.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1".to_string(),
                name: "system".to_string(),
                syntax_type: SyntaxType::ObjectIdentifier,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        // Instance OID should resolve to the deepest matching ancestor.
        let node = resolver.resolve("1.3.6.1.2.1.1.1.0").unwrap();
        assert_eq!(node.name, "system");
    }

    #[test]
    fn resolve_no_false_positive_on_similar_prefix() {
        let mut resolver = Resolver::default();
        resolver.oid_index.insert(
            "1.3.6".to_string(),
            MibNode {
                oid: "1.3.6".to_string(),
                name: "org".to_string(),
                syntax_type: SyntaxType::ObjectIdentifier,
                mib_name: "ROOT".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        // "1.3.61..." should NOT match "1.3.6" — different sub-identifier.
        assert_eq!(resolver.resolve("1.3.61.2.1"), None);
    }

    #[test]
    fn reverse_lookup_basic() {
        let mut resolver = Resolver::default();
        resolver
            .name_index
            .insert("sysDescr".to_string(), "1.3.6.1.2.1.1.1".to_string());

        assert_eq!(resolver.reverse_lookup("sysDescr"), Some("1.3.6.1.2.1.1.1"));
        assert_eq!(resolver.reverse_lookup("nonexistent"), None);
    }

    #[test]
    fn merge_primary_takes_precedence() {
        let mut resolver = Resolver::default();

        // Simulate primary node.
        resolver.oid_index.insert(
            "1.3.6.1.2.1.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1.1".to_string(),
                name: "sysDescr".to_string(),
                syntax_type: SyntaxType::OctetString,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        // Simulate fallback with same OID but different data.
        let primary_map: HashMap<String, MibNode> = resolver.oid_index.clone();
        assert_eq!(primary_map.len(), 1);
    }

    #[test]
    fn build_tree_empty() {
        let resolver = Resolver::default();
        let tree = resolver.build_tree();
        assert!(tree.is_empty());
    }

    #[test]
    fn build_tree_single_node() {
        let mut resolver = Resolver::default();
        resolver.oid_index.insert(
            "1.3.6.1.2.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1".to_string(),
                name: "mib-2".to_string(),
                syntax_type: SyntaxType::ObjectIdentifier,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        let tree = resolver.build_tree();
        // Single leaf node goes into "other" folder.
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].name, "other");
        assert_eq!(tree[0].children.len(), 1);
        assert_eq!(tree[0].children[0].name, "mib-2");
    }

    #[test]
    fn build_tree_hierarchy() {
        let mut resolver = Resolver::default();

        // Parent subtree.
        resolver.oid_index.insert(
            "1.3.6.1.2.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1".to_string(),
                name: "system".to_string(),
                syntax_type: SyntaxType::ObjectIdentifier,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        // Child leaf node.
        resolver.oid_index.insert(
            "1.3.6.1.2.1.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1.1".to_string(),
                name: "sysDescr".to_string(),
                syntax_type: SyntaxType::OctetString,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        let tree = resolver.build_tree();
        // "system" has children -> subtree (shallow, no children populated).
        // "sysDescr"'s parent is indexed, so it's nested under system, not a root orphan.
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].name, "system");
        assert!(tree[0].has_children);
        assert!(tree[0].children.is_empty()); // lazy-loaded
    }

    #[test]
    fn get_children_returns_direct_children() {
        let mut resolver = Resolver::default();

        resolver.oid_index.insert(
            "1.3.6.1.2.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1".to_string(),
                name: "system".to_string(),
                syntax_type: SyntaxType::ObjectIdentifier,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        resolver.oid_index.insert(
            "1.3.6.1.2.1.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1.1".to_string(),
                name: "sysDescr".to_string(),
                syntax_type: SyntaxType::OctetString,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        resolver.oid_index.insert(
            "1.3.6.1.2.1.1.2".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1.2".to_string(),
                name: "sysObjectID".to_string(),
                syntax_type: SyntaxType::ObjectIdentifier,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        let children = resolver.get_children("1.3.6.1.2.1.1");
        assert_eq!(children.len(), 2);
        assert_eq!(children[0].name, "sysObjectID"); // subtree first
        assert!(!children[0].has_children); // no grandchildren indexed
        assert_eq!(children[1].name, "sysDescr");
        assert!(!children[1].has_children);
    }

    #[test]
    fn tree_nodes_carry_max_access() {
        let mut resolver = Resolver::default();

        // Root-level leaf (rendered through build_tree's "other" folder).
        resolver.oid_index.insert(
            "1.3.6.1.2.1.15433.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.15433.1".to_string(),
                name: "synthSetName".to_string(),
                syntax_type: SyntaxType::OctetString,
                mib_name: "SYNTH-SET-MIB".to_string(),
                is_table: false,
                access: Some("read-write".to_string()),
                ..Default::default()
            },
        );

        // Indexed parent with a read-create child and one node whose MIB
        // omits MAX-ACCESS (rendered through get_children).
        resolver.oid_index.insert(
            "1.3.6.1.2.1.15433.2".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.15433.2".to_string(),
                name: "synthSetGroup".to_string(),
                syntax_type: SyntaxType::ObjectIdentifier,
                mib_name: "SYNTH-SET-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );
        resolver.oid_index.insert(
            "1.3.6.1.2.1.15433.2.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.15433.2.1".to_string(),
                name: "synthSetMode".to_string(),
                syntax_type: SyntaxType::Integer32,
                mib_name: "SYNTH-SET-MIB".to_string(),
                is_table: false,
                access: Some("read-create".to_string()),
                ..Default::default()
            },
        );
        resolver.oid_index.insert(
            "1.3.6.1.2.1.15433.2.2".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.15433.2.2".to_string(),
                name: "synthSetNoAccess".to_string(),
                syntax_type: SyntaxType::Integer32,
                mib_name: "SYNTH-SET-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        // Shallow build: the root-level leaf keeps its access.
        let tree = resolver.build_tree();
        let other = tree
            .iter()
            .find(|n| n.name == "other")
            .expect("other folder");
        let name_node = other
            .children
            .iter()
            .find(|n| n.name == "synthSetName")
            .expect("leaf in other folder");
        assert_eq!(name_node.access.as_deref(), Some("read-write"));

        // Lazy children: access flows through get_children too, and stays
        // None when the MIB omits MAX-ACCESS.
        let kids = resolver.get_children("1.3.6.1.2.1.15433.2");
        let mode = kids
            .iter()
            .find(|n| n.name == "synthSetMode")
            .expect("child");
        assert_eq!(mode.access.as_deref(), Some("read-create"));
        let no_access = kids
            .iter()
            .find(|n| n.name == "synthSetNoAccess")
            .expect("child");
        assert_eq!(no_access.access, None);
    }

    #[test]
    fn build_tree_collapses_empty_folder_run() {
        let mut resolver = Resolver::default();
        // folder1 > folder2/folder3; only folder2 holds leaf OIDs.
        insert(
            &mut resolver,
            "1.0",
            "folder1",
            SyntaxType::ObjectIdentifier,
        );
        insert(
            &mut resolver,
            "1.0.1",
            "folder2",
            SyntaxType::ObjectIdentifier,
        );
        insert(&mut resolver, "1.0.1.1", "oidA", SyntaxType::OctetString);
        insert(
            &mut resolver,
            "1.0.2",
            "folder3",
            SyntaxType::ObjectIdentifier,
        );
        insert(&mut resolver, "1.0.2.1", "oidB", SyntaxType::OctetString);

        let tree = resolver.build_tree();
        // folder1 has no leaf children — it is absorbed into both subfolders.
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[0].name, "folder1.folder2");
        assert_eq!(tree[0].oid, "1.0.1"); // innermost real node keeps its OID
        assert!(tree[0].has_children);
        assert_eq!(tree[1].name, "folder1.folder3");
        assert_eq!(tree[1].oid, "1.0.2");
        assert!(tree[1].has_children);
    }

    #[test]
    fn build_tree_caps_merged_rows_at_two_parts() {
        let mut resolver = Resolver::default();
        // a > b > c > leaf: three empty folders in a row. Only the front pair
        // merges; the rest stays as nested rows so tail names stay visible.
        insert(&mut resolver, "1", "a", SyntaxType::ObjectIdentifier);
        insert(&mut resolver, "1.2", "b", SyntaxType::ObjectIdentifier);
        insert(&mut resolver, "1.2.3", "c", SyntaxType::ObjectIdentifier);
        insert(&mut resolver, "1.2.3.4", "leaf", SyntaxType::OctetString);

        let tree = resolver.build_tree();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].name, "a.b");
        assert_eq!(tree[0].oid, "1.2"); // innermost real node of the merged pair
        assert!(tree[0].has_children);

        // Lazy loading continues the run: "c" renders on its own (its child is
        // a leaf, so nothing merges into it).
        let children = resolver.get_children("1.2");
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].name, "c");
        assert_eq!(children[0].oid, "1.2.3");

        let grandchildren = resolver.get_children("1.2.3");
        assert_eq!(grandchildren.len(), 1);
        assert_eq!(grandchildren[0].name, "leaf");
    }

    #[test]
    fn build_tree_caps_run_above_table_at_two_parts() {
        let mut resolver = Resolver::default();
        // a > b > c > myTable (TABLE): the front pair merges, and the table's
        // own row keeps its full name as the tail of the run.
        insert(&mut resolver, "1", "a", SyntaxType::ObjectIdentifier);
        insert(&mut resolver, "1.2", "b", SyntaxType::ObjectIdentifier);
        insert(&mut resolver, "1.2.3", "c", SyntaxType::ObjectIdentifier);
        resolver.oid_index.insert(
            "1.2.3.4".to_string(),
            MibNode {
                oid: "1.2.3.4".to_string(),
                name: "myTable".to_string(),
                syntax_type: SyntaxType::Table,
                mib_name: "TEST-MIB".to_string(),
                is_table: true,
                ..Default::default()
            },
        );
        insert(&mut resolver, "1.2.3.4.1", "myEntry", SyntaxType::TableRow);

        let tree = resolver.build_tree();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].name, "a.b");
        assert_eq!(tree[0].oid, "1.2");

        let children = resolver.get_children("1.2");
        assert_eq!(children.len(), 1);
        // c merges into the table (front pair of the remaining run) — never past it.
        assert_eq!(children[0].name, "c.myTable");
        assert_eq!(children[0].oid, "1.2.3.4");
        assert!(children[0].is_table);

        let rows = resolver.get_children("1.2.3.4");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "myEntry");
    }

    #[test]
    fn build_tree_keeps_folder_with_direct_leaves() {
        let mut resolver = Resolver::default();
        // folder1 holds a leaf AND a subfolder — not collapsible.
        insert(&mut resolver, "1", "folder1", SyntaxType::ObjectIdentifier);
        insert(&mut resolver, "1.1", "directLeaf", SyntaxType::OctetString);
        insert(&mut resolver, "1.2", "sub", SyntaxType::ObjectIdentifier);
        insert(&mut resolver, "1.2.1", "deepLeaf", SyntaxType::OctetString);

        let tree = resolver.build_tree();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].name, "folder1");
        assert_eq!(tree[0].oid, "1");
        assert!(tree[0].has_children);

        let children = resolver.get_children("1");
        // Both entries keep their plain names; the subfolder is not merged.
        let names: Vec<&str> = children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["sub", "directLeaf"]); // subtree first
    }

    #[test]
    fn build_tree_childless_folder_is_a_leaf() {
        let mut resolver = Resolver::default();
        // folder1's only child is itself empty — a leaf in the tree, so
        // folder1 keeps it rather than collapsing.
        insert(&mut resolver, "1", "folder1", SyntaxType::ObjectIdentifier);
        insert(
            &mut resolver,
            "1.2",
            "emptySub",
            SyntaxType::ObjectIdentifier,
        );

        let tree = resolver.build_tree();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].name, "folder1");
        assert!(tree[0].has_children);

        let children = resolver.get_children("1");
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].name, "emptySub");
        assert!(!children[0].has_children);
    }

    #[test]
    fn build_tree_does_not_absorb_tables() {
        let mut resolver = Resolver::default();
        // grp > myTable (TABLE) > myEntry (ROW): the table stays a first-class
        // row — an empty run above it merges into it, but not past it.
        insert(&mut resolver, "1", "grp", SyntaxType::ObjectIdentifier);
        resolver.oid_index.insert(
            "1.1".to_string(),
            MibNode {
                oid: "1.1".to_string(),
                name: "myTable".to_string(),
                syntax_type: SyntaxType::Table,
                mib_name: "TEST-MIB".to_string(),
                is_table: true,
                ..Default::default()
            },
        );
        insert(&mut resolver, "1.1.1", "myEntry", SyntaxType::TableRow);

        let tree = resolver.build_tree();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].name, "grp.myTable");
        assert_eq!(tree[0].oid, "1.1"); // the table keeps its own OID
        assert!(tree[0].is_table);

        // The row entry stays under the table, unmerged.
        let children = resolver.get_children("1.1");
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].name, "myEntry");
        assert!(!children[0].has_children);
    }

    #[test]
    fn get_children_collapses_empty_subfolders() {
        let mut resolver = Resolver::default();
        // parent > (plain leaf, empty1 > empty2 > leaf, plain folder)
        insert(&mut resolver, "1", "parent", SyntaxType::ObjectIdentifier);
        insert(&mut resolver, "1.1", "plainLeaf", SyntaxType::OctetString);
        insert(&mut resolver, "1.2", "empty1", SyntaxType::ObjectIdentifier);
        insert(
            &mut resolver,
            "1.2.3",
            "empty2",
            SyntaxType::ObjectIdentifier,
        );
        insert(
            &mut resolver,
            "1.2.3.4",
            "deepLeaf",
            SyntaxType::OctetString,
        );
        insert(
            &mut resolver,
            "1.5",
            "plainFolder",
            SyntaxType::ObjectIdentifier,
        );
        insert(&mut resolver, "1.5.6", "otherLeaf", SyntaxType::OctetString);

        let children = resolver.get_children("1");
        assert_eq!(children.len(), 3);
        // Subtree group first: the merged run and plainFolder, then leaves.
        assert_eq!(children[0].name, "empty1.empty2");
        assert_eq!(children[0].oid, "1.2.3"); // innermost real node's OID
        assert!(children[0].has_children);
        assert_eq!(children[1].name, "plainFolder");
        assert!(children[1].has_children);
        assert_eq!(children[2].name, "plainLeaf");
        assert!(!children[2].has_children);

        // Lazy loading through the merged entry works on the real OID.
        let deep = resolver.get_children("1.2.3");
        assert_eq!(deep.len(), 1);
        assert_eq!(deep[0].name, "deepLeaf");
    }

    #[test]
    fn get_children_collapses_orphan_runs() {
        let mut resolver = Resolver::default();
        // parent is indexed but its intermediate children are not: the orphans
        // under it still collapse into dot-joined entries.
        insert(&mut resolver, "1", "parent", SyntaxType::ObjectIdentifier);
        insert(
            &mut resolver,
            "1.9.8",
            "orphanLeaf",
            SyntaxType::OctetString,
        );

        let children = resolver.get_children("1");
        assert_eq!(children.len(), 1);
        // No indexed node to carry the name — the orphan renders under its own.
        assert_eq!(children[0].name, "orphanLeaf");
        assert_eq!(children[0].oid, "1.9.8");
    }

    #[test]
    fn build_tree_mixed_roots_collapse_independently() {
        let mut resolver = Resolver::default();
        // Two unrelated roots: one collapsible run, one leaf (goes to "other").
        insert(&mut resolver, "1", "rootA", SyntaxType::ObjectIdentifier);
        insert(&mut resolver, "1.1", "childA", SyntaxType::ObjectIdentifier);
        insert(&mut resolver, "1.1.1", "leafA", SyntaxType::OctetString);
        insert(&mut resolver, "2", "loneLeaf", SyntaxType::OctetString);

        let tree = resolver.build_tree();
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[0].name, "rootA.childA");
        assert_eq!(tree[0].oid, "1.1");
        assert_eq!(tree[1].name, "other");
        assert_eq!(tree[1].children.len(), 1);
        assert_eq!(tree[1].children[0].name, "loneLeaf");
    }

    #[test]
    fn get_children_other_returns_root_leaves() {
        let mut resolver = Resolver::default();
        // A subtree root (stays a top-level row) and a lone leaf (goes to
        // "other"). Refetching the folder must restore its pre-populated rows,
        // not wipe them.
        insert(&mut resolver, "1", "rootA", SyntaxType::ObjectIdentifier);
        insert(&mut resolver, "1.1", "childA", SyntaxType::ObjectIdentifier);
        insert(&mut resolver, "1.1.1", "leafA", SyntaxType::OctetString);
        insert(&mut resolver, "2", "loneLeaf", SyntaxType::OctetString);

        let children = resolver.get_children("__other__");
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].name, "loneLeaf");
        assert_eq!(children[0].oid, "2");
    }

    #[test]
    fn build_tree_groups_unresolved_nodes_per_mib() {
        let mut resolver = Resolver::default();
        insert(
            &mut resolver,
            "1.3.6.1.2.1.1",
            "system",
            SyntaxType::ObjectIdentifier,
        );
        insert_named(
            &mut resolver,
            ".unknown.vendorObjects.2",
            "devTable",
            SyntaxType::Table,
            "VENDOR-A-MIB",
        );
        insert_named(
            &mut resolver,
            ".fallback.mysteryObj",
            "mysteryObj",
            SyntaxType::OctetString,
            "VENDOR-A-MIB",
        );
        insert_named(
            &mut resolver,
            ".unknown.otherParent.7",
            "oddObj",
            SyntaxType::Integer32,
            "VENDOR-B-MIB",
        );

        let tree = resolver.build_tree();

        // Placeholder OIDs never render as queryable rows: not at the top
        // level, not inside "other".
        assert!(
            !tree
                .iter()
                .any(|n| n.oid.starts_with(".unknown.") || n.oid.starts_with(".fallback.")),
            "placeholder OIDs at the tree top level"
        );
        if let Some(other) = tree.iter().find(|n| n.oid == "__other__") {
            assert!(
                other
                    .children
                    .iter()
                    .all(|c| !c.oid.starts_with(".unknown.") && !c.oid.starts_with(".fallback.")),
                "placeholder OIDs leaked into the other folder"
            );
        }

        // One Unresolved group per MIB, carrying the placeholder names.
        let groups: Vec<&TreeNode> = tree
            .iter()
            .filter(|n| n.oid.starts_with("__unresolved__:"))
            .collect();
        assert_eq!(groups.len(), 2);
        let group_a = groups
            .iter()
            .find(|g| g.mib_name == "VENDOR-A-MIB")
            .expect("VENDOR-A-MIB group");
        assert_eq!(group_a.name, "unresolved");
        let names: Vec<&str> = group_a.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["devTable", "mysteryObj"]);
        let group_b = groups
            .iter()
            .find(|g| g.mib_name == "VENDOR-B-MIB")
            .expect("VENDOR-B-MIB group");
        assert_eq!(group_b.children.len(), 1);
    }

    #[test]
    fn get_children_serves_unresolved_group() {
        let mut resolver = Resolver::default();
        insert_named(
            &mut resolver,
            ".unknown.vendorObjects.2",
            "devTable",
            SyntaxType::Table,
            "VENDOR-A-MIB",
        );
        insert_named(
            &mut resolver,
            ".fallback.mysteryObj",
            "mysteryObj",
            SyntaxType::OctetString,
            "VENDOR-A-MIB",
        );
        let children = resolver.get_children("__unresolved__:VENDOR-A-MIB");
        let names: Vec<&str> = children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["devTable", "mysteryObj"]);
    }

    #[test]
    fn search_by_oid_prefix() {
        let mut resolver = Resolver::default();
        resolver.oid_index.insert(
            "1.3.6.1.2.1.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1.1".to_string(),
                name: "sysDescr".to_string(),
                syntax_type: SyntaxType::OctetString,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        let results = resolver.search("1.3.6.1");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "sysDescr");
    }

    #[test]
    fn search_by_name() {
        let mut resolver = Resolver::default();
        resolver
            .name_index
            .insert("sysDescr".to_string(), "1.3.6.1.2.1.1.1".to_string());
        resolver.oid_index.insert(
            "1.3.6.1.2.1.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1.1".to_string(),
                name: "sysDescr".to_string(),
                syntax_type: SyntaxType::OctetString,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        let results = resolver.search("sys");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "sysDescr");
    }

    #[test]
    fn search_empty_query() {
        let mut resolver = Resolver::default();
        resolver.oid_index.insert(
            "1.3.6.1.2.1.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1.1".to_string(),
                name: "sysDescr".to_string(),
                syntax_type: SyntaxType::OctetString,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        assert!(resolver.search("").is_empty());
    }

    #[test]
    fn unload_mib_removes_nodes() {
        let mut resolver = Resolver::default();
        resolver.oid_index.insert(
            "1.3.6.1.2.1.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1.1".to_string(),
                name: "sysDescr".to_string(),
                syntax_type: SyntaxType::OctetString,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );
        resolver
            .name_index
            .insert("sysDescr".to_string(), "1.3.6.1.2.1.1.1".to_string());

        assert_eq!(resolver.node_count(), 1);

        resolver.unload_mib("SNMPv2-MIB");

        assert_eq!(resolver.node_count(), 0);
        assert_eq!(resolver.reverse_lookup("sysDescr"), None);
    }

    #[test]
    fn unload_mib_preserves_other_modules() {
        let mut resolver = Resolver::default();
        resolver.oid_index.insert(
            "1.3.6.1.2.1.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1.1".to_string(),
                name: "sysDescr".to_string(),
                syntax_type: SyntaxType::OctetString,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );
        resolver
            .name_index
            .insert("sysDescr".to_string(), "1.3.6.1.2.1.1.1".to_string());

        resolver.oid_index.insert(
            "1.3.6.1.4.1.99999.1".to_string(),
            MibNode {
                oid: "1.3.6.1.4.1.99999.1".to_string(),
                name: "vendorObj".to_string(),
                syntax_type: SyntaxType::Integer32,
                mib_name: "VENDOR-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );
        resolver
            .name_index
            .insert("vendorObj".to_string(), "1.3.6.1.4.1.99999.1".to_string());

        assert_eq!(resolver.node_count(), 2);

        resolver.unload_mib("SNMPv2-MIB");

        assert_eq!(resolver.node_count(), 1);
        assert_eq!(
            resolver.reverse_lookup("vendorObj"),
            Some("1.3.6.1.4.1.99999.1")
        );
        assert_eq!(resolver.reverse_lookup("sysDescr"), None);
    }

    #[test]
    fn unload_mibs_by_paths_removes_resolved_modules_preserves_others() {
        let mut resolver = Resolver::default();
        insert_named(
            &mut resolver,
            "1.3.6.1.2.1.1.1",
            "sysDescr",
            SyntaxType::OctetString,
            "SNMPv2-MIB",
        );
        insert_named(
            &mut resolver,
            "1.3.6.1.4.1.99999.1",
            "vendorObj",
            SyntaxType::Integer32,
            "VENDOR-MIB",
        );
        resolver
            .name_index
            .insert("sysDescr".to_string(), "1.3.6.1.2.1.1.1".to_string());
        resolver
            .name_index
            .insert("vendorObj".to_string(), "1.3.6.1.4.1.99999.1".to_string());
        resolver
            .loaded_files
            .insert("/mibs/SNMPv2-MIB".to_string(), "SNMPv2-MIB".to_string());
        resolver
            .loaded_files
            .insert("/mibs/VENDOR-MIB".to_string(), "VENDOR-MIB".to_string());

        let unloaded = resolver.unload_mibs_by_paths(&["/mibs/SNMPv2-MIB".to_string()]);

        assert_eq!(unloaded, 1);
        assert_eq!(resolver.node_count(), 1);
        assert_eq!(
            resolver.reverse_lookup("vendorObj"),
            Some("1.3.6.1.4.1.99999.1")
        );
        assert_eq!(resolver.reverse_lookup("sysDescr"), None);
    }

    #[test]
    fn unload_mibs_by_paths_unknown_path_is_noop() {
        let mut resolver = Resolver::default();
        insert_named(
            &mut resolver,
            "1.3.6.1.2.1.1.1",
            "sysDescr",
            SyntaxType::OctetString,
            "SNMPv2-MIB",
        );
        resolver
            .loaded_files
            .insert("/mibs/SNMPv2-MIB".to_string(), "SNMPv2-MIB".to_string());

        let unloaded = resolver.unload_mibs_by_paths(&["/mibs/NOPE".to_string()]);

        assert_eq!(unloaded, 0);
        assert_eq!(resolver.node_count(), 1);
    }

    #[test]
    fn unload_mibs_by_paths_duplicate_module_unloads_whole_module() {
        // Two files resolve to the same module (a duplicate-module pair): the
        // merged module is unloaded once, removing both files' contribution.
        let mut resolver = Resolver::default();
        insert_named(
            &mut resolver,
            "1.3.6.1.4.1.99201.1.1",
            "dupThing",
            SyntaxType::Integer32,
            "DUP-MIB",
        );
        resolver
            .loaded_files
            .insert("/mibs/DUP-MIB-A".to_string(), "DUP-MIB".to_string());
        resolver
            .loaded_files
            .insert("/mibs/DUP-MIB-B".to_string(), "DUP-MIB".to_string());

        let unloaded = resolver
            .unload_mibs_by_paths(&["/mibs/DUP-MIB-A".to_string(), "/mibs/DUP-MIB-B".to_string()]);

        assert_eq!(unloaded, 1);
        assert_eq!(resolver.node_count(), 0);
    }

    #[test]
    fn load_explicit_files_alongside_directories() {
        let (dirs, files, tmp) = load_fixture("alongside");
        let mut resolver = Resolver::default();
        resolver.load(&dirs, &files);

        let mibs = resolver.loaded_mibs();
        let names: Vec<&str> = mibs.iter().map(|m| m.mib_name.as_str()).collect();
        assert!(names.contains(&"A-MIB"), "directory file loaded: {names:?}");
        assert!(names.contains(&"B-MIB"), "explicit file loaded: {names:?}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn load_explicit_file_retained_across_reload() {
        let (dirs, files, tmp) = load_fixture("retain");
        let mut resolver = Resolver::default();
        resolver.load(&dirs, &files);
        let first = resolver.node_count();
        assert!(first > 0, "first load parsed the fixture MIBs");

        // A second load pass (a directory reload or startup) keeps the
        // explicit file: it is in `present` again, so its cache entry
        // survives instead of being dropped.
        let stats = resolver.load(&dirs, &files);
        assert!(
            stats.cached >= 1,
            "explicit file served from cache: {stats:?}"
        );
        assert_eq!(resolver.node_count(), first);
        let mibs = resolver.loaded_mibs();
        let names: Vec<&str> = mibs.iter().map(|m| m.mib_name.as_str()).collect();
        assert!(
            names.contains(&"B-MIB"),
            "explicit file still loaded: {names:?}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn load_deleted_explicit_file_drops_out() {
        let (dirs, files, tmp) = load_fixture("deleted");
        let mut resolver = Resolver::default();
        resolver.load(&dirs, &files);
        assert!(
            resolver.loaded_mibs().iter().any(|m| m.mib_name == "B-MIB"),
            "explicit file loaded"
        );

        std::fs::remove_file(tmp.join("dir-b/B-MIB")).unwrap();
        resolver.load(&dirs, &files);

        assert!(
            !resolver.loaded_mibs().iter().any(|m| m.mib_name == "B-MIB"),
            "deleted explicit file dropped out"
        );
        assert!(
            resolver.loaded_mibs().iter().any(|m| m.mib_name == "A-MIB"),
            "directory file unaffected"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn load_explicit_file_deduped_with_directory_file() {
        let (dirs, _files, tmp) = load_fixture("dedup");
        // The explicit file also lives in a configured directory: one entry.
        let files = vec![tmp.join("dir-a/A-MIB").display().to_string()];
        let mut resolver = Resolver::default();
        resolver.load(&dirs, &files);

        let count = resolver
            .loaded_mibs()
            .iter()
            .filter(|m| m.mib_name == "A-MIB")
            .count();
        assert_eq!(count, 1, "deduped by path");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn load_dedupes_paths_that_differ_only_in_spelling() {
        // The same file, spelled two ways. Config files are hand-edited, so a
        // `files` entry arrives as `mibs/IF-MIB` (forward slash, which Windows
        // accepts) or with a `..` segment, while the directory scan yields
        // `mibs\IF-MIB`. Comparing the strings sees two files and loads the
        // module twice: the first run of the Windows smoke lane failed here
        // (left: 2, right: 1). The comparison key has to be the resolved path.
        let (dirs, _files, tmp) = load_fixture("dedup_spelling");
        let spelled = format!("{}/dir-a/../dir-a/A-MIB", tmp.display());
        let mut resolver = Resolver::default();
        resolver.load(&dirs, &[spelled]);

        let count = resolver
            .loaded_mibs()
            .iter()
            .filter(|m| m.mib_name == "A-MIB")
            .count();
        assert_eq!(count, 1, "one entry per file, whatever the spelling");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unload_by_spelling_resolves_to_the_stored_module() {
        // The load path's identity rule has to reach the unload path too.
        // The file enters under the directory spelling (first spelling wins),
        // so a lookup of the hand-edited `..` spelling by string misses and
        // silently unloads nothing — `Unloaded 0 MIBs` with the module still
        // in the tree. Both sides go through `path_key`, like load does.
        let (dirs, _files, tmp) = load_fixture("unload_spelling");
        let spelled = format!("{}/dir-a/../dir-a/A-MIB", tmp.display());
        let mut resolver = Resolver::default();
        resolver.load(&dirs, &[spelled.clone()]);

        let count = resolver
            .loaded_mibs()
            .iter()
            .filter(|m| m.mib_name == "A-MIB")
            .count();
        assert_eq!(count, 1, "deduped by resolved path on load");

        let unloaded = resolver.unload_mibs_by_paths(&[spelled]);
        assert_eq!(unloaded, 1, "the `..` spelling resolves to the stored file");
        assert_eq!(
            resolver
                .loaded_mibs()
                .iter()
                .filter(|m| m.mib_name == "A-MIB")
                .count(),
            0,
            "module is gone"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn loaded_mibs_returns_info() {
        let mut resolver = Resolver::default();
        resolver.loaded_files.insert(
            "/usr/share/snmp/mibs/SNMPv2-MIB.txt".to_string(),
            "SNMPv2-MIB".to_string(),
        );
        resolver.oid_index.insert(
            "1.3.6.1.2.1.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.1.1".to_string(),
                name: "sysDescr".to_string(),
                syntax_type: SyntaxType::OctetString,
                mib_name: "SNMPv2-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        let info = resolver.loaded_mibs();
        assert_eq!(info.len(), 1);
        assert_eq!(info[0].mib_name, "SNMPv2-MIB");
        assert_eq!(info[0].node_count, 1);
    }

    #[test]
    fn parent_oid_removes_last_segment() {
        assert_eq!(Resolver::parent_oid("1.3.6.1.2.1.1"), "1.3.6.1.2.1");
        assert_eq!(Resolver::parent_oid("1.3.6.1"), "1.3.6");
        assert_eq!(Resolver::parent_oid("1"), "");
    }

    #[test]
    fn get_table_columns_finds_leaf_objects() {
        let mut resolver = Resolver::default();

        // Table container.
        resolver.oid_index.insert(
            "1.3.6.1.2.1.2.2.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.2.2.1".to_string(),
                name: "ifEntry".to_string(),
                syntax_type: SyntaxType::TableRow,
                mib_name: "IF-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        // Column 1 (index).
        resolver.oid_index.insert(
            "1.3.6.1.2.1.2.2.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.2.2.1.1".to_string(),
                name: "ifIndex".to_string(),
                syntax_type: SyntaxType::Integer32,
                mib_name: "IF-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        // Column 2 (description).
        resolver.oid_index.insert(
            "1.3.6.1.2.1.2.2.1.2".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.2.2.1.2".to_string(),
                name: "ifDescr".to_string(),
                syntax_type: SyntaxType::OctetString,
                mib_name: "IF-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        // Column 3 (type).
        resolver.oid_index.insert(
            "1.3.6.1.2.1.2.2.1.3".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.2.2.1.3".to_string(),
                name: "ifType".to_string(),
                syntax_type: SyntaxType::Integer32,
                mib_name: "IF-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        // Intermediate subtree (should be excluded — it has a descendant).
        resolver.oid_index.insert(
            "1.3.6.1.2.1.2.2.1.99".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.2.2.1.99".to_string(),
                name: "ifSubtree".to_string(),
                syntax_type: SyntaxType::ObjectIdentifier,
                mib_name: "IF-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );
        resolver.oid_index.insert(
            "1.3.6.1.2.1.2.2.1.99.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.2.2.1.99.1".to_string(),
                name: "ifSubtreeLeaf".to_string(),
                syntax_type: SyntaxType::Integer32,
                mib_name: "IF-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        let columns = resolver.get_table_columns("1.3.6.1.2.1.2.2.1");
        // ifSubtree itself is excluded (it's a subtree); its leaf descendant
        // is a regular column like any other leaf object under the table.
        assert_eq!(columns.len(), 4);
        assert_eq!(columns[0], "1.3.6.1.2.1.2.2.1.1"); // ifIndex
        assert_eq!(columns[1], "1.3.6.1.2.1.2.2.1.2"); // ifDescr
        assert_eq!(columns[2], "1.3.6.1.2.1.2.2.1.3"); // ifType
        assert_eq!(columns[3], "1.3.6.1.2.1.2.2.1.99.1"); // ifSubtreeLeaf
    }

    #[test]
    fn get_table_columns_includes_oid_typed_leaf_objects() {
        let mut resolver = Resolver::default();

        resolver.oid_index.insert(
            "1.3.6.1.2.1.2.2.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.2.2.1".to_string(),
                name: "ifEntry".to_string(),
                syntax_type: SyntaxType::TableRow,
                mib_name: "IF-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        // A column whose SYNTAX is OBJECT IDENTIFIER (e.g. ifSpecific) — must be
        // included even though its syntax matches the subtree-node type.
        resolver.oid_index.insert(
            "1.3.6.1.2.1.2.2.1.22".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.2.2.1.22".to_string(),
                name: "ifSpecific".to_string(),
                syntax_type: SyntaxType::ObjectIdentifier,
                mib_name: "IF-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        let columns = resolver.get_table_columns("1.3.6.1.2.1.2.2.1");
        assert_eq!(columns.len(), 1);
        assert_eq!(columns[0], "1.3.6.1.2.1.2.2.1.22"); // ifSpecific
    }

    #[test]
    fn get_table_columns_excludes_unrelated_subtree() {
        let mut resolver = Resolver::default();

        resolver.oid_index.insert(
            "1.3.6.1.2.1.2.2.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.2.2.1".to_string(),
                name: "ifEntry".to_string(),
                syntax_type: SyntaxType::TableRow,
                mib_name: "IF-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        resolver.oid_index.insert(
            "1.3.6.1.2.1.2.2.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.2.2.1.1".to_string(),
                name: "ifIndex".to_string(),
                syntax_type: SyntaxType::Integer32,
                mib_name: "IF-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        // Unrelated node in a different subtree.
        resolver.oid_index.insert(
            "1.3.6.1.2.1.3.1".to_string(),
            MibNode {
                oid: "1.3.6.1.2.1.3.1".to_string(),
                name: "ipAddrTable".to_string(),
                syntax_type: SyntaxType::Integer32,
                mib_name: "IP-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        let columns = resolver.get_table_columns("1.3.6.1.2.1.2.2.1");
        assert_eq!(columns.len(), 1);
        assert_eq!(columns[0], "1.3.6.1.2.1.2.2.1.1");
    }

    #[test]
    fn get_table_columns_prefers_metadata_over_leaf_heuristic() {
        let mut resolver = Resolver::default();

        // Table container + its real columns.
        resolver.oid_index.insert(
            "1.3.6.1.4.1.99996.1.3".to_string(),
            MibNode {
                oid: "1.3.6.1.4.1.99996.1.3".to_string(),
                name: "outerTable".to_string(),
                syntax_type: SyntaxType::Table,
                mib_name: "TABLE-META-MIB".to_string(),
                is_table: true,
                ..Default::default()
            },
        );
        resolver.oid_index.insert(
            "1.3.6.1.4.1.99996.1.3.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.4.1.99996.1.3.1.1".to_string(),
                name: "outerIndex".to_string(),
                syntax_type: SyntaxType::Integer32,
                mib_name: "TABLE-META-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );
        resolver.oid_index.insert(
            "1.3.6.1.4.1.99996.1.3.1.2".to_string(),
            MibNode {
                oid: "1.3.6.1.4.1.99996.1.3.1.2".to_string(),
                name: "outerValue".to_string(),
                syntax_type: SyntaxType::Integer32,
                mib_name: "TABLE-META-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        // A nested sub-table leaf under the outer table's subtree. The leaf
        // heuristic would include it; metadata must exclude it (G4).
        resolver.oid_index.insert(
            "1.3.6.1.4.1.99996.1.3.3.1.2".to_string(),
            MibNode {
                oid: "1.3.6.1.4.1.99996.1.3.3.1.2".to_string(),
                name: "innerValue".to_string(),
                syntax_type: SyntaxType::Integer32,
                mib_name: "TABLE-META-MIB".to_string(),
                is_table: false,
                ..Default::default()
            },
        );

        let info = TableInfo {
            table_oid: "1.3.6.1.4.1.99996.1.3".to_string(),
            name: "outerTable".to_string(),
            row_entry_oids: vec!["1.3.6.1.4.1.99996.1.3.1".to_string()],
            index_columns: vec![IndexColumn {
                name: "outerIndex".to_string(),
                oid: "1.3.6.1.4.1.99996.1.3.1.1".to_string(),
                implied: false,
                encoding: IndexEncoding::Integer,
            }],
            column_oids: vec![
                "1.3.6.1.4.1.99996.1.3.1.1".to_string(),
                "1.3.6.1.4.1.99996.1.3.1.2".to_string(),
            ],
        };
        resolver.table_index.insert(info.table_oid.clone(), info);
        resolver.table_mibs.insert(
            "1.3.6.1.4.1.99996.1.3".to_string(),
            "TABLE-META-MIB".to_string(),
        );

        let columns = resolver.get_table_columns("1.3.6.1.4.1.99996.1.3");
        assert_eq!(
            columns,
            vec!["1.3.6.1.4.1.99996.1.3.1.1", "1.3.6.1.4.1.99996.1.3.1.2",]
        );

        // get_table_info exposes the same metadata.
        let got = resolver
            .get_table_info("1.3.6.1.4.1.99996.1.3")
            .expect("info");
        assert_eq!(got.name, "outerTable");
        assert_eq!(got.index_columns[0].encoding, IndexEncoding::Integer);

        // Unloading the module prunes the table metadata.
        resolver.unload_mib("TABLE-META-MIB");
        assert!(resolver.get_table_info("1.3.6.1.4.1.99996.1.3").is_none());
    }

    /// Resolver fixture with one scalar, one table, and its row entry.
    fn details_fixture_resolver() -> Resolver {
        let mut resolver = Resolver::default();

        resolver.oid_index.insert(
            "1.3.6.1.4.1.99994.1.1".to_string(),
            MibNode {
                oid: "1.3.6.1.4.1.99994.1.1".to_string(),
                name: "gadgetLevel".to_string(),
                syntax_type: SyntaxType::Integer32,
                mib_name: "GADGET-MIB".to_string(),
                description: Some("How loud the gadget is.".to_string()),
                access: Some("read-write".to_string()),
                status: Some("current".to_string()),
                units: Some("percent".to_string()),
                default_value: Some("50".to_string()),
                constraints: Some("0..100".to_string()),
                ..Default::default()
            },
        );

        resolver.oid_index.insert(
            "1.3.6.1.4.1.99994.2".to_string(),
            MibNode {
                oid: "1.3.6.1.4.1.99994.2".to_string(),
                name: "gadgetTable".to_string(),
                syntax_type: SyntaxType::Table,
                mib_name: "GADGET-MIB".to_string(),
                is_table: true,
                ..Default::default()
            },
        );

        resolver.oid_index.insert(
            "1.3.6.1.4.1.99994.2.1".to_string(),
            MibNode {
                oid: "1.3.6.1.4.1.99994.2.1".to_string(),
                name: "gadgetEntry".to_string(),
                syntax_type: SyntaxType::TableRow,
                mib_name: "GADGET-MIB".to_string(),
                ..Default::default()
            },
        );

        let info = TableInfo {
            table_oid: "1.3.6.1.4.1.99994.2".to_string(),
            name: "gadgetTable".to_string(),
            row_entry_oids: vec!["1.3.6.1.4.1.99994.2.1".to_string()],
            index_columns: vec![IndexColumn {
                name: "gadgetIndex".to_string(),
                oid: "1.3.6.1.4.1.99994.2.1.1".to_string(),
                implied: false,
                encoding: IndexEncoding::Integer,
            }],
            column_oids: vec![
                "1.3.6.1.4.1.99994.2.1.1".to_string(),
                "1.3.6.1.4.1.99994.2.1.2".to_string(),
            ],
        };
        resolver.table_index.insert(info.table_oid.clone(), info);

        resolver
    }

    #[test]
    fn node_details_scalar_carries_clause_fields() {
        let resolver = details_fixture_resolver();
        let d = resolver
            .node_details("1.3.6.1.4.1.99994.1.1")
            .expect("details");

        assert_eq!(d.name, "gadgetLevel");
        assert_eq!(d.mib_name, "GADGET-MIB");
        assert_eq!(d.syntax_type, "Integer32");
        assert!(!d.is_table);
        assert_eq!(d.description.as_deref(), Some("How loud the gadget is."));
        assert_eq!(d.access.as_deref(), Some("read-write"));
        assert_eq!(d.status.as_deref(), Some("current"));
        assert_eq!(d.units.as_deref(), Some("percent"));
        assert_eq!(d.default_value.as_deref(), Some("50"));
        assert_eq!(d.constraints.as_deref(), Some("0..100"));
        assert!(d.table.is_none());
        assert!(d.index_columns.is_none());
    }

    #[test]
    fn node_details_table_attaches_table_info() {
        let resolver = details_fixture_resolver();
        let d = resolver
            .node_details("1.3.6.1.4.1.99994.2")
            .expect("details");

        assert!(d.is_table);
        assert_eq!(d.syntax_type, "TABLE");
        let table = d.table.expect("table metadata attached");
        assert_eq!(table.name, "gadgetTable");
        assert_eq!(table.column_oids.len(), 2);
        assert!(d.index_columns.is_none());
    }

    #[test]
    fn node_details_row_entry_attaches_index_columns() {
        let resolver = details_fixture_resolver();
        let d = resolver
            .node_details("1.3.6.1.4.1.99994.2.1")
            .expect("details");

        assert_eq!(d.name, "gadgetEntry");
        assert_eq!(d.syntax_type, "ROW");
        let idx = d.index_columns.expect("index columns attached");
        assert_eq!(idx.len(), 1);
        assert_eq!(idx[0].name, "gadgetIndex");
        assert!(d.table.is_none());
    }

    #[test]
    fn node_details_instance_oid_resolves_to_base_node() {
        let resolver = details_fixture_resolver();
        // A live instance OID reports on its base object (longest prefix).
        let d = resolver
            .node_details("1.3.6.1.4.1.99994.1.1.7")
            .expect("details");
        assert_eq!(d.oid, "1.3.6.1.4.1.99994.1.1");
        assert_eq!(d.name, "gadgetLevel");
    }

    #[test]
    fn node_details_unknown_oid_is_none() {
        let resolver = details_fixture_resolver();
        assert!(resolver.node_details("9.9.9").is_none());
    }

    /// Fixture: a two-level subtree with siblings that expose numeric (not
    /// lexicographic) OID ordering — `.10` sorts after `.2`.
    fn subtree_fixture_resolver() -> Resolver {
        let mut resolver = Resolver::default();

        let nodes = [
            ("1.3.6.1.2.1.1", "system", SyntaxType::ObjectIdentifier),
            ("1.3.6.1.2.1.1.1", "sysDescr", SyntaxType::OctetString),
            (
                "1.3.6.1.2.1.1.2",
                "sysObjectID",
                SyntaxType::ObjectIdentifier,
            ),
            ("1.3.6.1.2.1.1.2.10", "deepLeafTen", SyntaxType::Integer32),
            ("1.3.6.1.2.1.1.2.2", "deepLeafTwo", SyntaxType::Integer32),
            ("1.3.6.1.2.1.1.10", "sysServicesTen", SyntaxType::Integer32),
            // Sibling subtree that must NOT appear under 1.3.6.1.2.1.1 —
            // guards against matching "1.3.6.1.2.1.1" as a bare string prefix
            // of "1.3.6.1.2.1.10".
            (
                "1.3.6.1.2.1.10",
                "otherSubtree",
                SyntaxType::ObjectIdentifier,
            ),
            ("1.3.6.1.2.1.10.1", "otherLeaf", SyntaxType::Integer32),
        ];

        for (oid, name, syntax) in nodes {
            resolver.oid_index.insert(
                oid.to_string(),
                MibNode {
                    oid: oid.to_string(),
                    name: name.to_string(),
                    syntax_type: syntax,
                    mib_name: "TEST-MIB".to_string(),
                    ..Default::default()
                },
            );
        }

        resolver
    }

    #[test]
    fn get_subtree_returns_descendants_in_numeric_oid_order() {
        let resolver = subtree_fixture_resolver();

        let subtree = resolver.get_subtree("1.3.6.1.2.1.1");
        let oids: Vec<&str> = subtree.iter().map(|n| n.oid.as_str()).collect();

        // Parents before children; siblings by numeric value (.2 before .10,
        // deepLeafTwo before deepLeafTen) — not lexicographic string order.
        assert_eq!(
            oids,
            vec![
                "1.3.6.1.2.1.1.1",    // sysDescr
                "1.3.6.1.2.1.1.2",    // sysObjectID (subtree)
                "1.3.6.1.2.1.1.2.2",  // deepLeafTwo
                "1.3.6.1.2.1.1.2.10", // deepLeafTen
                "1.3.6.1.2.1.1.10",   // sysServicesTen
            ]
        );

        // The root itself is excluded, as are sibling subtrees sharing a
        // bare string prefix (1.3.6.1.2.1.10 is not under 1.3.6.1.2.1.1).
        assert!(!oids.contains(&"1.3.6.1.2.1.1"));
        assert!(!oids.iter().any(|o| o.starts_with("1.3.6.1.2.1.10")));

        // has_children flags: only sysObjectID owns descendants here.
        let by_oid: HashMap<&str, &TreeNode> =
            subtree.iter().map(|n| (n.oid.as_str(), n)).collect();
        assert!(!by_oid["1.3.6.1.2.1.1.1"].has_children);
        assert!(by_oid["1.3.6.1.2.1.1.2"].has_children);
        assert!(!by_oid["1.3.6.1.2.1.1.2.2"].has_children);
        assert!(!by_oid["1.3.6.1.2.1.1.2.10"].has_children);
        assert!(!by_oid["1.3.6.1.2.1.1.10"].has_children);
    }

    #[test]
    fn get_subtree_of_leaf_is_empty() {
        let resolver = subtree_fixture_resolver();
        assert!(resolver.get_subtree("1.3.6.1.2.1.1.1").is_empty());
    }

    #[test]
    fn get_subtree_works_for_unindexed_prefix() {
        let resolver = subtree_fixture_resolver();

        // 1.3.6.1.2.1 is not itself indexed, but its descendants are.
        let subtree = resolver.get_subtree("1.3.6.1.2.1");
        assert_eq!(subtree.len(), 8);
        assert!(subtree.iter().all(|n| n.oid.starts_with("1.3.6.1.2.1.")));
    }

    #[test]
    fn get_subtree_unknown_oid_is_empty() {
        let resolver = subtree_fixture_resolver();
        assert!(resolver.get_subtree("9.9.9").is_empty());
    }

    // ── Indexed tree ops & resolve trie (launch-beta/07) ───────────────────

    #[test]
    fn resolve_relative_oid_prefix_still_matches() {
        // Non-numeric indexed OIDs (relative names from vendor odds and ends)
        // keep string-prefix semantics — the arc trie only covers numeric arcs.
        let mut resolver = Resolver::default();
        insert(
            &mut resolver,
            "relative.name",
            "relObj",
            SyntaxType::OctetString,
        );
        insert(
            &mut resolver,
            "1.3.6.1.2.1.1.1",
            "sysDescr",
            SyntaxType::OctetString,
        );

        let node = resolver.resolve("relative.name.1").unwrap();
        assert_eq!(node.name, "relObj");
    }

    #[test]
    fn resolve_prefers_deepest_indexed_ancestor() {
        let mut resolver = Resolver::default();
        insert(&mut resolver, "1.3", "org", SyntaxType::ObjectIdentifier);
        insert(
            &mut resolver,
            "1.3.6.1",
            "mgmt",
            SyntaxType::ObjectIdentifier,
        );
        insert(
            &mut resolver,
            "1.3.6.1.2.1.2.1",
            "ifEntry",
            SyntaxType::TableRow,
        );

        // 1.3 and 1.3.6.1 are both prefixes; the deepest wins.
        let node = resolver.resolve("1.3.6.1.2.1.2.1.1.5").unwrap();
        assert_eq!(node.name, "ifEntry");
        let node = resolver.resolve("1.3.6.1.2.1.99.7").unwrap();
        assert_eq!(node.name, "mgmt");
    }

    #[test]
    fn build_tree_attaches_orphans_to_indexed_ancestor_not_roots() {
        // Launch-beta/07 behavior change (code review): a node whose
        // immediate parent is not indexed renders under its nearest indexed
        // ancestor — the old orphan pass also listed it as a top-level root,
        // duplicating it in the tree.
        let mut resolver = Resolver::default();
        insert(&mut resolver, "1.2", "isogrp", SyntaxType::ObjectIdentifier);
        insert(&mut resolver, "1.2.3.4", "deep", SyntaxType::OctetString);

        let tree = resolver.build_tree();
        let oids: Vec<&str> = tree.iter().map(|n| n.oid.as_str()).collect();
        assert_eq!(
            oids,
            ["1.2"],
            "orphan must not be duplicated as a top-level root"
        );

        let kids = resolver.get_children("1.2");
        assert_eq!(kids.len(), 1);
        assert_eq!(kids[0].oid, "1.2.3.4", "renders under the ancestor");
    }

    #[test]
    fn get_children_reflects_unload() {
        // Tree indexes are derived state: unloading a module must not leave
        // stale children behind.
        let mut resolver = Resolver::default();
        insert_named(
            &mut resolver,
            "1.3.6.1.2.1.1.1",
            "sysDescr",
            SyntaxType::OctetString,
            "SNMPv2-MIB",
        );
        insert_named(
            &mut resolver,
            "1.3.6.1.2.1.1.2",
            "sysObjectID",
            SyntaxType::ObjectIdentifier,
            "SNMPv2-MIB",
        );
        assert_eq!(resolver.get_children("1.3.6.1.2.1.1").len(), 2);

        resolver.unload_mib("SNMPv2-MIB");
        assert!(resolver.get_children("1.3.6.1.2.1.1").is_empty());
        assert!(resolver.resolve("1.3.6.1.2.1.1.1").is_none());
    }

    #[test]
    fn plan_load_apply_load_round_trip_matches_load() {
        // The split load API (launch-beta/07 — no full-resolver clone under
        // the lock): plan (scan+parse, &stamps) then apply (index rebuild).
        let (dirs, files, tmp) = load_fixture("split");
        let mut planned = Resolver::default();
        let stamps = planned.file_stamps();
        let plan = Resolver::scan_and_parse(&stamps, &dirs, &files);
        assert!(plan.stats.parsed > 0, "fixtures must parse");
        planned.apply_load(plan);

        let mut direct = Resolver::default();
        let stats = direct.load(&dirs, &files);

        assert_eq!(planned.node_count(), direct.node_count());

        // Second plan sees every file cached (stamps unchanged).
        let stamps = planned.file_stamps();
        let plan2 = Resolver::scan_and_parse(&stamps, &dirs, &files);
        assert_eq!(plan2.stats.parsed, 0);
        assert_eq!(plan2.stats.cached, stats.parsed);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Performance bench on a synthetic ~120k-node set (launch-beta/07):
    /// 400 groups × 25 tables × 10 columns. Run in release mode:
    /// `cargo test -p scout-mib --release -- --ignored bench_100k`
    #[test]
    #[ignore = "perf bench — run with --release and --ignored"]
    fn bench_100k_tree_search_resolve() {
        use std::time::Instant;

        let mut resolver = Resolver::default();
        let mut columns = 0usize;
        for g in 1..=400u32 {
            insert(
                &mut resolver,
                &format!("1.3.6.1.4.1.99997.{g}"),
                &format!("group{g}"),
                SyntaxType::ObjectIdentifier,
            );
            for t in 1..=25u32 {
                let tbl = format!("1.3.6.1.4.1.99997.{g}.{t}");
                insert(
                    &mut resolver,
                    &tbl,
                    &format!("table{g}_{t}"),
                    SyntaxType::Table,
                );
                insert(
                    &mut resolver,
                    format!("{tbl}.1").as_str(),
                    &format!("entry{g}_{t}"),
                    SyntaxType::TableRow,
                );
                for c in 1..=10u32 {
                    insert(
                        &mut resolver,
                        format!("{tbl}.1.{c}").as_str(),
                        &format!("col{g}_{t}_{c}"),
                        SyntaxType::OctetString,
                    );
                    columns += 1;
                }
            }
        }
        assert!(columns >= 100_000, "bench set must be ~100k: {columns}");
        let total = resolver.node_count();

        // First tree op pays the derived-index build.
        let t0 = Instant::now();
        let tree = resolver.build_tree();
        let build_tree = t0.elapsed();
        // Empty-folder collapse absorbs each group into its 25 table rows.
        assert_eq!(tree.len(), 400 * 25);

        // Tree expand: children of a group (25 tables) and of the root.
        let t0 = Instant::now();
        let kids = resolver.get_children("1.3.6.1.4.1.99997.1");
        let children_ms = t0.elapsed();
        assert_eq!(kids.len(), 25);

        // Search over the whole name index.
        let t0 = Instant::now();
        let found = resolver.search("col400_25");
        let search_ms = t0.elapsed();
        assert_eq!(found.len(), 10);

        // Resolve: instance OIDs, the per-Get hot path.
        let t0 = Instant::now();
        for i in 1..=1000u32 {
            let oid = format!("1.3.6.1.4.1.99997.{}.1.1.{}.5", (i % 400) + 1, (i % 10) + 1);
            assert!(resolver.resolve(&oid).is_some(), "resolve {oid}");
        }
        let resolve_avg = t0.elapsed() / 1000;

        println!(
            "bench_100k: {total} nodes | build_tree {build_tree:?} | get_children {children_ms:?} | search {search_ms:?} | resolve avg {resolve_avg:?}"
        );

        // Interactive budgets (release build).
        assert!(build_tree.as_millis() < 3000, "build_tree {build_tree:?}");
        assert!(children_ms.as_millis() < 50, "get_children {children_ms:?}");
        assert!(search_ms.as_millis() < 200, "search {search_ms:?}");
        assert!(
            resolve_avg.as_micros() < 100,
            "resolve avg {resolve_avg:?} — must be O(depth), not O(N)"
        );
    }
}
