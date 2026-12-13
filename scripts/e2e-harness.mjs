#!/usr/bin/env node
/**
 * E2E test harness (feature suite, cross-platform smoke lane, UX assessment suite).
 *
 * Usage: node scripts/e2e-harness.mjs [wdio-config] [--agents full|smoke]
 *                                     [extra wdio args...]
 *        (default config: wdio.conf.mjs; `--spec test/specs/foo.spec.ts` runs
 *         a single spec file)
 *
 * Lifecycle (everything torn down on exit, success or failure):
 *   1. Isolate the app's config dir and seed scout/config.toml (curated test
 *      MIBs + the local mock agent) so a run never touches the developer's
 *      own config.
 *   2. Start the mock SNMP agents.
 *   3. Start Vite on port 5173 (the app's devUrl).
 *   4. Run WDIO: under Xvfb on Linux, directly on Windows/macOS.
 *
 * Node (not bash) so the same harness runs on all three platforms. The three
 * things that differ, and how this file handles them:
 * - Config location. Linux isolates via XDG_CONFIG_HOME, macOS via HOME (dirs
 *   prefers $HOME). Windows cannot: SHGetKnownFolderPath ignores a rewritten
 *   %LOCALAPPDATA%, so the seed goes to the real per-user path. Whatever was
 *   there is moved aside, in that same directory, under
 *   `config.toml.e2e-backup`, and put back on exit — beside the file rather
 *   than in the temp dir, so a run killed before its exit handler leaves the
 *   user's config recoverable instead of deleted.
 * - Webview storage. The UI persists panel geometry, theme and the last
 *   operation to localStorage, which WebKitGTK keeps under XDG_DATA_HOME (macOS:
 *   under $HOME), not in the config dir. Isolating it gives every run the
 *   first-run layout the specs assume; see isolateWebviewStorage.
 * - Display: xvfb-run wraps the run on Linux; Windows and macOS have a real
 *   window server on a CI runner and need nothing.
 * - Readiness probes: `snmpget` (net-snmp) is absent on Windows, so agents are
 *   probed with scripts/snmp-probe.py (pysnmp, already a snmpsim dependency).
 */
import { spawn, spawnSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import { fileURLToPath } from "url";
import {
  appBinaryPath,
  isLinux,
  isMacOS,
  isWindows,
  npxCommand,
  platformKey,
  scoutConfigDir,
} from "../test/support/platform.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "..");

const info = (msg) => console.log(`[e2e] ${msg}`);
const warn = (msg) => console.warn(`[e2e] ${msg}`);
const die = (msg) => {
  console.error(`[e2e] ERROR: ${msg}`);
  process.exit(1);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const envNum = (name, fallback) => Number(process.env[name] || fallback);

// ── Arguments ────────────────────────────────────────────────────────────────
const argv = process.argv.slice(2);
const harnessFlags = [];
const wdioArgs = [];
for (let i = 0; i < argv.length; i++) {
  if (argv[i] === "--agents") {
    harnessFlags.push(["agents", argv[++i]]);
    continue;
  }
  if (argv[i].startsWith("--agents=")) {
    harnessFlags.push(["agents", argv[i].slice("--agents=".length)]);
    continue;
  }
  wdioArgs.push(argv[i]);
}
// The wdio config is the first non-flag argument. `npm run test:e2e` bakes it
// in ahead of any passthrough flag, so `-- --spec x` arrives behind it; a direct
// `node scripts/e2e-harness.mjs --spec x` must not read `--spec` as the config.
const WDIO_CONFIG = wdioArgs[0] && !wdioArgs[0].startsWith("-") ? wdioArgs.shift() : "wdio.conf.mjs";
const AGENTS_MODE = Object.fromEntries(harnessFlags).agents || "full";

// ── Ports ────────────────────────────────────────────────────────────────────
const AGENT_PORT = envNum("E2E_AGENT_PORT", 11611);
// Synthetic ifStackTable (multi-component index, 600 rows) for the table specs.
const SYNTH_AGENT_PORT = envNum("E2E_SYNTH_AGENT_PORT", 11612);
// Set-capable scalars (echo Sets, wrongValue rejections) for the Set specs.
const SET_AGENT_PORT = envNum("E2E_SET_AGENT_PORT", 11613);
// Binds UDP and never answers: the timeout specs need a peer only a per-request
// deadline can end (launch-beta/28).
const BLACKHOLE_PORT = envNum("E2E_BLACKHOLE_PORT", 11698);
const VITE_PORT = 5173;

// Which agents a run needs. The cross-platform smoke lane is the reason this
// exists: fewer moving parts on a runner we cannot debug interactively.
const AGENT_SETS = {
  smoke: ["agent", "synth", "set"],
  full: ["agent", "synth", "set", "blackhole"],
};
if (!AGENT_SETS[AGENTS_MODE]) {
  die(`unknown --agents mode "${AGENTS_MODE}" (expected full|smoke)`);
}

// ── Work dir and config isolation ────────────────────────────────────────────
const WORK_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "scout-e2e-"));
/**
 * Where a Windows run parks the user's real config while it seeds its own.
 * Beside the file, not in WORK_DIR: the rename is atomic, and a run killed
 * hard (SIGKILL, a runner timeout) has no exit handler — its backup then waits
 * in the user's config dir, where a lost config gets looked for, instead of in
 * a temp dir the next cleanup already deleted.
 */
const WINDOWS_BACKUP = "config.toml.e2e-backup";
/** First line of the config this harness writes; how its own seed is recognized. */
const SEED_MARKER = "# Written by scripts/e2e-harness.mjs for the e2e run.";
/** What the run owes the user's config dir on exit; null when it never touched it. */
let configRestore = null;

/**
 * Points the app at a scratch config dir. Returns the `scout` directory to seed.
 */
function isolateConfig() {
  if (isWindows) {
    const dir = scoutConfigDir();
    const file = path.join(dir, "config.toml");
    const backup = path.join(dir, WINDOWS_BACKUP);
    fs.mkdirSync(dir, { recursive: true });
    /** True when the file is this harness's own writing, recognized by its header. */
    const isSeed = (p) => fs.existsSync(p) && fs.readFileSync(p, "utf8").startsWith(SEED_MARKER);

    if (fs.existsSync(backup)) {
      // An earlier run died before its exit handler, so the parked copy is the
      // user's file. Put it back only when what occupies `file` now is that
      // run's own seed (or nothing): a config the user wrote since is newer and
      // wins, and the copy moves to a dated name instead of overwriting it.
      if (!fs.existsSync(file) || isSeed(file)) {
        warn(`stale ${WINDOWS_BACKUP} from an interrupted run: restoring it`);
        fs.rmSync(file, { force: true });
        fs.renameSync(backup, file);
      } else {
        const stamp = new Date().toISOString().replace(/[:.]/g, "-");
        warn(
          `stale ${WINDOWS_BACKUP} from an interrupted run, and a newer config: ` +
            `keeping the config, copy moved to ${backup}.${stamp}`,
        );
        fs.renameSync(backup, `${backup}.${stamp}`);
      }
    }
    // Park the user's config, when there is one and it is theirs. An orphan seed
    // — this harness's own writing with no parked copy beside it, from a run
    // that was killed — is not preserved: the run that ends with nothing there
    // is the one that leaves the directory as the user left it.
    if (fs.existsSync(file) && !isSeed(file)) {
      configRestore = { file, backup };
      fs.renameSync(file, backup);
      warn(`existing config moved aside (restored on exit): ${backup}`);
    } else {
      configRestore = { file, backup: null };
    }
    info(`config: Windows cannot isolate via env, seeding the real per-user path`);
    return dir;
  }
  if (isMacOS) {
    // dirs (the app) and Node both honor $HOME, so a temp HOME isolates the run.
    process.env.HOME = path.join(WORK_DIR, "home");
  } else {
    process.env.XDG_CONFIG_HOME = path.join(WORK_DIR, "config");
  }
  // Ask platform.mjs where the app will now look, rather than spelling the
  // per-OS layout out again: it mirrors config.rs, and a second copy of that
  // rule is how a run ends up seeding a file the app never opens.
  return scoutConfigDir();
}

/**
 * Gives the run a private webview storage dir.
 *
 * The UI persists panel geometry, theme and the last-used operation to
 * localStorage, and WebKitGTK keeps that under XDG_DATA_HOME (macOS: under
 * $HOME), which isolating the config dir does not reach. Without this, a pane
 * resized in the app once leaked into every run: the geometry specs then
 * asserted overflow on a pane that had none, failing on a developer's machine
 * and passing on a runner, which starts with no stored layout.
 *
 * Windows cannot isolate: the same known-folder rule that blocks rewriting
 * %LOCALAPPDATA% for the config blocks it here, so a Windows run reads the
 * user's storage and must not depend on the first-run layout.
 *
 * Call after isolateConfig: on macOS the isolation is the temp $HOME it sets.
 */
function isolateWebviewStorage() {
  if (isWindows) return;
  if (isMacOS) return; // covered by the temp HOME
  process.env.XDG_DATA_HOME = path.join(WORK_DIR, "data");
}

/**
 * Forces the app onto the display the run started.
 *
 * A developer's desktop session leaks in through the environment: GTK prefers
 * Wayland whenever WAYLAND_DISPLAY is set, so on a Wayland machine the window
 * maps on the user's desktop instead of the Xvfb server xvfb-run started. DOM
 * specs cannot see it, because WebDriver drives the webview in-process, so they
 * all pass; the wheel input the syslog scroll spec sends is XTEST on the X
 * display, which then has no window under the pointer. That is a spec that
 * fails on one machine, deterministically, and passes on a runner, which has no
 * session to leak.
 */
function forceX11Display() {
  if (!isLinux) return; // macOS and Windows runners have a real display, no Wayland
  delete process.env.WAYLAND_DISPLAY;
  delete process.env.WAYLAND_SOCKET;
  process.env.GDK_BACKEND = "x11";
  process.env.XDG_SESSION_TYPE = "x11";
}

/** TOML literal string: no escape processing, so Windows backslashes stay as typed. */
function tomlPath(p) {
  if (p.includes("'")) die(`test fixture path contains a single quote: ${p}`);
  return `'${p}'`;
}

function seedConfig(dir) {
  fs.mkdirSync(dir, { recursive: true });
  const target = `[target]
community = "public"
host = "127.0.0.1"
port = ${AGENT_PORT}
version = "v2c"

[ui]
# The credential-persistence specs exercise the opted-in posture; the
# product default is off (launch-beta/04).
save_credentials = true
`;
  // E2E_EMPTY_MIBS=1 seeds an empty [mib] section: the first-run posture where
  // the backend's bundled-MIB fallback must take over (launch-beta/20).
  const mib =
    process.env.E2E_EMPTY_MIBS === "1"
      ? `[mib]
directories = []
files = []
`
      : `[mib]
directories = [${tomlPath(path.join(REPO_ROOT, "test", "mibs"))}]
files = [${tomlPath(path.join(REPO_ROOT, "test", "mibs-extra", "EXTRA-MIB"))}]
`;
  const file = path.join(dir, "config.toml");
  fs.writeFileSync(file, `${SEED_MARKER}\n\n${mib}\n${target}`);
  return file;
}

// ── Process bookkeeping ──────────────────────────────────────────────────────
const children = [];

/** Spawns a long-lived helper; stdout/stderr go to a per-run log file. */
function start(name, cmd, args, { logFile, shell = false, inherit = false } = {}) {
  const out = logFile ? fs.openSync(logFile, "w") : "inherit";
  const child = spawn(cmd, args, {
    cwd: REPO_ROOT,
    env: process.env,
    stdio: inherit ? "inherit" : ["ignore", out, out],
    shell,
    // Own process group on POSIX, so cleanup kills the whole tree (npx -> node
    // -> the app). Windows has no process groups; cleanup uses taskkill /T.
    detached: !isWindows,
  });
  if (logFile) {
    fs.closeSync(out);
  }
  children.push({ name, pid: child.pid });
  child.on("error", (e) => warn(`${name} spawn error: ${String(e).split("\n")[0]}`));
  // A helper that dies early is the story; say so at the moment it happens,
  // with what it managed to print.
  child.on("exit", (code, signal) => {
    if (cleaned) return;
    let tail = "";
    if (logFile) {
      try {
        tail = fs.readFileSync(logFile, "utf8").trim().split("\n").slice(-6).join(" | ");
      } catch {
        /* no log to quote */
      }
    }
    warn(`${name} exited (code=${code} signal=${signal})${tail ? `: ${tail}` : ""}`);
  });
  return child;
}

function stopAll() {
  for (const { name, pid } of children) {
    if (!pid) continue;
    try {
      if (isWindows) {
        spawnSync("taskkill", ["/pid", String(pid), "/T", "/F"], { stdio: "ignore" });
      } else {
        process.kill(-pid, "SIGTERM");
      }
    } catch {
      try {
        process.kill(pid, "SIGTERM");
      } catch {
        /* already gone */
      }
    }
  }
  // Linux: sweep leftovers from earlier runs on this machine (the bash harness
  // did the same). PID kills cover everything on Windows/macOS, where a stray
  // responder would also collide with a later run's port.
  if (isLinux) {
    for (const pattern of [
      "snmpsim-command-responder",
      "snmpsim.commands.responder",
      "blackhole-agent.py",
      "vite",
    ]) {
      spawnSync("pkill", ["-f", pattern], { stdio: "ignore" });
    }
  }
}

/**
 * Puts the user's real config dir back exactly as the run found it: their file
 * in place, this run's seed gone. Only Windows needs it — Linux and macOS seed
 * a temp dir that leaves with WORK_DIR.
 */
function restoreConfig() {
  if (!configRestore) return;
  const { file, backup } = configRestore;
  try {
    fs.rmSync(file, { force: true }); // the config this run seeded
    if (backup) {
      fs.renameSync(backup, file);
      info(`restored pre-existing config: ${file}`);
    } else {
      info(`removed the config this run seeded: ${file}`);
    }
  } catch (e) {
    warn(`could not restore ${file}: ${String(e).split("\n")[0]}`);
  }
}

let cleaned = false;
async function cleanup(code) {
  if (cleaned) return;
  cleaned = true;
  info("cleaning up e2e environment...");
  stopAll();
  await sleep(500);
  stopAll(); // SIGKILL pass for anything that ignored SIGTERM
  restoreConfig();
  fs.rmSync(WORK_DIR, { recursive: true, force: true });
  process.exit(code);
}

// ── Python ───────────────────────────────────────────────────────────────────
/** Resolves the interpreter: `python` on Windows, `python3` elsewhere, `py -3` last. */
function resolvePython() {
  const candidates = isWindows
    ? [["python", []], ["python3", []], ["py", ["-3"]]]
    : [["python3", []], ["python", []]];
  for (const [cmd, pre] of candidates) {
    const r = spawnSync(cmd, [...pre, "-c", "import sys; print(sys.version.split()[0])"], {
      encoding: "utf8",
    });
    if (r.status === 0) {
      return { cmd, pre, version: r.stdout.trim() };
    }
  }
  die(
    "no Python interpreter found. The e2e suite needs snmpsim: pip install snmpsim pysmi cryptography",
  );
}

// ── Mock SNMP agents ─────────────────────────────────────────────────────────
/** OIDs the readiness probe asks each agent for (must exist in its recording). */
const PROBE_OIDS = {
  agent: "1.3.6.1.2.1.1.5.0", // sysName.0
  synth: "1.3.6.1.2.1.31.1.2.1.3.1.1", // ifStackTable row
  set: "1.3.6.1.2.1.15433.1.0", // set-capable scalar
};

async function startAgents(py) {
  const want = AGENT_SETS[AGENTS_MODE];
  // snmpsim makedirs(confdir.cache) on startup and races when responders start
  // concurrently: losers hit FileExistsError and exit before listening. One
  // shared --cache-dir, created up front, makes every agent take the
  // "already exists" path on all three platforms.
  const cacheDir = path.join(WORK_DIR, "snmpsim");
  fs.mkdirSync(cacheDir, { recursive: true });

  const specs = [
    { key: "agent", label: "mock SNMP agent", port: AGENT_PORT, rec: null },
    {
      key: "synth",
      label: "synthetic ifStack agent",
      port: SYNTH_AGENT_PORT,
      rec: path.join("test", "snmprec", "synthetic-ifstack.snmprec"),
    },
    {
      key: "set",
      label: "set-capable agent",
      port: SET_AGENT_PORT,
      rec: path.join("test", "snmprec", "set-capable.snmprec"),
    },
  ];

  for (const s of specs) {
    if (!want.includes(s.key)) continue;
    info(`starting ${s.label} on port ${s.port}...`);
    const args = [
      ...py.pre,
      path.join(HERE, "snmpsim-test.py"),
      "--port",
      String(s.port),
      "--cache-dir",
      cacheDir,
    ];
    if (s.rec) args.push(path.join(REPO_ROOT, s.rec));
    start(s.key, py.cmd, args, { logFile: path.join(WORK_DIR, `${s.key}-agent.log`) });
  }

  if (want.includes("blackhole")) {
    info(`starting UDP black hole on port ${BLACKHOLE_PORT}...`);
    start(
      "blackhole",
      py.cmd,
      [...py.pre, path.join(HERE, "blackhole-agent.py"), String(BLACKHOLE_PORT)],
      { logFile: path.join(WORK_DIR, "blackhole.log") },
    );
  }

  for (const s of specs) {
    if (!want.includes(s.key)) continue;
    await probeAgent(s, py);
  }
}

/**
 * Waits until an agent answers an SNMP Get. Fast-fails with the agent's own log
 * on the log, so "the agent did not come up" names a cause instead of a timeout.
 */
async function probeAgent(spec, py) {
  const probe = path.join(HERE, "snmp-probe.py");
  for (let i = 1; i <= 30; i++) {
    const r = spawnSync(
      py.cmd,
      [
        ...py.pre,
        probe,
        "--host",
        "127.0.0.1",
        "--port",
        String(spec.port),
        "--oid",
        PROBE_OIDS[spec.key],
        "--timeout",
        "2",
      ],
      { encoding: "utf8" },
    );
    if (r.status === 0) {
      info(`${spec.key} agent answered (${r.stdout.trim()})`);
      return;
    }
    if (r.status === 2) {
      // Probe unusable (pysnmp missing or its API moved): the bash harness's
      // fixed grace period, never worse than the old behavior.
      warn(`SNMP probe unavailable (${r.stderr.trim()}); waiting 3s instead`);
      await sleep(3000);
      return;
    }
    await sleep(1000);
  }
  await failWithLog(
    `${spec.key}-agent`,
    `${spec.label} did not answer on port ${spec.port} within 30 probes`,
  );
}

// ── Vite ─────────────────────────────────────────────────────────────────────
/**
 * The app loads its frontend from `devUrl` (http://localhost:5173), so probe the
 * names it uses. Node 24 resolves `localhost` IPv6-first and Vite binds what it
 * resolves, so a 127.0.0.1-only probe can miss a healthy server.
 */
const VITE_PROBE_URLS = [
  `http://localhost:${VITE_PORT}`,
  `http://127.0.0.1:${VITE_PORT}`,
  `http://[::1]:${VITE_PORT}`,
];

/**
 * A cold checkout re-optimizes Vite's dependencies on first start, which on a CI
 * runner takes minutes, not the ~1.5s it takes locally. The bash harness
 * tolerated an unready server here (its probe loop never failed the run: WDIO
 * started late and the app's own startup timeout absorbed it), so the budget
 * has to cover the cold case.
 */
const VITE_READY_TIMEOUT_MS = 180_000;

async function viteReady() {
  for (const url of VITE_PROBE_URLS) {
    try {
      const res = await fetch(url, { signal: AbortSignal.timeout(1000) });
      if (res.status < 500) return url;
    } catch {
      /* try the next name */
    }
  }
  return null;
}

/** Quotable tail of a helper's log, for the failure message. */
function logTail(name, lines = 25) {
  try {
    return fs.readFileSync(path.join(WORK_DIR, `${name}.log`), "utf8").split("\n").slice(-lines).join("\n");
  } catch {
    return "(no log)";
  }
}

/** Fails the run with the helper's own log, and ships the logs to CI. */
async function failWithLog(name, message) {
  console.error(`[e2e] ERROR: ${message}. ${name}.log:\n${logTail(name)}`);
  preserveFailureLogs();
  await cleanup(1);
}

async function startVite() {
  info(`starting Vite dev server on port ${VITE_PORT}...`);
  start("vite", npxCommand, ["vite", "--port", String(VITE_PORT)], {
    logFile: path.join(WORK_DIR, "vite.log"),
    shell: isWindows,
  });
  const deadline = Date.now() + VITE_READY_TIMEOUT_MS;
  for (let tick = 1; Date.now() < deadline; tick++) {
    const url = await viteReady();
    if (url) {
      info(`Vite is ready (${url})`);
      return;
    }
    if (tick % 20 === 0) info(`still waiting for Vite on port ${VITE_PORT}...`);
    await sleep(1000);
  }
  await failWithLog("vite", `Vite did not answer on port ${VITE_PORT} within ${VITE_READY_TIMEOUT_MS / 1000}s`);
}

// ── Test fixtures ────────────────────────────────────────────────────────────
function ensureTestMibs() {
  const needed = [
    path.join("test", "mibs", "BROKEN-MIB"),
    path.join("test", "mibs-extra", "EXTRA-MIB"),
  ];
  if (needed.every((f) => fs.existsSync(path.join(REPO_ROOT, f)))) return;
  info("test/mibs incomplete: running prepare-test-mibs.sh...");
  const r = spawnSync("bash", [path.join(HERE, "prepare-test-mibs.sh")], {
    cwd: REPO_ROOT,
    stdio: "inherit",
  });
  if (r.status !== 0 || r.error) {
    die(
      "test MIB fixtures are missing and scripts/prepare-test-mibs.sh could not run " +
        "(it needs bash and the vendored references/ireasoning MIBs).",
    );
  }
}

// ── Failure artifacts ────────────────────────────────────────────────────────
/** Copies everything that explains a failure into e2e-failure-logs/ (CI uploads it). */
function preserveFailureLogs() {
  const dest = path.join(REPO_ROOT, "e2e-failure-logs");
  fs.mkdirSync(dest, { recursive: true });
  const sources = [];
  for (const f of fs.readdirSync(WORK_DIR)) {
    if (f.endsWith(".log")) sources.push(path.join(WORK_DIR, f));
  }
  // The app's own System Log: the startup banner line in it names the version
  // and the OS-arch the binary really ran as, which is the first thing to know
  // when a Windows or macOS lane goes red.
  try {
    for (const f of fs.readdirSync(scoutConfigDir())) {
      if (f.startsWith("scout.log.")) sources.push(path.join(scoutConfigDir(), f));
    }
  } catch {
    /* config dir absent: the app never started */
  }
  for (const src of sources) {
    try {
      fs.copyFileSync(src, path.join(dest, path.basename(src)));
    } catch {
      /* best effort */
    }
  }
  info(`E2E failed; logs saved to ${dest}`);
}

// ── Main ─────────────────────────────────────────────────────────────────────
async function main() {
  const py = resolvePython();
  const binary = path.join(REPO_ROOT, appBinaryPath());
  info(`platform=${platformKey} node=${process.version} python=${py.version}`);
  info(`work dir: ${WORK_DIR}`);
  info(`agents=${AGENTS_MODE} wdio config=${WDIO_CONFIG}`);
  info(`app binary: ${binary}${fs.existsSync(binary) ? "" : "  <-- MISSING (cargo build --features scout-mib-browser/wdio)"}`);

  ensureTestMibs();
  const seeded = seedConfig(isolateConfig());
  isolateWebviewStorage();
  forceX11Display();
  info(`seeded config: ${seeded}`);

  await startAgents(py);
  await startVite();

  info(`running E2E tests (wdio config: ${WDIO_CONFIG})...`);
  const code = await new Promise((resolve) => {
    const cmd = isLinux ? "xvfb-run" : npxCommand;
    // The Tauri window is 1200x800, so the Xvfb screen must be at least that
    // large: pointer input is clamped to the screen edge otherwise. The UX
    // suite exports a larger value for unclipped screenshots.
    const args = isLinux
      ? [
          "--auto-servernum",
          "-s",
          `-screen 0 ${process.env.E2E_XVFB_SCREEN || "1280x900"}x24`,
          npxCommand,
          "wdio",
          "run",
          WDIO_CONFIG,
          ...wdioArgs,
        ]
      : ["wdio", "run", WDIO_CONFIG, ...wdioArgs];
    const child = start("wdio", cmd, args, { shell: isWindows && !isLinux, inherit: true });
    child.on("close", (c) => resolve(c ?? 1));
  });

  if (code !== 0) preserveFailureLogs();
  await cleanup(code);
}

for (const sig of ["SIGINT", "SIGTERM"]) {
  process.on(sig, () => {
    void cleanup(130);
  });
}

main().catch(async (e) => {
  console.error(`[e2e] ERROR: ${e && e.stack ? e.stack : String(e)}`);
  await cleanup(1);
});
