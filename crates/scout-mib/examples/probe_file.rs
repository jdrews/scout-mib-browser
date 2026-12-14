//! Per-file diagnostic probe: runs the mib-rs parse on one file with full
//! diagnostics and prints every error, plus the regex-fallback outcome.
//!
//! Usage: probe_file <file.mib>

use std::path::Path;

/// Mirror of the crate-internal `read_mib_text`.
fn read_mib_text(path: &Path) -> Result<(String, Option<String>), String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("Cannot read {}: {}", path.display(), e))?;
    let bytes = bytes.strip_prefix("\u{FEFF}".as_bytes()).unwrap_or(&bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok((text.to_string(), None)),
        Err(_) => {
            let (decoded, _, _) = encoding_rs::WINDOWS_1252.decode(bytes);
            Ok((decoded.into_owned(), Some("windows-1252".to_string())))
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 1 {
        eprintln!("usage: probe_file <file.mib>");
        std::process::exit(2);
    }
    let path = Path::new(&args[0]);

    let (content, enc) = match read_mib_text(path) {
        Ok(v) => v,
        Err(e) => {
            println!("READ-ERROR: {e}");
            return;
        }
    };
    if let Some(enc) = &enc {
        println!("encoding-fallback: {enc}");
    }

    let module = scout_mib::detect_module_name_original(&content);
    println!("module: {module:?}");
    if module.is_empty() {
        println!("NO-MODULE-HEADER: DEFINITIONS regex did not match");
    }

    let source = mib_rs::source::memory(&module, content.as_bytes());
    let result = mib_rs::Loader::new()
        .source(source)
        .modules([module.clone()])
        .resolver_strictness(mib_rs::ResolverStrictness::Permissive)
        .load();

    match result {
        Ok(mib) => {
            let diags: Vec<_> = mib
                .diagnostics()
                .iter()
                .filter(|d| {
                    matches!(
                        d.severity,
                        mib_rs::Severity::Error | mib_rs::Severity::Severe
                    )
                })
                .collect();
            println!("mib-rs: Ok, {} error/severe diagnostics", diags.len());
            for d in diags.iter().take(15) {
                println!(
                    "  [{:?}] {} {:?}:{:?} {}",
                    d.severity,
                    d.code,
                    d.line,
                    d.column,
                    d.message.replace('\n', " ")
                );
            }
        }
        Err(e) => println!("mib-rs: Err({e:?})"),
    }

    // Regex fallback outcome.
    let mut ex = scout_mib::FallbackExtractor::new();
    match ex.extract_from_file(path) {
        Ok((nodes, tables)) => println!(
            "fallback: {} nodes, {} tables, module {:?}",
            nodes.len(),
            tables.len(),
            ex.last_mib_name()
        ),
        Err(e) => println!("fallback: Err({e})"),
    }
}
