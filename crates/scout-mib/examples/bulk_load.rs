//! Bulk-load harness for real-world MIB corpora (e.g. the Observium MIB set).
//!
//! Loads the given directories through the production `Resolver` path and
//! writes a per-file TSV report: primary / fallback / not-loaded, plus module
//! name, node count, encoding fallback and degraded flags. Files are scanned
//! with the same depth limit the resolver uses (max_depth 3).
//!
//! Usage: bulk_load <out.tsv> <dir> [<dir> ...]

use scout_mib::Resolver;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Mirror of `Resolver::collect_mib_files` (max_depth 3, files only).
fn collect(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.filter_map(|e| e.ok()) {
        let path = e.path();
        if path.is_file() {
            out.push(path);
        } else if path.is_dir() && depth < 3 {
            collect(&path, depth + 1, out);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: bulk_load <out.tsv> <dir> [<dir> ...]");
        std::process::exit(2);
    }
    let out_path = &args[0];
    let dirs: Vec<String> = args[1..].to_vec();

    let mut resolver = Resolver::default();
    let stats = resolver.load(&dirs, &[]);

    // Index the loaded-MIB report by file path.
    let mut by_file: BTreeMap<String, scout_mib::LoadedMibInfo> = BTreeMap::new();
    let mut by_module: BTreeMap<String, scout_mib::LoadedMibInfo> = BTreeMap::new();
    for info in resolver.loaded_mibs() {
        by_file.insert(info.file_path.clone(), info.clone());
        by_module
            .entry(info.mib_name.to_uppercase())
            .and_modify(|e| {
                if info.node_count > e.node_count {
                    *e = info.clone();
                }
            })
            .or_insert(info);
    }

    // Scan every candidate file the resolver would have seen.
    let mut files: Vec<PathBuf> = Vec::new();
    for d in &dirs {
        collect(Path::new(d), 1, &mut files);
    }
    files.sort();
    files.dedup();

    let mut out = std::io::BufWriter::new(
        std::fs::File::create(out_path).expect("cannot create report file"),
    );
    writeln!(out, "status\tfile\tmodule\tnodes\tencoding\tdegraded").unwrap();

    let (mut primary, mut fallback, mut not_loaded) = (0usize, 0usize, 0usize);
    for f in &files {
        let path_str = f.to_string_lossy().to_string();
        let row = match by_file.get(&path_str) {
            Some(info) if info.is_fallback => {
                fallback += 1;
                format!(
                    "fallback\t{path_str}\t{}\t{}\t{}\t{}",
                    info.mib_name,
                    info.node_count,
                    info.encoding_fallback.clone().unwrap_or_default(),
                    info.degraded,
                )
            }
            Some(info) => {
                primary += 1;
                format!(
                    "primary\t{path_str}\t{}\t{}\t{}\t{}",
                    info.mib_name,
                    info.node_count,
                    info.encoding_fallback.clone().unwrap_or_default(),
                    info.degraded,
                )
            }
            None => {
                not_loaded += 1;
                // Derive the module name from the file header to see if the
                // family pass picked it up under a deduped name.
                let text = std::fs::read(f)
                    .ok()
                    .map(|b| String::from_utf8_lossy(&b).to_string())
                    .unwrap_or_default();
                let mod_name = scout_mib::detect_module_name_original(&text);
                let in_family = by_module.contains_key(&mod_name.to_uppercase());
                let fam = by_module
                    .get(&mod_name.to_uppercase())
                    .map(|i| i.node_count)
                    .unwrap_or(0);
                format!(
                    "not-loaded\t{path_str}\t{mod_name}\t0\t\tin_family={in_family} fam_nodes={fam}"
                )
            }
        };
        writeln!(out, "{row}").unwrap();
    }
    out.flush().unwrap();

    eprintln!(
        "files={} primary={} fallback={} not-loaded={} parsed={} cached={} nodes={}",
        files.len(),
        primary,
        fallback,
        not_loaded,
        stats.parsed,
        stats.cached,
        resolver.node_count(),
    );
}
