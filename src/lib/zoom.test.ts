import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { clampZoom, zoomStep, zoomLabel, zoomIn, zoomOut, zoomReset, setZoom, ZOOM_MIN, ZOOM_MAX } from "./zoom";
import { S } from "$lib/stores.svelte";
import { invoke } from "@tauri-apps/api/core";

const mockedInvoke = invoke as ReturnType<typeof vi.fn>;

// Whole-UI zoom (ui-zoom/01): the step grid and range are the user contract
// (50 %–200 % in 10 % steps) and the float snap is what keeps the menu label,
// the footer %, and config.toml free of 1.2000000000000002.

describe("clampZoom", () => {
  it("clamps to the 50 %–200 % range", () => {
    expect(clampZoom(0.1)).toBe(ZOOM_MIN);
    expect(clampZoom(0)).toBe(ZOOM_MIN);
    expect(clampZoom(5)).toBe(ZOOM_MAX);
  });

  it("snaps off-grid values to the 10 % step grid", () => {
    expect(clampZoom(1.14)).toBe(1.1);
    expect(clampZoom(1.16)).toBe(1.2);
    expect(clampZoom(1.2000000000000002)).toBe(1.2);
  });

  it("falls back to 100 % for values that are not numbers", () => {
    expect(clampZoom(NaN)).toBe(1);
    expect(clampZoom(Infinity)).toBe(1);
  });
});

describe("zoomStep", () => {
  it("steps by 10 % without float drift", () => {
    let z = 1.0;
    for (let i = 0; i < 10; i++) z = zoomStep(z, 0.1);
    expect(z).toBe(2.0);
    for (let i = 0; i < 10; i++) z = zoomStep(z, -0.1);
    expect(z).toBe(1.0);
  });

  it("stops at the range bounds", () => {
    expect(zoomStep(ZOOM_MAX, 0.1)).toBe(ZOOM_MAX);
    expect(zoomStep(ZOOM_MIN, -0.1)).toBe(ZOOM_MIN);
  });
});

describe("zoomLabel", () => {
  it("renders whole percents", () => {
    expect(zoomLabel(1)).toBe("100 %");
    expect(zoomLabel(1.3)).toBe("130 %");
    expect(zoomLabel(0.5)).toBe("50 %");
  });
});

describe("setZoom and steps", () => {
  beforeEach(() => {
    mockedInvoke.mockReset();
    mockedInvoke.mockResolvedValue(undefined);
    S.zoom = 1;
  });

  afterEach(() => {
    S.zoom = 1;
  });

  it("stores the clamped zoom and persists it to [ui] zoom", async () => {
    await setZoom(3.3);
    expect(S.zoom).toBe(ZOOM_MAX);
    expect(mockedInvoke).toHaveBeenCalledWith("config_write", {
      path: "ui.zoom",
      value: ZOOM_MAX,
    });
  });

  it("steps in, out, and reset from the current level", async () => {
    await zoomIn();
    expect(S.zoom).toBe(1.1);
    await zoomIn();
    expect(S.zoom).toBe(1.2);
    await zoomOut();
    expect(S.zoom).toBe(1.1);
    await zoomReset();
    expect(S.zoom).toBe(1);
  });

  it("a failed config write keeps the zoom applied for the session", async () => {
    mockedInvoke.mockRejectedValue("disk full");
    await zoomIn();
    expect(S.zoom).toBe(1.1);
    await expect(zoomOut()).resolves.toBeUndefined();
    expect(S.zoom).toBe(1);
  });
});
