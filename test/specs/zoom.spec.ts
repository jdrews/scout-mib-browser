import { execFileSync } from "child_process";
import fs from "fs";
import path from "path";
import { configFilePath, waitForAppReady } from "../support/helpers";
import { freshWindow, resetTargetConfig, shot, uxDir } from "../support/ux";

// ui-zoom/01: the zoom controls must scale the whole webview, not just move
// the footer label (the capability-layer failure mode: setZoom denied, %
// changes, pixels don't). Evidence is pixel-level: the footer has a 1 px
// top border, so its distance from the window bottom in the screenshot IS
// the footer height in device pixels. Zooming in must push that border up.

/** Hex colors of a 1-px-wide column at x=4, top to bottom, from a PNG.
 *  x=4 is inside the footer's px-4 padding at every zoom level (16 CSS px
 *  scaled up), so the column carries no text/button pixels at any zoom. */
function columnColors(png: string): string[] {
  const out = execFileSync("convert", [png, "-crop", "1x800+4+0", "+repage", "txt:-"], {
    encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024,
  });
  return out
    .split("\n")
    .filter((l) => /^\d+,\d+:/.test(l))
    .map((l) => (l.match(/#([0-9A-Fa-f]{6,8})/) ?? ["", ""])[1].slice(0, 6).toLowerCase());
}

/** y of the footer's top border in a screenshot: scanning up from the
 *  bottom, the first pixel that is not the footer background. */
function footerBorderY(png: string): number {
  const colors = columnColors(png);
  const bg = colors[colors.length - 1];
  for (let y = colors.length - 1; y >= 0; y--) {
    if (colors[y] !== bg) return y;
  }
  throw new Error(`no footer border found in ${png}`);
}

/** Screenshot artifact from this run by name. */
function artifact(name: string): string {
  return path.join(uxDir(), `${name}.png`);
}

async function zoomText(): Promise<string> {
  return ((await (await $("[data-testid='zoom-level']")).getText()) ?? "").trim();
}

async function clickZoomIn(times = 1): Promise<void> {
  for (let i = 0; i < times; i++) {
    await (await $("[data-testid='zoom-in']")).click();
    await browser.pause(150);
  }
}

/** Seed the isolated config with a specific [ui] zoom and reload. */
async function reloadWithZoom(zoom: number): Promise<void> {
  resetTargetConfig();
  const seed = fs.readFileSync(configFilePath(), "utf8");
  fs.writeFileSync(configFilePath(), `${seed}\n[ui]\nzoom = ${zoom}\n`);
  await browser.url("http://localhost:5173");
  await waitForAppReady(60000);
}

describe("UI zoom (ui-zoom/01)", function () {
  this.timeout(180000);

  before(async () => {
    await freshWindow();
  });

  it("starts at 100 % with no zoom key in config", async () => {
    expect(await zoomText()).toBe("100 %");
    expect(fs.readFileSync(configFilePath(), "utf8")).not.toContain("zoom");
  });

  it("zooming in scales the whole UI: the footer border moves up in the screenshot", async () => {
    const y100 = footerBorderY(await shot("zoom-at-100"));

    await clickZoomIn(2);
    expect(await zoomText()).toBe("120 %");

    const y120 = footerBorderY(await shot("zoom-at-120"));
    // The footer is ~48 CSS px tall; at 120 % it is ~9.6 device px taller,
    // so its border sits ~10 px higher. Require a clear, directional move.
    expect(y120).toBeLessThan(y100 - 5);
  });

  it("persists the level to [ui] zoom in config.toml", async () => {
    await browser.pause(300); // the config write is fire-and-forget
    expect(fs.readFileSync(configFilePath(), "utf8")).toContain("zoom = 1.2");
  });

  it("the View menu shows the current level and steps it", async () => {
    await (await $("[data-testid='menu-view']")).click();
    const group = await $("[data-menu='view'] li[role='group']");
    expect(await group.getText()).toContain("Zoom 120 %");
    await (await $("[data-testid='menu-zoom-out']")).click();
    expect(await zoomText()).toBe("110 %");
    // Zoom out keeps the menu open for repeated clicks (browser behaviour).
    await expect(await $("[data-testid='menu-zoom-in']")).toBeExisting();
    await (await $("[data-testid='menu-zoom-reset']")).click();
    expect(await zoomText()).toBe("100 %");
    await expect(await $("[data-testid='menu-zoom-in']")).not.toBeExisting();
  });

  it("the footer % label resets, and the border returns to its 100 % row", async () => {
    const y100 = footerBorderY(artifact("zoom-at-100"));
    await clickZoomIn(3);
    expect(await zoomText()).toBe("130 %");
    const y130 = footerBorderY(await shot("zoom-at-130"));
    expect(y130).toBeLessThan(y100 - 5);
    await (await $("[data-testid='zoom-level']")).click();
    expect(await zoomText()).toBe("100 %");
    const yBack = footerBorderY(await shot("zoom-reset-100"));
    expect(Math.abs(yBack - y100)).toBeLessThanOrEqual(2);
  });

  it("Ctrl+= / Ctrl+- / Ctrl+0 drive the same zoom", async () => {
    // browser.keys, not raw performActions: the embedded driver's modifier map
    // takes the WebDriver key constants (U+E009 for Control), which wdio's key
    // map emits; a raw W3C "Control" string is not recognized, so ctrlKey
    // never arrives set.
    const combo = async (key: string) => {
      await browser.keys(["Control", key]);
      await browser.pause(150);
    };
    await combo("=");
    expect(await zoomText()).toBe("110 %");
    await combo("-");
    expect(await zoomText()).toBe("100 %");
    await combo("=");
    await combo("0");
    expect(await zoomText()).toBe("100 %");
  });

  it("restores a saved zoom on launch and clamps a hand-edited one", async () => {
    await reloadWithZoom(1.3);
    expect(await zoomText()).toBe("130 %");

    await reloadWithZoom(9.0);
    expect(await zoomText()).toBe("200 %");
    const y200 = footerBorderY(await shot("zoom-clamped-200"));
    // 200 % of a ~48 px footer is ~96 px tall: the border must sit far
    // higher than the 100 % row captured earlier.
    expect(footerBorderY(artifact("zoom-reset-100")) - y200).toBeGreaterThan(20);
  });

  after(async () => {
    // Leave the shared app session unzoomed for any later spec.
    resetTargetConfig();
    await browser.url("http://localhost:5173");
    await waitForAppReady(60000).catch(() => {});
  });
});
