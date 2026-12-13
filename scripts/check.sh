#!/usr/bin/env bash
# Local compilation check — mirrors the CI workflow.
set -euo pipefail

echo "==> Checking Tauri crate/npm parity..."
node scripts/check-tauri-parity.mjs
echo "==> Building frontend..."
npm run build:web
echo "==> Running cargo check..."
cargo check --workspace --all-targets
echo "==> Check passed."
