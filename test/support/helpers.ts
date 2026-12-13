import fs from "fs";
import path from "path";
import { scoutConfigFile } from "./platform.mjs";

export const AGENT_HOST = "127.0.0.1";
/** Primary mock agent (pinned linux-full-walk recording). */
export const AGENT_PORT = Number(process.env.E2E_AGENT_PORT || 11611);
/** Synthetic ifStackTable agent (multi-component index, 600 rows). */
export const SYNTH_AGENT_PORT = Number(process.env.E2E_SYNTH_AGENT_PORT || 11612);
/** Set-capable synthetic agent (echo Sets, wrongValue rejections). */
export const SET_AGENT_PORT = Number(process.env.E2E_SET_AGENT_PORT || 11613);

/** Switches the target port in the address bar (returns the previous value). */
export async function setTargetPort(port: number): Promise<number> {
  const portEl = await $("[data-testid='port-input']");
  const before = (await portEl.getValue()) ?? "";
  await portEl.setValue(String(port));
  return Number(before);
}

/** Restores the target port to the primary mock agent. */
export async function restoreTargetPort(): Promise<void> {
  await setTargetPort(AGENT_PORT);
}

/**
 * Path to the isolated config file. The harness isolates the run (temp
 * XDG_CONFIG_HOME on Linux, temp HOME on macOS; Windows cannot be isolated, see
 * scripts/e2e-harness.mjs) and seeds the file the app really opens, which is
 * what test/support/platform.mjs resolves per platform.
 */
export function configFilePath(): string {
  return scoutConfigFile();
}

/** Reads the isolated scout/config.toml written by the app. */
export function readConfigFile(): string {
  return fs.readFileSync(configFilePath(), "utf8");
}

/** Reads today's app log file from the isolated config dir ("" if absent). */
export function readAppLog(): string {
  const dir = path.dirname(configFilePath());
  let newest: string | null = null;
  for (const f of fs.readdirSync(dir)) {
    if (f.startsWith("scout.log.") && (!newest || f > newest)) newest = f;
  }
  return newest ? fs.readFileSync(path.join(dir, newest), "utf8") : "";
}

/** Reads the footer node count without throwing. 0 is the pre-load state: the
 *  tree is the built-in skeleton (ccitt/iso/other), name lookups fall back to
 *  numeric OIDs, and TargetBar may not be mounted yet. The element is empty
 *  until the first MIB load finishes, so a plain parse would throw mid-startup. */
async function loadedNodeCount(): Promise<number> {
  const el = await $('[data-testid="node-count"]');
  const text = (await el.getText().catch(() => "")) ?? "";
  return Number(/(\d+) nodes? loaded/.exec(text)?.[1] ?? 0);
}

/**
 * Waits until the app has finished its startup sequence. The Tauri app process
 * persists across spec files (one shared session), so the footer status may be
 * a stale message from an earlier file ("Connection failed: ...", "Get complete:
 * ...") instead of "Ready". Any non-empty, non-loading status means the app is
 * up; the footer node count is what proves the async MIB load finished, which
 * the status text alone does not (launch-beta/32: specs that only checked the
 * status ran against skeleton-tree instances). Returns the current status text.
 */
export async function waitForAppReady(timeoutMs = 45000): Promise<string> {
  const el = await $('[data-testid="status-text"]');
  await el.waitForExist({ timeout: timeoutMs });
  let last = "";
  try {
    await browser.waitUntil(
      async () => {
        last = (await el.getText()) ?? "";
        return last.trim() !== "" && !last.startsWith("Loading") && (await loadedNodeCount()) > 0;
      },
      { timeout: timeoutMs, interval: 250 }
    );
  } catch {
    // waitUntil's own timeout message is built before the first poll, so it
    // can't include the captured state; rethrow with it.
    throw new Error(
      `app never finished loading (last: "${last}", nodes: ${await loadedNodeCount()})`,
    );
  }
  return last;
}

/** Waits until the footer status text matches `pattern`; returns the text. */
export async function waitForStatus(pattern: RegExp, timeoutMs = 30000): Promise<string> {
  const el = await $('[data-testid="status-text"]');
  await el.waitForExist({ timeout: timeoutMs });
  let last = "";
  try {
    await browser.waitUntil(
      async () => {
        last = (await el.getText()) ?? "";
        return last.match(pattern) !== null;
      },
      { timeout: timeoutMs, interval: 250 }
    );
  } catch {
    // waitUntil's own timeout message is built before the first poll, so it
    // can't include `last`; rethrow with the real captured value.
    throw new Error(`status-text never matched ${pattern} (last: "${last}")`);
  }
  return last;
}

// NOTE: browser.execute callbacks run in the PAGE context — they must be fully
// self-contained (no references to helpers defined in this file). The
// normalize-space logic below is therefore inlined into each callback.

/**
 * True when a leaf element (no children) inside the results body has exactly
 * the given text. The embedded driver cannot chain selectors (`>>`) or match
 * by text, so specs assert on row cell contents through this execute helper.
 */
export async function resultsBodyHasText(text: string): Promise<boolean> {
  return await browser.execute((t: string) => {
    const norm = (s: string | null) => (s ?? "").replace(/\s+/g, " ").trim();
    const body = document.querySelector("[data-testid='results-body']");
    if (!body) return false;
    const leaves = Array.from(body.querySelectorAll("*")).filter((n) => n.children.length === 0);
    return leaves.some((n) => norm(n.textContent) === t);
  }, text);
}

/** True when the connection panel has a <label> with exactly the given text. */
export async function panelLabelExists(text: string): Promise<boolean> {
  return await browser.execute((t: string) => {
    const norm = (s: string | null) => (s ?? "").replace(/\s+/g, " ").trim();
    const panel = document.querySelector("[data-connection-panel]");
    if (!panel) return false;
    return Array.from(panel.querySelectorAll("label")).some((l) => norm(l.textContent) === t);
  }, text);
}

/**
 * Clicks a button in the connection panel by exact text. The driver can't
 * select by text, so execute tags the target with a temp attribute and the
 * spec-side click uses a plain CSS selector for it.
 */
export async function clickPanelButton(text: string): Promise<void> {
  const found = await browser.execute((t: string) => {
    const norm = (s: string | null) => (s ?? "").replace(/\s+/g, " ").trim();
    const panel = document.querySelector("[data-connection-panel]");
    if (!panel) return false;
    const btn = Array.from(panel.querySelectorAll("button")).find((b) => norm(b.textContent) === t);
    if (!btn) return false;
    btn.setAttribute("data-e2e-target", "1");
    return true;
  }, text);
  if (!found) throw new Error(`connection panel button "${text}" not found`);
  const el = await $('[data-connection-panel] button[data-e2e-target="1"]');
  await el.click();
  await browser.execute(() => {
    document.querySelectorAll("[data-e2e-target]").forEach((n) => n.removeAttribute("data-e2e-target"));
  });
}

/** Finds a visible tree node by exact name (node title is "name (oid)"). */
export async function findTreeNode(name: string): Promise<WebdriverIO.Element> {
  const nodes = await $$("[data-tree-node]");
  for (const n of nodes) {
    const title = (await n.getAttribute("title")) || "";
    if (title.startsWith(`${name} (`)) return n;
  }
  throw new Error(`tree node "${name}" not found among ${nodes.length} visible nodes`);
}

/** Waits for a tree node to become visible (children load lazily). */
export async function waitForTreeNode(name: string, timeoutMs = 15000): Promise<WebdriverIO.Element> {
  const el = await browser.waitUntil(
    async () => {
      try {
        return await findTreeNode(name);
      } catch {
        return null;
      }
    },
    { timeout: timeoutMs, interval: 200, timeoutMsg: `tree node "${name}" never appeared` }
  );
  if (!el) throw new Error(`tree node "${name}" never appeared`);
  return el;
}

/** Clicks a tree node to select it (waits for it to be visible first). */
export async function selectTreeNode(name: string): Promise<void> {
  await (await waitForTreeNode(name)).click();
}

/** Dot-joined folder names down the standard test MIB tree: empty-folder
 *  collapse merges each empty run's front pair into a single row. */
export const CHAIN_TO_MIB2 = ["iso.org", "dod.internet", "mgmt.mib-2"];
export const CHAIN_TO_SYSTEM = [...CHAIN_TO_MIB2, "system"];
export const CHAIN_TO_INTERFACES = [...CHAIN_TO_MIB2, "interfaces"];

/** Expands successive tree nodes by name, waiting for lazy children between steps. */
export async function expandTo(names: string[]): Promise<void> {
  for (const name of names) {
    const node = await waitForTreeNode(name);
    // Branch nodes are role=treeitem divs with aria-expanded; the tree state
    // persists across spec files, so only click when collapsed — a row click
    // expands and selects but NEVER collapses (TreeNode's onClick contract;
    // collapsing is the .tree-toggle icon's affordance).
    const open = await browser.execute(
      (el: Element) => el.getAttribute("aria-expanded") === "true",
      node
    );
    if (!open) await node.click();
  }
}

/** Sets the operation dropdown to `op` (walk/bulkWalk/get/getNext/getSubtree/getTable/set). */
export async function setOperation(op: string): Promise<void> {
  // selectByAttribute clicks the <option>, which this driver does not turn
  // into a value change on a closed <select>. Set the value and fire the
  // change event Svelte's bind:value listens for.
  await browser.execute(
    (sel: string, v: string) => {
      const s = document.querySelector(sel) as HTMLSelectElement;
      s.value = v;
      s.dispatchEvent(new Event("change", { bubbles: true }));
    },
    "[data-testid='op-select']",
    op
  );
}

/** Clicks Go, optionally switching the operation first. */
export async function go(op?: string): Promise<void> {
  if (op) await setOperation(op);
  await $('[data-testid="go-btn"]').click();
}

/** Sets the OID address input. */
export async function typeOid(value: string): Promise<void> {
  await (await $('[data-testid="oid-input"]').setValue(value));
}

/** Reads the OID address input value. */
export async function oidInputValue(): Promise<string> {
  return (await (await $('[data-testid="oid-input"]').getValue())) ?? "";
}

/** Parses "N nodes loaded" from the footer node count element. */
export async function nodeCount(): Promise<number> {
  const text = (await (await $('[data-testid="node-count"]').getText())) ?? "";
  const m = text.match(/(\d+) nodes? loaded/);
  if (!m) throw new Error(`node-count did not match "N nodes loaded": "${text}"`);
  return Number(m[1]);
}

/** True when OID `a` sorts strictly after OID `b`. */
export function oidIsGreater(a: string, b: string): boolean {
  const pa = a.split(".").map(Number);
  const pb = b.split(".").map(Number);
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const x = pa[i] ?? -1;
    const y = pb[i] ?? -1;
    if (x !== y) return x > y;
  }
  return false;
}
