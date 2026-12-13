# Development

How to build, run, and test Scout MIB Browser. See [README.md](README.md) for what the app is.

## Prerequisites

- **Node.js** 18+
- **Rust** (latest stable) [rustup.rs](https://rustup.rs)
- **System dependencies** for Tauri on Linux:

```bash
# Debian/Ubuntu
sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file librsvg2-dev

# Fedora
sudo dnf install webkit2gtk4.1-devel gtk3-devel librsvg2-devel \
  fuse fuse-libs gstreamer-plugins-base desktop-file-utils
```

## Development

```bash
npm install          # install JS/Rust deps (Rust compiles on first run)

npm run dev          # full app: Svelte + Rust with hot reload
```

The Tauri CLI handles orchestration: it starts the Vite dev server, then launches the Rust backend. Changes to either layer trigger a reload.

## Build Commands

| Script | Command | Description |
|--------|---------|-------------|
| `dev` | `npm run dev` | Full app in development mode (hot reload) |
| `build` | `npm run build` | Release build, generates installers/bundles |
| `tauri:debug` | `npm run tauri:debug` | Unoptimized full build for fast iteration |
| `dev:web` | `npm run dev:web` | Frontend-only (Vite dev server) |
| `build:web` | `npm run build:web` | Frontend-only production bundle |

### Fedora AppImage Workaround

On Fedora, the AppImage bundler may fail with "More than one architectures were found". Set these environment variables to work around it ([tauri#13258](https://github.com/tauri-apps/tauri/issues/13258)):

```bash
ARCH=x86_64 NO_STRIP=true npm run build
```

## App Icon

The app icon is the Lucide `radar` glyph on the daisyUI dark palette. The 1024×1024 source is `src-tauri/app-icon.png`; the bundled set is the five files listed in `bundle.icon` (`src-tauri/icons/`: 32x32, 128x128, 128x128@2x, `.icns`, `.ico`). To regenerate after changing the source, run `npx tauri icon src-tauri/app-icon.png` from `src-tauri/` and then **delete the extras it generates** (`Square*Logo*.png`, `android/`, `ios/`, `64x64.png`, `icon.png`); this app is desktop-only and the bundler only consumes the five listed files.

## Bundled MIBs

`src-tauri/mibs/` holds ~57 standard IETF MIBs (core, network, security, DISMAN) taken from [net-snmp's mibs tree](https://github.com/net-snmp/net-snmp/tree/master/mibs) (BSD-licensed; each file keeps its original copyright header). They ship as Tauri resources (`bundle.resources` in `tauri.conf.json`) and are loaded automatically **only when none of the configured MIB directories contain files**; on systems with net-snmp installed, the system MIBs win, so no module is loaded twice. Dev/source builds read `src-tauri/mibs/` directly (the app falls back to the checkout path when the resource dir has no `mibs/`).

## Checks

```bash
npm run check        # TypeScript + Svelte type checking
npm run check:rust   # Rust compilation check (no linking, fast)
```

## Running CI Locally with act

Run the GitHub Actions workflow (`.github/workflows/ci.yml`) locally with [act](https://github.com/nektos/act).

### Prerequisites

- **act** installed (e.g. `brew install act`, or a binary from the [releases](https://github.com/nektos/act/releases)).
- **A container engine act can reach.** A directly-launched rootless engine (docker/podman) often can't complete the user-namespace handshake in a restricted/sandboxed shell. The reliable option is the **rootless podman systemd socket service**, which runs outside that process tree:

  ```bash
  systemctl --user enable --now podman.socket
  export DOCKER_HOST=unix:///run/user/$(id -u)/podman/podman.sock
  ```

  (With a normal Docker daemon, just ensure it's running and set `DOCKER_HOST` if it's non-default.)

### Building the runner image

`act` runs each job as the image's default user, so the runner image
([scripts/act-runner.Dockerfile](scripts/act-runner.Dockerfile)) is shaped
to mirror a real GitHub Actions runner (see the comments in the file for
the why behind each piece). Build it once from the repo root:

```bash
docker build -f scripts/act-runner.Dockerfile -t act-ubuntu .
```

### Running

```bash
# all jobs
act -P ubuntu-latest=act-ubuntu --pull=false

# a single job
act -j verify-web -P ubuntu-latest=act-ubuntu --pull=false
act -j verify-rust -P ubuntu-latest=act-ubuntu --pull=false
act -j e2e -P ubuntu-latest=act-ubuntu --pull=false
```

- `--pull=false` is required: the wrapper image is local, not on a registry.
- This act version has no `-I` flag; select the image with `-P <platform>=<image>` (the workflow uses `runs-on: ubuntu-latest`).
- All three jobs pass with this image (verified: `verify-rust`, `verify-web`, and `e2e`: 16/16 spec files).

### Running the Release Workflow Locally (throwaway)

The release workflow (`.github/workflows/release.yml`) is a `workflow_dispatch`, so
simulate the dispatch with an event file. act can only run the Linux x64 leg
(no macOS/Windows/ARM runners), so the checksum job's artifact-count guard
(10 files) correctly fails on the partial matrix; that is the expected
outcome, not a bug:

```bash
# event payload: the required `tag` dispatch input
printf '{"event":"workflow_dispatch","inputs":{"tag":"v0.1.0-act-local"}}' > /tmp/release-event.json

export DOCKER_HOST=unix:///run/user/$(id -u)/podman/podman.sock
act workflow_dispatch \
  -P ubuntu-latest=docker.io/scout/act-latest-user1001:latest \
  -P ubuntu-24.04=docker.io/scout/act-latest-user1001:latest \
  -P ubuntu-24.04-arm=docker.io/scout/act-latest-user1001:latest \
  --pull=false \
  --artifact-server-path /tmp/act-artifacts \
  -j verify -j build -j checksum \
  --matrix platform:ubuntu-24.04 \
  -e /tmp/release-event.json
```

- `workflow_dispatch` is the event name and MUST be the positional argument
  (not just the `event` field in the event file). act only populates the
  `inputs` context from the event file's `inputs` when the event name is
  `workflow_dispatch`; otherwise `inputs.tag` is empty and the workflow's
  "Validate tag format" step fails with `Tag must start with 'v' (got '')`.
- `--matrix key:value` (colon, not `=`) filters the build matrix to one leg.
- `--artifact-server-path` enables act's local artifact server so the
  `upload-artifact` → `download-artifact` round trip works.
- Without a `GITHUB_TOKEN`, tauri-action builds only and skips the Release,
  and the publish steps are skipped; the run ends at SHA256SUMS generation.
- Verified: `verify` passes, the Linux x64 leg builds the AppImage and uploads
  it as `scout-mib-browser-<ver>-linux-amd64.AppImage`, and the checksum job
  fails the count guard with `Expected 10 release artifacts, found 1`.

## E2E Testing

End-to-end tests use [WebdriverIO](https://webdriver.io/) with the embedded Tauri WebDriver provider. The test runner starts a Vite dev server, launches the app, and drives the UI through WebDriver.

The WebDriver server is embedded in the app binary itself (cargo feature
`scout-mib-browser/wdio`, built by `test:e2e:build`), so no external driver
package is required. In particular `webkit2gtk-driver` is NOT needed (it is
not packaged on Fedora 44). The WebKitGTK library from Prerequisites
(`webkit2gtk4.1`) is sufficient; verified working on Fedora 44 with
`webkit2gtk4.1-2.52.5`.

### System Dependencies

Install these before running E2E tests:

**Ubuntu/Debian:**
```bash
sudo apt install xvfb libgbm1 libasound2-data \
  libatk-bridge2.0-0 libcups2 libdrm2 libxkbcommon0 \
  libxcomposite1 libxdamage1 libxrandr2
```

**Fedora:**
```bash
sudo dnf install xorg-x11-server-Xvfb mesa-libgbm \
  alsa-lib atkmm cups-libs libdrm libxkbcommon \
  libXcomposite libXdamage libXrandr
```

**Python (every platform):**

The suite starts mock SNMP agents in Python, so the harness needs Python
packages alongside the OS ones:

```bash
python3 -m pip install snmpsim pysmi cryptography   # `python -m pip` on Windows
python3 -m pip install python-xlib                  # Linux only
```

- `snmpsim` — the mock agent (`scripts/snmpsim-test.py`) every spec walks
  against. Missing, the agent dies on import and the run fails with
  `did not answer on port ... within 30 probes`; with no Python at all the
  harness dies up front: `The e2e suite needs snmpsim:
  pip install snmpsim pysmi cryptography`.
- `pysmi` — a runtime dep of snmpsim's responder that snmpsim's metadata does
  not declare, so `pip install snmpsim` alone yields an agent that cannot
  start; the failure surfaces as an agent timeout ~30 probes later.
- `cryptography` — snmpsim >= 1.5 configures its default USM user with
  privacy, and the responder exits at startup without this package.
- `pysnmp` — used by the readiness probe (`scripts/snmp-probe.py`); it ships
  with snmpsim, no separate install. Missing, the probe exits 2 and the
  harness falls back to a 3 s grace period per agent — slower, not broken.
- `python-xlib` — Linux only: `test/specs/system-log.spec.ts` sends real
  mouse-wheel events to the X server; that spec's wheel helper fails on
  `from Xlib import ...` without it.

The harness picks the interpreter itself — `python3` on Linux/macOS, `python`
on Windows, `py -3` as the last resort — so install the packages for whichever
it finds. On a PEP 668 distro (recent Fedora/Ubuntu), system Python refuses
`pip install`: add `--break-system-packages`, as CI does, or use a venv the
harness's interpreter resolution will reach.

### Running Tests

| Script | Command | Description |
|--------|---------|-------------|
| `test:e2e` | `npm run test:e2e` | Full e2e lifecycle: mock agents + isolated config + Vite + WDIO |
| `test:e2e:smoke` | `npm run test:e2e:smoke` | Cross-platform smoke subset (`wdio.smoke.conf.mjs`, 3 mock agents) |
| `test:e2e:build` | `npm run test:e2e:build` | Build Rust first, then run E2E tests |
| `test:e2e:agent` | `npm run test:e2e:agent` | Run only the mock SNMP agent (snmpsim) on port 11611, for manual testing |

`scripts/e2e-harness.mjs` owns that lifecycle (`scripts/test-e2e.sh` is a shim
for it): it prepares a scratch config dir pre-seeded with a config pointing at
the curated MIBs in `test/mibs/` (regenerated by `scripts/prepare-test-mibs.sh`
if missing), starts the mock SNMP agents, starts Vite on port 5173, runs WDIO,
and cleans up all processes and temp files on both success and failure.

It is Node, not bash, so the same harness runs on Linux, Windows, and macOS.
Two things differ per platform, and the harness is where they are handled:

| | Linux | Windows | macOS |
|---|---|---|---|
| Config isolation | temp `XDG_CONFIG_HOME` | not isolatable: seeds the real `%LOCALAPPDATA%\scout`; an existing config is parked there as `config.toml.e2e-backup` and put back on exit, and a config the run seeded where the user had none is deleted (`SHGetKnownFolderPath` ignores a rewritten `%LOCALAPPDATA%`) | temp `HOME` |
| Display | `xvfb-run` | none needed | none needed |

The third piece of platform plumbing is identical on all three: agent
readiness is probed with `scripts/snmp-probe.py` (pysnmp), because `snmpget`
(net-snmp) is absent off Linux.

### Cross-platform smoke lane

CI runs the full 21-spec suite on Linux and a 6-spec smoke subset on
`windows-latest` and `macos-latest` (`e2e-smoke` in `.github/workflows/ci.yml`,
`wdio.smoke.conf.mjs`). The subset proves the platform-specific surface: the
binary that platform built starts, paints in WebView2 / WKWebView, reads its
config from the OS-native path, and completes a walk against a live agent.
`test/specs-smoke/platform-boot.spec.ts` writes the evidence (a JSON platform
report, a screenshot, and the app's own startup banner line naming
`<version> on <os>-<arch>`).

The lane is advisory: the repo ruleset requires no status checks, so a red
Windows or macOS lane does not block a merge. It graduates to a required check
after 10 consecutive greens on `main`. What the hosted runners cannot see
(Windows 11 DPI, native dialogs, installers, SmartScreen/Gatekeeper, trackpad
feel) is a release-time manual pass, and Linux-only specs stay off the lane:
`test/specs-ux/**` (X-framebuffer screenshots) and `system-log.spec.ts`
(Xlib wheel events).

### Writing Specs

- One spec, repeatedly: `npm run test:e2e -- --spec test/specs/x.spec.ts`;
  repeat `--spec` for more files (a comma-separated list is not accepted). To
  run a spec N times, put the loop in a **script file**: on Linux the harness's
  cleanup also sweeps leftovers with `pkill -f` over `vite`, `blackhole-agent.py`
  and the snmpsim responder, so a parent shell whose command line contains one
  of those names kills itself mid-loop.
- The global `expect` is the `expect` package, **not** chai: it takes one
  argument. `expect(value, "why")` throws "Expect takes at most one argument"
  mid-assertion, so put diagnosis in a thrown `Error` (or in
  `browser.waitUntil`'s `timeoutMsg`).
- Runs use fixed ports (Vite 5173, snmpsim 11611–11613) and one Xvfb display,
  so only one run may be in flight; specs share a single app session, which is
  why a case that reloads the app inherits whatever the previous case left
  behind (normalize state at the top of the test).
- The flat results view is **virtualized**: rows mount on a deferred observe +
  ResizeObserver cycle, which lags the status flush that ends a run. After a
  completion, wait for `[data-testid='result-row']` before reading
  `results-body`; a synchronous read can see the sticky header with the row in
  the store and not in the DOM. Rows below the fold must be scrolled into the
  window (`raw-view.spec`'s `scrollRowIntoView`).
- Anything that reads the config file after a keystroke must poll: target
  persistence is debounced (~300 ms), so a fixed pause races the write.
- Reload-heavy cases need per-describe headroom (`this.timeout(120000)`): each
  reload is a full startup, and on a saturated runner the 60 s mocha default
  then measures the machine, not the product.

## Testing Windows Artifacts under Wine

The Windows x64 release artifact can be smoke-tested under Wine to verify it runs
without a Windows host. Because Scout is a Tauri app, it needs the WebView2
runtime, which Wine lacks and the Evergreen WebView2 installer fails to install
under Wine, so the setup feeds the app a Fixed Version Runtime directly.

`npm run test:smoke:windows` (`scripts/smoke-windows.sh`) launches the binary
under Wine and asserts it comes up, finds the runtime, renders, and loads MIBs.
It expects the binary and the runtime `.cab` in `test/windows/` (or
`SCOUT_WINDOWS_BIN` / `SCOUT_WV2_CAB`) and fails with guidance if they're
missing. See [docs/wine-windows-artifacts.md](docs/wine-windows-artifacts.md)
for the manual setup steps.
