import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { render, fireEvent, screen, waitFor, cleanup } from "@testing-library/svelte";
import ManageMibsPage from "./ManageMibsPage.svelte";
import { S } from "$lib/stores.svelte";
import { invoke } from "@tauri-apps/api/core";
import type { LoadedMib } from "$lib/types";

const mockedInvoke = invoke as ReturnType<typeof vi.fn>;

const mibs: LoadedMib[] = [
  { mibName: "SNMPv2-MIB", filePath: "/mibs/SNMPv2-MIB", nodeCount: 10, isFallback: false },
  { mibName: "IF-MIB", filePath: "/mibs/IF-MIB", nodeCount: 20, isFallback: false },
];

const unloadedStatus = { nodeCount: 0, fallbackMibs: [] };

// "Unload All" is one click from destroying the whole tree (launch-beta/11):
// it must name the module count and require a second, deliberate click.

describe("ManageMibsPage Unload All confirmation (launch-beta/11)", () => {
  beforeEach(() => {
    mockedInvoke.mockReset();
    mockedInvoke.mockImplementation((cmd: string) => {
      if (cmd === "mib_loaded_list") return Promise.resolve(mibs);
      if (cmd === "mib_unload_many") return Promise.resolve(unloadedStatus);
      if (cmd === "mib_oid_name_map") return Promise.resolve([]);
      if (cmd === "mib_tree") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });
    S.manageMibsOpen = true;
    S.statusText = "Ready";
  });

  afterEach(() => {
    cleanup();
    S.manageMibsOpen = false;
    S.statusText = "Ready";
  });

  async function renderOpenPage() {
    render(ManageMibsPage);
    await waitFor(() => expect(screen.getByTestId("mibs-table")).toBeTruthy());
  }

  it("the first click asks for confirmation naming the module count", async () => {
    await renderOpenPage();
    await fireEvent.click(screen.getByTestId("unload-all-btn"));
    const bar = await screen.findByTestId("unload-all-confirm-bar");
    expect(bar.textContent).toContain("2");
    // Nothing has been unloaded yet.
    expect(mockedInvoke).not.toHaveBeenCalledWith("mib_unload_many", expect.anything());
  });

  it("Cancel keeps every module loaded", async () => {
    await renderOpenPage();
    await fireEvent.click(screen.getByTestId("unload-all-btn"));
    await fireEvent.click(await screen.findByTestId("unload-all-cancel-btn"));
    // The bar is gone, the table is intact, and no unload was invoked.
    await waitFor(() =>
      expect(screen.queryByTestId("unload-all-confirm-bar")).toBeNull(),
    );
    expect(screen.getByTestId("mibs-table")).toBeTruthy();
    expect(mockedInvoke).not.toHaveBeenCalledWith("mib_unload_many", expect.anything());
    expect(S.statusText).toBe("Ready");
  });

  it("Confirm unloads every module by path", async () => {
    let unloaded = false;
    mockedInvoke.mockImplementation((cmd: string) => {
      if (cmd === "mib_loaded_list") return Promise.resolve(unloaded ? [] : mibs);
      if (cmd === "mib_unload_many") {
        unloaded = true;
        return Promise.resolve(unloadedStatus);
      }
      if (cmd === "mib_oid_name_map") return Promise.resolve([]);
      if (cmd === "mib_tree") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    await renderOpenPage();
    await fireEvent.click(screen.getByTestId("unload-all-btn"));
    await fireEvent.click(await screen.findByTestId("unload-all-confirm-btn"));

    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith("mib_unload_many", {
        filePaths: ["/mibs/SNMPv2-MIB", "/mibs/IF-MIB"],
      }),
    );
    await waitFor(() => expect(S.statusText).toBe("Unloaded all MIBs"));
  });
});

// Launch-beta polish from the 2026-11-27 human pass: the filter box had no
// way to clear itself, the unload status said "1 MIBs", and the confirmation
// button's label did not match the button it confirms.
describe("ManageMibsPage filter clear and unload copy (launch-beta/24, 30)", () => {
  beforeEach(() => {
    mockedInvoke.mockReset();
    mockedInvoke.mockImplementation((cmd: string) => {
      if (cmd === "mib_loaded_list") return Promise.resolve(mibs);
      if (cmd === "mib_unload_many") return Promise.resolve(unloadedStatus);
      if (cmd === "mib_oid_name_map") return Promise.resolve([]);
      if (cmd === "mib_tree") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });
    S.manageMibsOpen = true;
    S.statusText = "Ready";
  });

  afterEach(() => {
    cleanup();
    S.manageMibsOpen = false;
    S.statusText = "Ready";
  });

  async function renderOpenPage() {
    render(ManageMibsPage);
    await waitFor(() => expect(screen.getByTestId("mibs-table")).toBeTruthy());
  }

  it("offers no clear button while the filter is empty", async () => {
    await renderOpenPage();
    expect(screen.queryByTestId("mibs-filter-clear")).toBeNull();
  });

  it("the clear button empties the filter and restores every row", async () => {
    await renderOpenPage();
    const input = screen.getByTestId("mibs-filter-input") as HTMLInputElement;
    await fireEvent.input(input, { target: { value: "IF-MIB" } });
    await waitFor(() => expect(screen.getAllByTestId("mib-row").length).toBe(1));

    await fireEvent.click(screen.getByTestId("mibs-filter-clear"));
    await waitFor(() => expect(screen.getAllByTestId("mib-row").length).toBe(2));
    expect(input.value).toBe("");
    expect(screen.queryByTestId("mibs-filter-clear")).toBeNull();
  });

  it("unloading one module reports the count in the singular", async () => {
    await renderOpenPage();
    await fireEvent.click(screen.getAllByTestId("mib-select")[0]);
    await fireEvent.click(screen.getByTestId("unload-selected-btn"));
    await waitFor(() => expect(S.statusText).toBe("Unloaded 1 MIB"));
  });

  it("unloading several modules reports the count in the plural", async () => {
    await renderOpenPage();
    await fireEvent.click(screen.getByTestId("select-all-mibs"));
    await fireEvent.click(screen.getByTestId("unload-selected-btn"));
    await waitFor(() => expect(S.statusText).toBe("Unloaded 2 MIBs"));
  });

  it("the confirmation action repeats the trigger button's label", async () => {
    await renderOpenPage();
    await fireEvent.click(screen.getByTestId("unload-all-btn"));
    const confirm = await screen.findByTestId("unload-all-confirm-btn");
    expect(confirm.textContent?.trim()).toBe("Unload All");
    // The trigger is swapped out for the bar, so the two never coexist.
    expect(screen.queryByTestId("unload-all-btn")).toBeNull();
  });
});

// axe (launch-beta/13): the page replaces the MIB Browser + Results view,
// which lives inside <main> — the page must carry that landmark itself, or
// the whole Manage MIBs state has no main landmark (landmark-one-main) and
// its controls sit outside every region.
describe("ManageMibsPage main landmark (launch-beta/13)", () => {
  beforeEach(() => {
    mockedInvoke.mockReset();
    mockedInvoke.mockImplementation((cmd: string) => {
      if (cmd === "mib_loaded_list") return Promise.resolve(mibs);
      if (cmd === "mib_oid_name_map") return Promise.resolve([]);
      if (cmd === "mib_tree") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });
    S.manageMibsOpen = true;
  });

  afterEach(() => {
    cleanup();
    S.manageMibsOpen = false;
  });

  it("the page root is the main landmark", async () => {
    render(ManageMibsPage);
    const page = await screen.findByTestId("manage-mibs-page");
    expect(page.tagName).toBe("MAIN");
  });
});

describe("ManageMibsPage load-quality badges", () => {
  const annotated: LoadedMib[] = [
    { mibName: "VENDOR-A-MIB", filePath: "/mibs/VENDOR-A-MIB", nodeCount: 5, isFallback: false },
    { mibName: "VENDOR-B-MIB", filePath: "/mibs/VENDOR-B-MIB", nodeCount: 5, isFallback: true },
    {
      mibName: "VENDOR-C-MIB",
      filePath: "/mibs/VENDOR-C-MIB",
      nodeCount: 5,
      isFallback: false,
      encodingFallback: "windows-1252",
    },
    {
      mibName: "VENDOR-D-MIB",
      filePath: "/mibs/VENDOR-D-MIB",
      nodeCount: 5,
      isFallback: false,
      degraded: true,
    },
  ];

  beforeEach(() => {
    mockedInvoke.mockReset();
    mockedInvoke.mockImplementation((cmd: string) => {
      if (cmd === "mib_loaded_list") return Promise.resolve(annotated);
      if (cmd === "mib_oid_name_map") return Promise.resolve([]);
      if (cmd === "mib_tree") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });
    S.manageMibsOpen = true;
    S.statusText = "Ready";
  });

  afterEach(() => {
    cleanup();
    S.manageMibsOpen = false;
    S.statusText = "Ready";
  });

  it("badges fallback, encoding and degraded modules — and only those", async () => {
    render(ManageMibsPage);
    await waitFor(() => expect(screen.getByTestId("mibs-table")).toBeTruthy());

    const rows = screen.getAllByTestId("mib-row");
    const badges = rows.map((row) =>
      Array.from(row.querySelectorAll(".badge")).map((b) => b.textContent),
    );
    expect(badges).toEqual([[], ["fallback"], ["windows-1252"], ["degraded"]]);

    // Degrade loudly: the badge says where the named gaps are written down.
    const degraded = rows[3].querySelector(".badge") as HTMLElement;
    expect(degraded.getAttribute("title")).toContain("System Log");
  });
});
