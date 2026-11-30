import fs from "fs";
import os from "os";
import { readAppLog, waitForAppReady } from "../support/helpers";
import { platformKey, scoutConfigDir, scoutConfigFile } from "../support/platform.mjs";
import { shot, writeJson } from "../support/ux";

/**
 * Cross-platform boot check (first spec in the Tier 1 smoke lane).
 *
 * What a green Linux suite cannot tell you, in four assertions: the binary
 * that cargo produced for THIS platform starts, it renders in this platform's
 * own webview engine (WebKitGTK / WebView2 / WKWebView), it reads and writes
 * its files at the OS-native path, and the window paints. The artifacts it
 * writes (JSON + screenshot) are the evidence a red lane on a machine nobody
 * is sitting at has to be triaged from.
 */

/** `std::env::consts::OS`, which the app's startup banner logs (main.rs startup_banner). */
const EXPECTED_OS: Record<string, string> = { linux: "linux", windows: "windows", macos: "macos" };
/** `std::env::consts::ARCH` keyed by Node's `os.arch()`. */
const EXPECTED_ARCH: Record<string, string> = { x64: "x86_64", arm64: "aarch64" };

describe(`Platform boot (${platformKey})`, () => {
  before(async () => {
    await waitForAppReady();
  });

  it("starts on the platform the harness ran it on", () => {
    const log = readAppLog();
    const m = /Scout MIB Browser (\S+) on (\w+)-(\S+)/.exec(log);
    if (!m) {
      throw new Error(
        `startup banner not found in ${scoutConfigDir()}\n--- app log (tail) ---\n${log.slice(-1500)}`,
      );
    }
    const [, version, osToken, arch] = m;
    expect(osToken).toBe(EXPECTED_OS[platformKey]);
    const wantArch = EXPECTED_ARCH[os.arch()];
    if (wantArch) expect(arch).toBe(wantArch);
    expect(version).toMatch(/^\d+\.\d+\.\d+/);
  });

  it("renders in the platform's own webview engine", async () => {
    const ua: string = await browser.execute(() => navigator.userAgent);
    // All three engines ship an AppleWebKit token; the discriminators are
    // Chrome (WebView2 is Chromium) and its absence (WKWebView, WebKitGTK).
    expect(ua).toContain("AppleWebKit");
    if (platformKey === "windows") expect(ua).toContain("Chrome");
    if (platformKey === "macos") expect(ua).not.toContain("Chrome");

    writeJson(`platform-boot-${platformKey}`, {
      platform: platformKey,
      node: process.version,
      arch: os.arch(),
      osRelease: os.release(),
      userAgent: ua,
      configDir: scoutConfigDir(),
      appLogFiles: fs.readdirSync(scoutConfigDir()).filter((f) => f.startsWith("scout.log.")),
    });
  });

  it("keeps its config and log at the OS-native path", () => {
    // The harness seeded config.toml here; scout.log.* is written by the app,
    // so its presence proves the app resolved the same directory.
    expect(fs.existsSync(scoutConfigFile())).toBe(true);
    expect(fs.readdirSync(scoutConfigDir()).filter((f) => f.startsWith("scout.log."))).not.toHaveLength(0);
  });

  it("paints the window", async () => {
    const file = await shot(`platform-boot-${platformKey}`);
    expect(fs.existsSync(file)).toBe(true);
  });
});
