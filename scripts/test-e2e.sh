#!/bin/bash
set -euo pipefail

# Thin shim: the e2e harness is scripts/e2e-harness.mjs (Node), so the same
# lifecycle runs on Windows and macOS as well as Linux. This entry point stays
# for muscle memory, docs, and scripts/ux-assess.sh.
#
# Usage: scripts/test-e2e.sh [wdio-config] [--agents full|smoke|primary] [extra wdio args...]
# See scripts/e2e-harness.mjs for the lifecycle and the per-platform notes.

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec node "$REPO_ROOT/scripts/e2e-harness.mjs" "$@"
