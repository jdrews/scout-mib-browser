//! Family-pass probe: replays `Resolver::family_pass` for a directory set
//! and prints the outcome (module count, unresolved refs, error).
//!
//! Usage: probe_family <dir> [<dir> ...]

use std::collections::HashSet;
use std::path::{Path, PathBuf};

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
    let dirs: Vec<String> = std::env::args().skip(1).collect();
    let mut files: Vec<PathBuf> = Vec::new();
    for d in &dirs {
        collect(Path::new(d), 1, &mut files);
    }
    files.sort();

    let mut sources: Vec<(String, Vec<u8>)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for path in &files {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let bytes = bytes.strip_prefix("\u{FEFF}".as_bytes()).unwrap_or(&bytes);
        let text = match std::str::from_utf8(bytes) {
            Ok(t) => t.to_string(),
            Err(_) => {
                let (decoded, _, _) = encoding_rs::WINDOWS_1252.decode(bytes);
                decoded.into_owned()
            }
        };
        let name = scout_mib::detect_module_name_original(&text);
        if name.is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        if name.chars().all(|c| c.is_ascii_digit()) {
            println!(
                "SUSPECT numeric module name {name:?} from {}",
                path.display()
            );
        }
        sources.push((name, text.into_bytes()));
    }
    println!("files={} sources={}", files.len(), sources.len());

    match scout_mib::MibRsLoader::new().load_family(&sources) {
        Ok(family) => {
            let nodes: usize = family.results.values().map(|(n, _)| n.len()).sum();
            println!(
                "family Ok: {} modules, {} nodes, {} unresolved refs",
                family.results.len(),
                nodes,
                family.unresolved.len()
            );
            for (module, (nodes, _)) in family.results.iter() {
                println!("  module {module}: {} nodes", nodes.len());
            }
            let mut by_kind: std::collections::BTreeMap<String, usize> =
                std::collections::BTreeMap::new();
            for u in &family.unresolved {
                *by_kind.entry(u.kind.clone()).or_default() += 1;
            }
            println!("unresolved by kind: {by_kind:?}");
            for u in family.unresolved.iter().take(10) {
                println!("  [{}] {} -> {}: {}", u.kind, u.module, u.symbol, u.reason);
            }
        }
        Err(e) => println!("family Err: {e}"),
    }
}
