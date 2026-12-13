// Tauri requires every @tauri-apps/* npm package and its Rust crate to agree on
// major.minor. `tauri build` enforces this, and no CI job runs it, so drift (see
// PR #206: crate 2.5.5 vs npm 2.7.3) surfaces as six failed release legs. The
// CLI's own report only prints and exits 0, so it cannot gate anything; compare
// the two dependency sources directly instead: Cargo.lock for crates, the
// installed tree for npm.
import { readFileSync, existsSync } from "node:fs";

/** name -> [versions] from a Cargo.lock (text parse; needs no cargo). */
function cargoVersions(lock) {
  const out = new Map();
  const block = /\[\[package\]\]\r?\nname = "([^"]+)"\r?\nversion = "([^"]+)"/g;
  for (const [, name, version] of lock.matchAll(block)) {
    if (!out.has(name)) out.set(name, []);
    out.get(name).push(version);
  }
  return out;
}

/** npm package -> crate name; null for packages with no crate counterpart. */
function crateFor(pkg) {
  if (pkg === "@tauri-apps/api") return "tauri";
  if (pkg.startsWith("@tauri-apps/plugin-")) {
    return `tauri-plugin-${pkg.slice("@tauri-apps/plugin-".length)}`;
  }
  return null; // @tauri-apps/cli is a build tool, not a runtime crate.
}

const majorMinor = (v) => v.split(".").slice(0, 2).join(".");

const crates = cargoVersions(readFileSync("Cargo.lock", "utf8"));
const deps = readFileSync("package.json", "utf8");
const declared = Object.keys(
  JSON.parse(deps).dependencies ?? {},
).filter((p) => p.startsWith("@tauri-apps/"));

const missing = declared.filter((p) => !existsSync(`node_modules/${p}/package.json`));
if (missing.length) {
  console.error(`Missing installed packages (run npm ci first): ${missing.join(", ")}`);
  process.exit(1);
}

const bad = [];
for (const pkg of declared) {
  const crate = crateFor(pkg);
  if (!crate) continue;
  const versions = crates.get(crate);
  if (!versions) continue; // npm-only package in this app: nothing to pair.
  const npm = JSON.parse(readFileSync(`node_modules/${pkg}/package.json`, "utf8")).version;
  if (!versions.map(majorMinor).includes(majorMinor(npm))) {
    bad.push(`${crate} (v${versions.join(", v")}) : ${pkg} (v${npm})`);
  }
}

if (bad.length) {
  console.error(
    "Tauri crate/npm versions are mismatched; tauri build will fail:\n  " +
      bad.join("\n  ") +
      "\nAlign them: update Cargo.lock (cargo update -p <crate> --precise <version>)" +
      " and package.json to the same major.minor.",
  );
  process.exit(1);
}
console.log(`Tauri crate/npm parity OK (${declared.length} @tauri-apps packages checked).`);
