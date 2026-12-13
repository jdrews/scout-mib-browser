import { describe, it, expect } from "vitest";
import {
  DEFAULT_OPERATION,
  OPERATION_LABELS,
  SNMP_OPERATIONS,
  isSnmpOperation,
} from "./operations";
import type { SnmpOperation } from "./types";

describe("operation list (walk default)", () => {
  it("lists every operation exactly once", () => {
    const all = Object.keys(OPERATION_LABELS) as SnmpOperation[];
    expect([...SNMP_OPERATIONS].sort()).toEqual([...all].sort());
    expect(new Set(SNMP_OPERATIONS).size).toBe(SNMP_OPERATIONS.length);
  });

  it("leads with the walks and ends with the only write operation", () => {
    // Frequency order: walking a subtree is the app's primary activity, so the
    // two walks lead (adjacent, so they read as a pair) and Set, the operation
    // that mutates the agent, is last.
    expect(SNMP_OPERATIONS).toEqual([
      "walk",
      "bulkWalk",
      "get",
      "getNext",
      "getSubtree",
      "getTable",
      "set",
    ]);
    expect(SNMP_OPERATIONS[0]).toBe("walk");
    expect(SNMP_OPERATIONS[SNMP_OPERATIONS.length - 1]).toBe("set");
  });

  it("opens on Walk", () => {
    expect(DEFAULT_OPERATION).toBe("walk");
  });

  it("labels each operation for the select", () => {
    expect(OPERATION_LABELS.walk).toBe("Walk");
    expect(OPERATION_LABELS.bulkWalk).toBe("Walk (Bulk)");
    expect(OPERATION_LABELS.getSubtree).toBe("Get Subtree");
  });
});

describe("isSnmpOperation", () => {
  it("accepts every listed operation", () => {
    for (const op of SNMP_OPERATIONS) expect(isSnmpOperation(op)).toBe(true);
  });

  it("rejects anything the select has no option for", () => {
    // A persisted name from an older build must fall back, not select a mode
    // with no option and no run path.
    for (const bad of ["Get", "getAndPray", "", "GET", null, undefined, 7]) {
      expect(isSnmpOperation(bad)).toBe(false);
    }
  });
});
