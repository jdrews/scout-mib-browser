import { S } from "./stores.svelte";
import { configWrite } from "./tauriCommands";

// Whole-UI zoom (ui-zoom/01): a uniform webview scale, not per-pane font
// sizing. The webview zooms every pane, modal, and icon together, which is
// what a display-density preference needs; per-pane font tweaks were the
// judgment call this ticket replaces.

/** Lower bound of the zoom range (50 %). */
export const ZOOM_MIN = 0.5;

/** Upper bound of the zoom range (200 %). */
export const ZOOM_MAX = 2.0;

/** Zoom step (10 %), browser-like. */
export const ZOOM_STEP = 0.1;

/** Default zoom (100 %). */
export const ZOOM_DEFAULT = 1.0;

/** Clamps into [50 %, 200 %] and snaps to the 10 % step grid. The snap keeps
 *  floats on exact grid points: repeated steps accumulate drift
 *  (1.1 + 0.1 = 1.2000000000000002), which would leak into the menu label,
 *  the footer %, and the config file. */
export function clampZoom(z: number): number {
  if (!Number.isFinite(z)) return ZOOM_DEFAULT;
  const snapped = Math.round(z / ZOOM_STEP) * ZOOM_STEP;
  // One more rounding: 1.1 * 3 is 3.3000000000000003-style noise even after
  // the divide/multiply round-trip.
  return Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, Math.round(snapped * 100) / 100));
}

/** The zoom after one `delta`-sized step from `current`, clamped to range. */
export function zoomStep(current: number, delta: number): number {
  return clampZoom(current + delta);
}

/** The zoom as a menu/footer label, e.g. "130 %". */
export function zoomLabel(z: number): string {
  return `${Math.round(z * 100)} %`;
}

/** True inside the Tauri webview; false in plain-browser dev mode, where
 *  there is no webview to scale (the browser's own Ctrl+= stays in charge). */
function inTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** Scales the whole webview. Best-effort: a failed set_zoom must never break
 *  the app, so the promise is swallowed and the logical zoom state stands —
 *  but the rejection is logged, because a missing capability (zoom controls
 *  that visibly do nothing) must be findable in devtools, not silent. */
export async function applyWebviewZoom(zoom: number): Promise<void> {
  if (!inTauri()) return;
  try {
    const { getCurrentWebview } = await import("@tauri-apps/api/webview");
    await getCurrentWebview().setZoom(zoom);
  } catch (err) {
    // WebKitGTK can refuse a zoom on some platforms; the UI keeps working at
    // the last applied scale.
    console.warn("webview setZoom failed:", err);
  }
}

/** Sets the zoom: clamped, applied to the webview, and persisted to
 *  `[ui] zoom` in config.toml. Persistence is fire-and-forget — a failed
 *  write costs a lost preference, not a frozen control. */
export async function setZoom(zoom: number): Promise<void> {
  const z = clampZoom(zoom);
  S.zoom = z;
  await applyWebviewZoom(z);
  void configWrite("ui.zoom", z).catch(() => {});
}

/** One step in (Ctrl+= on the keyboard, `+` in the footer, View menu). */
export function zoomIn(): Promise<void> {
  return setZoom(zoomStep(S.zoom, ZOOM_STEP));
}

/** One step out (Ctrl+-). */
export function zoomOut(): Promise<void> {
  return setZoom(zoomStep(S.zoom, -ZOOM_STEP));
}

/** Back to 100 % (Ctrl+0, footer % click). */
export function zoomReset(): Promise<void> {
  return setZoom(ZOOM_DEFAULT);
}
