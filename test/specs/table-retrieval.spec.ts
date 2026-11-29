import type { TableResult } from "../../src/lib/types";
import {
  CHAIN_TO_INTERFACES,
  CHAIN_TO_MIB2,
  CHAIN_TO_SYSTEM,
  expandTo,
  go,
  restoreTargetPort,
  selectTreeNode,
  setTargetPort,
  SYNTH_AGENT_PORT,
  waitForAppReady,
  waitForStatus,
} from "../support/helpers";

// Pinned linux-full-walk.snmprec (primary agent): ifTable has 2 rows x 22
// columns with no gaps — 44 instances total under 1.3.6.1.2.1.2.2.
const IF_TABLE_ROWS = 2;
const IF_TABLE_COLS = 22;
const IF_TABLE_FLAT_BINDINGS = IF_TABLE_ROWS * IF_TABLE_COLS;

// Synthetic ifStack agent (test/snmprec/synthetic-ifstack.snmprec): a table
// with a two-component integer index and only one accessible column
// (ifStackStatus); the index objects are not-accessible.
const IFSTACK_ROWS = 600;
const GRID_CHUNK = 500;

describe("Table retrieval (Get Table)", () => {
  before(async () => {
    await waitForAppReady();
  });

  // A failed test must not leak an active filter into the next one — it would
  // hide grid rows (and flat-walk bindings) from later assertions.
  afterEach(async () => {
    const input = await $("[data-testid='filter-input']");
    if (await input.isExisting()) {
      await input.setValue("");
    }
  });

  it("Get Table on a table node produces the grid", async () => {
    // ifTable (1.3.6.1.2.1.2.2) is a child of the interfaces subtree, not of
    // mib-2 directly — interfaces must be expanded too.
    await expandTo(CHAIN_TO_INTERFACES);
    await selectTreeNode("ifTable");
    await go("getTable");

    const status = await waitForStatus(/^Table complete: \d+ rows?, \d+ columns?$/);
    expect(status).toBe(`Table complete: ${IF_TABLE_ROWS} rows, ${IF_TABLE_COLS} columns`);

    // A table result is always rendered as the grid.
    const grid = await $("[data-testid='grid-table']");
    await expect(grid).toBeExisting();

    // Index component header (ifIndex) plus data columns resolved to MIB names.
    const headerText = (await (await $("thead").getText())) ?? "";
    expect(headerText).toContain("ifIndex");
    expect(headerText).toContain("ifDescr");

    // The index renders once: the pinned index column carries the key, so the
    // same object must not also appear as a data column (launch-beta/29).
    const indexHeaders = await browser.execute(() => {
      const ths = Array.from(
        document.querySelectorAll("[data-testid='grid-table'] thead th"),
      ) as HTMLElement[];
      return {
        pinned: ths
          .filter((t) => (t.getAttribute("data-grid-col") ?? "").startsWith("idx:"))
          .map((t) => (t.textContent ?? "").trim()),
        asDataColumn: ths.filter(
          (t) => t.getAttribute("data-grid-col") === "1.3.6.1.2.1.2.2.1.1",
        ).length,
      };
    });
    expect(indexHeaders.pinned).toEqual(["ifIndex"]);
    expect(indexHeaders.asDataColumn).toBe(0);

    // The Columns… panel follows the grid: ifIndex is pinned, not selectable,
    // so the panel lists 21 of the 22 fetched columns (plus its master row).
    await (await $("[data-testid='columns-btn']")).click();
    const panel = await browser.execute(() => {
      const labels = Array.from(
        document.querySelectorAll("[data-testid='columns-panel'] label"),
      ) as HTMLElement[];
      const columns = labels.filter((l) => !(l.textContent ?? "").includes("All columns"));
      return {
        count: columns.length,
        ifIndex: columns.filter((l) => (l.textContent ?? "").includes("ifIndex")).length,
      };
    });
    expect(panel.count).toBe(IF_TABLE_COLS - 1);
    expect(panel.ifIndex).toBe(0);
    await (await $("[data-testid='columns-btn']")).click();
  });

  it("grid footer reports the true row count", async () => {
    const footer = (await (await $("[data-testid='grid-footer']").getText())) ?? "";
    expect(footer).toContain(`Showing ${IF_TABLE_ROWS} of ${IF_TABLE_ROWS} rows`);
    // The pinned recording has no gaps in ifTable — the footer stays clean.
    expect(footer).not.toContain("missing cell");
  });

  it("filter applies to grid rows", async () => {
    // "lo" matches exactly one row's ifDescr in the pinned recording; instance
    // ids are "1"/"2", which also occur inside cell values, so a value fragment
    // is needed to narrow uniquely.
    await (await $("[data-testid='filter-input']").setValue("lo"));
    await browser.pause(300);

    const visibleRows = await $$("[data-testid='grid-table'] tbody tr");
    expect(visibleRows.length).toBe(1);
    const footer = (await (await $("[data-testid='grid-footer']").getText())) ?? "";
    expect(footer).toContain(`Showing 1 of ${IF_TABLE_ROWS} rows (1 match filter)`);

    // Clearing restores all rows.
    await (await $("[data-testid='filter-input']").setValue(""));
    await browser.pause(300);
    expect((await $$("[data-testid='grid-table'] tbody tr")).length).toBe(IF_TABLE_ROWS);
  });

  it("Walk on a table node stays a flat walk", async () => {
    // Deliberate behavior change: only Get Table produces a grid. A plain walk
    // of the same subtree returns flat bindings.
    await go("walk");

    const status = await waitForStatus(/^Walk complete: \d+ bindings?$/);
    expect(status).toBe(`Walk complete: ${IF_TABLE_FLAT_BINDINGS} bindings`);

    const footer = (await (await $("[data-testid='results-footer']").getText())) ?? "";
    expect(footer).toContain(`${IF_TABLE_FLAT_BINDINGS} of ${IF_TABLE_FLAT_BINDINGS} bindings`);

    const gridExists = await (await $("[data-testid='grid-table']")).isExisting();
    expect(gridExists).toBe(false);
  });

  it("Get Table on a non-table is rejected with guidance", async () => {
    await expandTo(CHAIN_TO_SYSTEM);
    await selectTreeNode("sysDescr");
    await go("getTable");

    expect(await waitForStatus(/is not a table/)).toBe("sysDescr is not a table — use Walk");

    const gridExists = await (await $("[data-testid='grid-table']")).isExisting();
    expect(gridExists).toBe(false);
  });

  it("Get and Get Next on a table node are rejected with guidance", async () => {
    await selectTreeNode("ifTable");

    await go("get");
    expect(await waitForStatus(/is a table/)).toBe(
      "ifTable is a table — use Get Table or Walk"
    );

    await go("getNext");
    expect(await waitForStatus(/is a table/)).toBe(
      "ifTable is a table — use Get Table or Walk"
    );
  });

  it("column selection shows and hides grid columns immediately", async () => {
    // Start from a full grid.
    await go("getTable");
    await waitForStatus(
      new RegExp(`^Table complete: ${IF_TABLE_ROWS} rows, ${IF_TABLE_COLS} columns$`),
    );

    const headerText = async () => ((await (await $("thead").getText())) ?? "");
    const thCount = async () => (await $$("[data-testid='grid-table'] thead th")).length;
    const baseThs = await thCount();

    // Toggle ifAdminStatus in the Columns… panel. The embedded driver's
    // synthetic .click() does not reliably fire Svelte's onchange, so set the
    // property and dispatch change explicitly (same pattern as setOperation).
    // The label is a literal: browser.execute serializes the function via
    // toString(), so closures and arguments do not survive.
    async function toggleColumn(): Promise<boolean> {
      // Open the panel only if closed — clicking again would close it.
      const panelOpen = await browser.execute(
        () => !!document.querySelector("[data-testid='columns-panel']"),
      );
      if (!panelOpen) await (await $("[data-testid='columns-btn']")).click();
      return await browser.execute(() => {
        const panel = document.querySelector("[data-testid='columns-panel']");
        if (!panel) return false;
        const label = Array.from(panel.querySelectorAll("label")).find((l) =>
          (l.textContent ?? "").includes("ifAdminStatus"),
        );
        const input = label?.querySelector("input") as HTMLInputElement | null;
        if (!input) return false;
        input.checked = !input.checked;
        input.dispatchEvent(new Event("change", { bubbles: true }));
        return true;
      });
    }

    // Unchecking hides the column in the CURRENT grid — no re-run needed. The
    // run always fetches every column, so the status still reports the full
    // count while the rendered header drops one.
    expect(await toggleColumn()).toBe(true);
    await browser.pause(200);
    expect(await headerText()).not.toContain("ifAdminStatus");
    expect(await thCount()).toBe(baseThs - 1);

    // Re-checking brings it straight back.
    expect(await toggleColumn()).toBe(true);
    await browser.pause(200);
    expect(await headerText()).toContain("ifAdminStatus");
    expect(await thCount()).toBe(baseThs);
  });

  it("the All columns control selects and clears every column", async () => {
    const thCount = async () => (await $$("[data-testid='grid-table'] thead th")).length;
    const masterState = () =>
      browser.execute(() => {
        const input = document.querySelector(
          '[data-testid="select-all-cols"]',
        ) as HTMLInputElement | null;
        return input ? { checked: input.checked, indeterminate: input.indeterminate } : null;
      });

    // Make sure the panel is open (a previous test may have left it so).
    const panelOpen = await browser.execute(
      () => !!document.querySelector("[data-testid='columns-panel']"),
    );
    if (!panelOpen) await (await $("[data-testid='columns-btn']")).click();

    const fullThs = await thCount();
    expect(await masterState()).toEqual({ checked: true, indeterminate: false });

    // Clearing the master checkbox hides every data column — only # and the
    // index column remain.
    const cleared = await browser.execute(() => {
      const input = document.querySelector(
        '[data-testid="select-all-cols"]',
      ) as HTMLInputElement | null;
      if (!input) return false;
      input.checked = false;
      input.dispatchEvent(new Event("change", { bubbles: true }));
      return true;
    });
    expect(cleared).toBe(true);
    await browser.pause(200);
    expect(await thCount()).toBe(2);
    expect(await masterState()).toEqual({ checked: false, indeterminate: false });

    // One column re-selected → the master checkbox goes indeterminate.
    const one = await browser.execute(() => {
      const panel = document.querySelector("[data-testid='columns-panel']");
      if (!panel) return false;
      const label = Array.from(panel.querySelectorAll("label")).find((l) =>
        (l.textContent ?? "").includes("ifDescr"),
      );
      const input = label?.querySelector("input") as HTMLInputElement | null;
      if (!input) return false;
      input.checked = true;
      input.dispatchEvent(new Event("change", { bubbles: true }));
      return true;
    });
    expect(one).toBe(true);
    await browser.pause(200);
    expect(await masterState()).toEqual({ checked: false, indeterminate: true });

    // Clicking the indeterminate master checkbox selects everything again.
    const restored = await browser.execute(() => {
      const input = document.querySelector(
        '[data-testid="select-all-cols"]',
      ) as HTMLInputElement | null;
      if (!input) return false;
      input.checked = true;
      input.dispatchEvent(new Event("change", { bubbles: true }));
      return true;
    });
    expect(restored).toBe(true);
    await browser.pause(200);
    expect(await thCount()).toBe(fullThs);
    expect(await masterState()).toEqual({ checked: true, indeterminate: false });
  });

  it("grid columns can be resized by dragging a header edge", async () => {
    // The grid is still showing ifTable from the previous test. Grab the first
    // data column's resize handle and drag it wider; its <th> width grows and
    // the change sticks for the session.
    const before = await browser.execute(() => {
      const th = document.querySelector('[data-testid="grid-table"] thead th[data-grid-col]');
      return th ? Math.round(th.getBoundingClientRect().width) : 0;
    });
    expect(before).toBeGreaterThan(0);

    const dragged = await browser.execute(async () => {
      const handle = document.querySelector(
        '[data-testid="grid-table"] thead th[data-grid-col] .col-resize-handle',
      );
      if (!handle) return false;
      const x = (handle as HTMLElement).getBoundingClientRect().right;
      handle.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, clientX: x }));
      await new Promise((r) => setTimeout(r, 50));
      window.dispatchEvent(new MouseEvent("mousemove", { clientX: x + 120 }));
      await new Promise((r) => setTimeout(r, 50));
      window.dispatchEvent(new MouseEvent("mouseup", { clientX: x + 120 }));
      return true;
    });
    expect(dragged).toBe(true);

    const after = await browser.execute(() => {
      const th = document.querySelector('[data-testid="grid-table"] thead th[data-grid-col]');
      return th ? Math.round(th.getBoundingClientRect().width) : 0;
    });
    // Allow for rounding + the min-width clamp; a 120px drag must visibly grow.
    expect(after - before).toBeGreaterThanOrEqual(80);

    // A real-mouse drag ends with a click on the handle; that click must not
    // toggle this column's sort (it used to bubble into the header handler).
    const clicked = await browser.execute(() => {
      const handle = document.querySelector(
        '[data-testid="grid-table"] thead th[data-grid-col] .col-resize-handle',
      );
      if (!handle) return false;
      handle.dispatchEvent(new MouseEvent("click", { bubbles: true }));
      return true;
    });
    expect(clicked).toBe(true);
    await browser.pause(200);

    // Still unsorted: inactive headers show no icon at all (I2) — a toggled
    // sort would render an ArrowUp/ArrowDown in this header.
    const sortIcons = await browser.execute(() => {
      const th = document.querySelector('[data-testid="grid-table"] thead th[data-grid-col]');
      if (!th) return null;
      return th.querySelectorAll("svg").length;
    });
    expect(sortIcons).toBe(0);
  });
});

describe("Table retrieval (multi-component index, synthetic agent)", () => {
  before(async () => {
    await setTargetPort(SYNTH_AGENT_PORT);
  });

  after(async () => {
    await restoreTargetPort();
  });

  it("retrieves a two-index table as a grid", async () => {
    // ifStackTable (1.3.6.1.2.1.31.1.2) — INDEX { ifStackHigherLayer, ifStackLowerLayer }.
    await expandTo([...CHAIN_TO_MIB2, "ifMIB.ifMIBObjects"]);
    await selectTreeNode("ifStackTable");
    await go("getTable");

    // Only ifStackStatus is accessible — the index objects are not-accessible.
    // Wait for this run's specific count: a stale "Table complete" status from
    // the previous describe would satisfy the generic pattern.
    const status = await waitForStatus(
      new RegExp(`^Table complete: ${IFSTACK_ROWS} rows, 1 column$`),
    );
    expect(status).toBe(`Table complete: ${IFSTACK_ROWS} rows, 1 column`);
  });

  it("renders each index component as its own column in index-correct order", async () => {
    const headerText = (await (await $("thead").getText())) ?? "";
    expect(headerText).toContain("ifStackHigherLayer");
    expect(headerText).toContain("ifStackLowerLayer");

    // Walk order must be numeric per index component, not lexicographic: the
    // higher=1 block holds lower values 1, 31, 61, ... (20 rows), so row 2 is
    // (1, 31) — a string sort would put "121" there — and row 21 starts the
    // higher=2 block at (2, 2). td[0] is "#".
    const rows = await browser.execute(() => {
      const trs = Array.from(document.querySelectorAll("[data-testid='grid-table'] tbody tr"));
      const pick = (tr: Element | undefined) => {
        if (!tr) return null;
        const tds = Array.from(tr.querySelectorAll("td"));
        return [tds[1]?.textContent?.trim() ?? "", tds[2]?.textContent?.trim() ?? ""];
      };
      return { first: pick(trs[0]), second: pick(trs[1]), twentyFirst: pick(trs[20]) };
    });
    expect(rows.first).toEqual(["1", "1"]);
    expect(rows.second).toEqual(["1", "31"]);
    expect(rows.twentyFirst).toEqual(["2", "2"]);
  });

  it("chunks rendering while the footer keeps the true total", async () => {
    let rows = await $$("[data-testid='grid-table'] tbody tr");
    expect(rows.length).toBe(GRID_CHUNK);
    let footer = (await (await $("[data-testid='grid-footer']").getText())) ?? "";
    expect(footer).toContain(`Showing ${GRID_CHUNK} of ${IFSTACK_ROWS} rows`);

    // Scrolling the sentinel into view loads the remaining rows.
    await browser.execute(() => {
      const body = document.querySelector("[data-testid='results-body']");
      if (body) body.scrollTop = body.scrollHeight;
    });
    await browser.waitUntil(
      async () => (await $$("[data-testid='grid-table'] tbody tr")).length === IFSTACK_ROWS,
      { timeout: 15000, timeoutMsg: "grid never rendered all rows after scrolling" },
    );
    footer = (await (await $("[data-testid='grid-footer']").getText())) ?? "";
    expect(footer).toContain(`Showing ${IFSTACK_ROWS} of ${IFSTACK_ROWS} rows`);
  });

  it("sorts index columns numerically", async () => {
    // Two clicks on the higher-layer header: ascending, then descending.
    const th = await $("[data-grid-col='idx:0']");
    await th.click();
    await browser.pause(300);
    await th.click();
    await browser.pause(300);

    // Descending puts the higher=30 block first; its first row is (30, 30).
    const firstRow = await browser.execute(() => {
      const tr = document.querySelector("[data-testid='grid-table'] tbody tr");
      if (!tr) return null;
      const tds = Array.from(tr.querySelectorAll("td"));
      return [tds[1]?.textContent?.trim() ?? "", tds[2]?.textContent?.trim() ?? ""];
    });
    expect(firstRow).toEqual(["30", "30"]);
  });

  it("Stop cancels a Get Table run", async () => {
    // The in-flight window is short: the snmpsim replay answers in
    // milliseconds, so a 600-row fetch takes only a few hundred ms. A
    // separate "wait for the in-flight status, then click" sequence loses
    // the race when the run completes between the status read and the
    // click round-trip (the Stop button is then already replaced by Go).
    // Instead, poll for the Stop button and click it within the same
    // page-context execute — the check and the click are atomic, so the
    // run cannot complete in between. If a run finishes before the button
    // is ever seen, restart and try again.
    let cancelled = false;
    for (let attempt = 1; attempt <= 5 && !cancelled; attempt++) {
      await selectTreeNode("ifStackTable");
      await go("getTable");

      const clicked = await browser
        .waitUntil(
          async () =>
            await browser.execute(() => {
              const btn = document.querySelector("[data-testid='stop-btn']");
              if (!btn) return false;
              btn.click();
              return true;
            }),
          {
            timeout: 4000,
            interval: 50,
            timeoutMsg: "Stop button never appeared (run finished too fast)",
          },
        )
        .then(() => true)
        .catch(() => false);
      if (!clicked) continue;

      // If the run had already completed before the click landed, the Stop
      // handler no-ops and the status shows the completed run — retry.
      const status = await waitForStatus(
        /Table retrieval cancelled|Table complete: \d+/,
        15000,
      );
      cancelled = status === "Table retrieval cancelled";
    }
    expect(cancelled).toBe(true);
  });

  it("decodes an Integer + IpAddress index and flags missing cells", async () => {
    // synthIpTable (SYNTH-TABLE-MIB) — INDEX { synthIpRow, synthIpAddr };
    // synthIpNote is absent on row 7 in the recording.
    await expandTo([...CHAIN_TO_MIB2, "synthTableMib.synthObjects"]);
    await selectTreeNode("synthIpTable");
    await go("getTable");

    const status = await waitForStatus(
      /^Table complete: 12 rows, 2 columns \(1 missing cell\)$/,
    );
    expect(status).toBe("Table complete: 12 rows, 2 columns (1 missing cell)");

    const headerText = (await (await $("thead").getText())) ?? "";
    expect(headerText).toContain("synthIpRow");
    expect(headerText).toContain("synthIpAddr");

    // td order: #, synthIpRow, synthIpAddr, synthIpStatus, synthIpNote.
    const rows = await browser.execute(() => {
      const trs = Array.from(document.querySelectorAll("[data-testid='grid-table'] tbody tr"));
      if (trs.length !== 12) return null;
      const pick = (tr: Element) =>
        Array.from(tr.querySelectorAll("td")).map((td) => td.textContent?.trim() ?? "");
      return { first: pick(trs[0]), seventh: pick(trs[6]) };
    });
    expect(rows).not.toBeNull();
    expect(rows!.first.slice(1, 3)).toEqual(["1", "10.0.1.1"]);
    // Row 7's note cell is missing — flagged in place.
    expect(rows!.seventh[4]).toContain("missing");
  });

  it("resized narrow columns wrap and clamp at three lines until clicked", async () => {
    // synthIpNote values are long; resizing the column to its minimum width
    // makes them wrap past three lines. The previous test left the synthIpTable
    // grid on screen; re-fetch only if it is gone.
    const NOTE_OID = "1.3.6.1.2.1.15432.1.1.1.4";
    const hasGrid = await browser.execute(() => {
      const thead = document.querySelector("[data-testid='grid-table'] thead");
      return !!thead && (thead.textContent ?? "").includes("synthIpRow");
    });
    if (!hasGrid) {
      await expandTo([...CHAIN_TO_MIB2, "synthTableMib.synthObjects"]);
      await selectTreeNode("synthIpTable");
      await go("getTable");
      await waitForStatus(/^Table complete: 12 rows, 2 columns \(1 missing cell\)$/);
    }

    const resized = await browser.execute(async (noteOid: string) => {
      const th = document.querySelector(
        `[data-testid="grid-table"] thead th[data-grid-col="${noteOid}"]`,
      );
      if (!th) return false;
      const handle = th.querySelector(".col-resize-handle") as HTMLElement;
      const x = handle.getBoundingClientRect().left;
      handle.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, clientX: x }));
      await new Promise((r) => setTimeout(r, 50));
      // Drag far left — the width clamps at the minimum (48px).
      window.dispatchEvent(new MouseEvent("mousemove", { clientX: x - 400 }));
      await new Promise((r) => setTimeout(r, 50));
      window.dispatchEvent(new MouseEvent("mouseup", { clientX: x - 400 }));
      return true;
    }, NOTE_OID);
    expect(resized).toBe(true);
    await browser.pause(300);

    const cellSel = `[data-testid="grid-table"] td[data-grid-col="${NOTE_OID}"] [data-value-clamp-target]`;
    const heights = (el: WebdriverIO.Element) =>
      browser.execute(
        (n: HTMLElement) => ({ scroll: n.scrollHeight, client: n.clientHeight }),
        el,
      );

    // The first row's note cell wraps and clamps at three lines.
    const spanEl = (await $$(cellSel))[0];
    const clamped = await heights(spanEl);
    expect(clamped.scroll).toBeGreaterThan(clamped.client);

    // Clicking the cell expands it AND inspects the column.
    await spanEl.click();
    await browser.pause(200);
    const expanded = await heights(spanEl);
    expect(expanded.client).toBeGreaterThanOrEqual(clamped.scroll);
    await browser.waitUntil(
      async () => {
        const t = (await (await $("[data-testid='inspector-oid']")).getText()) ?? "";
        return t.includes(NOTE_OID);
      },
      { timeout: 5000, interval: 100 },
    );

    // Clicking again collapses back to the clamp.
    await spanEl.click();
    await browser.pause(200);
    const collapsed = await heights(spanEl);
    expect(collapsed.client).toBeLessThan(clamped.scroll);
  });

  it("renders an IMPLIED index component as a blank column", async () => {
    // synthImpTable — INDEX { synthImpKey, IMPLIED synthImpIp }; the address is
    // absent from the instance OID entirely.
    await selectTreeNode("synthImpTable");
    await go("getTable");

    const status = await waitForStatus(/^Table complete: 5 rows, 1 column$/);
    expect(status).toBe("Table complete: 5 rows, 1 column");

    const headerText = (await (await $("thead").getText())) ?? "";
    expect(headerText).toContain("synthImpKey");
    expect(headerText).toContain("synthImpIp");

    // First row: key "1"; the implied address is absent from the instance
    // OID, so its cell renders as a dash with an "(implied)" tooltip.
    const firstRow = await browser.execute(() => {
      const tr = document.querySelector("[data-testid='grid-table'] tbody tr");
      if (!tr) return null;
      const tds = Array.from(tr.querySelectorAll("td"));
      return {
        key: tds[1]?.textContent?.trim() ?? "",
        implied: tds[2]?.textContent?.trim() ?? "",
        title: tds[2]?.getAttribute("title") ?? "",
      };
    });
    expect(firstRow).toEqual({ key: "1", implied: "—", title: "(implied)" });
  });

  it("grid JSON export produces the spec'd shape", async () => {
    // The save dialog is native and unreachable from the webview driver, so the
    // serializer is exercised directly (same code path handleExport uses). A
    // grid must be showing for the export menu to exist — retrieve one.
    await selectTreeNode("ifStackTable");
    await go("getTable");
    await waitForStatus(/^Table complete: \d+ rows, 1 column$/);

    const { gridToJson } = await import("../../src/lib/export");
    const result: TableResult = {
      table_oid: "1.3.6.1.2.1.15432.1.1",
      columns: ["1.3.6.1.2.1.15432.1.1.1.3", "1.3.6.1.2.1.15432.1.1.1.4"],
      rows: [
        {
          instance_id: "1.10.0.1.1",
          cells: {
            "1.3.6.1.2.1.15432.1.1.1.3": { value: { oid: "", value: { Integer: 1 } }, missing: false },
            "1.3.6.1.2.1.15432.1.1.1.4": { value: undefined, missing: true },
          },
          index_values: ["1", "10.0.1.1"],
        },
      ],
      total_rows: 1,
      missing_cells: 1,
      partial: false,
    };
    const json = JSON.parse(gridToJson(result, (oid) => `name-${oid.split(".").pop()}`));
    expect(json.table_oid).toBe("1.3.6.1.2.1.15432.1.1");
    expect(json.columns).toEqual([
      { oid: "1.3.6.1.2.1.15432.1.1.1.3", name: "name-3" },
      { oid: "1.3.6.1.2.1.15432.1.1.1.4", name: "name-4" },
    ]);
    expect(json.rows).toEqual([
      {
        instance_id: "1.10.0.1.1",
        cells: { "1.3.6.1.2.1.15432.1.1.1.3": "1", "1.3.6.1.2.1.15432.1.1.1.4": null },
      },
    ]);

    // The grid's export menu offers the three formats.
    await (await $("[data-testid='save-btn']")).click();
    const menuText = (await (await $("[data-export-menu]")).getText()) ?? "";
    expect(menuText).toContain("Save as TSV");
    expect(menuText).toContain("Save as JSON");
    expect(menuText).toContain("Save as CSV");
  });
});
