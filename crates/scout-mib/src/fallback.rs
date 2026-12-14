use std::path::Path;
use std::sync::OnceLock;
use tracing::{info, warn};

use super::{IndexColumn, IndexEncoding, MibNode, SyntaxType, TableInfo};

static OBJECT_TYPE_HEADER_RE: OnceLock<regex::Regex> = OnceLock::new();
fn object_type_header_re() -> &'static regex::Regex {
    OBJECT_TYPE_HEADER_RE.get_or_init(|| {
        regex::Regex::new(r"(?m)^\s*([A-Za-z][A-Za-z0-9_-]*)\s+OBJECT-TYPE[ \t]*\r?\n").unwrap()
    })
}

static SEQUENCE_OF_RE: OnceLock<regex::Regex> = OnceLock::new();
fn sequence_of_re() -> &'static regex::Regex {
    SEQUENCE_OF_RE.get_or_init(|| {
        regex::Regex::new(r"(?i)\bSYNTAX\s+SEQUENCE\s+OF\s+([A-Za-z][A-Za-z0-9_]*)").unwrap()
    })
}

static INDEX_CLAUSE_RE: OnceLock<regex::Regex> = OnceLock::new();
fn index_clause_re() -> &'static regex::Regex {
    INDEX_CLAUSE_RE.get_or_init(|| regex::Regex::new(r"(?i)\bINDEX\s*\{([^}]*)\}").unwrap())
}

/// One OBJECT-TYPE block recovered by the fallback scan.
struct ObjectTypeBlock {
    name: String,
    body: String,
    /// Byte range `[header start, end)` in the source content. Used to
    /// attribute `::= { parent N }` matches to the block that contains
    /// them. Ends at the block's own `::=` start, or — when the block has
    /// no `::=` of its own — at the name start of the first plain
    /// assignment after it, so that assignment is never inside the range.
    /// `FileSymbols` and the assignment pass both compare against this
    /// boundary.
    start: usize,
    end: usize,
}

/// Owner of a `::= { parent N }` occurrence seen from inside an
/// OBJECT-TYPE block's range.
enum AssignmentOwner {
    /// The block's own terminating assignment.
    Block,
    /// A plain assignment (`name [OBJECT IDENTIFIER] ::= { … }`); `name_start`
    /// is the offset of its name — the assignment's, not the block's.
    Plain { name_start: usize },
}

static OID_ASSIGNMENT_RE: OnceLock<regex::Regex> = OnceLock::new();
fn oid_assignment_re() -> &'static regex::Regex {
    OID_ASSIGNMENT_RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)(\b[A-Za-z][A-Za-z0-9_-]*)\s+(?:OBJECT\s+IDENTIFIER\s+|MODULE-IDENTITY\s+|NOTIFICATION-TYPE\s+)?::=\s*\{\s*([A-Za-z][A-Za-z0-9_.-]*)\s+(\d+)\s*\}",
        )
        .unwrap()
    })
}

static SYNTAX_RE: OnceLock<regex::Regex> = OnceLock::new();
fn syntax_re() -> &'static regex::Regex {
    SYNTAX_RE.get_or_init(|| {
        regex::Regex::new(r"(?i)\bSYNTAX\s+([A-Za-z][A-Za-z0-9_]*(?:\s*\([^)]*\))?)").unwrap()
    })
}

/// A quoted MIB string value, spanning lines and tolerating escaped quotes.
static QUOTED_STRING_RE: OnceLock<regex::Regex> = OnceLock::new();
fn quoted_string_re() -> &'static regex::Regex {
    QUOTED_STRING_RE.get_or_init(|| regex::Regex::new(r#""((?:[^"\\]|\\.)*)""#).unwrap())
}

static DESCRIPTION_RE: OnceLock<regex::Regex> = OnceLock::new();
fn description_re() -> &'static regex::Regex {
    DESCRIPTION_RE.get_or_init(|| regex::Regex::new(r#"(?is)\bDESCRIPTION\s+"#).unwrap())
}

static MAX_ACCESS_RE: OnceLock<regex::Regex> = OnceLock::new();
fn max_access_re() -> &'static regex::Regex {
    MAX_ACCESS_RE.get_or_init(|| {
        // SMIv2 MAX-ACCESS first; SMIv1 ACCESS as a secondary match.
        regex::Regex::new(r"(?i)\bMAX-ACCESS\s+([a-z][a-z0-9-]*)|\bACCESS\s+([a-z]+)").unwrap()
    })
}

static STATUS_RE: OnceLock<regex::Regex> = OnceLock::new();
fn status_re() -> &'static regex::Regex {
    STATUS_RE.get_or_init(|| regex::Regex::new(r"(?i)\bSTATUS\s+([a-z]+)").unwrap())
}

static UNITS_RE: OnceLock<regex::Regex> = OnceLock::new();
fn units_re() -> &'static regex::Regex {
    UNITS_RE.get_or_init(|| regex::Regex::new(r#"(?is)\bUNITS\s+"#).unwrap())
}

static REFERENCE_RE: OnceLock<regex::Regex> = OnceLock::new();
fn reference_re() -> &'static regex::Regex {
    REFERENCE_RE.get_or_init(|| {
        // References are either a quoted string or a bracketed list like [1].
        regex::Regex::new(r#"(?is)\bREFERENCE\s+("((?:[^"\\]|\\.)*)"|\[([^\]]*)\])"#).unwrap()
    })
}

static DEFVAL_RE: OnceLock<regex::Regex> = OnceLock::new();
fn defval_re() -> &'static regex::Regex {
    DEFVAL_RE.get_or_init(|| {
        // Best effort: a quoted string (kept as written) or the value up to
        // end of line / closing brace.
        regex::Regex::new(r#"(?i)\bDEFVAL\s+\{?\s*("(?:[^"\\]|\\.)*"|[^}\n]+)"#).unwrap()
    })
}

static OID_FROM_ASSIGNMENT_RE: OnceLock<regex::Regex> = OnceLock::new();
fn oid_from_assignment_re() -> &'static regex::Regex {
    OID_FROM_ASSIGNMENT_RE.get_or_init(|| {
        regex::Regex::new(r"::=\s*\{\s*([A-Za-z][A-Za-z0-9_.-]*)\s+(\d+)\s*\}").unwrap()
    })
}

/// Well-known SMI root names and their numeric OIDs.
const KNOWN_ROOTS: &[(&str, &str)] = &[
    ("iso", "1"),
    ("ccitt", "2"),
    ("joint-iso-ccitt", "0"),
    ("org", "3"),
    ("dod", "6"),
    ("internet", "1.3.6.1"),
    ("directory", "1.3.6.1.1"),
    ("mgmt", "1.3.6.1.2"),
    ("mib-2", "1.3.6.1.2.1"),
    ("experimental", "1.3.6.1.3"),
    ("private", "1.3.6.1.4"),
    ("enterprises", "1.3.6.1.4.1"),
];

/// File-local OID assignment symbol table.
///
/// Collects every `name ::= { parent N }` assignment in the file and
/// resolves each name by walking its parent chain to a known SMI root —
/// the standard vendor pattern (`vendorMib ::= { enterprises X }` →
/// `vendorObjects ::= { vendorMib 1 }` → `devTable ::= { vendorObjects 2 }`)
/// resolves to a numeric OID, not a placeholder at every hop. Chains that
/// cycle or hit an unknown parent stay unresolved; callers then emit the
/// `.unknown.<parent>.<suffix>` placeholder, which is what marks a node as
/// Unresolved downstream.
struct FileSymbols {
    /// Fully resolved names → numeric OID (no leading dot).
    resolved: std::collections::HashMap<String, String>,
}

impl FileSymbols {
    fn from_content(content: &str, blocks: &[ObjectTypeBlock]) -> Self {
        let mut assignments = std::collections::HashMap::new();
        // Ranges of blocks that terminate with their own `::=`. Inside such a
        // block the word preceding `::=` is a clause value (`STATUS current`),
        // not a name: capturing it would poison the table (first-wins, so a
        // junk `current` entry can shadow a real assignment of that name).
        // Blocks with no `::=` of their own are excluded, so a plain
        // assignment they run into is still captured by the loose pass.
        let owned: Vec<(usize, usize)> = blocks
            .iter()
            .filter(|b| {
                content
                    .get(b.end..)
                    .is_some_and(|rest| rest.trim_start().starts_with("::="))
            })
            .map(|b| (b.start, b.end))
            .collect();
        for caps in oid_assignment_re().captures_iter(content) {
            let offset = caps.get(0).map(|m| m.start()).unwrap_or(usize::MAX);
            if owned
                .iter()
                .any(|(start, end)| offset >= *start && offset < *end)
            {
                continue;
            }
            let name = caps[1].to_string();
            let parent = caps[2].to_string();
            let suffix = caps[3].to_string();
            assignments.entry(name).or_insert((parent, suffix));
        }
        // An OBJECT-TYPE block's `::= { parent N }` has no adjacent name
        // (the name is the block header) — attribute it to the block name,
        // overriding any looser capture.
        for block in blocks {
            if let Some((parent, suffix)) = FallbackExtractor::extract_oid_parts(&block.body) {
                assignments.insert(block.name.clone(), (parent, suffix));
            }
        }
        let resolved = assignments
            .keys()
            .filter_map(|name| {
                Self::resolve_chain(name, &assignments).map(|oid| (name.clone(), oid))
            })
            .collect();
        Self { resolved }
    }

    /// Numeric OID of a known root name, if `parent` is one.
    fn root_oid(parent: &str) -> Option<&'static str> {
        let parent = parent.to_lowercase();
        KNOWN_ROOTS
            .iter()
            .find(|(name, _)| *name == parent)
            .map(|(_, oid)| *oid)
    }

    /// Walk `name`'s parent chain to a known root. Cycles and unknown
    /// parents yield `None`.
    fn resolve_chain(
        name: &str,
        assignments: &std::collections::HashMap<String, (String, String)>,
    ) -> Option<String> {
        let mut suffixes: Vec<&str> = Vec::new();
        let mut current = name.to_string();
        let mut seen = std::collections::HashSet::from([name.to_string()]);
        loop {
            let (parent, suffix) = Self::find(assignments, &current)?;
            suffixes.push(suffix);
            if let Some(root) = Self::root_oid(parent) {
                let mut oid = root.to_string();
                for s in suffixes.iter().rev() {
                    oid.push('.');
                    oid.push_str(s);
                }
                return Some(oid);
            }
            if !seen.insert(parent.clone()) {
                return None; // cycle — unresolvable, never hang
            }
            current = parent.clone();
        }
    }

    /// Assignment for `name`: exact, then case-insensitive. Vendor MIBs are
    /// inconsistent about casing, and [`Self::lookup`] is case-insensitive
    /// too — a chain that broke mid-walk on `devTable ::= { VendorObjects 2 }`
    /// would yield a placeholder the direct lookup could have resolved.
    fn find<'a>(
        assignments: &'a std::collections::HashMap<String, (String, String)>,
        name: &str,
    ) -> Option<&'a (String, String)> {
        assignments.get(name).or_else(|| {
            assignments
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v)
        })
    }

    /// Resolved OID for `name` (exact, then case-insensitive).
    fn lookup(&self, name: &str) -> Option<&str> {
        if let Some(oid) = self.resolved.get(name) {
            return Some(oid);
        }
        self.resolved
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Resolve a `::= { parent suffix }` assignment: known root, then a
    /// file-local chain, then the `.unknown.<parent>.<suffix>` placeholder.
    fn oid_for_assignment(&self, parent: &str, suffix: &str) -> String {
        if let Some(root) = Self::root_oid(parent) {
            return format!("{}.{}", root, suffix);
        }
        if let Some(oid) = self.lookup(parent) {
            return format!("{}.{}", oid, suffix);
        }
        format!(".unknown.{}.{}", parent, suffix)
    }
}

/// Regex-based fallback extractor for MIB files that mib-rs cannot parse.
///
/// Pulls OBJECT-TYPE blocks, name/SYNTAX mappings, and explicit numeric OID
/// assignments from malformed vendor MIBs. This is a best-effort parser that
/// tolerates syntax errors, missing imports, and non-standard constructs.
#[derive(Default)]
pub struct FallbackExtractor {
    /// Name of the last successfully parsed MIB module.
    last_mib_name: String,
    /// Encoding name when the last file needed an encoding fallback.
    last_encoding_fallback: Option<String>,
}

impl FallbackExtractor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the name of the last MIB module that was extracted.
    pub fn last_mib_name(&self) -> &str {
        &self.last_mib_name
    }

    /// Encoding name when the last file was not valid UTF-8 and decoded
    /// with an encoding fallback (e.g. `"windows-1252"`).
    pub fn last_encoding_fallback(&self) -> Option<String> {
        self.last_encoding_fallback.clone()
    }

    /// Extracts MIB nodes and table metadata from a file using regex-based parsing.
    pub fn extract_from_file(
        &mut self,
        path: &Path,
    ) -> Result<(Vec<MibNode>, Vec<TableInfo>), String> {
        let (raw, encoding) = super::read_mib_text(path, true)?;
        self.last_encoding_fallback = encoding;
        // Strip comment lines so regexes don't match keywords inside `--` comments.
        let content = Self::strip_comments(&raw);

        // Detect module name.
        let mib_name = Self::detect_module_name(&content);
        if mib_name.is_empty() {
            warn!("Fallback: no module name detected in {}", path.display());
            return Ok((Vec::new(), Vec::new()));
        }

        self.last_mib_name = mib_name.clone();
        info!(
            "Fallback extracting from {} (module: {})",
            path.display(),
            mib_name
        );

        // Strategy 1: Extract OBJECT-TYPE blocks with regex.
        let blocks = Self::parse_object_type_blocks(&content);
        // File-local symbol table: every `name ::= { parent N }` assignment
        // (block-own assignments included), chains resolved to known roots.
        let symbols = FileSymbols::from_content(&content, &blocks);
        let tables = Self::detect_tables(&blocks, &symbols);
        let mut nodes = Self::nodes_from_blocks(&blocks, &mib_name, &tables, &symbols);

        // Strategy 2: Extract explicit OID assignments (e.g., `name ::= { parent num }`).
        nodes.extend(Self::nodes_from_assignments(
            &content, &mib_name, &blocks, &symbols,
        ));

        info!(
            "Fallback extracted {} nodes ({} tables) from {}",
            nodes.len(),
            tables.len(),
            path.display()
        );

        Ok((nodes, tables))
    }

    /// Splits the content into OBJECT-TYPE blocks.
    ///
    /// A block starts at a line of the form `name OBJECT-TYPE` and runs up to
    /// (not including) the next such line, or end of input. The previous
    /// single-regex approach used a greedy body that swallowed every block
    /// after the first; explicit boundary scanning fixes that.
    fn parse_object_type_blocks(content: &str) -> Vec<ObjectTypeBlock> {
        let matches: Vec<_> = object_type_header_re().captures_iter(content).collect();
        let mut blocks = Vec::new();

        for (i, caps) in matches.iter().enumerate() {
            let name = match caps.get(1) {
                Some(n) if !n.as_str().is_empty() => n.as_str().to_string(),
                _ => continue,
            };
            // The header match includes its trailing newline, so the body
            // starts right at the end of the match.
            let header = match caps.get(0) {
                Some(m) => m,
                None => continue,
            };
            let body_start = header.end();
            let text_end = matches
                .get(i + 1)
                .and_then(|c| c.get(0))
                .map(|m| m.start())
                .unwrap_or(content.len());
            // The first `::= { parent N }` in range decides the block's end.
            // The block's own assignment terminates it: the body keeps that
            // assignment (its OID lives there), and attribution ends at the
            // `::=`. A plain OID assignment ends it at the assignment's
            // name — a truncated block (no `::=` of its own) stops there
            // instead of running past the assignment and swallowing it, and
            // any `::=` after the assignment belongs to what follows, not
            // to the block.
            let (range_end, body_end) = oid_from_assignment_re()
                .find_iter(&content[body_start..text_end])
                .map(|m| {
                    (
                        body_start + m.start(),
                        body_start + m.end(),
                        Self::classify_assignment_owner(content, body_start + m.start(), &name),
                    )
                })
                .next()
                .map(|(start, end, owner)| match owner {
                    AssignmentOwner::Block => (start, end),
                    AssignmentOwner::Plain { name_start } => (name_start, name_start),
                })
                .unwrap_or((text_end, text_end));

            blocks.push(ObjectTypeBlock {
                name,
                body: content[body_start..body_end].to_string(),
                start: header.start(),
                end: range_end,
            });
        }

        blocks
    }

    /// Who a `::= { parent N }` at `assign_at` belongs to, judged by the
    /// text preceding it on its line (and, for the wrapped form, the line
    /// above). A block's own assignment sits at the line start after clause
    /// text, and may repeat the block's name (`foo ::= { parent N }` is a
    /// vendor idiom); a plain assignment carries its own name — the same
    /// shapes `oid_assignment_re` captures: a bare name, plus the optional
    /// `OBJECT IDENTIFIER` / `MODULE-IDENTITY` / `NOTIFICATION-TYPE`
    /// keyword, on the `::=` line or the line above it. Anything else
    /// (clause words like `STATUS current`, quoted text) stays with the
    /// block — the conservative reading the terminator scan has always
    /// used. Known limit: a plain assignment wrapped between the name and
    /// its keyword (`name\n    OBJECT IDENTIFIER ::= { … }`) reads as the
    /// block's.
    fn classify_assignment_owner(
        content: &str,
        assign_at: usize,
        block_name: &str,
    ) -> AssignmentOwner {
        let line_start = content[..assign_at].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let prefix = &content[line_start..assign_at];
        let is_name = |t: &str| {
            !t.is_empty()
                && t.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && t.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        };
        // The name (with optional SMI keyword) that owns a `::=` line:
        // `name`, `name MODULE-IDENTITY`, `name NOTIFICATION-TYPE`,
        // `name OBJECT IDENTIFIER` — offset of the name, given the line
        // starts at `offset`.
        let owner_at_line_start = |line: &str, offset: usize| -> Option<usize> {
            let tokens: Vec<&str> = line.split_whitespace().collect();
            let plain = match tokens.as_slice() {
                [name] => is_name(name),
                [name, kw] => {
                    is_name(name)
                        && (kw.eq_ignore_ascii_case("MODULE-IDENTITY")
                            || kw.eq_ignore_ascii_case("NOTIFICATION-TYPE"))
                }
                [name, a, b] => {
                    is_name(name)
                        && a.eq_ignore_ascii_case("OBJECT")
                        && b.eq_ignore_ascii_case("IDENTIFIER")
                }
                _ => false,
            };
            plain.then(|| offset + (line.len() - line.trim_start().len()))
        };
        // The bare name on the line above, for the keyword-wrapped form
        // (`name MODULE-IDENTITY\n    ::= { … }`): the keyword ends the
        // `::=` line's prefix, the name sits one line up.
        let bare_name_above = || -> Option<usize> {
            let before = content[..line_start].trim_end();
            let start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
            let line = &content[start..before.len()];
            let name = match line.split_whitespace().collect::<Vec<_>>().as_slice() {
                [name] if is_name(name) => *name,
                _ => return None,
            };
            Some(start + line.find(name).unwrap_or(0))
        };
        let prefix_tokens: Vec<&str> = prefix.split_whitespace().collect();
        if let Some(name_start) = owner_at_line_start(prefix, line_start) {
            // A bare name on the `::=` line that repeats the block's own
            // name is the block's assignment, not a plain one.
            let repeated = matches!(prefix_tokens.as_slice(), [name]
                if name.eq_ignore_ascii_case(block_name));
            return if repeated {
                AssignmentOwner::Block
            } else {
                AssignmentOwner::Plain { name_start }
            };
        }
        if prefix_tokens.is_empty() {
            // `::=` at the line start: the block's own assignment, unless
            // the line above is a plain assignment header whose `::=` this
            // is (the wrapped form).
            let before = content[..line_start].trim_end();
            let start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
            if let Some(name_start) = owner_at_line_start(&content[start..before.len()], start) {
                return AssignmentOwner::Plain { name_start };
            }
        } else {
            // Keyword-only prefix (`MODULE-IDENTITY ::=`): the name is on
            // the line above.
            let keyword_prefix = match prefix_tokens.as_slice() {
                [kw] => {
                    kw.eq_ignore_ascii_case("MODULE-IDENTITY")
                        || kw.eq_ignore_ascii_case("NOTIFICATION-TYPE")
                }
                [a, b] => a.eq_ignore_ascii_case("OBJECT") && b.eq_ignore_ascii_case("IDENTIFIER"),
                _ => false,
            };
            if keyword_prefix {
                if let Some(name_start) = bare_name_above() {
                    return AssignmentOwner::Plain { name_start };
                }
            }
        }
        AssignmentOwner::Block
    }

    /// Best-effort table detection across OBJECT-TYPE blocks.
    ///
    /// An OBJECT-TYPE with `SYNTAX SEQUENCE OF X` whose corresponding entry
    /// (an OBJECT-TYPE with `SYNTAX X`) carries an `INDEX { … }` clause marks
    /// a table. Column OIDs resolve through the file symbol table. Index
    /// *names* are recorded — the fallback has no type resolution, so every
    /// component is encoded as [`IndexEncoding::Variable`] and instance
    /// decoding degrades to the raw suffix (tolerance path).
    fn detect_tables(blocks: &[ObjectTypeBlock], symbols: &FileSymbols) -> Vec<TableInfo> {
        let mut tables = Vec::new();

        for block in blocks {
            let entry_type = match sequence_of_re().captures(&block.body) {
                Some(caps) => caps.get(1).map(|m| m.as_str().to_string()),
                None => continue,
            };
            let Some(entry_type) = entry_type else {
                continue;
            };

            // The entry is the block whose SYNTAX names the SEQUENCE type and
            // which declares an INDEX clause.
            let entry = match blocks.iter().find(|b| {
                Self::syntax_type_name(&b.body).is_some_and(|s| s.eq_ignore_ascii_case(&entry_type))
                    && index_clause_re().is_match(&b.body)
            }) {
                Some(e) => e,
                None => continue,
            };

            let index_clause = match index_clause_re().captures(&entry.body) {
                Some(caps) => caps.get(1).map(|m| m.as_str().to_string()),
                None => continue,
            };
            let Some(index_clause) = index_clause else {
                continue;
            };

            // Columns are the blocks whose assignment hangs off the row
            // entry (`colObj ::= { entryName N }`), resolved through the
            // symbol table and sorted by column number.
            let mut columns: Vec<(u32, String)> = blocks
                .iter()
                .filter_map(|b| {
                    let (parent, suffix) = Self::extract_oid_parts(&b.body)?;
                    if !parent.eq_ignore_ascii_case(&entry.name) {
                        return None;
                    }
                    let number = suffix.parse::<u32>().ok()?;
                    Some((number, symbols.oid_for_assignment(&parent, &suffix)))
                })
                .collect();
            columns.sort_by_key(|(number, _)| *number);

            tables.push(TableInfo {
                table_oid: Self::block_oid(block, symbols),
                name: block.name.clone(),
                row_entry_oids: vec![Self::block_oid(entry, symbols)],
                index_columns: Self::parse_index_clause(&index_clause),
                column_oids: columns.into_iter().map(|(_, oid)| oid).collect(),
            });
        }

        tables
    }

    /// Parses the contents of an `INDEX { … }` clause into index columns.
    ///
    /// Each comma-separated item is `name [IMPLIED]`; encoding is always
    /// [`IndexEncoding::Variable`] (no type resolution in the fallback).
    fn parse_index_clause(clause: &str) -> Vec<IndexColumn> {
        clause
            .split(',')
            .filter_map(|item| {
                let tokens: Vec<&str> = item.split_whitespace().collect();
                // SMIv2 writes the keyword first: `IMPLIED name` (also accept
                // the reversed order some vendors use).
                let implied = tokens.iter().any(|t| t.eq_ignore_ascii_case("IMPLIED"));
                let name = tokens
                    .into_iter()
                    .find(|t| !t.eq_ignore_ascii_case("IMPLIED"))?;
                Some(IndexColumn {
                    name: name.to_string(),
                    oid: String::new(),
                    implied,
                    encoding: IndexEncoding::Variable,
                })
            })
            .collect()
    }

    /// The OID for a block: its `::= { parent num }` assignment resolved
    /// through the file symbol table, or a `.fallback.<name>` placeholder
    /// when absent (keeps nodes and table metadata consistent).
    fn block_oid(block: &ObjectTypeBlock, symbols: &FileSymbols) -> String {
        match Self::extract_oid_parts(&block.body) {
            Some((parent, suffix)) => symbols.oid_for_assignment(&parent, &suffix),
            None => format!(".fallback.{}", block.name),
        }
    }

    /// Returns the first token of the block's SYNTAX clause (e.g. `"TestEntry"`).
    fn syntax_type_name(body: &str) -> Option<String> {
        syntax_re()
            .captures(body)
            .and_then(|caps| caps.get(1))
            .map(|m| {
                m.as_str()
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_string()
            })
            .filter(|s| !s.is_empty())
    }

    /// Builds MibNodes from OBJECT-TYPE blocks, marking detected tables.
    fn nodes_from_blocks(
        blocks: &[ObjectTypeBlock],
        mib_name: &str,
        tables: &[TableInfo],
        symbols: &FileSymbols,
    ) -> Vec<MibNode> {
        let mut nodes = Vec::new();

        for block in blocks {
            let is_table = tables.iter().any(|t| t.name == block.name);
            let syntax_type = if is_table {
                SyntaxType::Table
            } else {
                Self::extract_syntax(&block.body)
            };
            // No explicit OID — use a placeholder. The node can still be
            // useful for reverse_lookup by name.
            let oid = match Self::extract_oid_parts(&block.body) {
                Some((parent, suffix)) => symbols.oid_for_assignment(&parent, &suffix),
                None => format!(".fallback.{}", block.name),
            };

            // Clause text lives before the `::=` assignment; scanning only
            // that head keeps a following TEXTUAL-CONVENTION's DESCRIPTION
            // from leaking into this object (blocks run to the next header).
            let head = block.body.split("::=").next().unwrap_or(&block.body);
            // Keyword clauses (ACCESS/STATUS) match on string-stripped text so
            // a description mentioning e.g. "MAX-ACCESS" can't mislead them.
            let clause_head = Self::strip_quoted_strings(head);

            nodes.push(MibNode {
                oid,
                name: block.name.clone(),
                syntax_type,
                mib_name: mib_name.to_string(),
                is_table,
                description: Self::extract_quoted_clause(head, description_re()),
                access: Self::extract_access(&clause_head),
                status: status_re()
                    .captures(&clause_head)
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str().to_string()),
                units: Self::extract_quoted_clause(head, units_re()),
                default_value: defval_re()
                    .captures(head)
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str().trim().to_string()),
                reference: Self::extract_reference(head),
                ..Default::default()
            });
        }

        nodes
    }

    /// Extracts a quoted string value following a clause keyword (the regex
    /// must end right at the opening quote).
    fn extract_quoted_clause(body: &str, clause_re: &regex::Regex) -> Option<String> {
        let caps = clause_re.captures(body)?;
        let rest = &body[caps.get(0)?.end()..];
        quoted_string_re()
            .captures(rest)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
    }

    /// Replaces quoted string contents with spaces (offsets preserved), so
    /// keyword regexes can't match text inside DESCRIPTION/UNITS values.
    fn strip_quoted_strings(body: &str) -> String {
        let mut out = String::with_capacity(body.len());
        let mut rest = body;
        while let Some(m) = quoted_string_re().find(rest) {
            out.push_str(&rest[..m.start()]);
            out.push_str(&" ".repeat(m.end() - m.start()));
            rest = &rest[m.end()..];
        }
        out.push_str(rest);
        out
    }

    /// MAX-ACCESS (SMIv2) or ACCESS (SMIv1) label, best effort.
    fn extract_access(body: &str) -> Option<String> {
        let caps = max_access_re().captures(body)?;
        caps.get(1)
            .or_else(|| caps.get(2))
            .map(|m| m.as_str().to_string())
    }

    /// REFERENCE clause: a quoted string or a bracketed list like `[1]`.
    fn extract_reference(body: &str) -> Option<String> {
        let caps = reference_re().captures(body)?;
        if let Some(g) = caps.get(2) {
            return Some(g.as_str().to_string());
        }
        caps.get(3).map(|m| format!("[{}]", m.as_str()))
    }

    /// Extracts OBJECT-TYPE definitions using regex (test-facing convenience).
    #[cfg(test)]
    fn extract_object_types(content: &str, mib_name: &str) -> Vec<MibNode> {
        let blocks = Self::parse_object_type_blocks(content);
        let symbols = FileSymbols::from_content(content, &blocks);
        let tables = Self::detect_tables(&blocks, &symbols);
        Self::nodes_from_blocks(&blocks, mib_name, &tables, &symbols)
    }

    /// Extracts OID assignments (test-facing convenience; the production
    /// path reuses the blocks and symbols built by `extract_from_file`).
    #[cfg(test)]
    fn extract_oid_assignments(content: &str, mib_name: &str) -> Vec<MibNode> {
        let blocks = Self::parse_object_type_blocks(content);
        let symbols = FileSymbols::from_content(content, &blocks);
        Self::nodes_from_assignments(content, mib_name, &blocks, &symbols)
    }

    /// Detects the MIB module name from file content.
    fn detect_module_name(content: &str) -> String {
        super::detect_module_name(content)
    }

    /// Removes MIB comments (`--` through end of line, full-line and
    /// trailing), outside quoted strings. Without this, a comment
    /// mentioning e.g. "OBJECT-TYPE" produces a garbage node, and
    /// `SYNTAX INTEGER -- STATUS: …` leaks a STATUS clause. Removed text is
    /// padded with spaces so byte offsets are preserved.
    fn strip_comments(content: &str) -> String {
        let mut out = String::with_capacity(content.len());
        // Quote state is tracked across lines: MIB strings may span lines.
        let mut in_string = false;
        for (i, line) in content.lines().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let bytes = line.as_bytes();
            let mut j = 0;
            let mut cut = line.len();
            while j < bytes.len() {
                match bytes[j] {
                    b'"' => in_string = !in_string,
                    b'-' if !in_string && bytes.get(j + 1) == Some(&b'-') => {
                        cut = j;
                        break;
                    }
                    _ => {}
                }
                j += 1;
            }
            out.push_str(&line[..cut]);
            for _ in cut..line.len() {
                out.push(' ');
            }
        }
        out
    }

    /// Extracts explicit OID assignments like `name ::= { parent num }`,
    /// reusing the caller's blocks and symbol table (one block scan and one
    /// symbol-table build per file, not per strategy).
    fn nodes_from_assignments(
        content: &str,
        mib_name: &str,
        blocks: &[ObjectTypeBlock],
        symbols: &FileSymbols,
    ) -> Vec<MibNode> {
        let mut nodes = Vec::new();

        for captures in oid_assignment_re().captures_iter(content) {
            let m = match captures.get(0) {
                Some(m) => m,
                None => continue,
            };
            let name = captures.get(1).map(|m| m.as_str().to_string()).unwrap();
            let parent = captures.get(2).map(|m| m.as_str().to_string()).unwrap();
            let suffix = captures.get(3).map(|m| m.as_str().to_string()).unwrap();

            // Assignments inside an OBJECT-TYPE block belong to that block
            // (the block pass already emitted them). Judging by the block's
            // own byte range — not a text window before the first mention of
            // the name — keeps repeated names in their real context.
            if blocks
                .iter()
                .any(|b| m.start() >= b.start && m.start() < b.end)
            {
                continue;
            }

            // Resolve the parent: known root, file-local chain, placeholder.
            let oid = symbols.oid_for_assignment(&parent, &suffix);

            nodes.push(MibNode {
                oid,
                name,
                syntax_type: super::SyntaxType::ObjectIdentifier,
                mib_name: mib_name.to_string(),
                ..Default::default()
            });
        }

        nodes
    }

    /// Extracts the SYNTAX type from an OBJECT-TYPE body.
    fn extract_syntax(body: &str) -> super::SyntaxType {
        if let Some(captures) = syntax_re().captures(body) {
            if let Some(syntax_match) = captures.get(1) {
                let syntax_str = syntax_match
                    .as_str()
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                return Self::parse_syntax_name(syntax_str);
            }
        }
        super::SyntaxType::Unknown("unknown".to_string())
    }

    /// Parses a SYNTAX type name into our SyntaxType enum.
    fn parse_syntax_name(name: &str) -> super::SyntaxType {
        match name.to_uppercase().as_str() {
            "INTEGER32" | "INTEGER" => super::SyntaxType::Integer32,
            "OCTETSTRING" | "OCTET STRING" => super::SyntaxType::OctetString,
            "OBJECTIDENTIFIER" | "OBJECT IDENTIFIER" => super::SyntaxType::ObjectIdentifier,
            "COUNTER32" => super::SyntaxType::Counter32,
            "COUNTER64" => super::SyntaxType::Counter64,
            "GAUGE32" | "GAUGE" => super::SyntaxType::Gauge32,
            "TIMETICKS" | "TIME TICKS" => super::SyntaxType::TimeTicks,
            "IPADDRESS" | "IP ADDRESS" => super::SyntaxType::IpAddress,
            "UNSIGNED32" => super::SyntaxType::Unsigned32,
            "TRUTHVALUE" => super::SyntaxType::TruthValue,
            "BITS" => super::SyntaxType::Bits,
            _ => {
                // Could be a textual convention — return as-is.
                super::SyntaxType::Unknown(name.to_string())
            }
        }
    }

    /// The `(parent, suffix)` of a `::= { parent num }` assignment clause.
    fn extract_oid_parts(body: &str) -> Option<(String, String)> {
        let captures = oid_from_assignment_re().captures(body)?;
        Some((captures[1].to_string(), captures[2].to_string()))
    }

    /// Resolves a parent name + numeric suffix to a dotted-decimal OID,
    /// known roots only (no file-local chain — see [`FileSymbols`]).
    #[cfg(test)]
    fn resolve_oid_assignment(parent: &str, suffix: &str) -> String {
        match FileSymbols::root_oid(parent) {
            Some(root) => format!("{}.{}", root, suffix),
            None => {
                // Unknown parent — use the parent name as a placeholder prefix.
                format!(".unknown.{}.{}", parent, suffix)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Extracts through the production seam (`extract_from_file`) from a
    /// uniquely named temp file, cleaned up on the spot.
    fn nodes_from_mib_file(name: &str, content: &str) -> (Vec<MibNode>, Vec<TableInfo>) {
        let dir = std::env::temp_dir().join(format!(
            "scout_fallback_{}_{}",
            name.to_lowercase(),
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{}.txt", name));
        std::fs::write(&path, content).unwrap();
        let mut extractor = FallbackExtractor::new();
        let out = extractor
            .extract_from_file(&path)
            .expect("fallback extraction");
        let _ = std::fs::remove_dir_all(&dir);
        out
    }

    #[test]
    fn extract_object_type_basic() {
        let content = r#"VENDOR-MIB DEFINITIONS ::= BEGIN
IMPORTS
    OBJECT-TYPE, enterprises FROM SNMPv2-SMI;

vendorMib MODULE-IDENTITY
    ::= { enterprises 99997 }

myObject OBJECT-TYPE
    SYNTAX DisplayString (SIZE (0..255))
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "A test object."
    ::= { vendorMib 1 }

END
"#;

        let nodes = FallbackExtractor::extract_object_types(content, "VENDOR-MIB");
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].name, "myObject");
        assert_eq!(nodes[0].mib_name, "VENDOR-MIB");
    }

    /// A vendor-style MIB with a SEQUENCE OF table and an entry carrying an
    /// INDEX clause (including an IMPLIED component) must yield one table.
    #[test]
    fn extract_vendor_table_with_index() {
        let content = r#"VENDOR-MIB DEFINITIONS ::= BEGIN
IMPORTS
    OBJECT-TYPE, enterprises FROM SNMPv2-SMI;

vendorMib MODULE-IDENTITY
    ::= { enterprises 99997 }

vendorObjects OBJECT IDENTIFIER ::= { vendorMib 1 }

devTable OBJECT-TYPE
    SYNTAX SEQUENCE OF DevEntry
    MAX-ACCESS not-accessible
    STATUS current
    DESCRIPTION "A device table."
    ::= { vendorObjects 2 }

DevEntry ::= SEQUENCE {
    devIndex INTEGER,
    devMac OCTET STRING (SIZE (6)),
    devName DisplayString
}

devEntry OBJECT-TYPE
    SYNTAX DevEntry
    MAX-ACCESS not-accessible
    STATUS current
    DESCRIPTION "A device row."
    INDEX { devIndex, IMPLIED devMac }
    ::= { devTable 1 }

devIndex OBJECT-TYPE
    SYNTAX INTEGER
    MAX-ACCESS not-accessible
    STATUS current
    DESCRIPTION "Row index."
    ::= { devEntry 1 }

devMac OBJECT-TYPE
    SYNTAX OCTET STRING (SIZE (6))
    MAX-ACCESS not-accessible
    STATUS current
    DESCRIPTION "Implied MAC index."
    ::= { devEntry 2 }

devName OBJECT-TYPE
    SYNTAX DisplayString (SIZE (0..32))
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Device name."
    ::= { devEntry 3 }

END
"#;

        let mut extractor = FallbackExtractor::new();
        let tmp_dir = std::env::temp_dir().join("scout_fallback_table_test");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let mib_path = tmp_dir.join("VENDOR-TABLE-MIB.txt");
        std::fs::write(&mib_path, content).unwrap();

        let (nodes, tables) = extractor
            .extract_from_file(&mib_path)
            .expect("should not panic");

        // The table node is flagged.
        let table_node = nodes
            .iter()
            .find(|n| n.name == "devTable")
            .expect("devTable node");
        assert!(table_node.is_table);
        assert_eq!(table_node.syntax_type, SyntaxType::Table);

        // Exactly one table detected, with both index components in order.
        assert_eq!(tables.len(), 1);
        let info = &tables[0];
        assert_eq!(info.name, "devTable");
        assert_eq!(info.table_oid, table_node.oid);
        assert_eq!(info.index_columns.len(), 2);

        assert_eq!(info.index_columns[0].name, "devIndex");
        assert!(!info.index_columns[0].implied);
        assert_eq!(info.index_columns[0].encoding, IndexEncoding::Variable);

        assert_eq!(info.index_columns[1].name, "devMac");
        assert!(info.index_columns[1].implied);
        assert_eq!(info.index_columns[1].encoding, IndexEncoding::Variable);

        // Columns resolve through the file symbol table:
        // `devIndex/devMac/devName ::= { devEntry N }`.
        assert_eq!(
            info.column_oids,
            vec![
                "1.3.6.1.4.1.99997.1.2.1.1",
                "1.3.6.1.4.1.99997.1.2.1.2",
                "1.3.6.1.4.1.99997.1.2.1.3",
            ]
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn extract_oid_assignment() {
        let content = r#"VENDOR-MIB DEFINITIONS ::= BEGIN
IMPORTS enterprises FROM SNMPv2-SMI;

vendorMib MODULE-IDENTITY
    ::= { enterprises 99997 }

mySubtree OBJECT IDENTIFIER ::= { vendorMib 1 }

END
"#;

        let nodes = FallbackExtractor::extract_oid_assignments(content, "VENDOR-MIB");
        // Should find vendorMib (MODULE-IDENTITY) and mySubtree (OBJECT IDENTIFIER).
        assert!(nodes.len() >= 2);

        let names: Vec<_> = nodes.iter().map(|n| &n.name).collect();
        assert!(names.contains(&&"vendorMib".to_string()));
        assert!(names.contains(&&"mySubtree".to_string()));

        let subtree = nodes.iter().find(|n| n.name == "mySubtree").unwrap();
        assert_eq!(
            subtree.syntax_type,
            super::super::SyntaxType::ObjectIdentifier
        );
    }

    #[test]
    fn oid_assignment_chain_resolves_to_known_root() {
        // The standard vendor nesting: a chain of file-local parents must
        // resolve through to the enterprises root, not yield `.unknown.*`
        // placeholders at every hop.
        let content = r#"VENDOR-CHAIN-MIB DEFINITIONS ::= BEGIN
IMPORTS enterprises FROM SNMPv2-SMI;

vendorMib      OBJECT IDENTIFIER ::= { enterprises 123456 }
vendorObjects                   ::= { vendorMib 1 }
devTable                        ::= { vendorObjects 2 }

END
"#;
        let nodes = FallbackExtractor::extract_oid_assignments(content, "VENDOR-CHAIN-MIB");
        let oid_of = |name: &str| {
            nodes
                .iter()
                .find(|n| n.name == name)
                .map(|n| n.oid.as_str())
        };
        assert_eq!(oid_of("vendorMib"), Some("1.3.6.1.4.1.123456"));
        assert_eq!(oid_of("vendorObjects"), Some("1.3.6.1.4.1.123456.1"));
        assert_eq!(oid_of("devTable"), Some("1.3.6.1.4.1.123456.1.2"));
    }

    #[test]
    fn chain_walk_matches_parent_name_case_insensitively() {
        // Vendor MIBs are not consistent about casing. The direct lookup is
        // case-insensitive, so a chain that broke mid-walk on the case of a
        // parent name would yield a placeholder the lookup could resolve.
        let text = r#"CASE-MIB DEFINITIONS ::= BEGIN
IMPORTS OBJECT-TYPE, Integer32, enterprises FROM SNMPv2-SMI;

vendorMib MODULE-IDENTITY
    ::= { enterprises 99996 }

VendorObjects OBJECT IDENTIFIER ::= { vendorMib 1 }

devTable OBJECT-TYPE
    SYNTAX Integer32
    ACCESS read-only
    STATUS mandatory
    DESCRIPTION "Parent name written in a different case."
    ::= { vendorobjects 2 }

END
"#;
        let dir = std::env::temp_dir().join(format!("scout_fallback_case_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("CASE-MIB.txt");
        std::fs::write(&path, text).unwrap();
        let mut extractor = FallbackExtractor::new();
        let (nodes, _tables) = extractor.extract_from_file(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let table = nodes
            .iter()
            .find(|n| n.name == "devTable")
            .expect("devTable is extracted");
        assert_eq!(
            table.oid, "1.3.6.1.4.1.99996.1.2",
            "the chain must resolve through `VendorObjects` despite the case \
             difference (a placeholder means the walk broke mid-chain)"
        );
    }

    #[test]
    fn clause_words_do_not_shadow_real_names() {
        // A block's own `::=` is preceded by a clause value (`STATUS
        // mandatory`), and the loose capture pass took that word as the
        // assigning name. First-wins then shadowed a real OID node with the
        // same name, so objects under it resolved to the block's parent.
        let text = r#"CLAUSE-MIB DEFINITIONS ::= BEGIN
IMPORTS OBJECT-TYPE, Integer32, enterprises FROM SNMPv2-SMI;

junkBlock OBJECT-TYPE
    SYNTAX Integer32
    ACCESS read-only
    STATUS mandatory
    DESCRIPTION "Its own assignment is preceded by `STATUS mandatory`."
    ::= { enterprises 99990 }

mandatory OBJECT IDENTIFIER ::= { enterprises 99998 }

usesIt OBJECT-TYPE
    SYNTAX Integer32
    ACCESS read-only
    STATUS mandatory
    DESCRIPTION "Parent is the real `mandatory` node."
    ::= { mandatory 5 }

END
"#;
        let dir =
            std::env::temp_dir().join(format!("scout_fallback_clause_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("CLAUSE-MIB.txt");
        std::fs::write(&path, text).unwrap();
        let mut extractor = FallbackExtractor::new();
        let (nodes, _tables) = extractor.extract_from_file(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let node = nodes
            .iter()
            .find(|n| n.name == "usesIt")
            .expect("usesIt is extracted");
        assert_eq!(
            node.oid, "1.3.6.1.4.1.99998.5",
            "usesIt must resolve through the real `mandatory` node, not the \
             clause word captured from junkBlock (99990)"
        );
    }

    #[test]
    fn latin1_file_extracts_with_encoding_fallback() {
        // The fallback reader must survive Latin-1 bytes too (the loader
        // fails first, so the fallback is the last chance for these files).
        let text = r#"LATIN1-FB-MIB DEFINITIONS ::= BEGIN
IMPORTS OBJECT-TYPE, Integer32, enterprises FROM SNMPv2-SMI;

fbThing OBJECT-TYPE
    SYNTAX Integer32
    ACCESS read-only
    STATUS mandatory
    DESCRIPTION "Accented: café"
    ::= { enterprises 99994 }

END
"#;
        let bytes: Vec<u8> = text.chars().map(|c| c as u8).collect();
        assert!(std::str::from_utf8(&bytes).is_err());

        let dir =
            std::env::temp_dir().join(format!("scout_fallback_latin1_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("LATIN1-FB-MIB.txt");
        std::fs::write(&path, &bytes).unwrap();

        let mut extractor = FallbackExtractor::new();
        let (nodes, _tables) = extractor
            .extract_from_file(&path)
            .expect("Latin-1 file must extract via encoding fallback");
        let _ = std::fs::remove_dir_all(&dir);

        assert!(nodes.iter().any(|n| n.name == "fbThing"));
        assert_eq!(
            extractor.last_encoding_fallback().as_deref(),
            Some("windows-1252")
        );
    }

    #[test]
    fn fallback_table_gets_queryable_column_oids() {
        // SMIv1 vendor family: enterprises nesting above the table. The
        // table, row entry, and column OIDs must all resolve through the
        // chain so Get Table works on fallback-loaded MIBs.
        let content = r#"VENDOR-TAB-MIB DEFINITIONS ::= BEGIN
IMPORTS OBJECT-TYPE, enterprises, Integer32 FROM SNMPv2-SMI;

vendorMib      OBJECT IDENTIFIER ::= { enterprises 123456 }
vendorObjects                   ::= { vendorMib 1 }

devTable OBJECT-TYPE
    SYNTAX  SEQUENCE OF DevEntry
    ACCESS  not-accessible
    STATUS  mandatory
    ::= { vendorObjects 2 }

devEntry OBJECT-TYPE
    SYNTAX  DevEntry
    ACCESS  not-accessible
    STATUS  mandatory
    INDEX   { devIndex }
    ::= { devTable 1 }

DevEntry ::= SEQUENCE {
    devIndex  Integer32,
    devDescr  OCTET STRING
}

devIndex OBJECT-TYPE
    SYNTAX  Integer32
    ACCESS  read-only
    STATUS  mandatory
    ::= { devEntry 1 }

devDescr OBJECT-TYPE
    SYNTAX  OCTET STRING
    ACCESS  read-write
    STATUS  mandatory
    ::= { devEntry 2 }

END
"#;
        let dir =
            std::env::temp_dir().join(format!("scout_fallback_cols_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("VENDOR-TAB-MIB.txt");
        std::fs::write(&path, content).unwrap();

        let mut extractor = FallbackExtractor::new();
        let (_nodes, tables) = extractor.extract_from_file(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(tables.len(), 1);
        let table = &tables[0];
        assert_eq!(table.table_oid, "1.3.6.1.4.1.123456.1.2");
        assert_eq!(table.row_entry_oids, vec!["1.3.6.1.4.1.123456.1.2.1"]);
        assert_eq!(
            table.column_oids,
            vec!["1.3.6.1.4.1.123456.1.2.1.1", "1.3.6.1.4.1.123456.1.2.1.2",],
            "columns must resolve through the entry chain"
        );
    }

    #[test]
    fn assignment_after_a_name_mention_keeps_its_context() {
        // `devTable` is mentioned in an OBJECT-TYPE description above its
        // real assignment. The skip heuristic must judge the assignment's
        // own context, not the text before the first mention.
        let content = r#"CTX-MIB DEFINITIONS ::= BEGIN
IMPORTS OBJECT-TYPE, mgmt FROM SNMPv2-SMI;

firstObject OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "See devTable for the device inventory."
    ::= { mgmt 1 }

devTable OBJECT IDENTIFIER ::= { mgmt 2 }

END
"#;
        let nodes = FallbackExtractor::extract_oid_assignments(content, "CTX-MIB");
        assert!(
            nodes.iter().any(|n| n.name == "devTable"),
            "the real assignment must not be skipped because the name was \
             mentioned in an OBJECT-TYPE description"
        );
    }

    #[test]
    fn plain_assignment_after_truncated_block_keeps_its_oid() {
        // A truncated OBJECT-TYPE block (no `::=` of its own) ran to the next
        // header, so the plain assignment below it fell inside the block's
        // range: the loose capture pass skipped it, the block pass attributed
        // its `::=` to the block, and the assignment node vanished — the
        // truncated block stole the OID.
        let text = r#"TRUNC-MIB DEFINITIONS ::= BEGIN
IMPORTS OBJECT-TYPE, Integer32, enterprises FROM SNMPv2-SMI;

vendorMib OBJECT IDENTIFIER ::= { enterprises 99993 }

truncatedBlock OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Never gets its own ::=."

plainName OBJECT IDENTIFIER ::= { vendorMib 7 }

nextBlock OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Marks the next header: the truncated block ran to here."
    ::= { vendorMib 9 }

END
"#;
        let (nodes, _tables) = nodes_from_mib_file("TRUNC-MIB", text);

        let plain = nodes
            .iter()
            .find(|n| n.name == "plainName")
            .expect("the plain assignment after a truncated block is extracted");
        assert_eq!(
            plain.oid, "1.3.6.1.4.1.99993.7",
            "the assignment keeps its own name and parent"
        );

        let truncated = nodes
            .iter()
            .find(|n| n.name == "truncatedBlock")
            .expect("truncatedBlock node");
        assert_eq!(
            truncated.oid, ".fallback.truncatedBlock",
            "the truncated block has no assignment of its own — it must not \
             steal the plain assignment's OID"
        );
        assert_eq!(
            truncated.status.as_deref(),
            Some("current"),
            "the block keeps its own clauses"
        );

        let next = nodes
            .iter()
            .find(|n| n.name == "nextBlock")
            .expect("nextBlock node");
        assert_eq!(next.oid, "1.3.6.1.4.1.99993.9");
    }

    #[test]
    fn terminator_repeating_the_block_name_stays_with_the_block() {
        // Some vendor MIBs write the block's own assignment with the object
        // name repeated (`foo ::= { parent N }`). That `::=` is the block's,
        // not a plain assignment: the block must keep one node with its OID,
        // not split into a placeholder plus a captured assignment.
        let text = r#"REPEAT-MIB DEFINITIONS ::= BEGIN
IMPORTS OBJECT-TYPE, Integer32, enterprises FROM SNMPv2-SMI;

vendorMib OBJECT IDENTIFIER ::= { enterprises 99993 }

foo OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Repeats its own name on the assignment line."
    foo ::= { vendorMib 1 }

END
"#;
        let (nodes, _tables) = nodes_from_mib_file("REPEAT-MIB", text);
        let foos: Vec<_> = nodes.iter().filter(|n| n.name == "foo").collect();
        assert_eq!(
            foos.len(),
            1,
            "the repeated name must not split foo into two nodes"
        );
        assert_eq!(
            foos[0].oid, "1.3.6.1.4.1.99993.1",
            "the block keeps its own assignment — a placeholder means the \
             terminator was misread as a plain assignment"
        );
    }

    #[test]
    fn wrapped_plain_assignment_after_truncated_block_keeps_its_oid() {
        // The same truncated-block fix for the wrapped form, where the
        // `::=` sits on its own line under the assignment's name: the
        // name's line (with its SMI keyword) makes the `::=` the
        // assignment's, not the block's.
        let text = r#"WRAP-MIB DEFINITIONS ::= BEGIN
IMPORTS OBJECT-TYPE, Integer32, enterprises FROM SNMPv2-SMI;

vendorMib OBJECT IDENTIFIER ::= { enterprises 99993 }

truncatedBlock OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Never gets its own ::=."

plainName OBJECT IDENTIFIER
    ::= { vendorMib 7 }

END
"#;
        let (nodes, _tables) = nodes_from_mib_file("WRAP-MIB", text);
        let plain = nodes
            .iter()
            .find(|n| n.name == "plainName")
            .expect("the wrapped assignment after a truncated block is extracted");
        assert_eq!(plain.oid, "1.3.6.1.4.1.99993.7");
        let truncated = nodes
            .iter()
            .find(|n| n.name == "truncatedBlock")
            .expect("truncatedBlock node");
        assert_eq!(truncated.oid, ".fallback.truncatedBlock");
    }

    #[test]
    fn first_plain_assignment_ends_a_truncated_block() {
        // After the plain assignment, a line-start `::=` follows (the
        // MODULE-IDENTITY layout this crate's fixtures use). Attribution
        // ends at the first plain assignment — a later `::=` belongs to
        // what follows the assignment, never to the truncated block.
        let text = r#"ORDER-MIB DEFINITIONS ::= BEGIN
IMPORTS OBJECT-TYPE, Integer32, enterprises FROM SNMPv2-SMI;

truncatedBlock OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Never gets its own ::=."

plainName OBJECT IDENTIFIER ::= { enterprises 99993 }

otherRoot MODULE-IDENTITY
    ::= { enterprises 555 }

END
"#;
        let (nodes, _tables) = nodes_from_mib_file("ORDER-MIB", text);
        let plain = nodes
            .iter()
            .find(|n| n.name == "plainName")
            .expect("the plain assignment is not swallowed by the later `::=`");
        assert_eq!(plain.oid, "1.3.6.1.4.1.99993");
        let truncated = nodes
            .iter()
            .find(|n| n.name == "truncatedBlock")
            .expect("truncatedBlock node");
        assert_eq!(truncated.oid, ".fallback.truncatedBlock");
        let other = nodes
            .iter()
            .find(|n| n.name == "otherRoot")
            .expect("otherRoot node");
        assert_eq!(other.oid, "1.3.6.1.4.1.555");
    }

    #[test]
    fn oid_assignment_cycle_yields_placeholders() {
        // A cyclic parent chain must terminate in placeholders, never hang.
        let content = r#"CYCLE-MIB DEFINITIONS ::= BEGIN
alpha ::= { beta 1 }
beta  ::= { alpha 2 }
END
"#;
        let nodes = FallbackExtractor::extract_oid_assignments(content, "CYCLE-MIB");
        assert_eq!(nodes.len(), 2);
        for n in &nodes {
            assert!(
                n.oid.starts_with(".unknown."),
                "cycle must yield a placeholder, got {}",
                n.oid
            );
        }
    }

    #[test]
    fn extract_malformed_vendor_mib() {
        // Simulates a real-world malformed vendor MIB with missing imports,
        // non-standard syntax, and broken clauses.
        let content = r#"BROKEN-VENDOR-MIB DEFINITIONS ::= BEGIN
-- Missing IMPORTS clause entirely

brokenMib MODULE-IDENTITY
    LAST-UPDATED "202501010000Z"
    ORGANIZATION "Broken Vendor Inc"
    CONTACT-INFO "nobody@nowhere.com"
    DESCRIPTION "This MIB has issues."
    ::= { enterprises 54321 }

-- Missing SYNTAX clause
badObject OBJECT-TYPE
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Missing syntax."
    ::= { brokenMib 1 }

-- Has extra whitespace and odd formatting
weirdObject   OBJECT-TYPE
    SYNTAX     Integer32
        MAX-ACCESS read-write
    STATUS obsolete
    DESCRIPTION "Oddly formatted."
    ::= { brokenMib 2 }

END
"#;

        let mut extractor = FallbackExtractor::new();
        let tmp_dir = std::env::temp_dir().join("scout_fallback_test");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let mib_path = tmp_dir.join("BROKEN-VENDOR-MIB.txt");
        std::fs::write(&mib_path, content).unwrap();

        let (nodes, tables) = extractor
            .extract_from_file(&mib_path)
            .expect("should not panic");

        assert!(
            !nodes.is_empty(),
            "Should extract at least some nodes from malformed MIB"
        );
        assert_eq!(extractor.last_mib_name(), "BROKEN-VENDOR-MIB");
        assert!(tables.is_empty(), "no tables in this fixture");

        // Check that we found every OBJECT-TYPE block despite missing imports.
        let names: Vec<_> = nodes.iter().map(|n| &n.name).collect();
        assert!(names.contains(&&"badObject".to_string()));
        assert!(names.contains(&&"weirdObject".to_string()));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn comments_do_not_produce_nodes() {
        let content = r#"COMMENT-MIB DEFINITIONS ::= BEGIN

-- This module documents the OBJECT-TYPE blocks below.
realObject OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Real."
    ::= { commentRoot 1 }

END
"#;

        let nodes = FallbackExtractor::extract_object_types(content, "COMMENT-MIB");
        let names: Vec<_> = nodes.iter().map(|n| &n.name).collect();
        assert!(names.contains(&&"realObject".to_string()));
        assert!(
            !names.contains(&&"This".to_string()),
            "comment keyword leaked into nodes"
        );
    }

    /// The fallback path must recover the inspector clauses (best effort)
    /// from a well-formed-enough OBJECT-TYPE block.
    #[test]
    fn extract_object_type_clauses() {
        let content = r#"VENDOR-MIB DEFINITIONS ::= BEGIN
IMPORTS
    OBJECT-TYPE, enterprises FROM SNMPv2-SMI;

vendorMib MODULE-IDENTITY
    ::= { enterprises 99997 }

devObjects OBJECT IDENTIFIER ::= { vendorMib 1 }

devTemp OBJECT-TYPE
    SYNTAX Integer32 (0..100)
    MAX-ACCESS read-only
    STATUS deprecated
    DESCRIPTION "The device temperature.
        A second line in the description."
    UNITS "degrees C"
    REFERENCE [1]
    DEFVAL { 0 }
    ::= { devObjects 1 }

END
"#;

        let nodes = FallbackExtractor::extract_object_types(content, "VENDOR-MIB");
        let node = nodes
            .iter()
            .find(|n| n.name == "devTemp")
            .expect("devTemp node");

        assert_eq!(node.access.as_deref(), Some("read-only"));
        assert_eq!(node.status.as_deref(), Some("deprecated"));
        assert!(
            node.description
                .as_deref()
                .is_some_and(|d| d.starts_with("The device temperature.")),
            "multi-line description: {:?}",
            node.description
        );
        assert_eq!(node.units.as_deref(), Some("degrees C"));
        assert_eq!(node.reference.as_deref(), Some("[1]"));
        assert_eq!(node.default_value.as_deref(), Some("0"));
    }

    /// Clause keywords inside a DESCRIPTION string must not be mistaken for
    /// real clauses of the object.
    #[test]
    fn clause_keywords_inside_description_do_not_leak() {
        let content = r#"VENDOR-MIB DEFINITIONS ::= BEGIN
IMPORTS
    OBJECT-TYPE, enterprises FROM SNMPv2-SMI;

vendorMib MODULE-IDENTITY
    ::= { enterprises 99997 }

tricky OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Set STATUS obsolete and MAX-ACCESS write-only to disable."
    ::= { vendorMib 1 }

END
"#;

        let nodes = FallbackExtractor::extract_object_types(content, "VENDOR-MIB");
        let node = nodes
            .iter()
            .find(|n| n.name == "tricky")
            .expect("tricky node");

        assert_eq!(node.access.as_deref(), Some("read-only"));
        assert_eq!(node.status.as_deref(), Some("current"));
    }

    /// Consecutive quoted strings must not duplicate the text between them,
    /// and character offsets must be preserved.
    #[test]
    fn strip_quoted_strings_keeps_offsets_and_no_duplication() {
        let input = "DESCRIPTION \"a\" STATUS current UNITS \"b\"";
        let stripped = FallbackExtractor::strip_quoted_strings(input);

        assert_eq!(stripped.len(), input.len(), "offsets must be preserved");
        assert_eq!(
            stripped.find("STATUS"),
            Some(input.find("STATUS").unwrap()),
            "keyword position must not shift"
        );
        assert_eq!(
            stripped.matches("STATUS current").count(),
            1,
            "text between quoted strings must appear exactly once: {:?}",
            stripped
        );
    }

    #[test]
    fn strip_comments_removes_dash_lines() {
        // Full-line and trailing `--` comments are removed (offsets
        // preserved by padding), outside quoted strings.
        let content = "-- a\nkeep -- inline\n  -- b\n";
        let stripped = FallbackExtractor::strip_comments(content);
        assert_eq!(stripped.trim(), "keep");
        assert!(!stripped.contains('-'), "the comments must be gone");

        // The padding is the whole offset-preservation guarantee: every
        // offset a later regex computes against the stripped text must still
        // address the same byte of the original. Assert it structurally, not
        // through trim() (which hides the padding).
        assert_eq!(
            stripped.lines().count(),
            content.lines().count(),
            "line count is preserved"
        );
        for (original, cut) in content.lines().zip(stripped.lines()) {
            assert_eq!(
                original.len(),
                cut.len(),
                "line {original:?} must keep its byte length"
            );
        }
        assert_eq!(&content[5..9], "keep");
        assert_eq!(&stripped[5..9], "keep", "byte offsets stay aligned");
    }

    #[test]
    fn trailing_comments_do_not_leak_into_clauses() {
        // `SYNTAX INTEGER -- STATUS obsolete …` must not yield a STATUS
        // clause from the comment.
        let content = r#"TC-MIB DEFINITIONS ::= BEGIN
IMPORTS OBJECT-TYPE, Integer32 FROM SNMPv2-SMI;

thing OBJECT-TYPE
    SYNTAX INTEGER -- STATUS obsolete in v2 firmware
    MAX-ACCESS read-only
    ::= { mgmt 1 }

END
"#;
        let stripped = FallbackExtractor::strip_comments(content);
        let nodes = FallbackExtractor::extract_object_types(&stripped, "TC-MIB");
        let node = nodes.iter().find(|n| n.name == "thing").expect("thing");
        assert_eq!(
            node.status.as_deref(),
            None,
            "STATUS in a trailing comment must not leak into the clause"
        );
        assert_eq!(node.access.as_deref(), Some("read-only"));
    }

    #[test]
    fn parse_syntax_name() {
        assert_eq!(
            FallbackExtractor::parse_syntax_name("Integer32"),
            super::super::SyntaxType::Integer32
        );
        assert_eq!(
            FallbackExtractor::parse_syntax_name("DisplayString"),
            super::super::SyntaxType::Unknown("DisplayString".to_string())
        );
        assert_eq!(
            FallbackExtractor::parse_syntax_name("OCTET STRING"),
            super::super::SyntaxType::OctetString
        );
    }

    #[test]
    fn resolve_oid_assignment_known_root() {
        let oid = FallbackExtractor::resolve_oid_assignment("enterprises", "12345");
        assert_eq!(oid, "1.3.6.1.4.1.12345");

        let oid = FallbackExtractor::resolve_oid_assignment("internet", "1");
        assert_eq!(oid, "1.3.6.1.1");
    }

    #[test]
    fn resolve_oid_assignment_unknown_parent() {
        let oid = FallbackExtractor::resolve_oid_assignment("customParent", "5");
        assert!(oid.starts_with(".unknown.customParent."));
    }

    /// A malformed vendor MIB whose text contains multi-byte UTF-8 (accented
    /// descriptions are common) must not panic when the OID-assignment context
    /// scan slices 200 bytes before a name. `pos - 200` is a byte offset that
    /// can land mid-character; under `panic = "abort"` this killed the app at
    /// MIB-load time (launch-beta/01).
    #[test]
    fn extract_oid_assignments_survives_multibyte_utf8() {
        // Put the name at byte offset 400 with an 'é' (2 bytes) straddling the
        // 200-byte slice boundary: 199 × 'a' + 'é' + ' ' + 197 × 'a' + ' ' + name.
        let mut content = "a".repeat(199);
        content.push('é');
        content.push(' ');
        content.push_str(&"a".repeat(197));
        content.push(' ');
        content.push_str("vendorMib OBJECT IDENTIFIER ::= { enterprises 99997 }\n");

        let nodes = FallbackExtractor::extract_oid_assignments(&content, "VENDOR-MIB");
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].name, "vendorMib");
        assert_eq!(nodes[0].oid, "1.3.6.1.4.1.99997");
    }
}
