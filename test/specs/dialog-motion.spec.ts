import {
  SET_AGENT_PORT,
  SYNTH_AGENT_PORT,
  go,
  restoreTargetPort,
  setTargetPort,
  typeOid,
  waitForAppReady,
  waitForStatus,
} from "../support/helpers";

/**
 * A dialog box is opaque from its first frame (launch-beta/21).
 *
 * Fading opacity on `.modal-box`, or on the `dialog` that contains it, makes
 * the page behind readable through the dialog for the length of the open
 * animation: a captured frame caught a results row's text under the Set
 * dialog's title 50 ms into the open, two texts in the same place. The open
 * motion therefore lives on the scrim's background-color (`scrim-in`), which
 * fades without touching the box.
 *
 * The invariant, sampled across the 180 ms open window:
 * - the box is not animated and is fully opaque,
 * - the dialog element holding the box is fully opaque,
 * - no animation inside the dialog animates `opacity`,
 * - the scrim animation is running, so the open motion is still there.
 */
interface MotionSample {
  boxAnimation: string;
  boxOpacity: string;
  modalOpacity: string;
  opacityAnimatedBy: string[];
  scrimRunning: boolean;
}

/** Reads the open dialog's animation state. Returns null before the box mounts. */
function probeDialogMotion(boxSelector: string): Promise<MotionSample | null> {
  return browser.execute((sel: string) => {
    const box = document.querySelector(sel);
    const modal = box?.closest("dialog");
    if (!box || !modal) return null;
    const nonProps = new Set(["offset", "computedOffset", "easing", "composite"]);
    const opacityAnimatedBy: string[] = [];
    let scrimRunning = false;
    for (const anim of document.getAnimations()) {
      const target = anim.effect?.target;
      if (!(target instanceof Node) || !modal.contains(target)) continue;
      const name = anim instanceof CSSAnimation ? anim.animationName : "transition";
      if (anim.playState === "running" && name === "scrim-in") scrimRunning = true;
      const keys = (anim.effect as KeyframeEffect)
        .getKeyframes()
        .flatMap((k) => Object.keys(k as object).filter((p) => !nonProps.has(p)));
      if (keys.includes("opacity")) opacityAnimatedBy.push(`${name} on ${(target as HTMLElement).className}`);
    }
    return {
      boxAnimation: getComputedStyle(box).animationName,
      boxOpacity: getComputedStyle(box).opacity,
      modalOpacity: getComputedStyle(modal).opacity,
      opacityAnimatedBy,
      scrimRunning,
    };
  }, boxSelector);
}

/** Samples the open animation window from the click through the 180 ms fade. */
async function sampleOpening(boxSelector: string, samples = 8): Promise<MotionSample[]> {
  const out: MotionSample[] = [];
  for (let i = 0; i < samples; i++) {
    const s = await probeDialogMotion(boxSelector);
    if (s) out.push(s);
    await browser.pause(25);
  }
  if (out.length === 0) throw new Error(`${boxSelector} never mounted`);
  return out;
}

function expectOpaqueDialog(label: string, samples: MotionSample[]): void {
  // One assertion, with every sample's failures in the reported value: wdio's
  // expect takes no message argument.
  const violations: string[] = [];
  samples.forEach((s, i) => {
    const t = `${label} sample ${i}`;
    if (s.boxAnimation !== "none") violations.push(`${t}: box animates ${s.boxAnimation}`);
    if (s.boxOpacity !== "1") violations.push(`${t}: box opacity ${s.boxOpacity}`);
    if (s.modalOpacity !== "1") violations.push(`${t}: dialog opacity ${s.modalOpacity}`);
    for (const k of s.opacityAnimatedBy) violations.push(`${t}: ${k} animates opacity`);
  });
  expect(violations).toEqual([]);
  // Non-vacuous: at least one sample has to land inside the open animation,
  // otherwise the checks above would pass on a settled dialog alone.
  expect(samples.filter((s) => s.scrimRunning).length).toBeGreaterThan(0);
}

describe("dialog motion: the connection modal opens opaque (launch-beta/21)", () => {
  before(async () => {
    await waitForAppReady();
  });

  it("keeps the box opaque while the scrim fades in", async () => {
    await (await $("[data-testid='conn-gear']")).click();
    const samples = await sampleOpening("[data-connection-panel]");
    expectOpaqueDialog("connection modal", samples);
    await browser.keys(["Escape"]);
    await browser.pause(300);
  });
});

describe("dialog motion: the Set dialog opens opaque (launch-beta/21)", () => {
  before(async () => {
    await waitForAppReady();
    await setTargetPort(SET_AGENT_PORT);
    await typeOid("1.3.6.1.2.1.15433");
    await go("walk");
    await waitForStatus(/^Walk complete: \d+ bindings?$/);
    await browser.waitUntil(
      async () => (await $$("[data-testid='set-pencil']")).length === 3,
      { timeout: 20000, timeoutMsg: "Set pencils did not appear" }
    );
  });

  after(async () => {
    await restoreTargetPort();
  });

  it("keeps the box opaque when it opens over the results list", async () => {
    const found = await browser.execute(() => {
      const norm = (s: string | null) => (s ?? "").replace(/\s+/g, " ").trim();
      const rows = Array.from(document.querySelectorAll("[data-testid='result-row']"));
      for (const r of rows) r.querySelector("[data-testid='set-pencil']")?.removeAttribute("data-e2e-target");
      const row = rows.find((r) => norm(r.textContent).includes("synthSetGuarded.0"));
      const pencil = row?.querySelector("[data-testid='set-pencil']");
      if (!pencil) return false;
      pencil.setAttribute("data-e2e-target", "1");
      return true;
    });
    if (!found) throw new Error("Set pencil not found on row synthSetGuarded.0");

    await (await $("[data-testid='set-pencil'][data-e2e-target='1']")).click();
    const samples = await sampleOpening("[data-testid='set-value-dialog']");
    expectOpaqueDialog("Set dialog", samples);
    // The dialog is readable while it opens: the title is the target's own.
    expect((await (await $("[data-testid='set-dialog-title']")).getText()) ?? "").toContain(
      "synthSetGuarded.0"
    );
    await browser.keys(["Escape"]);
    await browser.pause(300);
  });
});

describe("dialog motion: the Hex View modal opens opaque (launch-beta/21)", () => {
  before(async () => {
    await waitForAppReady();
    await setTargetPort(SYNTH_AGENT_PORT);
    await typeOid("1.3.6.1.2.1.15432.1.4.0");
    await go("get");
    await waitForStatus(/^Get complete: 1 binding$/);
    await (await $("[data-testid='raw-toggle']")).click();
    await browser.pause(300);
  });

  after(async () => {
    const toggle = await $("[data-testid='raw-toggle']");
    if (
      (await toggle.isExisting()) &&
      ((await toggle.getAttribute("class")) ?? "").includes("btn-active")
    ) {
      await toggle.click();
      await browser.pause(200);
    }
    await restoreTargetPort();
  });

  it("keeps the box opaque over the hex dump it opens from", async () => {
    const more = await $("[data-testid='raw-more-bytes']");
    await expect(more).toBeExisting();
    await more.click();
    const samples = await sampleOpening("[data-testid='hex-view-modal']");
    expectOpaqueDialog("Hex View modal", samples);
    await browser.keys(["Escape"]);
    await browser.pause(300);
  });
});
