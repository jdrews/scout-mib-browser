// The Operation list is shared by the TargetBar select and the store's check on
// the persisted value, so the two cannot drift apart.
//
// The order is by frequency, not alphabet: Walk and Walk (Bulk) lead because
// walking a subtree is what this app is for, and Set, the only Operation that
// writes to the agent, sits last, as far from a stray keystroke as the list
// gets.
import type { SnmpOperation } from "./types";

/** Readonly so no caller can mutate the app's Operation list through an import. */
export const SNMP_OPERATIONS: readonly SnmpOperation[] = [
  "walk",
  "bulkWalk",
  "get",
  "getNext",
  "getSubtree",
  "getTable",
  "set",
];

export const OPERATION_LABELS: Record<SnmpOperation, string> = {
  get: "Get",
  getNext: "Get Next",
  walk: "Walk",
  bulkWalk: "Walk (Bulk)",
  getTable: "Get Table",
  set: "Set",
  getSubtree: "Get Subtree",
};

/** What a fresh app opens on. The OID bar starts at the tree root, so Go is a
 *  useful first keystroke. */
export const DEFAULT_OPERATION: SnmpOperation = "walk";

/** True only for a name the select can render. A value persisted by an older
 *  build, or a hand-edited localStorage, must not select an Operation that has
 *  no option and no run path. */
export function isSnmpOperation(value: unknown): value is SnmpOperation {
  return typeof value === "string" && (SNMP_OPERATIONS as readonly string[]).includes(value);
}
