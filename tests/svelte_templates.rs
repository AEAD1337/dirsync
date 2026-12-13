//! Svelte template rules the compiler and svelte-check do not enforce.
//!
//! A `{const x = ...}` or `{let x = ...}` declaration tag is a plain
//! JavaScript binding, evaluated once when its block is created: unlike
//! `{@const}` it is not a derived and never updates. Replacing `{@const}`
//! with `{const}` (4ce3451) froze the status badge at "running" for as long
//! as it stayed mounted, so after a run finished it still read "running".

use std::path::{Path, PathBuf};

fn svelte_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        if path.is_dir() {
            svelte_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "svelte") {
            out.push(path);
        }
    }
}

#[test]
fn templates_use_reactive_const_tags() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("frontend/src");
    let mut files = Vec::new();
    svelte_files(&src, &mut files);
    assert!(
        !files.is_empty(),
        "no .svelte files under {}",
        src.display()
    );

    let mut found = Vec::new();
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        for (i, line) in text.lines().enumerate() {
            if line.contains("{const ") || line.contains("{let ") {
                found.push(format!("{}:{}: {}", file.display(), i + 1, line.trim()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "declaration tags are evaluated once and never update: use {{@const}} instead\n{}",
        found.join("\n")
    );
}
