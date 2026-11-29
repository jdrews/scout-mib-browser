import {
  CHAIN_TO_INTERFACES,
  expandTo,
  go,
  restoreTargetPort,
  resultsBodyHasText,
  selectTreeNode,
  setTargetPort,
  SYNTH_AGENT_PORT,
  typeOid,
  waitForAppReady,
  waitForStatus,
} from "../support/helpers";

// Pinned linux-full-walk.snmprec (primary agent): ifTable has 2 rows x 22
// columns — 44 flat bindings when walked. Interface 2's ifPhysAddress is the
// 6-byte MAC 00:12:79:62:f9:40; interface 1's is an empty OctetString.
const IF_TABLE_FLAT_BINDINGS = 44;

/** Clicks the flat result row whose text contains `text`. */
async function clickRowContaining(text: string): Promise<void> {
  const found = await browser.execute((t: string) => {
    const rows = Array.from(document.querySelectorAll("[data-testid='result-row']"));
    const row = rows.find((r) => (r.textContent ?? "").includes(t));
    if (!row) return false;
    row.setAttribute("data-e2e-target", "1");
    return true;
  }, text);
  if (!found) throw new Error(`result row containing "${text}" not found`);
  await (await $("[data-testid='result-row'][data-e2e-target='1']")).click();
  await browser.execute(() => {
    document.querySelectorAll("[data-e2e-target]").forEach((n) => n.removeAttribute("data-e2e-target"));
  });
}

// The flat view is virtualized — only the visible row window is in the DOM, so
// rows below the initial fold (e.g. interface 2's ifPhysAddress, the 28th of
// 44) must be scrolled into view before they can be asserted or clicked.
async function scrollRowIntoView(text: string): Promise<void> {
  await browser.execute(() => {
    const el = document.querySelector("[data-testid='results-body']");
    if (el) el.scrollTop = 0;
  });
  await browser.pause(300);
  for (let i = 0; i < 80; i++) {
    if (await resultsBodyHasText(text)) return;
    await browser.execute(() => {
      const el = document.querySelector("[data-testid='results-body']");
      if (el) el.scrollTop += 100;
    });
    await browser.pause(150);
  }
  throw new Error(`row containing "${text}" never entered the virtualized window`);
}

describe("Raw view (hex + text) of OID results", () => {
  before(async () => {
    await waitForAppReady();
    await expandTo(CHAIN_TO_INTERFACES);
    await selectTreeNode("ifTable");
    await go("walk");
    await waitForStatus(new RegExp(`^Walk complete: ${IF_TABLE_FLAT_BINDINGS} bindings$`), 60000);
  });

  // The Raw toggle is component state — leave it off so later specs see the
  // default presentation.
  after(async () => {
    const toggle = await $("[data-testid='raw-toggle']");
    if (await toggle.isExisting() && ((await toggle.getAttribute("class")) ?? "").includes("btn-primary")) {
      await toggle.click();
      await browser.pause(200);
    }
  });

  it("recognizes MAC addresses in OctetString values", async () => {
    // ifPhysAddress.2 (6 bytes) renders as a colon-separated MAC, not hex.
    await scrollRowIntoView("00:12:79:62:f9:40");
    expect(await resultsBodyHasText("00:12:79:62:f9:40")).toBe(true);
  });

  it("clicking a byte value shows its hex dump in the inspector", async () => {
    await scrollRowIntoView("00:12:79:62:f9:40");
    await clickRowContaining("00:12:79:62:f9:40");
    const dump = await $("[data-testid='inspector-hexdump']");
    await expect(dump).toBeExisting();
    const text = (await dump.getText()) ?? "";
    expect(text).toContain("recognized as mac address");
    expect(text).toContain("00 12 79 62 f9 40");
    // The ascii column renders non-printable bytes as dots.
    expect(text).toContain("..yb.@");
  });

  it("Raw toggle renders byte values as a hex + ASCII dump", async () => {
    await (await $("[data-testid='raw-toggle']")).click();
    await browser.pause(300);

    // The MAC row carries its recognized form plus the wire bytes: an
    // offset column, space-separated hex, and the interpretation line.
    await scrollRowIntoView("MAC address: 00:12:79:62:f9:40");
    expect(await resultsBodyHasText("MAC address: 00:12:79:62:f9:40")).toBe(true);
    expect(await resultsBodyHasText("00 12 79 62 f9 40")).toBe(true);
    expect(await resultsBodyHasText("0000")).toBe(true);

    // Text values keep a readable ascii column (ifDescr.2 = "eth0").
    await scrollRowIntoView("eth0");
    expect(await resultsBodyHasText("eth0")).toBe(true);
  });

  it("Raw toggle shows scalars with their wire encoding", async () => {
    // ifSpeed.2 is INTEGER 1500 on the recording.
    await scrollRowIntoView("0x000005dc (1500)");
    expect(await resultsBodyHasText("0x000005dc (1500)")).toBe(true);
  });

  it("toggling Raw off restores the readable presentation", async () => {
    await (await $("[data-testid='raw-toggle']")).click();
    await browser.pause(300);

    await scrollRowIntoView("00:12:79:62:f9:40");
    expect(await resultsBodyHasText("00:12:79:62:f9:40")).toBe(true);
    // The dump-only artifacts are gone.
    expect(await resultsBodyHasText("MAC address: 00:12:79:62:f9:40")).toBe(false);
    expect(await resultsBodyHasText("00 12 79 62 f9 40")).toBe(false);
    expect(await resultsBodyHasText("0x000005dc (1500)")).toBe(false);
  });
});

// The inline dump is capped at RAW_DUMP_MAX_ROWS (16) x 16 bytes = 256, and a
// longer value ends with a "… N bytes more" button that opens the uncapped
// Hex View. Nothing on the primary agent is that long, so this runs against
// the synthetic agent's synthLongNote (launch-beta/25). The exact length is
// not hardcoded: snmpsim trims the fixture's trailing whitespace, so the
// assertions derive the full length from what the app itself reports.
const SYNTH_LONG_NOTE_OID = "1.3.6.1.2.1.15432.1.4.0";
const RAW_DUMP_CAP_BYTES = 256;

describe("Raw view: values past the inline dump cap (launch-beta/25)", () => {
  before(async () => {
    await waitForAppReady();
    await setTargetPort(SYNTH_AGENT_PORT);
  });

  after(async () => {
    const toggle = await $("[data-testid='raw-toggle']");
    if (
      await toggle.isExisting() &&
      ((await toggle.getAttribute("class")) ?? "").includes("btn-active")
    ) {
      await toggle.click();
      await browser.pause(200);
    }
    await restoreTargetPort();
  });

  it("the more-bytes button opens the full hex view", async () => {
    await typeOid(SYNTH_LONG_NOTE_OID);
    await go("get");
    await waitForStatus(/^Get complete: 1 binding$/, 30000);

    await (await $("[data-testid='raw-toggle']")).click();
    await browser.pause(300);

    const more = await $("[data-testid='raw-more-bytes']");
    await expect(more).toBeExisting();
    const moreText = (await more.getText()) ?? "";
    const hidden = Number(/(\d+)/.exec(moreText)?.[1]);
    expect(Number.isFinite(hidden)).toBe(true);
    expect(moreText).toBe(`… ${hidden} more bytes`);
    // The inline dump stops at the cap (the button lives inside the dump box,
    // so count the row divs, not text lines).
    const inlineRows = await browser.execute(() => {
      const d = document.querySelector("[data-testid='raw-hexdump']");
      return d ? d.querySelectorAll("div.flex").length : -1;
    });
    expect(inlineRows).toBe(RAW_DUMP_CAP_BYTES / 16);

    await more.click();
    const modal = await $("[data-testid='hex-view-modal']");
    await expect(modal).toBeExisting();
    expect((await (await $("[data-testid='hex-view-name']")).getText()) ?? "").toBe(
      "synthLongNote.0",
    );
    // Inline cap + hidden tail is the whole value, and the modal is uncapped.
    const total = RAW_DUMP_CAP_BYTES + hidden;
    expect(((await modal.getText()) ?? "").includes(`${total} bytes`)).toBe(true);
    const modalDump = await browser.execute(() => {
      const rows = document.querySelectorAll("[data-testid='hex-view-dump'] div.flex");
      const last = rows[rows.length - 1];
      return {
        rows: rows.length,
        lastOffset: last ? (last.querySelector("span")?.textContent ?? "") : "",
      };
    });
    expect(modalDump.rows).toBe(Math.ceil(total / 16));
    expect(modalDump.lastOffset).toBe(
      ((Math.ceil(total / 16) - 1) * 16).toString(16).padStart(4, "0"),
    );

    await (await $("[data-testid='hex-close-btn']")).click();
    await expect(await $("[data-testid='hex-view-modal']")).not.toBeExisting();
  });
});
