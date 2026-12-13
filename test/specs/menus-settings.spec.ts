import { CHAIN_TO_MIB2, expandTo, nodeCount, readAppLog, waitForAppReady, waitForStatus } from "../support/helpers";

describe("Menus & settings (app-level settings)", function () {
  // Several cases here reload the app (a full startup: config + mibLoad) and
  // the suite is serialized on one app session. On a saturated CI runner the
  // reload case blew the 60 s mocha default with every step succeeding
  // (e2e-stability/03), so the spec gets explicit headroom.
  this.timeout(120000);

  before(async () => {
    await waitForAppReady();
  });

  it("footer shows the app version (beta triage)", async () => {
    // launch-beta/12: every bug report needs a build to point at.
    const el = await $("[data-testid='app-version']");
    await el.waitForExist({ timeout: 10000 });
    expect(await el.getText()).toMatch(/v\d+\.\d+\.\d+/);
  });

  it("startup logged the version and platform", async () => {
    // The backend startup banner lands in the System Log (and the app log
    // file): version + platform, for triaging beta reports.
    await browser.waitUntil(
      () => /Scout MIB Browser \d+\.\d+\.\d+(-[\w.]+)? on \w+-\w+/.test(readAppLog()),
      { timeout: 10000, interval: 500, timeoutMsg: "startup banner never reached the app log" },
    );
  });

  it("File menu lists MIB actions", async () => {
    await (await $("[data-testid='menu-file']")).click();
    await expect(await $("[data-testid='menu-add-mib-dir']")).toBeExisting();
    await expect(await $("[data-testid='menu-manage-mibs']")).toBeExisting();
    await expect(await $("[data-testid='menu-about']")).toBeExisting();

    // Clicking outside the menu (empty nav bar area) closes it.
    await (await $('nav[aria-label="Application menu"]')).click();
    await expect(await $("[data-testid='menu-add-mib-dir']")).not.toBeExisting();
  });

  // The menu trigger toggles, so an open menu leaks into the next case: the
  // counts are read while open and asserted after the menu is closed, so a
  // failing assertion cannot leave a menu open (that turns one failure into a
  // cascade of "element wasn't found" failures below).
  it("File and Settings menus use compact separators", async () => {
    await (await $("[data-testid='menu-file']")).click();
    // Two groups: the MIB actions (Add / Manage) and app info (About).
    const fileSeparators = (await $$("[data-menu='file'] li[role='separator']")).length;
    await (await $('nav[aria-label="Application menu"]')).click();
    expect(fileSeparators).toBe(2);

    await (await $("[data-testid='menu-settings']")).click();
    const settingsSeparators = (await $$("[data-menu='settings'] li[role='separator']")).length;
    // The old daisyUI .divider elements (with their large default margins) are gone.
    const dividers = (await $$("ul.menu .divider")).length;
    await (await $('nav[aria-label="Application menu"]')).click();
    expect(settingsSeparators).toBe(1);
    expect(dividers).toBe(0);
  });

  it("File menu opens the About dialog", async () => {
    await (await $("[data-testid='menu-file']")).click();
    await (await $("[data-testid='menu-about']")).click();
    const modal = await $("[data-testid='about-modal']");
    await modal.waitForExist({ timeout: 5000 });
    // The commit id is stamped at build time; the version comes from the
    // runtime API, which has no value in the plain-browser build.
    expect(((await (await $("[data-testid='about-commit']")).getText()) ?? "").length).toBeGreaterThan(0);

    // Escape closes it (dialog pattern, UX-10).
    await browser.keys(["Escape"]);
    await modal.waitForExist({ reverse: true, timeout: 5000 });
  });

  // ── Manage MIBs page (full-page view, Results Pane table pattern) ────────

  /** Reads the visible table rows as (name, node count) pairs. */
  async function readMibRows(): Promise<{ name: string; count: number }[]> {
    const rows = await $$("[data-testid='mib-row']");
    const out: { name: string; count: number }[] = [];
    for (const r of rows) {
      const tds = await r.$$("td");
      const name = ((await tds[1].getText()) ?? "").trim();
      const countText = (await (await r.$("[data-testid='mib-node-count']")).getText()) ?? "";
      out.push({ name, count: Number(countText.replace(/\D/g, "")) });
    }
    return out;
  }

  async function openManageMibsPage(): Promise<void> {
    await (await $("[data-testid='menu-file']")).click();
    await (await $("[data-testid='menu-manage-mibs']")).click();
    await (await $("[data-testid='manage-mibs-page']")).waitForExist({ timeout: 15000 });
    // Wait for the list to finish loading (the footer renders immediately,
    // so the rows are the load-complete signal).
    await browser.waitUntil(
      async () => (await $$("[data-testid='mib-row']")).length > 0,
      { timeout: 15000, interval: 250 },
    );
  }

  it("Manage MIBs page opens and lists seeded MIBs", async () => {
    await openManageMibsPage();

    // Lists each seeded MIB (directory files + the explicit file).
    const rows = await readMibRows();
    for (const name of ["SNMPv2-SMI", "SNMPv2-MIB", "SNMPv2-TC", "IF-MIB", "BROKEN-MIB", "EXTRA-MIB"]) {
      expect(rows.some((r) => r.name === name)).toBe(true);
    }
    // MIBs that define OIDs carry a positive node count. (SNMPv2-TC is
    // textual-conventions only, so it legitimately indexes 0 nodes.)
    for (const name of ["SNMPv2-SMI", "SNMPv2-MIB", "IF-MIB", "BROKEN-MIB", "EXTRA-MIB"]) {
      const row = rows.find((r) => r.name === name);
      expect(row!.count).toBeGreaterThan(0);
    }

    // Regression: DUP-MIB-A and DUP-MIB-B define the same module name. Both
    // rows must render — rows are keyed by file path, so duplicate module
    // names cannot trip Svelte's each_key_duplicate check (which would kill
    // the update flush and hang the page on "Loading...").
    expect(rows.filter((r) => r.name === "DUP-MIB").length).toBe(2);

    // BROKEN-MIB carries the fallback badge.
    let brokenRow: WebdriverIO.Element | null = null;
    for (const r of await $$("[data-testid='mib-row']")) {
      if (((await r.getText()) ?? "").includes("BROKEN-MIB")) brokenRow = r;
    }
    expect(brokenRow).not.toBeNull();
    expect((await (brokenRow!.$$("span.badge"))).length).toBe(1);

    // Footer: nothing selected, node count matches the app footer.
    const footer = (await (await $("[data-testid='mibs-footer']")).getText()) ?? "";
    expect(footer).toMatch(/^0 of \d+ MIBs selected · \d+ nodes loaded$/);

    // Back returns to the MIB Browser view.
    await (await $("[data-testid='back-btn']")).click();
    await (await $("[data-testid='manage-mibs-page']")).waitForExist({ reverse: true, timeout: 5000 });
  });

  it("Manage MIBs page sorts by Name and Nodes", async () => {
    await openManageMibsPage();
    const defaults = await readMibRows();
    expect(defaults.length).toBeGreaterThan(0);

    const byName = (a: { name: string; count: number }, b: { name: string; count: number }) =>
      a.name.toLowerCase().localeCompare(b.name.toLowerCase());
    const minName = defaults.reduce((m, r) => (byName(r, m) < 0 ? r : m));
    const maxName = defaults.reduce((m, r) => (byName(r, m) > 0 ? r : m));
    const minCount = defaults.reduce((m, r) => (r.count < m.count ? r : m));
    const maxCount = defaults.reduce((m, r) => (r.count > m.count ? r : m));

    // Name header: click = ascending, click again = descending.
    await (await $("[data-testid='sort-name']")).click();
    let sorted = await readMibRows();
    expect(sorted[0].name.toLowerCase()).toBe(minName.name.toLowerCase());
    expect(sorted[sorted.length - 1].name.toLowerCase()).toBe(maxName.name.toLowerCase());
    await (await $("[data-testid='sort-name']")).click();
    sorted = await readMibRows();
    expect(sorted[0].name.toLowerCase()).toBe(maxName.name.toLowerCase());
    expect(sorted[sorted.length - 1].name.toLowerCase()).toBe(minName.name.toLowerCase());

    // Nodes header: numeric compare, ascending then descending.
    await (await $("[data-testid='sort-nodes']")).click();
    sorted = await readMibRows();
    expect(sorted[0].count).toBe(minCount.count);
    expect(sorted[sorted.length - 1].count).toBe(maxCount.count);
    await (await $("[data-testid='sort-nodes']")).click();
    sorted = await readMibRows();
    expect(sorted[0].count).toBe(maxCount.count);
    expect(sorted[sorted.length - 1].count).toBe(minCount.count);

    // A third click clears back to the default (backend) order.
    await (await $("[data-testid='sort-nodes']")).click();
    sorted = await readMibRows();
    expect(sorted.map((r) => r.name)).toEqual(defaults.map((r) => r.name));
  });

  it("Manage MIBs page filters", async () => {
    // The page is still open from the sort case.
    const filter = await $("[data-testid='mibs-filter-input']");
    const all = await readMibRows();

    // No clear affordance while the box is empty.
    expect(await $("[data-testid='mibs-filter-clear']")).not.toBeExisting();

    // "fallback" isolates the broken MIB.
    await filter.setValue("fallback");
    let rows = await readMibRows();
    expect(rows.length).toBe(1);
    expect(rows[0].name).toBe("BROKEN-MIB");

    // No-match state.
    await filter.setValue("zzz-no-such-mib");
    await expect(await $("[data-testid='mibs-no-match']")).toBeExisting();

    // The clear (x) button empties the box and restores the full list
    // (launch-beta/30).
    await (await $("[data-testid='mibs-filter-clear']")).click();
    expect(await filter.getValue()).toBe("");
    expect((await readMibRows()).length).toBe(all.length);
  });

  it("Manage MIBs page select-all + Unload Selected", async () => {
    // The page is still open from the filter case, unfiltered.
    const before = await nodeCount();
    const all = await readMibRows();

    // Select-all selects every visible row.
    await (await $("[data-testid='select-all-mibs']")).click();
    const footer = (await (await $("[data-testid='mibs-footer']")).getText()) ?? "";
    expect(footer).toMatch(new RegExp(`^${all.length} of ${all.length} MIBs selected`));

    // Unload Selected removes them; the footer node count drops by the sum of
    // the distinct modules' node counts (duplicate-module rows share one
    // module's count, so dedup by module name).
    const distinctSum = Object.values(
      Object.fromEntries(all.map((r) => [r.name, r.count])),
    ).reduce((a, b) => a + b, 0);

    await (await $("[data-testid='unload-selected-btn']")).click();
    expect(await waitForStatus(/^Unloaded \d+ MIBs?$/, 30000)).toMatch(/^Unloaded \d+ MIBs?$/);

    // The list is empty and the app footer shows no loaded nodes.
    await browser.waitUntil(
      async () => (await $$("[data-testid='mib-row']")).length === 0,
      { timeout: 15000, interval: 250 },
    );
    const nodeCountText = (await (await $("[data-testid='node-count']")).getText()) ?? "";
    expect(nodeCountText).toBe("");
    expect(before).toBe(distinctSum);
  });

  it("Manage MIBs page Unload All empties the list", async () => {
    // Restore the MIBs the Unload Selected case removed: reload re-runs
    // startup (config -> mibLoad), rebuilding the resolver from disk.
    await browser.url("http://localhost:5173");
    await waitForAppReady();
    expect(await nodeCount()).toBeGreaterThan(0);

    await openManageMibsPage();
    // Two-step confirm (launch-beta/11): the first click arms the bar, the
    // bar's button unloads.
    await (await $("[data-testid='unload-all-btn']")).click();
    const bar = await $("[data-testid='unload-all-confirm-bar']");
    await bar.waitForExist({ timeout: 5000 });
    const rows = await readMibRows();
    expect(await bar.getText()).toMatch(new RegExp(`Unload all ${rows.length} modules?\\?`));

    await (await $("[data-testid='unload-all-confirm-btn']")).click();
    expect(await waitForStatus(/^Unloaded all MIBs$/, 30000)).toBe("Unloaded all MIBs");
    await browser.waitUntil(
      async () => (await $$("[data-testid='mib-row']")).length === 0,
      { timeout: 15000, interval: 250 },
    );
  });

  it("Manage MIBs page reload restores the configured MIBs", async () => {
    // Reload again: the explicit file (EXTRA-MIB) persisted in config and is
    // loaded alongside the directory MIBs.
    await browser.url("http://localhost:5173");
    await waitForAppReady();
    expect(await nodeCount()).toBeGreaterThan(0);
    await openManageMibsPage();
    const rows = await readMibRows();
    expect(rows.some((r) => r.name === "EXTRA-MIB")).toBe(true);

    // The confirmation is a real gate (launch-beta/11): Cancel is a no-op.
    // The status bar is "Ready" after startup, and an unload would change it.
    await (await $("[data-testid='unload-all-btn']")).click();
    const bar = await $("[data-testid='unload-all-confirm-bar']");
    await bar.waitForExist({ timeout: 5000 });
    // The confirmation names the module count.
    expect(await bar.getText()).toMatch(new RegExp(`Unload all ${rows.length} modules?\\?`));

    await (await $("[data-testid='unload-all-cancel-btn']")).click();
    await bar.waitForExist({ reverse: true, timeout: 5000 });
    expect((await readMibRows()).length).toBe(rows.length);
    expect((await (await $("[data-testid='status-text']")).getText()) ?? "").toBe("Ready");
  });

  it("Manage MIBs page Add dropdown", async () => {
    // The page is still open from the previous case.
    await (await $("[data-testid='add-menu-btn']")).click();
    await expect(await $("[data-testid='add-dir-item']")).toBeExisting();
    await expect(await $("[data-testid='add-files-item']")).toBeExisting();

    // Restore state for later spec files: reload re-runs startup and brings
    // the MIBs back.
    await browser.url("http://localhost:5173");
    await waitForAppReady();
    expect(await nodeCount()).toBeGreaterThan(0);
  });

  it("View menu toggles System Log", async () => {
    await (await $("[data-testid='menu-view']")).click();
    const item = await $("[data-testid='menu-system-log']");
    await expect(item).toBeExisting();
    // No checkmark while the pane is closed.
    expect((await item.$$("svg")).length).toBe(0);

    await item.click();
    await expect(await $("[data-testid='syslog-pane']")).toBeExisting();

    // The menu stays open after the toggle (the item stops propagation) —
    // close and reopen View to inspect the checkmark.
    await (await $("[data-testid='menu-view']")).click();
    await (await $("[data-testid='menu-view']")).click();
    const item2 = await $("[data-testid='menu-system-log']");
    expect((await item2.$$("svg")).length).toBeGreaterThan(0);

    // Toggle off. The menu stays open after the toggle (stopPropagation) —
    // close it so later tests start from a clean state.
    await item2.click();
    await (await $("[data-testid='syslog-pane']")).waitForExist({ reverse: true, timeout: 5000 });
    await (await $('nav[aria-label="Application menu"]')).click();
  });

  it("Settings log level filter", async () => {
    // Open the syslog pane so filtering is observable.
    await (await $("[data-testid='menu-view']")).click();
    await (await $("[data-testid='menu-system-log']")).click();
    await expect(await $("[data-testid='syslog-pane']")).toBeExisting();

    // Settings -> System Log Level -> Error. Clicking closes the menu (nav
    // click), so reopen to inspect the active mark.
    await (await $("[data-testid='menu-settings']")).click();
    await (await $("[data-testid='log-level-error']")).click();
    await (await $("[data-testid='menu-settings']")).click();
    const errorItem = await $("[data-testid='log-level-error']");
    // Active level shows the Lucide check icon.
    expect((await errorItem.$$("svg.lucide-check")).length).toBe(1);

    // The pane is filtered to error-level entries only.
    const paneText = (await (await $("[data-testid='syslog-pane']").getText())) ?? "";
    expect(paneText).not.toMatch(/\[(INFO|WARN|DEBUG|TRACE)\]/);

    // Restore the default filter. The settings menu is still open from the
    // inspection above — clicking it again would toggle it closed.
    await (await $("[data-testid='log-level-all']")).click();
  });

  it("theme toggle", async () => {
    const shell = await $("div[data-theme]");
    const before = (await shell.getAttribute("data-theme")) ?? "";

    await (await $("[data-testid='theme-toggle']")).click();
    const after = (await shell.getAttribute("data-theme")) ?? "";
    expect(after).not.toBe(before);
    expect(["dark", "light"]).toContain(after);

    // NOTE: the app persists the theme to localStorage, but in this
    // WebKitGTK/Xvfb environment the driver's execute/sync context sees a
    // different storage instance than the app's main world (verified by
    // probe), so the persisted value is not assertable from tests.
  });
});
