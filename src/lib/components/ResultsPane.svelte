<script lang="ts">
  import { ArrowDown, ArrowUp, Binary, Pencil, RotateCw, Trash2, TriangleAlert, X } from "lucide-svelte";
  import { S, clearResults, requestTreeReveal } from "$lib/stores.svelte";
  import type { VariableBinding, SnmpValue, ResultSet, TreeNode, TableResult, TableRowData, TableCell, TableIndexColumn, ResultRow, MibNodeDetails } from "$lib/types";
  import { hexDumpLines, interpretBytes, interpretationLabel, asn1TypeCodeText, cappedDump } from "$lib/hexdump";
  import type { ExportFormat } from "$lib/export";
  import * as exportMod from "$lib/export";
  import { saveToFile, mibNodeDetails } from "$lib/tauriCommands";
  import { loadColumnSelection, saveColumnSelection } from "$lib/tableColumns";
  import { isWritable, isConfirmedWritable, setDetailsFor } from "$lib/setLogic";
  import { pluralize } from "$lib/format";
  import { baseOidForTree } from "$lib/treeSearch";
  import { Virtualizer } from "virtua/svelte";

  let bindings = $derived(S.executionBindings);
  let results = $derived(S.executionResults);
  let progress = $derived(S.walkProgress);
  let tableResult = $derived(S.tableResult);

  // Get Subtree result — a local MIB query, rendered as its own flat view.
  let subtreeNodes = $derived(S.subtreeNodes);
  let isSubtreeView = $derived(subtreeNodes !== null);

  let exportMenuOpen = $state(false);

  let filterText = $state("");
  let sortColumn: "oid" | "value" | "type" = $state("oid");
  let sortAsc = $state(true);

  let showResolvedNames = $state(true);
  // Raw mode: byte values render as a Wireshark-style hex + ASCII dump, and
  // scalars show their wire encoding alongside the decoded value.
  let showRaw = $state(false);
  /** Inline dumps are capped; longer values continue in the inspector. */
  const RAW_DUMP_MAX_ROWS = 16;

  const COL_MIN_OID = 100;
  const COL_MAX_OID = 500;
  const COL_MIN_TYPE = 70;
  const COL_MAX_TYPE = 200;

  let colOid = $state(180);
  let colType = $state(90);

  function saveColWidths() {
    try {
      localStorage.setItem("scout-results-col-widths", JSON.stringify({ colOid, colType }));
    } catch {}
  }

  function loadColWidths() {
    try {
      const saved = JSON.parse(localStorage.getItem("scout-results-col-widths") || "null");
      if (saved?.colOid) colOid = Math.max(COL_MIN_OID, Math.min(COL_MAX_OID, saved.colOid));
      if (saved?.colType) colType = Math.max(COL_MIN_TYPE, Math.min(COL_MAX_TYPE, saved.colType));
    } catch {}
  }
  loadColWidths();

  $effect(() => {
    saveColWidths();
  });

  let draggingDivider = $state(false);
  let dragStartX = 0;
  let dragStartColOid = 0;
  let dragStartColType = 0;

  function onDivider1MouseDown(e: MouseEvent) {
    e.preventDefault();
    e.stopPropagation();
    draggingDivider = true;
    dragStartX = e.clientX;
    dragStartColOid = colOid;
    document.addEventListener("mousemove", onDividerMouseMove);
    document.addEventListener("mouseup", onDividerMouseUp);
  }

  function onDivider2MouseDown(e: MouseEvent) {
    e.preventDefault();
    e.stopPropagation();
    draggingDivider = true;
    dragStartX = e.clientX;
    dragStartColType = colType;
    document.addEventListener("mousemove", onDividerMouseMove2);
    document.addEventListener("mouseup", onDividerMouseUp);
  }

  function onDividerMouseMove(e: MouseEvent) {
    if (!draggingDivider) return;
    const newOid = Math.max(COL_MIN_OID, Math.min(COL_MAX_OID, dragStartColOid + (e.clientX - dragStartX)));
    colOid = newOid;
  }

  function onDividerMouseMove2(e: MouseEvent) {
    if (!draggingDivider) return;
    const newType = Math.max(COL_MIN_TYPE, Math.min(COL_MAX_TYPE, dragStartColType + (e.clientX - dragStartX)));
    colType = newType;
  }

  function onDividerMouseUp() {
    draggingDivider = false;
    document.removeEventListener("mousemove", onDividerMouseMove);
    document.removeEventListener("mousemove", onDividerMouseMove2);
    document.removeEventListener("mouseup", onDividerMouseUp);
  }

  const divider1Left = $derived(colOid + 2);
  const divider2Left = $derived(`calc(100% - ${colType}px - 2px)`);

  function resolveOidName(oid: string): { displayName: string; fullPath: string } {
    const parts = oid.split(".");
    for (let i = parts.length; i > 1; i--) {
      const prefix = parts.slice(0, i).join(".");
      if (S.oidNameMap.has(prefix)) {
        const suffix = parts.slice(i).join(".");
        const baseName = S.oidNameMap.get(prefix)!;
        return {
          displayName: suffix ? `${baseName}.${suffix}` : baseName,
          fullPath: oid,
        };
      }
    }
    return { displayName: oid, fullPath: oid };
  }


  function typeLabel(v: SnmpValue): string {
    if (v === "Null") return "NULL";
    if (typeof v !== "object" || v === null) return "UNKNOWN";
    if ("Integer" in v) return "INTEGER";
    if ("Unsigned" in v) return "UNSIGNED32";
    if ("Counter32" in v) return "COUNTER32";
    if ("Counter64" in v) return "COUNTER64";
    if ("OctetString" in v) return "OCTET STRING";
    if ("ObjectIdentifier" in v) return "OBJECT IDENTIFIER";
    if ("IpAddress" in v) return "IPADDRESS";
    if ("TimeTicks" in v) return "TIMETICKS";
    if ("TruthValue" in v) return "TRUTHVALUE";
    if ("Raw" in v) return "RAW";
    return "UNKNOWN";
  }

  // Per-binding display mapping, cached: a streamed walk appends bindings in
  // batches, and re-mapping every row every batch is O(n²) over the walk.
  // The mapping is a pure function of the binding object, so a WeakMap keyed
  // by it stays valid for appends and in-place replacements (a replaced
  // binding is a new object → a miss → re-mapped). The cache is rebuilt when
  // oidNameMap is replaced (MIBs (re)loaded) or the result set is cleared.
  let rowCache = new WeakMap<VariableBinding, ResultRow>();
  // Identity of the oidNameMap the cache was built against (MIBs (re)load
  // replaces the Map, so a change here invalidates every cached row).
  let rowCacheNameMap: Map<string, string> | null = null;
  function mapBinding(b: VariableBinding): ResultRow {
    const resolved = resolveOidName(b.oid);
    return {
      oid: b.oid,
      displayName: resolved.displayName,
      fullPath: resolved.fullPath,
      type: typeLabel(b.value),
      value: exportMod.valueDisplay(b.value),
      warning: !!b.warning,
      setEcho: !!b.setEcho,
      snmpValue: b.value,
    };
  }
  let rows = $derived((() => {
    const nameMap = S.oidNameMap;
    if (nameMap !== rowCacheNameMap) {
      rowCacheNameMap = nameMap;
      rowCache = new WeakMap();
    }
    const n = bindings.length;
    const r = new Array<ResultRow>(n);
    for (let i = 0; i < n; i++) {
      const b = bindings[i];
      let row = rowCache.get(b);
      if (!row) {
        row = mapBinding(b);
        rowCache.set(b, row);
      }
      r[i] = row;
    }
    return r;
  })());
  // A new result set (or clear) starts with fresh bindings; drop the cache so
  // reused OIDs from a previous run are re-mapped.
  $effect(() => {
    void results;
    void tableResult;
    rowCache = new WeakMap();
    rowCacheNameMap = null;
  });

  // The needle must be lowercased too — the haystacks are, so a mixed-case
  // query like "sysDescr" would otherwise never match.
  let filterLower = $derived(filterText.toLowerCase());

  let filteredRows = $derived(filterText
    ? rows.filter((r: ResultRow) =>
        r.oid.toLowerCase().includes(filterLower) ||
        r.displayName.toLowerCase().includes(filterLower) ||
        r.fullPath.toLowerCase().includes(filterLower) ||
        r.type.toLowerCase().includes(filterLower) ||
        r.value.toLowerCase().includes(filterLower),
      )
    : rows);

  let filteredSubtreeNodes = $derived(
    filterText
      ? (subtreeNodes ?? []).filter(
          (n) => n.name.toLowerCase().includes(filterLower) || n.oid.toLowerCase().includes(filterLower),
        )
      : (subtreeNodes ?? []),
  );

  let sortedRows = $derived((() => {
    const arr = filteredRows;
    const col = sortColumn;
    const asc = sortAsc;
    // Fast path: skip the O(n log n) sort when the array is already in the
    // requested order. A walk appends rows in OID order, so the default
    // (ascending OID) sort is a no-op — this keeps streaming batches cheap
    // instead of re-sorting the whole set on every batch.
    let inOrder = true;
    for (let i = 1; i < arr.length; i++) {
      const a = arr[i - 1][col];
      const b = arr[i][col];
      if (asc ? b < a : a < b) {
        inOrder = false;
        break;
      }
    }
    if (inOrder) return arr;
    return [...arr].sort((x, y) => {
      const aVal = x[col];
      const bVal = y[col];
      const cmp = aVal < bVal ? -1 : aVal > bVal ? 1 : 0;
      return asc ? cmp : -cmp;
    });
  })());

  function toggleSort(col: "oid" | "value" | "type") {
    if (sortColumn === col) {
      sortAsc = !sortAsc;
    } else {
      sortColumn = col;
      sortAsc = true;
    }
  }

  // ── Inspector integration ──────────────────────────────────────────────────
  // Clicking a Variable Binding in the flat list, or a cell in the grid,
  // points the Inspector at that OID and hands it the live value.

  function selectResultRow(row: ResultRow) {
    S.inspectorOid = row.fullPath;
    S.inspectorValue = exportMod.inspectorValueOf(row.snmpValue);
  }

  // Subtree rows carry no live value — a click only points the Inspector at
  // the node's metadata.
  function selectSubtreeNode(oid: string) {
    S.inspectorOid = oid;
    S.inspectorValue = null;
  }

  /** Sparse-gap stand-in (launch-beta/06): the backend omits missing cells
   * from a row's `cells` map, so absent keys render as missing. */
  const MISSING_CELL: TableCell = { missing: true };

  function selectGridCell(colOid: string, cell: TableCell) {
    S.inspectorOid = colOid;
    S.inspectorValue = cell.value ? exportMod.inspectorValueOf(cell.value.value) : null;
  }

  // ── Hex view modal ────────────────────────────────────────────────────────
  // Byte values can be opened in a full, uncapped hex dump: right-click a
  // value cell (flat row or grid cell), or follow the "… more bytes" hint
  // when a raw-mode inline dump overflows its cap.

  function openHexView(oid: string, displayName: string, value: SnmpValue) {
    S.hexViewTarget = { oid, displayName, value };
  }

  // A Set row carries the agent's echo. Re-reading is TargetBar's job (it
  // owns the target config and the connection marking), so the row raises a
  // request and the seq makes repeated reads of the same OID distinct.
  let rereadSeq = 0;
  function requestReread(oid: string, name: string) {
    S.rereadRequest = { oid, name, seq: ++rereadSeq };
  }

  // ── Writability resolution (Set affordances) ───────────────────────────────
  // Resolved lazily per distinct base OID and cached for the lifetime of the
  // Result Set: a 500-row walk of one table costs one lookup per column, not
  // per row. A new run nulls `results`/`tableResult`, which resets the cache;
  // a Set merge mutates bindings in place and keeps it.

  let nodeDetailsCache = $state(new Map<string, MibNodeDetails | null>());
  let resolvingOids = new Set<string>();

  $effect(() => {
    void results;
    void tableResult;
    nodeDetailsCache = new Map();
    resolvingOids.clear();
  });

  /** The base OID of an instance: the longest prefix that is a key in oidNameMap
   *  (falls back to the instance OID itself when nothing on the path is known). */
  function baseOidFor(instanceOid: string): string {
    return baseOidForTree(instanceOid, S.oidNameMap) ?? instanceOid;
  }

  function resolveWritability(base: string) {
    if (resolvingOids.has(base)) return;
    resolvingOids.add(base);
    mibNodeDetails(base)
      .then((d) => {
        // Reassign, don't mutate: in-place Map.set() is not tracked by this
        // Svelte version's reactivity, so the pencils would never render.
        const next = new Map(nodeDetailsCache);
        next.set(base, d);
        nodeDetailsCache = next;
      })
      .catch((err) => {
        console.error("Writability lookup failed:", err);
        const next = new Map(nodeDetailsCache);
        next.set(base, null);
        nodeDetailsCache = next;
      })
      .finally(() => {
        resolvingOids.delete(base);
      });
  }

  /** true = confirmed writable, false = confirmed non-writable,
   *  null = unknown or still unresolved. */
  function writableStateFor(instanceOid: string): boolean | null {
    const base = baseOidFor(instanceOid);
    if (!nodeDetailsCache.has(base)) {
      resolveWritability(base);
      return null;
    }
    const d = nodeDetailsCache.get(base)!;
    if (!d) return null;
    if (isConfirmedWritable(d.access)) return true;
    if (!isWritable(d.access)) return false;
    return null;
  }

  function openSetValueForValue(oid: string, displayName: string, value: SnmpValue) {
    const base = baseOidFor(oid);
    S.setValueTarget = {
      oid,
      name: displayName,
      details: setDetailsFor(oid, nodeDetailsCache.get(base) ?? null),
      currentValue: exportMod.valueDisplay(value),
      currentRaw: value,
    };
  }

  /** Right-click on a value cell — "Set value…" (unless confirmed non-writable)
   *  and Hex View for byte values. Non-byte values with no Set option leave
   *  the browser default in place. */
  function onValueContextMenu(e: MouseEvent, oid: string, displayName: string, value: SnmpValue | undefined) {
    if (!value) return;
    const writable = writableStateFor(oid);
    if (!exportMod.isByteValue(value) && writable === false) return;
    e.preventDefault();
    e.stopPropagation();
    S.contextMenuTarget = { kind: "value", oid, displayName, value, writable, x: e.clientX, y: e.clientY };
  }

  /** The tree row a result OID maps to: baseOidFor's longest prefix, verified
   *  to be indexed (it falls back to the full OID when nothing on the path is
   *  in a loaded MIB — that has no tree row). */
  function treeBaseOid(oid: string): string | null {
    const base = baseOidFor(oid);
    return S.oidNameMap.has(base) ? base : null;
  }

  /** Double-click (and the menu's Reveal item): open the tree if needed and
   *  reveal the base node. Results rows never change the tree selection —
   *  selection drives the Go target, this is navigation only. */
  function revealResultInTree(oid: string): void {
    const base = treeBaseOid(oid);
    if (!base) {
      S.statusText = "Not in any loaded MIB";
      return;
    }
    if (!S.mibPanelOpen) S.mibPanelOpen = true;
    requestTreeReveal(base);
  }

  function onRowDblclick(e: MouseEvent, oid: string): void {
    e.preventDefault();
    revealResultInTree(oid);
  }

  /** Row right-click. Always owned by the app — leaking through shows
   *  WebKitGTK's dev-build menu (Back/Reload/Inspect). The value cell keeps
   *  its own richer handler (it stops propagation). */
  function onRowContextMenu(e: MouseEvent, oid: string, displayName: string, value?: SnmpValue): void {
    e.preventDefault();
    e.stopPropagation();
    S.contextMenuTarget = {
      kind: "row",
      oid,
      displayName,
      baseOid: treeBaseOid(oid),
      value,
      writable: value ? writableStateFor(oid) : null,
      x: e.clientX,
      y: e.clientY,
    };
  }

  let hasWarnings = $derived(results?.warnings && results.warnings.length > 0);
  let isPartial = $derived(results?.partial || false);
  // The warnings banner can be dismissed with its X; the "partial results"
  // badge reopens it. A new result set resets the dismissal.
  let warningsDismissed = $state(false);
  $effect(() => {
    void results;
    warningsDismissed = false;
  });
  function showWarnings() {
    warningsDismissed = false;
  }

  // A table result is always rendered as the grid — there is no alternative
  // presentation for it.
  let isGridView = $derived(!!tableResult);
  $effect(() => {
    if (tableResult) {
      columnsOpen = false;
      gridSortKey = null;
      gridSortDir = 1;
      gridColWidths = {};
      selectedColumns = loadColumnSelection(tableResult.table_oid, tableResult.columns);
      expandedCells = new Set();
    }
  });
  let tableInfo = $derived(S.tableInfo);
  let gridColumns = $derived(tableResult?.columns || []);
  let gridRows = $derived(tableResult?.rows || []);
  let gridMissingCells = $derived(tableResult?.missing_cells || 0);

  function columnName(oid: string): string {
    const baseName = S.oidNameMap.get(oid) || oid.split(".").pop() || oid;
    return baseName;
  }

  // ── Per-component index columns ────────────────────────────────────────────
  // Rendered when the table has INDEX metadata and the engine decoded the row
  // suffixes. Otherwise a single raw "Instance" column is shown (fallback).
  let gridIndexCols: TableIndexColumn[] = $derived(tableInfo?.indexColumns ?? []);
  let hasDecodedIndexes = $derived(
    gridIndexCols.length > 0 && gridRows.some((r) => r.index_values.length > 0),
  );

  // ── Column selection (immediate display filter) ────────────────────────────
  // The run always fetches every column; toggling a checkbox shows or hides it
  // in the current grid right away. The selection persists per table and is
  // restored as the display state of the next run.
  let columnsOpen = $state(false);
  let selectedColumns = $state<string[]>([]);

  /** The full column set for the selection panel: metadata columns when
   *  available, else whatever the last run fetched. Once the engine decoded
   *  the row suffixes, the index components render as their own pinned
   *  columns, so they leave the selectable data set along with the grid: the
   *  panel's count and the rendered header are one truth (launch-beta/29). */
  let allSelectableColumns = $derived(
    (tableInfo && tableInfo.columnOids.length > 0 ? tableInfo.columnOids : gridColumns).filter(
      (c) => !hasDecodedIndexes || !isIndexColumn(c),
    ),
  );

  /** The selection as the grid applies it. The stored selection is the run's
   *  fetched set (and persisted per table), so it can name an index component;
   *  once the pinned column carries that component it is not a data column
   *  any more (launch-beta/29). Everything that renders or counts uses this, so
   *  the panel's master checkbox agrees with the header. */
  let selection = $derived(
    selectedColumns.filter((c) => !hasDecodedIndexes || !isIndexColumn(c)),
  );

  // What actually renders: fetched columns ∩ the applied selection. Without
  // the index filter the row repeats its own key: `1 | ifIndex 1 | ifDescr …`.
  // With the raw instance fallback (no decoded indexes) the data column is the
  // only place the value appears, so it stays.
  let visibleGridColumns = $derived(gridColumns.filter((c) => selection.includes(c)));

  function isIndexColumn(oid: string): boolean {
    return gridIndexCols.some((c) => c.oid === oid);
  }

  function toggleColumn(col: string) {
    const set = new Set(selectedColumns);
    if (set.has(col)) {
      set.delete(col);
    } else {
      set.add(col);
    }
    selectedColumns = [...set];
    if (tableResult) saveColumnSelection(tableResult.table_oid, selectedColumns);
  }

  // Master checkbox: checked = select all, unchecked = select none. With a
  // partial selection it renders indeterminate; clicking then selects all.
  let selectAllInput: HTMLInputElement | null = $state(null);
  function setAllColumns() {
    const total = allSelectableColumns.length;
    selectedColumns = selection.length === total && total > 0 ? [] : [...allSelectableColumns];
    if (tableResult) saveColumnSelection(tableResult.table_oid, selectedColumns);
  }
  $effect(() => {
    const total = allSelectableColumns.length;
    const sel = selection.length;
    if (selectAllInput) selectAllInput.indeterminate = sel > 0 && sel < total;
  });

  // ── Column resizing (drag a header's right edge; session-scoped) ───────────
  const MIN_COL_W = 48;
  let gridColWidths = $state<Record<string, number>>({});

  function colWidth(key: string, fallback: number): number {
    return gridColWidths[key] ?? fallback;
  }

  /** Fixed-width style for columns that always have a width (identity group). */
  function widthCss(key: string, fallback: number): string {
    const w = colWidth(key, fallback);
    return `width: ${w}px; min-width: ${w}px; max-width: ${w}px;`;
  }

  /** Min-width style for the idx columns (D5): content can stretch the
      column past the default, so long names stop clipping; a user's drag
      width becomes the floor. The instance column keeps the fixed widthCss. */
  function minWidthCss(key: string, fallback: number): string {
    const w = colWidth(key, fallback);
    return `min-width: ${w}px;`;
  }

  /** Width style for data columns — auto until the user drags them. */
  function overrideCss(key: string): string {
    const w = gridColWidths[key];
    return w ? `width: ${w}px; min-width: ${w}px; max-width: ${w}px;` : "";
  }

  function startColResize(e: MouseEvent, key: string) {
    e.preventDefault();
    e.stopPropagation();
    const th = (e.currentTarget as HTMLElement).closest("th");
    const startX = e.clientX;
    const startW = gridColWidths[key] ?? Math.round(th?.getBoundingClientRect().width ?? 0);
    if (startW <= 0) return;
    function onMove(ev: MouseEvent) {
      gridColWidths[key] = Math.max(MIN_COL_W, startW + ev.clientX - startX);
    }
    function onUp() {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      // The final width only lands in the DOM after this frame — re-measure
      // which cells now clamp so click-to-expand works right away.
      requestAnimationFrame(() => measureValueOverflow());
    }
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  }

  // ── Value wrapping / expansion ─────────────────────────────────────────────
  // Value cells wrap instead of truncating. Content taller than three lines is
  // clamped (.value-clamp) until the user clicks the cell to expand it; a
  // second click collapses it again. The click still selects the row/cell in
  // the Inspector — the handler on the row (flat view) or td (grid) fires as
  // usual, so one click does both.

  let expandedCells = $state<Set<string>>(new Set());
  let overflowingCells = $state<Set<string>>(new Set());
  let resultsBodyEl: HTMLDivElement | null = $state(null);
  // The flat view's sticky header, whose height offsets the virtualized rows
  // inside the shared scroll container (Virtualizer's startMargin).
  let flatHeaderEl: HTMLDivElement | null = $state(null);
  // Raw mode: rows stretch to fit their hex dumps; the pane (and the header's
  // flex-1 column) must be as wide as the widest visible row.
  let rawPaneMinWidth = $state(0);

  function gridCellKey(instanceId: string, colOid: string): string {
    return `${instanceId}|${colOid}`;
  }

  function toggleCellExpanded(key: string) {
    const next = new Set(expandedCells);
    if (next.has(key)) next.delete(key);
    else next.add(key);
    expandedCells = next;
  }

  /** Flat-view value cell click: toggles expansion for clamped cells.
   *  Non-clamped and raw-mode cells fall through to the row handler, which
   *  selects the row in the Inspector exactly as before. */
  function onFlatValueClick(row: ResultRow) {
    if (showRaw || !overflowingCells.has(row.oid)) return;
    toggleCellExpanded(row.oid);
  }

  /** Grid value cell click: toggles expansion for clamped cells. The td's own
   *  handler still fires and inspects the cell as before. */
  function onGridValueClick(instanceId: string, colOid: string) {
    const key = gridCellKey(instanceId, colOid);
    if (!overflowingCells.has(key)) return;
    toggleCellExpanded(key);
  }

  /** A clamped span reports its full content height in scrollHeight and the
   *  clamped box height in clientHeight (verified on WebKitGTK). */
  function measureValueOverflow() {
    const next = new Set<string>();
    document.querySelectorAll<HTMLElement>("[data-value-clamp-target]").forEach((el) => {
      const key = el.dataset.valueClampTarget!;
      // An expanded cell measures unclamped (scrollHeight == clientHeight) but
      // still "overflows" in the clamped sense — keep its flag so a second
      // click collapses it (the clamp class tracks expandedCells, not this set).
      if (expandedCells.has(key) || el.scrollHeight > el.clientHeight + 1) next.add(key);
    });
    let changed = next.size !== overflowingCells.size;
    if (!changed) {
      for (const k of next) {
        if (!overflowingCells.has(k)) {
          changed = true;
          break;
        }
      }
    }
    if (changed) overflowingCells = next;
    // Raw-mode rows stretch to fit their hex dumps. Only the visible window
    // is mounted, and the dump's hex line is a constant width, so the widest
    // visible row is the pane's required width.
    if (showRaw && !isGridView) {
      let max = 0;
      for (const el of document.querySelectorAll<HTMLElement>("[data-testid='result-row']")) {
        max = Math.max(max, el.scrollWidth);
      }
      if (max !== rawPaneMinWidth) rawPaneMinWidth = max;
    } else if (rawPaneMinWidth !== 0) {
      rawPaneMinWidth = 0;
    }
  }

  // Re-measure when the rendered content or the fixed column widths change.
  // Grid column resizes are handled separately (on drag end) so that dragging
  // does not force a full reflow of every visible cell per mouse-move.
  $effect(() => {
    void sortedRows;
    void visibleGridColumns;
    void visibleCount;
    void colOid;
    void colType;
    void showRaw;
    void isGridView;
    if (isGridView || bindings.length > 0) measureValueOverflow();
  });

  // Pane-width changes (MIB panel drag, window resize) reflow value cells
  // without changing any of the state above — watch the scroll container.
  $effect(() => {
    if (!resultsBodyEl || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => measureValueOverflow());
    ro.observe(resultsBodyEl);
    return () => ro.disconnect();
  });

  // The virtualizer mounts rows asynchronously (driver observe is deferred via
  // tick, then a ResizeObserver callback computes the first range), so the
  // synchronous measurement above runs before the value spans exist and finds
  // nothing. Re-measure whenever the mounted row set actually changes (initial
  // mount, scroll) so click-to-expand works on every visible clamped cell.
  $effect(() => {
    if (!resultsBodyEl || typeof MutationObserver === "undefined") return;
    let scheduled = false;
    const mo = new MutationObserver(() => {
      if (scheduled) return;
      scheduled = true;
      requestAnimationFrame(() => {
        scheduled = false;
        measureValueOverflow();
      });
    });
    mo.observe(resultsBodyEl, { childList: true, subtree: true });
    return () => mo.disconnect();
  });

  // A new result set starts with every cell collapsed.
  $effect(() => {
    void results;
    expandedCells = new Set();
  });

  // ── Grid sorting (per-column, numeric-aware; default is walk order) ───────
  type GridSortKey = string; // "instance" | `idx:${i}` | column OID
  let gridSortKey: GridSortKey | null = $state(null);
  let gridSortDir: 1 | -1 = $state(1);

  function toggleGridSort(key: GridSortKey) {
    if (gridSortKey !== key) {
      gridSortKey = key;
      gridSortDir = 1;
    } else if (gridSortDir === 1) {
      gridSortDir = -1;
    } else {
      // Third click restores walk order.
      gridSortKey = null;
      gridSortDir = 1;
    }
  }

  function snmpNumeric(v: SnmpValue): number | null {
    if (v === "Null" || typeof v !== "object" || v === null) return null;
    if ("Integer" in v) return v.Integer;
    if ("Unsigned" in v) return v.Unsigned;
    if ("Counter32" in v) return v.Counter32;
    if ("Counter64" in v) return Number(v.Counter64);
    if ("TimeTicks" in v) return v.TimeTicks;
    return null;
  }

  function gridCellParts(row: TableRowData, key: GridSortKey): { text: string; numeric: number | null } {
    if (key === "instance") {
      return { text: row.instance_id, numeric: /^\d+$/.test(row.instance_id) ? Number(row.instance_id) : null };
    }
    if (key.startsWith("idx:")) {
      const t = row.index_values[Number(key.slice(4))] ?? "";
      return { text: t, numeric: /^\d+$/.test(t) ? Number(t) : null };
    }
    const cell = row.cells[key];
    if (!cell?.value) return { text: "", numeric: null };
    return { text: exportMod.valueDisplay(cell.value.value), numeric: snmpNumeric(cell.value.value) };
  }

  // ── Filtering + sorting + chunked rendering ────────────────────────────────
  let filteredGridRows = $derived(filterText
    ? gridRows.filter((r: TableRowData) => {
        const instMatch = r.instance_id.toLowerCase().includes(filterLower);
        if (instMatch) return true;
        for (const v of r.index_values) {
          if (v !== null && v.toLowerCase().includes(filterLower)) return true;
        }
        for (const cell of Object.values(r.cells)) {
          if (cell.value && exportMod.valueDisplay(cell.value.value).toLowerCase().includes(filterLower)) {
            return true;
          }
        }
        return false;
      })
    : gridRows);

  let sortedGridRows = $derived(
    gridSortKey === null
      ? filteredGridRows // walk order (stable)
      : [...filteredGridRows].sort((a, b) => {
          const pa = gridCellParts(a, gridSortKey!);
          const pb = gridCellParts(b, gridSortKey!);
          const cmp =
            pa.numeric !== null && pb.numeric !== null
              ? pa.numeric - pb.numeric
              : pa.text < pb.text
                ? -1
                : pa.text > pb.text
                  ? 1
                  : 0;
          return gridSortDir * cmp;
        }),
  );

  // Row-cap rendering: show CHUNK rows, append more when the sentinel scrolls
  // into view. The footer always reports the true total.
  const GRID_CHUNK = 500;
  let visibleCount = $state(GRID_CHUNK);
  $effect(() => {
    void sortedGridRows.length;
    visibleCount = GRID_CHUNK;
  });
  let visibleGridRows = $derived(sortedGridRows.slice(0, visibleCount));

  // Footer suffix as a plain expression (not an {#if} block): Svelte trims
  // whitespace at block boundaries, which would glue "(N match filter)" onto
  // "rows".
  let gridFilterSuffix = $derived(
    filterText && sortedGridRows.length !== tableResult?.total_rows
      ? ` (${sortedGridRows.length} match filter)`
      : "",
  );

  let sentinelEl: HTMLDivElement | null = $state(null);
  $effect(() => {
    if (!isGridView || !sentinelEl) return;
    if (typeof IntersectionObserver === "undefined") {
      visibleCount = Number.MAX_SAFE_INTEGER; // no chunking without IO support
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) visibleCount += GRID_CHUNK;
      },
      { threshold: 0 },
    );
    observer.observe(sentinelEl);
    return () => observer.disconnect();
  });

  // Sticky left offsets for the row-identity column group (# + index columns,
  // or # + Instance in raw mode). Offsets follow each column's current width —
  // the default until the user drags a header.
  const HASH_W = 40;
  const IDX_W = 96;
  const INST_W = 120;

  // D5: idx columns are min-width only, so a long header name
  // (ifPhysAddress) stretches them past the 96 px default. The offsets must
  // track the rendered width, not the default, or the frozen group overlaps
  // its neighbour.
  let measuredIdWidths = $state<Record<string, number>>({});

  function idColWidth(key: string, fallback: number): number {
    return measuredIdWidths[key] ?? colWidth(key, fallback);
  }

  function stickyLeft(i: number): string {
    // i = 1 is the first identity column after "#".
    let left = HASH_W;
    for (let k = 1; k < i; k++) {
      left += hasDecodedIndexes ? idColWidth(`idx:${k - 1}`, IDX_W) : INST_W;
    }
    return `${left}px`;
  }

  let fontsReady = $state(false);
  $effect(() => {
    // The mono face loads async; the swap changes idx-column widths, so
    // re-measure once the fonts settle.
    void document.fonts?.ready.then(() => (fontsReady = true));
  });

  $effect(() => {
    if (!isGridView || !resultsBodyEl) return;
    // Reading these registers the effect against everything that can change
    // an idx column's rendered width: row data, the sort arrow, user drag
    // widths, and the font load. The measurement is stable — a column's width
    // depends on its content and min-width, never on the offset it feeds.
    void visibleGridRows.length;
    void gridSortKey;
    void fontsReady;
    const table = resultsBodyEl.querySelector("table[data-testid='grid-table']");
    if (!table) return;
    for (let i = 0; i < gridIndexCols.length; i++) {
      const key = `idx:${i}`;
      colWidth(key, IDX_W);
      const th = table.querySelector(`th[data-grid-col="${key}"]`);
      if (!th) continue;
      const w = Math.ceil(th.getBoundingClientRect().width);
      if (w > 0 && measuredIdWidths[key] !== w) measuredIdWidths[key] = w;
    }
  });

  async function handleExport(format: ExportFormat) {
    exportMenuOpen = false;
    try {
      await runExport(format);
    } catch (err) {
      // The export is this tool's deliverable: a failed write (disk full,
      // permissions, IPC error) is a visible failure, never an unhandled
      // rejection (launch-beta/10).
      S.statusText = `Export failed: ${err}`;
      console.error("Export failed:", err);
    }
  }

  async function runExport(format: ExportFormat) {
    if (isGridView && tableResult) {
      const nameOf = (oid: string) => columnName(oid);
      // Export what is on screen: the fetched result restricted to the
      // currently displayed columns.
      const visible = { ...tableResult, columns: visibleGridColumns };
      const content =
        format === "json"
          ? exportMod.gridToJson(visible, nameOf)
          : exportMod.gridDelimited(
              visible,
              gridIndexCols,
              nameOf,
              format === "csv" ? "," : "\t",
              format === "csv",
            );
      const name = tableInfo?.name || tableResult.table_oid.split(".").pop() || "table";
      await saveToFile(content, `${name}.${format}`);
      return;
    }

    if (bindings.length === 0) return;

    const rowsExport = exportMod.bindingsToRows(bindings, S.oidNameMap);
    let content: string;

    switch (format) {
      case "tsv":
        content = exportMod.formatTSV(rowsExport);
        break;
      case "json":
        content = exportMod.formatJSON(S.targetConfig, S.queryRootOid, rowsExport, results?.warnings);
        break;
      case "csv":
        content = exportMod.formatCSV(rowsExport);
        break;
    }

    const filename = exportMod.defaultFilename(S.targetConfig, S.queryRootOid, format);
    await saveToFile(content, filename);
  }

  function toggleExportMenu(e: MouseEvent) {
    e.stopPropagation();
    exportMenuOpen = !exportMenuOpen;
  }

  function hideExportOnOutsideClick(e: MouseEvent) {
    const target = e.target as HTMLElement;
    if (!target.closest("[data-export-menu]")) {
      exportMenuOpen = false;
    }
  }

  function clearAll() {
    clearResults();
    filterText = "";
    columnsOpen = false;
    gridSortKey = null;
    gridSortDir = 1;
    sortColumn = "oid";
    sortAsc = true;
  }

  $effect(() => {
    return () => onDividerMouseUp();
  });
</script>

<div class="flex flex-col flex-1 overflow-hidden">
  <div data-testid="results-header" class="px-4 py-3 text-sm font-medium text-base-content/60 bg-base-100 border-b border-base-300 flex items-center justify-between gap-3" onclick={(e) => { if (e.target === e.currentTarget) hideExportOnOutsideClick(e); }}>
    <span>Results</span>
    <div class="flex items-center gap-2">
      {#if progress}
        <span class="text-xs text-primary font-mono">{progress}</span>
      {/if}
      {#if isPartial}
        <button data-testid="partial-badge" class="badge badge-warning badge-sm gap-1 cursor-pointer hover:opacity-80" title="Show warnings" onclick={showWarnings}><TriangleAlert class="w-4 h-4" /> Partial Results</button>
      {/if}
      {#if bindings.length > 0 || isGridView}
        <div data-export-menu class="dropdown dropdown-end relative">
          <button data-testid="save-btn" class="btn btn-sm" onclick={toggleExportMenu}>Save Results</button>
          {#if exportMenuOpen}
            <ul class="absolute top-full right-0 menu menu-sm bg-base-100 rounded-box w-40 p-2 shadow-lg z-[1000] mt-1">
              <li><a onclick={() => handleExport("tsv")}>Save as TSV</a></li>
              <li><a onclick={() => handleExport("json")}>Save as JSON</a></li>
              <li><a onclick={() => handleExport("csv")}>Save as CSV</a></li>
            </ul>
          {/if}
        </div>
      {/if}
      {#if bindings.length > 0 || isGridView || isSubtreeView}
        <button data-testid="clear-btn" aria-label="Clear results" class="btn btn-sm btn-ghost" title="Clear results" onclick={clearAll}><Trash2 class="w-4 h-4" /></button>
        {#if !isGridView && !isSubtreeView}
          <!-- D2: the two display toggles join into one segmented control —
               two floating pills read as two unrelated buttons. Inactive
               segments are plain btn (ghost is transparent, which would
               erase the join's border); active is btn-active (teal fill). -->
          <div role="group" aria-label="Value display" class="join">
            <button data-testid="names-toggle" aria-pressed={!showResolvedNames} class="btn btn-sm join-item {showResolvedNames ? '' : 'btn-active'}" onclick={() => showResolvedNames = !showResolvedNames}>{showResolvedNames ? "MIB Names" : "Raw OIDs"}</button>
            <button data-testid="raw-toggle" aria-pressed={showRaw} title="Show values as raw bytes: hex + ASCII dump (byte values) and wire encoding (scalars)" class="btn btn-sm join-item {showRaw ? 'btn-active' : ''}" onclick={() => showRaw = !showRaw}>
              <Binary class="w-4 h-4 inline-block" /> Raw
            </button>
          </div>
        {/if}
      {/if}
      <input data-testid="filter-input" aria-label="Filter results" type="text" placeholder="Filter" class="input input-bordered input-sm w-40 font-mono" bind:value={filterText} />
    </div>
  </div>

  {#if hasWarnings && !warningsDismissed && results?.warnings}
    <div data-testid="warnings-banner" role="alert" class="alert alert-warning px-4 py-2 text-xs max-h-24 overflow-y-auto flex items-start gap-2">
      <div class="flex-1 min-w-0">
        {#each results.warnings as w}
          <div class="flex gap-1 items-start">
            <TriangleAlert class="w-4 h-4 shrink-0 mt-0.5" />
            <span class="font-semibold">{w.kind}</span>
            <span>: {w.message}</span>
            {#if w.oid}<span class="font-mono opacity-70">({w.oid})</span>{/if}
          </div>
        {/each}
      </div>
      <button data-testid="warnings-dismiss" aria-label="Dismiss warnings" title="Dismiss warnings" class="btn btn-ghost btn-xs shrink-0 -my-1" onclick={() => (warningsDismissed = true)}><X class="w-4 h-4" /></button>
    </div>
  {/if}

  {#if isGridView && tableResult}
    <div class="px-4 py-1 flex items-center gap-2 border-b border-base-300">
      <button data-testid="columns-btn" class="btn btn-sm btn-ghost" onclick={() => (columnsOpen = !columnsOpen)}>Columns…</button>
    </div>
    {#if columnsOpen}
      <div data-testid="columns-panel" class="px-4 py-2 border-b border-base-300 bg-base-100 max-h-60 overflow-y-auto">
        <p class="text-xs text-base-content/60 mb-1">Display columns — changes apply immediately.</p>
        <label title="Select or clear every column" class="flex items-center gap-2 py-1.5 mb-2 border-b border-base-300 cursor-pointer select-none">
          <input type="checkbox" bind:this={selectAllInput} data-testid="select-all-cols" checked={selection.length === allSelectableColumns.length && allSelectableColumns.length > 0} onchange={() => setAllColumns()} class="scale-125" />
          <span class="text-sm font-semibold">All columns</span>
        </label>
        {#each allSelectableColumns as col (col)}
          <label class="flex items-center gap-2 text-sm py-0.5 cursor-pointer">
            <input type="checkbox" checked={selection.includes(col)} onchange={() => toggleColumn(col)} />
            <span>{columnName(col)}</span>
            {#if isIndexColumn(col)}<span class="badge badge-xs badge-outline">index</span>{/if}
          </label>
        {/each}
      </div>
    {/if}
  {/if}

  <div
    data-testid="results-body"
    bind:this={resultsBodyEl}
    tabindex="0"
    aria-label="Results"
    class="flex-1 overflow-auto"
  >
    {#if isGridView}
      {#if filteredGridRows.length === 0 && gridRows.length === 0}
        <p class="text-base-content/60 text-sm text-center mt-12">No table data returned.</p>
      {:else if filteredGridRows.length === 0}
        <p class="text-base-content/60 text-sm text-center mt-8">No results match filter.</p>
      {:else}
        <!-- results-body is the scroll container so sticky top/left both work. -->
        <table data-testid="grid-table" class="table table-sm w-full min-w-max border-separate border-spacing-0">
          <!-- I2: sort arrows appear on the active column only — the ghost
               ArrowUpDown in every inactive header was half the grid header
               (up to 22 columns of noise that meant nothing until clicked). -->
          <thead>
            <tr>
              <th class="sticky top-0 left-0 z-30 bg-base-100 px-2 py-1.5 text-xs w-10 min-w-10 max-w-10">#</th>
              {#if hasDecodedIndexes}
                {#each gridIndexCols as col, i (col.oid)}
                  <th data-grid-col="idx:{i}" title={col.implied ? `${col.name} (implied)` : col.name} class="sticky top-0 z-30 bg-base-200 px-2 py-1.5 text-xs cursor-pointer select-none relative" style="left: {stickyLeft(i + 1)}px; {minWidthCss(`idx:${i}`, IDX_W)}" onclick={() => toggleGridSort(`idx:${i}`)}>
                    <span class="flex items-center gap-1">
                      <span class="truncate">{col.name}</span>
                      {#if gridSortKey === `idx:${i}`}{#if gridSortDir === 1}<ArrowUp class="w-4 h-4 shrink-0" />{:else}<ArrowDown class="w-4 h-4 shrink-0" />{/if}{/if}
                    </span>
                    <span class="col-resize-handle absolute top-0 right-0 h-full w-1.5 cursor-col-resize z-10 hover:bg-primary/60" onclick={(e) => e.stopPropagation()} onmousedown={(e) => startColResize(e, `idx:${i}`)}></span>
                  </th>
                {/each}
              {:else}
                <th data-grid-col="instance" class="sticky top-0 z-30 bg-base-100 px-2 py-1.5 text-xs cursor-pointer select-none relative" style="left: {stickyLeft(1)}px; {widthCss('instance', INST_W)}" onclick={() => toggleGridSort("instance")}>
                  <span class="flex items-center gap-1">
                    <span class="truncate">Instance</span>
                    {#if gridSortKey === "instance"}{#if gridSortDir === 1}<ArrowUp class="w-4 h-4 shrink-0" />{:else}<ArrowDown class="w-4 h-4 shrink-0" />{/if}{/if}
                  </span>
                  <span class="col-resize-handle absolute top-0 right-0 h-full w-1.5 cursor-col-resize z-10 hover:bg-primary/60" onclick={(e) => e.stopPropagation()} onmousedown={(e) => startColResize(e, "instance")}></span>
                </th>
              {/if}
              {#each visibleGridColumns as colOid (colOid)}
                <th
                  data-grid-col={colOid}
                  class="sticky top-0 z-20 px-2 py-1.5 text-xs cursor-pointer select-none relative"
                  class:bg-base-100={colOid !== S.inspectorOid}
                  class:inspector-col-selected={colOid === S.inspectorOid}
                  style="{overrideCss(colOid)}"
                  onclick={() => toggleGridSort(colOid)}
                >
                  <span class="flex items-center gap-1">
                    <span class="truncate">{columnName(colOid)}</span>
                    {#if gridSortKey === colOid}{#if gridSortDir === 1}<ArrowUp class="w-4 h-4 shrink-0" />{:else}<ArrowDown class="w-4 h-4 shrink-0" />{/if}{/if}
                  </span>
                  <span class="col-resize-handle absolute top-0 right-0 h-full w-1.5 cursor-col-resize z-10 hover:bg-primary/60" onclick={(e) => e.stopPropagation()} onmousedown={(e) => startColResize(e, colOid)}></span>
                </th>
              {/each}
            </tr>
          </thead>
          <tbody>
            {#each visibleGridRows as row, i (row.instance_id)}
              {@const rowOid = `${tableResult!.table_oid}.1.${row.instance_id}`}
              <tr
                title="Double-click to reveal in MIB Browser"
                ondblclick={(e) => onRowDblclick(e, rowOid)}
                oncontextmenu={(e) => onRowContextMenu(e, rowOid, `${columnName(tableResult!.table_oid)}.${row.instance_id}`)}
              >
                <td class="sticky left-0 z-10 bg-base-200 px-2 text-xs text-base-content/60 w-10 min-w-10 max-w-10">{i + 1}</td>
                {#if hasDecodedIndexes}
                  {#each row.index_values as val, i (i)}
                    <td class="sticky z-10 bg-base-200 px-2 font-mono text-13 truncate" style="left: {stickyLeft(i + 1)}px; {minWidthCss(`idx:${i}`, IDX_W)}" title={val === null ? "(implied)" : row.instance_id}>
                      {#if val === null}<span class="text-base-content/40 italic">—</span>{:else}{val}{/if}
                    </td>
                  {/each}
                {:else}
                  <td class="sticky z-10 bg-base-200 px-2 font-semibold font-mono text-13 truncate" style="left: {HASH_W}px; {widthCss('instance', INST_W)}" title={row.instance_id}>{row.instance_id}</td>
                {/if}
                {#each visibleGridColumns as colOid (colOid)}
                  {@const cell = row.cells[colOid] ?? MISSING_CELL}
                  {@const key = gridCellKey(row.instance_id, colOid)}
                    <td
                      class="px-2 font-mono text-13 cursor-pointer hover:bg-base-200/70 {cell.missing ? 'text-warning' : ''}"
                      data-grid-col={colOid}
                      class:inspector-col-selected={colOid === S.inspectorOid}
                      style="{overrideCss(colOid)}"
                      title="Click to inspect {columnName(colOid)}"
                      onclick={() => selectGridCell(colOid, cell)}
                      oncontextmenu={(e) => onValueContextMenu(e, colOid, `${columnName(colOid)}.${row.instance_id}`, cell.value?.value)}
                    >
                      <div class="flex items-start gap-1">
                        {#if cell.missing}
                          <span class="text-base-content/60 italic flex items-center gap-1">— missing <TriangleAlert class="w-4 h-4 shrink-0" /></span>
                        {:else if cell.value}
                          <!-- Auto-width columns size to their content and stay as
                               plain inline text; only user-resized (fixed-width)
                               columns wrap, clamped to three lines until clicked. -->
                          <span
                            data-value-clamp-target={key}
                            class="min-w-0 {gridColWidths[colOid] ? 'block break-all flex-1' : ''}{gridColWidths[colOid] && !expandedCells.has(key) ? ' value-clamp' : ''}{cell.value.setEcho ? ' text-warning' : ''}"
                            title={cell.value.setEcho
                              ? "The agent's Set echo. Not read back from the device."
                              : undefined}
                            onclick={() => onGridValueClick(row.instance_id, colOid)}
                          >{exportMod.valueDisplay(cell.value.value)}</span>
                        {:else}
                          <span class="text-base-content/60">\u2014</span>
                        {/if}
                        {#if cell.value}
                          {@const cellValue = cell.value}
                          {#if cellValue.setEcho}
                            <button
                              data-testid="grid-reread-btn"
                              aria-label="Re-read {columnName(colOid)}.{row.instance_id} from the device"
                              class="btn btn-ghost btn-xs shrink-0 -my-1"
                              title="Re-read the value from the device"
                              onclick={(e) => { e.stopPropagation(); requestReread(`${colOid}.${row.instance_id}`, `${columnName(colOid)}.${row.instance_id}`); }}
                            ><RotateCw class="w-4 h-4" /></button>
                          {/if}
                          {#if writableStateFor(`${colOid}.${row.instance_id}`) === true}
                            <button
                              data-testid="grid-set-pencil"
                              class="btn btn-ghost btn-xs shrink-0 -my-1"
                              title="Set value"
                              onclick={(e) => { e.stopPropagation(); openSetValueForValue(`${colOid}.${row.instance_id}`, `${columnName(colOid)}.${row.instance_id}`, cellValue.value); }}
                            >
                              <Pencil class="w-4 h-4" />
                            </button>
                          {/if}
                        {/if}
                      </div>
                    </td>
                {/each}
              </tr>
            {/each}
          </tbody>
        </table>
        {#if visibleGridRows.length < sortedGridRows.length}
          <div bind:this={sentinelEl} data-testid="grid-sentinel" class="h-8"></div>
        {/if}
      {/if}
    {:else if isSubtreeView}
      {#if (subtreeNodes ?? []).length === 0}
        <p data-testid="subtree-empty" class="text-base-content/60 text-sm text-center mt-12">No MIB nodes under this OID.</p>
      {:else if filteredSubtreeNodes.length === 0}
        <p class="text-base-content/60 text-sm text-center mt-8">No results match filter.</p>
      {:else}
        <div class="relative" style="min-width: max-content;">
          <!-- /60 (not /30): 3:1 AA for the UI boundary in the light theme. -->
          <div class="flex bg-base-200 border-b-2 border-base-content/60 sticky top-0 z-10 text-xs font-medium">
            <div class="px-2 py-1.5 truncate select-none" style="width: 240px; min-width: 240px; max-width: 240px;">Name</div>
            <div class="flex-1 min-w-70 px-2 py-1.5 truncate select-none">OID</div>
            <div class="px-2 py-1.5 truncate select-none" style="width: 140px; min-width: 140px; max-width: 140px;">Type</div>
          </div>

          {#each filteredSubtreeNodes as node (node.oid)}
            <div
              data-testid="subtree-row"
              class="flex border-b border-base-300 cursor-pointer hover:bg-base-200/70"
              class:inspector-selected={node.oid === S.inspectorOid}
              style="min-width: max-content;"
              title="Click to inspect {node.name}"
              onclick={() => selectSubtreeNode(node.oid)}
            >
              <div class="px-2 py-1 truncate text-13" style="width: 240px; min-width: 240px; max-width: 240px;" title="{node.name}">
                {node.name}
              </div>
              <div class="flex-1 min-w-70 px-2 py-1 font-mono text-13 truncate" title="{node.oid}">{node.oid}</div>
              <div class="px-2 py-1 font-mono text-13 text-base-content/60" style="width: 140px; min-width: 140px; max-width: 140px;">{node.syntaxType ?? ""}</div>
            </div>
          {/each}
        </div>
      {/if}
    {:else if sortedRows.length === 0 && bindings.length === 0}
      <p data-testid="results-placeholder" class="text-base-content/60 text-sm text-center mt-12">Select a MIB node and click Go to query the Target.</p>
    {:else if sortedRows.length === 0}
      <p class="text-base-content/60 text-sm text-center mt-8">No results match filter.</p>
    {:else}
      <!-- results-body (overflow-auto) remains the single scroll container
           (a nested scroller makes WebKitGTK register a phantom scrollable
           region over the area below, stealing mouse-wheel input); the
           Virtualizer renders only the visible row window into it. The sticky
           header stays in the same scroller, so raw-mode horizontal scroll
           moves it with the rows. -->
      <div class="relative" style="cursor: {draggingDivider ? 'col-resize' : ''}{showRaw ? ` min-width: ${rawPaneMinWidth}px;` : ''}">

        <div class="resize-divider absolute top-0 bottom-0 w-1.5 z-20 hover:bg-primary/50 transition-colors" style="left: {divider1Left}px;" onmousedown={onDivider1MouseDown}></div>
        <div class="resize-divider absolute top-0 bottom-0 w-1.5 z-20 hover:bg-primary/50 transition-colors" style="left: {divider2Left};" onmousedown={onDivider2MouseDown}></div>

        <!-- /60 (not /30): 3:1 AA for the UI boundary in the light theme.
             In raw mode rows must expand to fit their hex dumps; in normal
             mode values wrap, so rows stay at pane width (min-width:
             max-content would otherwise stretch a row to one full text line). -->
        <div bind:this={flatHeaderEl} class="flex bg-base-200 border-b-2 border-base-content/60 sticky top-0 z-10 text-xs font-medium" style="min-width: {showRaw ? 'max-content' : ''}">
          <div data-testid="sort-oid" class="cursor-pointer px-2 py-1.5 truncate select-none flex items-center gap-1" style="width: {colOid}px; min-width: {COL_MIN_OID}px; max-width: {COL_MAX_OID}px;" onclick={() => toggleSort("oid")}>
            <span class="truncate">OID</span>
            {#if sortColumn === "oid"}{#if sortAsc}<ArrowUp class="w-4 h-4 shrink-0" />{:else}<ArrowDown class="w-4 h-4 shrink-0" />{/if}{/if}
          </div>
          <div data-testid="sort-value" class="flex-1 min-w-30 cursor-pointer px-2 py-1.5 truncate select-none flex items-center gap-1" onclick={() => toggleSort("value")}>
            <span class="truncate">Value</span>
            {#if sortColumn === "value"}{#if sortAsc}<ArrowUp class="w-4 h-4 shrink-0" />{:else}<ArrowDown class="w-4 h-4 shrink-0" />{/if}{/if}
          </div>
          <div data-testid="sort-type" class="cursor-pointer px-2 py-1.5 truncate select-none flex items-center gap-1" style="width: {colType}px; min-width: {COL_MIN_TYPE}px; max-width: {COL_MAX_TYPE}px;" onclick={() => toggleSort("type")}>
            <span class="truncate">Type</span>
            {#if sortColumn === "type"}{#if sortAsc}<ArrowUp class="w-4 h-4 shrink-0" />{:else}<ArrowDown class="w-4 h-4 shrink-0" />{/if}{/if}
          </div>
        </div>

        <!-- Virtualized: only the visible row window is in the DOM. The
             scroll container is results-body (scrollRef); the sticky header
             before it is the startMargin. In raw mode the row wrapper grows
             to the row's max-content so the hex dump stays scrollable (the
             default layout containment would otherwise clip it to the pane
             width — verified in headless Chromium). -->
        <!-- scrollRef is read once at mount: resultsBodyEl must be bound by
             then (it is — bind:this resolves before onMount, and virtua
             defers its first observe via tick()). If it were ever undefined,
             virtua would fall back to the non-scrollable parent and break. -->
        <Virtualizer
          data={sortedRows}
          getKey={(row: ResultRow) => row.oid}
          scrollRef={resultsBodyEl ?? undefined}
          startMargin={flatHeaderEl?.offsetHeight ?? 0}
          itemProps={() => (showRaw ? { style: { "min-width": "max-content" } } : undefined)}
        >
          {#snippet children(row: ResultRow)}
          <div
            data-testid="result-row"
            class="flex border-b border-base-300 cursor-pointer hover:bg-base-200/70 {row.warning ? 'text-warning' : ''}"
            class:inspector-selected={row.fullPath === S.inspectorOid}
            style="min-width: {showRaw ? 'max-content' : ''}"
            title="Click to inspect · double-click to reveal in MIB Browser"
            onclick={() => selectResultRow(row)}
            ondblclick={(e) => onRowDblclick(e, row.fullPath)}
            oncontextmenu={(e) => onRowContextMenu(e, row.fullPath, row.displayName, row.snmpValue)}
          >
            <div class="px-2 py-1 truncate font-mono text-13 relative" style="width: {colOid}px; min-width: {COL_MIN_OID}px; max-width: {COL_MAX_OID}px;" title="{row.fullPath}\n{row.oid}">
              {showResolvedNames ? row.displayName : row.oid}
            </div>
            <div class="flex-1 min-w-30 px-2 py-1 font-mono text-13 flex items-start gap-1" oncontextmenu={(e) => onValueContextMenu(e, row.fullPath, row.displayName, row.snmpValue)}>
              {#if showRaw && exportMod.isByteValue(row.snmpValue)}
                {@const bytes = exportMod.byteData(row.snmpValue)}
                {@const { shown: dumpBytes, hidden: hiddenBytes } = cappedDump(bytes, RAW_DUMP_MAX_ROWS)}
                {@const interp = interpretBytes(bytes)}
                {@const typeCode = exportMod.rawTypeCode(row.snmpValue)}
                <div data-testid="raw-hexdump" class="my-0.5 flex-1 min-w-0">
                  {#if typeCode !== undefined}
                    <p class="text-xs text-base-content/60 mb-0.5">type: {asn1TypeCodeText(typeCode)}</p>
                  {/if}
                  {#if interp && interp.kind !== "text"}
                    <p class="text-xs text-base-content/60 mb-0.5">{interpretationLabel(interp.kind)}: {interp.text}</p>
                  {/if}
                  {#each hexDumpLines(dumpBytes) as r (r.offset)}
                    <div class="flex gap-2 leading-tight">
                      <span class="w-8 shrink-0 text-right text-base-content/40">{r.offset}</span>
                      <span class="shrink-0">{r.hex}</span>
                      <span class="text-base-content/70">{r.ascii}</span>
                    </div>
                  {/each}
                  {#if hiddenBytes > 0}
                    <button
                      data-testid="raw-more-bytes"
                      class="text-xs text-primary hover:underline bg-transparent border-0 p-0 cursor-pointer"
                      title="Open full hex view"
                      onclick={(e) => { e.stopPropagation(); openHexView(row.fullPath, row.displayName, row.snmpValue); }}
                    >… {pluralize(hiddenBytes, "more byte")}</button>
                  {/if}
                </div>
              {:else}
                <!-- Normal mode wraps (clamped to three lines until the cell is
                     clicked open); raw-mode scalar display keeps truncating. -->
                <span
                  data-value-clamp-target={row.oid}
                  class="flex-1 min-w-0 {showRaw ? 'truncate' : 'break-all'}{!showRaw && !expandedCells.has(row.oid) ? ' value-clamp' : ''}"
                  onclick={() => onFlatValueClick(row)}
                >
                  {showRaw ? exportMod.rawValueDisplay(row.snmpValue) : row.value}
                </span>
              {/if}
              {#if row.warning}<TriangleAlert class="w-4 h-4 shrink-0 mt-0.5 text-warning" />{/if}
              {#if writableStateFor(row.fullPath) === true}
                <button
                  data-testid="set-pencil"
                  class="btn btn-ghost btn-xs shrink-0 -my-1"
                  title="Set value"
                  onclick={(e) => { e.stopPropagation(); openSetValueForValue(row.fullPath, row.displayName, row.snmpValue); }}
                >
                  <Pencil class="w-4 h-4" />
                </button>
              {/if}
            </div>
            <div class="px-2 py-1 font-mono text-13 text-base-content/60 flex items-center gap-1" style="width: {colType}px; min-width: {COL_MIN_TYPE}px; max-width: {COL_MAX_TYPE}px;">
              {#if row.setEcho}
                <!-- The agent's Set receipt, not a read: real devices echo a
                     normalized value and some drop the write after answering
                     noError (launch-beta/33). Say what it is, offer the read. -->
                <span data-testid="row-set-echo" class="text-warning whitespace-nowrap" title="The agent's Set echo. Not read back from the device: agents can echo a normalized value, or accept a write they then ignore.">set (echo)</span>
                <button
                  data-testid="row-reread-btn"
                  aria-label="Re-read {row.displayName} from the device"
                  title="Re-read the value from the device"
                  class="btn btn-ghost btn-xs shrink-0 -my-1 -ml-1"
                  onclick={(e) => { e.stopPropagation(); requestReread(row.fullPath, row.displayName); }}
                ><RotateCw class="w-3.5 h-3.5" /></button>
              {:else}{row.type}{/if}
            </div>
          </div>
          {/snippet}
        </Virtualizer>
      </div>
    {/if}
  </div>

  {#if isGridView && tableResult}
    <div data-testid="grid-footer" class="px-4 py-2 text-xs tabular-nums text-base-content/60 border-t border-base-300 bg-base-100 flex justify-between">
      <span>Showing {visibleGridRows.length} of {pluralize(tableResult.total_rows, "row")}{gridFilterSuffix}</span>
      {#if gridMissingCells > 0}
        <span class="text-warning">{gridMissingCells} missing {gridMissingCells === 1 ? "cell" : "cells"}</span>
      {/if}
    </div>
  {:else if bindings.length > 0 || isSubtreeView}
    <div data-testid="results-footer" class="px-4 py-2 text-xs tabular-nums text-base-content/60 border-t border-base-300 bg-base-100 flex justify-between">
      {#if isSubtreeView}
        <span>{filteredSubtreeNodes.length} of {pluralize((subtreeNodes ?? []).length, "node")}</span>
      {:else}
        <span>{sortedRows.length} of {pluralize(bindings.length, "binding")}</span>
      {/if}
      {#if results?.retries && results.retries > 0}
        <span>{results.retries} retries</span>
      {/if}
    </div>
  {/if}
</div>

<style>
  /* Clamped value cell: wraps, but no more than three lines until the cell is
     clicked open. scrollHeight > clientHeight signals that content is hidden. */
  .value-clamp {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    overflow: hidden;
    -webkit-line-clamp: 3;
  }
  /* Row/column highlighted while the inspector reports on it. daisyUI 5.7
     exposes theme colors as full --color-* values, so the tint goes through
     color-mix — the legacy oklch(var(--p) / a) form references variables
     that no longer exist. */
  .inspector-selected {
    background-color: color-mix(in oklab, var(--color-primary) 12%, transparent);
    box-shadow: inset 2px 0 0 var(--color-primary);
  }
  .inspector-col-selected {
    background-color: color-mix(in oklab, var(--color-primary) 15%, transparent);
  }
</style>
