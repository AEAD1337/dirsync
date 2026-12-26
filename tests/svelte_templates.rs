//! Svelte template rules the compiler and svelte-check do not enforce.
//!
//! A `{const x = ...}` or `{let x = ...}` declaration tag is a plain
//! JavaScript binding, evaluated once when its block is created: unlike the
//! deprecated `{@const}` it is not a derived and never updates. Replacing
//! `{@const}` with `{const}` (4ce3451) froze the status badge at "running"
//! for as long as it stayed mounted, so after a run finished it still read
//! "running". The replacement that keeps updating is
//! `{const x = $derived(...)}`.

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

/// A declaration tag whose value is not a derived, so it never updates.
fn is_frozen_tag(line: &str) -> bool {
    ["{const ", "{let "].iter().any(|tag| {
        line.split(tag).skip(1).any(|rest| {
            let value = rest.split_once('=').map_or("", |(_, v)| v.trim_start());
            !value.starts_with("$derived(") && !value.starts_with("$derived.by(")
        })
    })
}

#[test]
fn only_declaration_tags_without_derived_are_frozen() {
    for frozen in [
        "{const status = running ? 'running' : 'idle'}",
        "{let index = first + i}",
        "{const a = $derived(b)}{const c = a}",
        "{const label = format($derived)}",
    ] {
        assert!(is_frozen_tag(frozen), "{frozen}");
    }
    for live in [
        "{const status = $derived(running ? 'running' : 'idle')}",
        "{const rows = $derived.by(() => visible())}",
        "<span class={['badge', { on: status === 'on' }]}>",
    ] {
        assert!(!is_frozen_tag(live), "{live}");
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
            if is_frozen_tag(line) {
                found.push(format!("{}:{}: {}", file.display(), i + 1, line.trim()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "declaration tags are evaluated once and never update: wrap the value in $derived(...)\n{}",
        found.join("\n")
    );
}
