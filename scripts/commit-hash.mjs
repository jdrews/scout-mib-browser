// Short git commit hash for build metadata (About dialog). CI release legs
// carry GITHUB_SHA from actions/checkout; local builds ask git directly.
import { execSync } from "node:child_process";

export function shortCommitHash() {
  const sha = process.env.GITHUB_SHA;
  if (sha) return sha.slice(0, 7);
  try {
    return execSync("git rev-parse --short HEAD", {
      stdio: ["ignore", "pipe", "ignore"],
    })
      .toString()
      .trim();
  } catch {
    return "unknown";
  }
}
