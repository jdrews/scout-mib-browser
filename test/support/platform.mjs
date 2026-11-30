/**
 * Every per-OS path the e2e harness and the specs need, in one place.
 *
 * Imported by `scripts/e2e-harness.mjs` (plain Node), `wdio*.conf.mjs`, and the
 * TS specs through `test/support/helpers.ts`. Plain `.mjs` (not `.ts`) so the
 * harness can import it without a loader; WDIO transpiles the specs with esbuild
 * and Node resolves the `.mjs` specifier at runtime.
 *
 * The config-dir rules mirror `src-tauri/src/config.rs`, which resolves the
 * app's config with `dirs::config_local_dir()`:
 *   Linux    $XDG_CONFIG_HOME/scout
 *   macOS    $HOME/Library/Application Support/scout
 *   Windows  %LOCALAPPDATA%\scout  (FOLDERID_LocalAppData)
 * If the two ever disagree, the harness seeds a file the app never opens and
 * every spec fails on a missing config.
 */
import os from "os";
import path from "path";

export const platform = process.platform;
export const isWindows = platform === "win32";
export const isMacOS = platform === "darwin";
export const isLinux = platform === "linux";

/** Human-readable platform key for artifacts and logs: "linux" | "windows" | "macos". */
export const platformKey = isWindows ? "windows" : isMacOS ? "macos" : "linux";

/**
 * The app binary cargo produces for this platform, relative to the repo root.
 * Windows appends `.exe`; macOS runs the bare debug binary (no `.app` bundle
 * is needed for the embedded WebDriver provider).
 */
export function appBinaryPath(profile = "debug") {
  const rel = path.join("target", profile, `scout-mib-browser${isWindows ? ".exe" : ""}`);
  // Explicit "./" prefix: wdio.conf.mjs hands this to the tauri-service, which
  // resolves a relative path against the runner's cwd (the repo root).
  return `.${path.sep}${rel}`;
}

/**
 * Home directory, honoring `$HOME` when the harness sets it.
 *
 * `os.homedir()` reads the passwd entry on POSIX and ignores `$HOME`, while the
 * `dirs` crate the app uses prefers `$HOME`. The harness isolates a macOS run
 * by rewriting `HOME`, so preferring it here is what keeps the spec side
 * pointed at the same directory the app opened.
 */
export function homeDir() {
  return process.env.HOME || os.homedir();
}

/** The directory the app reads and writes `config.toml` (and `scout.log.*`) in. */
export function scoutConfigDir() {
  if (isWindows) {
    // On a normal interactive session %LOCALAPPDATA% *is* the known-folder
    // path, so reading it is how you ask the OS for the real location.
    return path.join(process.env.LOCALAPPDATA || path.join(homeDir(), "AppData", "Local"), "scout");
  }
  if (isMacOS) return path.join(homeDir(), "Library", "Application Support", "scout");
  return path.join(process.env.XDG_CONFIG_HOME || path.join(homeDir(), ".config"), "scout");
}

/** The config file itself: the one the app opens, and the harness seeds. */
export function scoutConfigFile() {
  return path.join(scoutConfigDir(), "config.toml");
}

/**
 * `npx` is a `.cmd` shim on Windows, which `child_process.spawn` will not
 * execute without a shell. Every spawn of a Node CLI in the harness goes
 * through this.
 */
export const npxCommand = isWindows ? "npx.cmd" : "npx";
