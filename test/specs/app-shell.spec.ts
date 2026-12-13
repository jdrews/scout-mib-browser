import { CHAIN_TO_MIB2, expandTo, findTreeNode, nodeCount, setOperation, waitForAppReady } from "../support/helpers";

describe("App shell (launch and layout)", () => {
  before(async () => {
    // First file to touch the UI — acts as a canary: if the agent or seeded
    // MIBs are broken, this fails loudly instead of passing silently.
    await waitForAppReady();
  });

  after(async () => {
    // This file's persistence test leaves the app on Get Table. Reset it here,
    // not at the end of the test: a failure between the two leaves that choice
    // stored, and the operation is persisted, so every later spec file in this
    // app session (and, on Windows, the next run) would open on it.
    await setOperation("walk").catch(() => {});
  });

  it("launches with correct title", async () => {
    expect(await browser.getTitle()).toBe("Scout MIB Browser");
  });

  it("renders the full shell", async () => {
    const buttons = await $$("nav button");
    const labels: string[] = [];
    for (const b of buttons) labels.push((await b.getText()) ?? "");
    expect(labels).toEqual(expect.arrayContaining(["File", "View", "Settings"]));

    await expect(await $("[data-address-bar]")).toBeExisting();
    await expect(await $("[data-testid='mib-panel-header']")).toBeExisting();
    await expect(await $("[data-testid='results-header']")).toBeExisting();
    await expect(await $("footer")).toBeExisting();
  });

  it("loads seeded MIBs on startup", async () => {
    expect(await nodeCount()).toBeGreaterThan(0);

    // The curated set reaches the standard roots down to mib-2 — empty-folder
    // runs render collapsed as dot-joined names.
    await expandTo(CHAIN_TO_MIB2);
    await expect(await findTreeNode("mgmt.mib-2")).toBeExisting();
    await expect(await findTreeNode("system")).toBeExisting();
  });

  it("shows a neutral indicator before any connection attempt", async () => {
    // The app process persists across spec files, so an earlier spec may have
    // connected and left the indicator "Connected". Reset to a pre-connection
    // state: connectionState is in-memory, so a reload clears it to "unknown".
    await browser.refresh();
    await waitForAppReady();
    // UX-12: the indicator is neutral before any connection attempt; red only after a real failure.
    const text = (await (await $("[data-testid='conn-indicator']").getText())) ?? "";
    expect(text).toContain("Not connected");
  });

  it("operation select leads with Walk and keeps the chosen operation across a reload", async () => {
    // The list is frequency-ordered: the two walks lead, adjacent so they read
    // as a pair, and Set, the only operation that writes to the agent, is last.
    const values: string[] = [];
    for (const o of await $$("[data-testid='op-select'] option")) {
      values.push((await o.getAttribute("value")) ?? "");
    }
    expect(values).toEqual(["walk", "bulkWalk", "get", "getNext", "getSubtree", "getTable", "set"]);

    // The choice is persisted, like the theme and the panel geometry, so a
    // reload keeps the Operation you were working in. Read it back through the
    // app's own control: the driver's execute context sees a different
    // localStorage instance than the app (see the theme note in
    // menus-settings.spec.ts), so storage cannot be inspected directly.
    await setOperation("getTable");
    await browser.refresh();
    await waitForAppReady();
    expect(await (await $("[data-testid='op-select']")).getValue()).toBe("getTable");
  });

  it("placeholder results prompt", async () => {
    await expect(await $("[data-testid='results-placeholder']")).toBeExisting();
  });

  it("document structure: single h1, landmarks, focusable scroll regions", async () => {
    const structure = await browser.execute(() => {
      const out: Record<string, unknown> = {};
      out.h1Count = document.querySelectorAll("h1").length;
      out.treeIsNav = !!document.querySelector('nav[aria-label="MIB tree"] [role="tree"]');
      out.resultsInMain = !!document.querySelector("main [data-testid='results-body']");
      const body = document.querySelector("[data-testid='results-body']") as HTMLElement | null;
      out.resultsBodyFocusable = body?.getAttribute("tabindex") === "0";
      return out;
    });
    expect(structure.h1Count).toBe(1);
    expect(structure.treeIsNav).toBe(true);
    expect(structure.resultsInMain).toBe(true);
    expect(structure.resultsBodyFocusable).toBe(true);
  });
});
