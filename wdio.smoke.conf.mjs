// Tier 1 cross-platform smoke lane (docs/scratch/2026-11-29-cross-platform-verification.md).
//
// The subset that proves the app runs on a platform at all: the window comes
// up, the seeded MIBs load, the tree expands, the target connects, a walk
// streams, and a dialog opens opaque. Six spec files, one shared app session,
// in the order below (the specs are order-aware: they share one app instance).
//
// Runs on every PR on windows-latest and macos-latest, advisory at first; the
// full 21-spec suite stays on Linux (wdio.conf.mjs). Start it with the matching
// agent set: `npm run test:e2e:smoke` (scripts/e2e-harness.mjs --agents smoke).
import { config as base } from './wdio.conf.mjs';

export const config = {
  ...base,
  specs: [
    // Platform evidence first: the startup banner, the webview engine, the
    // OS-native config path, and a screenshot. All paths in the files below
    // are platform-neutral (no Xvfb, no ImageMagick, no net-snmp).
    './test/specs-smoke/platform-boot.spec.ts',
    './test/specs/app-shell.spec.ts',
    './test/specs/mib-tree.spec.ts',
    './test/specs/connection.spec.ts',
    './test/specs/operations.spec.ts',
    // Needs the set-capable and synthetic agents to open its dialogs, which is
    // why the harness starts three agents for this lane (--agents smoke).
    './test/specs/dialog-motion.spec.ts',
  ],
  mochaOpts: {
    ui: 'bdd',
    // Cold WebView2/WKWebView plus a debug binary: the same assertions need
    // more headroom off Linux than the 60s the Linux suite is tuned to.
    timeout: 90000,
  },
};
