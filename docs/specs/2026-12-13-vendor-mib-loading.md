# Vendor MIB loading: parent chains, module families, encoding fallback

**Date:** 2026-12-13
**Status:** Implemented (launch-beta tickets 17 and 18, PR #218)
**Branch:** `feat/vendor-mib-loading`

## Purpose

Vendor MIBs are the beta's headline capability ("add your own MIBs"), and
three defects make them load badly:

1. The regex fallback resolves OID parents only against 12 hardcoded SMI
   roots, so the standard vendor nesting (`vendorMib ::= { enterprises X }` →
   `vendorObjects ::= { vendorMib 1 }` → `devTable ::= { vendorObjects 2 }`)
   yields placeholder OIDs (`.unknown.vendorObjects.2`, `.fallback.<name>`)
   that surface as thousands of unqueryable "other" entries. (Ticket 17)
2. The loader loads each file as a single module, so `IMPORTS … FROM
   SIBLING-MIB` — extremely common in vendor families — resolves to nothing;
   objects degrade silently. (Ticket 18)
3. Latin-1 vendor files pass the text sniff, fail UTF-8 in both parsers, and
   vanish with no user-visible trace. (Ticket 18)

Settled design decisions:

- Parent-chain resolution is **file-local** in the fallback; cross-module
  parent resolution is the loader's job (module family pass), not the
  fallback's.
- Unresolvable fallback nodes never render as queryable tree rows; they group
  under one **Unresolved node** per MIB, non-selectable, dimmed, badged.
- Cross-module resolution rides mib-rs's resolver (it owns load ordering and
  IMPORTS-cycle handling); scout-mib contributes the module family (all
  scanned files as one source set) and surfaces what stayed unresolved —
  loudly, never silently.
- Encoding fallback decodes as windows-1252 (the practical superset of
  Latin-1 in vendor exports), lossily; the annotation says which encoding.

## Domain language

Proposed additions to the `CONTEXT.md` glossary:

- **Module Family** — the set of MIB modules present in the current load
  scope (configured directories + explicit files), loaded together so
  cross-module `IMPORTS` can resolve. _Avoid_: "MIB set", "bundle".
- **Unresolved node** — a fallback-extracted node whose OID chain never
  reaches a known root; grouped under one per-MIB "Unresolved" tree node,
  never queryable. _Avoid_: "placeholder" (reserved for the internal
  `.unknown.…`/`.fallback.…` OID form), "orphan".
- **Degraded module** — a module mib-rs parsed with unresolved references
  (import, type, OID, index); usable, with named gaps. _Avoid_: "broken",
  "partial".
- **Encoding fallback** — decoding a non-UTF-8 MIB as windows-1252 with a
  recorded annotation. _Avoid_: "transcode", "re-encode".

## Investigation findings

### What exists today

- `MibRsLoader::load_file` (loader.rs:30–217) hands mib-rs exactly one
  `source::memory` module and requests exactly one module name, with
  `ResolverStrictness::Permissive` + `DiagnosticConfig::silent()`. Only
  mib-rs's built-in SMI/TC modules resolve; unresolved imports produce no
  diagnostics scout-mib sees.
- mib-rs 0.8 already exposes the hooks: `Loader::sources(Vec<Box<dyn
  Source>>)`, `source::memory_modules(iter)` (multi-module in-memory
  source), `Mib::modules(names)` accepts many names, and `Mib::unresolved()
  -> &[UnresolvedRef{kind, symbol, module, reason}]` collects every
  reference that stayed unresolved under Permissive strictness.
- `FallbackExtractor` resolves parents statelessly
  (`resolve_oid_assignment`, fallback.rs:499–526); `text_before` uses the
  **first** occurrence of a name (fallback.rs:530); `strip_comments` drops
  only full-line `--` comments (fallback.rs:412–418); fallback tables carry
  empty `column_oids` (fallback.rs:243).
- Placeholder OIDs (leading dot, non-numeric arcs) have no indexed ancestor,
  so every one becomes an orphan root (lib.rs:928–951) rendered under the
  synthetic `__other__` node — the tree-pollution symptom.
- `std::fs::read_to_string` at loader.rs:36 and fallback.rs:128; the sniff
  (`is_text_file`, lib.rs:1551–1590) allows 5% non-text, so Latin-1 files
  pass the sniff and fail UTF-8 in both readers.
- `encoding_rs` is already in `Cargo.lock` (0.8.35, transitive via
  `config`); adding it as a direct `scout-mib` dep is conflict-free.
- Frontend: fallback-ness is module-level (`S.fallbackMibs`, TreeNode
  dimming + "unresolved" badge via module membership, Manage MIBs "fallback"
  badge). There is no per-node unresolved concept and no non-selectable
  node; `__other__` is the sentinel-OID precedent.
- Warnings: every `tracing::warn!` in scout-mib lands in the System Log
  (src-tauri `UiLogLayer`), so "loud" warnings need no new plumbing.

### Gaps

- No file-local symbol table in the fallback; no cross-module symbol table
  in the loader; no encoding fallback; no user-visible degraded/encoding
  annotation; fallback tables have no columns.

## Design

### Phase 1 — File-local parent chains (fallback.rs, ticket 17)

`FileSymbols`: built once per file from every `name ::= { parent N }`
assignment (the existing `oid_assignment_re`). `name → (parent, suffix)`,
resolved by walking each chain to a known root with memoization and a
visited-set (cycles → unresolvable). Lookup: exact name, then
case-insensitive.

Every OID computation in the extractor goes through the table:
OBJECT-TYPE block assignments, plain OID assignments, table/row/column OIDs.
A chain that reaches a root yields a numeric OID; a chain that hits an
unknown parent yields the existing `.unknown.<parent>.<suffix>` placeholder
for the chain's tail (unchanged shape — this is what marks a node
**Unresolved**).

Consequences in the same phase:

- `text_before(content, token)` → `text_before_at(content, pos)` using the
  match offset (context window immediately before the assignment, not the
  first occurrence anywhere).
- `strip_comments` blanks every `--`-to-end-of-line comment outside quoted
  strings (quote state tracked across lines), preserving byte offsets.
- `detect_tables` fills `column_oids` from the symbol table: blocks whose
  assignment parent is the row-entry name, numerically sorted.

### Phase 2 — Unresolved grouping (lib.rs + frontend, ticket 17)

Placeholder nodes stay in the OID index (name search, reverse lookup). The
tree changes: nodes whose OID starts with `.unknown.`/`.fallback.` are
rendered under one synthetic root per MIB — `TreeNode { oid:
"__unresolved__:<MIB>", name: "Unresolved", mib_name: <MIB> }` — beside
`__other__`. `get_children` accepts the sentinel (precedent: `__other__`).

Frontend (`TreeNode.svelte`): rows whose OID starts with `__` are
non-selectable (Get/Walk of a fake OID is a dead end); children under an
Unresolved node render dimmed with the existing "unresolved" badge.

### Phase 3 — Encoding fallback (loader.rs + fallback.rs, ticket 18)

Shared helper `read_mib_text(path) -> Result<(String, Option<&'static str>),
String>`: strict UTF-8 first; on failure, `encoding_rs::WINDOWS_1252`
decode (lossy, infallible) with the encoding name recorded. Used at
loader.rs:36 and fallback.rs:128. The recorded name flows
`FileEntry.encoding_fallback` → `LoadedMibInfo.encoding_fallback` → Manage
MIBs "encoding" badge, plus a `warn!` naming file and encoding.

### Phase 4 — Module family pass (loader.rs + lib.rs, ticket 18)

New `MibRsLoader::load_family(sources: &[(String, Vec<u8>)]) ->
FamilyLoad { results: HashMap<module, (nodes, tables)>, unresolved:
Vec<UnresolvedRef> }`: one `memory_modules` source, all module names
requested, `Permissive`, non-silent diagnostics. mib-rs's resolver owns
load ordering and IMPORTS-graph cycles.

Wiring in `scan_and_parse` (off-lock, blocking pool, where the full file
set is visible): after per-file passes, if any file was (re)parsed, run the
family pass over every present file (cached contents from `file_cache`, new
contents from disk). Merge per module: a family result **replaces** the
per-file result when it yields more nodes (the improvement the family
exists for); modules with `UnresolvedRef`s are marked **degraded** and each
unresolved reference is `warn!`-logged as
`MIB module X: unresolved <kind> '<symbol>' — <reason>`.

Incremental reload: the family is recomputed from present files on every
load; the pass runs only when the file set changed (any parse) — cached
files are re-read (cheap text files; the curated set parses in ~40 ms).

`LoadedMibInfo.degraded` → Manage MIBs "degraded" badge. No new IPC
commands; `mib_loaded_list` serializes the extended struct.

### Out of scope

- Cross-module parent chains in the regex fallback (family pass covers
  well-formed files; the fallback stays file-local).
- ISO-2022 / UTF-16 / EBCDIC vendor files (windows-1252 covers the
  observed population; the lossy path keeps the rest out of the silent
  bucket by annotation).
- Reordering IMPORTS-cycle handling (delegated to mib-rs).

## Test plan

Seams: `FallbackExtractor::extract_from_file`, `MibRsLoader::load_file` /
`load_family`, `Resolver::load`/`build_tree`/`get_children`,
`Resolver::loaded_mibs`, and the Manage MIBs tree/row rendering.

- Fallback chain: vendor nesting → `1.3.6.1.4.1.<X>.1.2`; cycle →
  placeholder, no hang; repeated-name context uses the assignment's window;
  trailing comments stripped (STATUS/ACCESS clean); table `column_oids`
  populated.
- Resolver fixture: vendor-style family (forced through the fallback) →
  clean tree (no `.unknown.`/`.fallback.` rows in "other"), Unresolved node
  per MIB with the unresolvable names as children, table OIDs queryable
  (`resolve()` + `get_table_columns`).
- Encoding: windows-1252 file (0xE9 byte in DESCRIPTION) loads via loader
  and fallback with `encoding_fallback = "windows-1252"`; UTF-8 file
  records `None`.
- Family: two-module vendor pair (consumer IMPORTS from provider) —
  per-file pass degrades, family pass resolves (parent OIDs numeric,
  columns present); missing sibling → `degraded` + unresolved reference
  named in warnings; family merge wins only on improvement.
- Frontend: e2e row for the Manage MIBs badges pattern (menus-settings
  precedent); tree non-selectability asserted at the payload seam
  (sentinel OID contract), UI behavior by inspection.

## Risks and mitigations

- **Family pass cost on huge MIB trees** — bounded by the sniffed file set;
  runs only on set change; parse cost measured (~40 ms curated set).
- **mib-rs multi-module quirks** (duplicate module names across files) —
  last-writer-wins in `memory_modules`; duplicates already exist today via
  DUP-MIB fixtures; family pass must not crash on them (test).
- **windows-1252 mojibake on genuine UTF-8-with-BOM** — BOM-prefixed UTF-8
  is detected by the strict path (BOM stripped); genuine Latin-1 decoded as
  windows-1252 is the intended behavior.
- **Unresolved grouping hides nodes users want visible** — grouping keeps
  them in the tree (named, badged) and in search; only the *row-as-queryable*
  affordance is removed.

## Definition of done

Ticket 17 and 18 acceptance boxes check off; `cargo test --workspace
--all-features`, `tsc --noEmit`, `svelte-check --threshold warning` green;
curated MIB set fixture test (`test_mibs.rs`) unchanged in outcome; System
Log shows named warnings for degraded modules.

## Open questions

- Should Degraded modules join the MIBPanel banner (today: fallback-only)?
  Likely yes as a follow-up; the badge + warning carry it for now.
- Should `search()` skip Unresolved nodes? They're name-searchable today;
  keep, since selection from search hits the same dead end as the tree did —
  the tree fix removes the affordance, search parity is a follow-up.

## Implementation notes (2026-12-13)

Shipped on `feat/vendor-mib-loading`; deltas from the plan above:

- **Repeated-name context**: implemented as precise block-range attribution
  (`FileSymbols` attributes an OBJECT-TYPE's `::=` assignment by the block's
  byte range), not the ticket's `text_before` last-occurrence heuristic —
  same symptom fixed, exact mechanism instead of a text window.
- **Unresolved grouping**: sentinel tree node `__unresolved__:<MIB>` (one per
  MIB, like `__other__`), served by `get_children`. `TreeNode.svelte` treats
  `__`-prefixed and `.unknown.`/`.fallback.` OIDs as non-selectable, dimmed,
  badged; the node stays name-searchable.
- **Family pass scheduling**: `scan_and_parse` runs it only when the file set
  changes (parsed > 0, or present ≠ cache stamps, so deletions re-run it too);
  results ride the `LoadPlan` and are cached on the resolver. Cost: one extra
  full parse of the file set per change.
- **Degraded set**: derived from `FamilyLoad::unresolved`'s module names, not
  a per-file flag — the family pass is the only resolver of cross-module
  references, so it owns the verdict.
- **Encoding**: shared `read_mib_text` helper (strict UTF-8, then
  windows-1252 lossy) used by both parsers; recorded per file, surfaced as
  `encodingFallback`.

### Review round (2026-12-13, pre-merge)

Findings from the PR review, and what shipped:

- **BOM stripping is implemented, not assumed.** The risk section above
  claimed "BOM-prefixed UTF-8 is detected by the strict path"; the strict
  path accepts a BOM (it is valid UTF-8) and hands `U+FEFF` to the parsers,
  and mib-rs's lexer rejects it — a BOM-prefixed export landed on the regex
  fallback. `read_mib_text` now strips the leading BOM, tested.
- **Deterministic family merge.** `FamilyLoad::results` is a `BTreeMap`: the
  index merge iterates it, so a duplicate OID across two modules resolves to
  the same winner on every rebuild (the `rebuild_indexes` contract).
- **Family merge is unconditional** — a deliberate deviation from "replace
  the per-file result when it yields more nodes". Node count is a weak proxy
  (a permissive family parse can win on volume, not quality); family nodes
  come from the same extractor with strictly more context. The duplicate
  module-name case this leaves open is pinned by a test: one text per module
  name, path order, stable across loads.
- **Diagnostics stay silent in the family pass** (the spec said non-silent):
  a large vendor set produces thousands of diagnostics and the System Log is
  user-facing. In their place, the modules that produced no family result
  are named in one warning — they keep their per-file load.
- **`__`-prefixed rows are non-selectable**, not just `__unresolved__:` —
  which also removes the pre-existing `__other__` "Invalid OID" dead end.
- **Symbol-table hygiene**: clause words (`STATUS current`) are no longer
  captured as assignment names inside blocks that own their `::=`, and the
  chain walk matches parent names case-insensitively, like the direct
  lookup.
- **One warning per encoding fallback**: the family pass re-reads files
  quietly; the per-file pass owns the annotation.
- **Unresolved grouping is O(nodes)** per tree build: placeholders are
  bucketed by MIB in the derived snapshot instead of a full index scan per
  group.
