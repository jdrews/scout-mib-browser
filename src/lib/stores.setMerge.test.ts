import { describe, it, expect, beforeEach } from "vitest";
import {
  S,
  clearResults,
  mergeSetIntoResultSet,
  applyRereadToResultSet,
} from "$lib/stores.svelte";
import type { ResultSet, TableResult } from "$lib/types";

// The Set row semantics from launch-beta/33: what the agent answers a Set is a
// receipt, not the device's state, so the merged row is marked as an echo and a
// Re-read replaces it with a value that was read.

const COL = "1.3.6.1.2.1.15433.3.1";
const OID = `${COL}.0`;

function emptyResponse(): ResultSet {
  return { bindings: [], partial: false };
}

function grid(): TableResult {
  return {
    table_oid: "1.3.6.1.2.1.15433.3",
    columns: [COL],
    rows: [
      {
        instance_id: "0",
        cells: { [COL]: { value: { oid: OID, value: { Integer: 42 } }, missing: false } },
        index_values: [],
      },
    ],
    total_rows: 1,
    missing_cells: 0,
    partial: false,
  };
}

describe("mergeSetIntoResultSet (launch-beta/33)", () => {
  beforeEach(() => clearResults());

  it("marks the merged row as the agent's echo and leaves siblings alone", () => {
    S.executionBindings.push(
      { oid: OID, value: { Integer: 42 } },
      { oid: "1.3.6.1.2.1.15433.1.0", value: { OctetString: [115] } },
    );
    mergeSetIntoResultSet(OID, { Integer: 6 }, undefined, emptyResponse());

    expect(S.executionBindings).toHaveLength(2);
    expect(S.executionBindings[0]).toEqual({
      oid: OID,
      value: { Integer: 6 },
      warning: undefined,
      setEcho: true,
    });
    expect(S.executionBindings[1].setEcho).toBeFalsy();
  });

  it("appends an out-of-set target as an echo", () => {
    mergeSetIntoResultSet(OID, { Integer: 6 }, undefined, emptyResponse());
    expect(S.executionBindings).toHaveLength(1);
    expect(S.executionBindings[0].setEcho).toBe(true);
  });

  it("marks the grid cell it writes", () => {
    S.tableResult = grid();
    mergeSetIntoResultSet(OID, { Integer: 6 }, undefined, emptyResponse());
    const cell = S.tableResult!.rows[0].cells[COL]!;
    expect(cell.value?.value).toEqual({ Integer: 6 });
    expect(cell.value?.setEcho).toBe(true);
  });
});

describe("applyRereadToResultSet (launch-beta/33)", () => {
  beforeEach(() => clearResults());

  it("replaces the echo in place, marker gone, siblings intact", () => {
    S.executionBindings.push({ oid: OID, value: { Integer: 6 }, setEcho: true });
    S.executionBindings.push({ oid: "1.3.6.1.2.1.15433.2.0", value: { Integer: 0 } });
    S.tableResult = grid();

    expect(applyRereadToResultSet(OID, { Integer: 7 })).toBe(true);

    expect(S.executionBindings).toHaveLength(2);
    expect(S.executionBindings[0]).toEqual({ oid: OID, value: { Integer: 7 } });
    const cell = S.tableResult!.rows[0].cells[COL]!;
    expect(cell.value?.value).toEqual({ Integer: 7 });
    expect(cell.value?.setEcho).toBeFalsy();
    // The other row's provenance is untouched.
    expect(S.executionBindings[1].setEcho).toBeFalsy();
  });

  it("reports false when the row is no longer on screen", () => {
    // A newer run replaced the Result Set between the request and the answer.
    expect(applyRereadToResultSet(OID, { Integer: 7 })).toBe(false);
    expect(S.executionBindings).toHaveLength(0);
  });
});
