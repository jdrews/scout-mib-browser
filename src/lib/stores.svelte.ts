import { DEFAULT_OPERATION, isSnmpOperation } from "./operations";
import type { TreeNode, MibSearchResult, TargetConfig, ConnectionState, SnmpOperation, ResultSet, VariableBinding, TableInfo, TableResult, LogEntry, LogLevel, InspectorValue, ContextMenuTarget, HexViewTarget, MibNodeDetails, SnmpValue } from "./types";

// ── Single reactive app state (Svelte 5 deep reactivity) ──────────────────────

/** The localStorage key for the last-used Operation, spelled once: the read
 *  below and the persist map further down both use it, so a rename cannot fix
 *  one side and quietly break the other. */
const OPERATION_STORAGE_KEY = "scout-op";

/** The Operation to open on: the last one used, so a restart keeps what you
 *  were working in, and Walk on a fresh profile. A stored name the select has no
 *  option for (older build, hand-edited storage) falls back to the default
 *  rather than rendering an empty control with no run path. */
function initialOperation(): SnmpOperation {
  const stored =
    typeof localStorage !== "undefined" ? localStorage.getItem(OPERATION_STORAGE_KEY) : null;
  return isSnmpOperation(stored) ? stored : DEFAULT_OPERATION;
}

const raw = $state({
  currentTheme: (typeof localStorage !== "undefined" ? localStorage.getItem("scout-theme") : null) || "dark" as string,
  selectedNode: null as TreeNode | null,
  targetOidFromTree: "" as string,
  treeFocusOid: null as string | null,
  // Session-only dismissal of the fallback banner (UX-18): intentionally not
  // persisted — a broken MIB is still broken at next launch.
  fallbackBannerDismissed: false,
  treeData: [] as TreeNode[],
  // Distinct from "no MIBs loaded": set when a tree load failed, so the
  // panel shows the failure instead of the first-run copy (launch-beta/10).
  treeError: "" as string,
  // Bumped every time the tree is rebuilt (startup, add directory, unload).
  // Expanded branches watch it to refetch children, so nodes that vanished
  // from a previously expanded subtree don't linger as ghosts.
  treeVersion: 0,
  // Find-in-tree (search bar under the MIB Browser header). Search runs over
  // oidNameMap — the OIDs already loaded — so it works on a collapsed tree.
  // treeFindOid is the currently highlighted match; null when none.
  treeFindOpen: false,
  treeFindQuery: "",
  treeFindOid: null as string | null,
  // A request to reveal an OID in the MIB tree (from a results row). The seq
  // makes repeated reveals of the same OID distinct requests; MIBPanel's
  // effect consumes it. Null = no pending request.
  revealInTree: null as { oid: string; seq: number } | null,
  contextMenuTarget: null as ContextMenuTarget | null,
  // A request to read one OID back from the device (the Re-read action on a
  // Set row, launch-beta/33). TargetBar owns the SNMP calls and consumes it;
  // the seq makes repeated reads of the same OID distinct requests.
  // `name` is the label the requester shows, for the status line.
  // Null = no pending request.
  rereadRequest: null as { oid: string; name: string; seq: number } | null,
  // The byte value shown in the hex view modal (right-click a value cell or
  // follow the "… more bytes" hint in raw mode). Null = closed.
  hexViewTarget: null as HexViewTarget | null,
  // The target of the Set value dialog — the single place a Set is composed
  // and confirmed. `oid` is the effective instance OID (after the scalar .0
  // fixup); `details` is null when the OID is not in the loaded MIBs (the
  // dialog then offers its type-picker fallback). Null = closed.
  setValueTarget: null as {
    oid: string;
    name?: string;
    details: MibNodeDetails | null;
    /** Live value text, when opened from results/inspector. */
    currentValue?: string;
    /** The live SnmpValue, for type-aware prefill. */
    currentRaw?: SnmpValue;
  } | null,
  statusText: "Ready",
  nodeCount: 0,
  // Whole-UI webview zoom factor (ui-zoom/01). Persisted to config.toml
  // (`[ui] zoom`) by zoom.ts, not localStorage — the store field is the
  // runtime mirror of the applied zoom.
  zoom: 1,
  fallbackMibs: [] as string[],
  autocompleteResults: [] as MibSearchResult[],
  highlightedIndex: -1,
  manageMibsOpen: false,
  fileMenuOpen: false,
  settingsMenuOpen: false,
  viewMenuOpen: false,
  targetConfig: {
    host: "",
    port: 161,
    version: "v2c",
    community: "public",
    v3_username: "",
    v3_auth_protocol: "none",
    v3_auth_passphrase: "",
    v3_priv_protocol: "none",
    v3_priv_passphrase: "",
    v3_security_level: "noAuthNoPrivacy",
  } as TargetConfig,
  connectionPanelOpen: false,
  aboutOpen: false,
  saveCredentials: false,
  connectionState: "unknown" as ConnectionState,
  snmpOperation: initialOperation(),
  isExecuting: false,
  // True while a Set invoke is in flight (launch-beta/08): closing the Set
  // dialog cancels the write through the shared cancel token.
  setInFlight: false,
  executionBindings: [] as VariableBinding[],
  executionResults: null as ResultSet | null,
  // Get Subtree result — all MIB nodes under the queried OID. Null means no
  // subtree has been fetched; an empty array is a valid (leaf) result.
  subtreeNodes: null as TreeNode[] | null,
  walkProgress: "",
  queryRootOid: null as string | null,
  tableInfo: null as TableInfo | null,
  tableResult: null as TableResult | null,
  systemLogOpen: false,
  logLevelFilter: "all" as LogLevel,
  logEntries: [] as LogEntry[],
  oidNameMap: new Map<string, string>(),
  mibPanelWidth: typeof localStorage !== "undefined" ? parseInt(localStorage.getItem("scout-mib-width") || "320", 10) : 320,
  // MIB browser sidebar: open by default, collapsed state persisted so a user
  // who collapsed it gets it back collapsed on next launch (like the inspector).
  mibPanelOpen: typeof localStorage === "undefined" || localStorage.getItem("scout-mib-panel-open") !== "false",
  systemLogHeight: typeof localStorage !== "undefined" ? parseInt(localStorage.getItem("scout-log-height") || "200", 10) : 200,
  // Inspector pane: open by default (UX choice), collapsed state persisted so a
  // user who closed it gets it back closed on next launch.
  inspectorOpen: typeof localStorage === "undefined" || localStorage.getItem("scout-inspector-open") !== "false",
  inspectorHeight: typeof localStorage !== "undefined" ? parseInt(localStorage.getItem("scout-inspector-height") || "240", 10) : 240,
  // The OID the inspector reports on. Set by tree selection, address-bar
  // autocomplete picks, and result row/cell clicks (the latter also set
  // inspectorValue with the live value from the Result Set).
  inspectorOid: null as string | null,
  inspectorValue: null as InspectorValue | null,
});

// ── Persistence proxy (avoids $effect which can't run at module level) ─────────

const persistKeys: Record<string, string> = {
  currentTheme: "scout-theme",
  snmpOperation: OPERATION_STORAGE_KEY,
  mibPanelWidth: "scout-mib-width",
  mibPanelOpen: "scout-mib-panel-open",
  systemLogHeight: "scout-log-height",
  inspectorOpen: "scout-inspector-open",
  inspectorHeight: "scout-inspector-height",
};

export function clearResults() {
  raw.executionBindings.length = 0;
  raw.executionResults = null;
  raw.subtreeNodes = null;
  raw.tableInfo = null;
  raw.tableResult = null;
}

/** Requests that the MIB tree reveal `oid` (results-row double-click and the
 * row menu's "Reveal in MIB Browser"). The tree shows MIB nodes, so callers
 * pass the base node (see baseOidForTree), not an instance. */
let revealSeq = 0;
export function requestTreeReveal(oid: string): void {
  raw.revealInTree = { oid, seq: ++revealSeq };
}

/** Merges a successful Set into the current Result Set: the matching binding
 * is replaced in place (appended when absent), the matching grid cell is
 * updated, and response warnings join the set's warnings. The row is marked
 * `setEcho`: what the agent answered is a receipt, not the device's state
 * (launch-beta/33), so the grid says so and offers a Re-read. */
export function mergeSetIntoResultSet(
  oid: string,
  value: SnmpValue,
  warning: boolean | undefined,
  response: ResultSet
): void {
  const binding: VariableBinding = { oid, value, warning, setEcho: true };
  const idx = raw.executionBindings.findIndex((b) => b.oid === oid);
  if (idx >= 0) {
    raw.executionBindings[idx] = binding;
  } else {
    raw.executionBindings.push(binding);
  }

  const grid = raw.tableResult;
  if (grid) {
    for (const row of grid.rows) {
      for (const [colOid, cell] of Object.entries(row.cells)) {
        if (`${colOid}.${row.instance_id}` === oid) {
          row.cells[colOid] = { value: binding, missing: false };
        }
      }
    }
  }

  if (!raw.executionResults) {
    raw.executionResults = response;
  } else {
    const warnings = [...(raw.executionResults.warnings ?? []), ...(response.warnings ?? [])];
    raw.executionResults.warnings = warnings.length > 0 ? warnings : undefined;
    raw.executionResults.partial = raw.executionResults.partial || response.partial;
  }
}

/** Replaces a row's Set echo with the value the device reports now (the
 * Re-read action, launch-beta/33). In place, so a Set into a walk or a grid
 * keeps the rest of the Result Set, and the echo marker is gone: this value
 * was read. Returns false when the OID is no longer on screen (a newer run
 * replaced it between the request and the answer). */
export function applyRereadToResultSet(oid: string, value: SnmpValue): boolean {
  const idx = raw.executionBindings.findIndex((b) => b.oid === oid);
  if (idx < 0) return false;
  const binding: VariableBinding = { oid, value };
  raw.executionBindings[idx] = binding;

  const grid = raw.tableResult;
  if (grid) {
    for (const row of grid.rows) {
      for (const [colOid, cell] of Object.entries(row.cells)) {
        if (`${colOid}.${row.instance_id}` === oid) {
          row.cells[colOid] = { value: binding, missing: false };
        }
      }
    }
  }
  return true;
}

export const S = new Proxy(raw, {
  get(target, prop) {
    return target[prop as keyof typeof target];
  },
  set(target, prop, value) {
    const key = String(prop);
    const oldVal = target[key as keyof typeof target];
    Reflect.set(target, prop, value);
    if (key in persistKeys && typeof localStorage !== "undefined") {
      localStorage.setItem(persistKeys[key], String(value));
    }
    return true;
  },
});
