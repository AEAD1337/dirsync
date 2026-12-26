//! The duplicate step of `scripts/cargo-cooldown.js`: a second version of a
//! crate that an update adds beside one already locked is dropped again when
//! cargo accepts the locked one for every dependent. The functions run in
//! Node, on lockfile text and a stand-in for the cargo command; where no
//! Node is installed (a CLI-only build does not need it) the tests skip.

/// Runs `body` in Node with the script's exports in scope as `m`, the
/// `lock(...)` helper (lockfile text from "name version" strings) and
/// `result(value)`, which hands a value back as JSON.
fn node(body: &str) -> Option<serde_json::Value> {
    let script = format!(
        "{}/scripts/cargo-cooldown.js",
        env!("CARGO_MANIFEST_DIR").replace('\\', "/")
    );
    let source = "registry+https://github.com/rust-lang/crates.io-index";
    let driver = format!(
        r#"const m = require({script:?});
const lock = (...crates) => crates.map((c) => {{
  const [name, version] = c.split(' ');
  return `[[package]]\nname = "${{name}}"\nversion = "${{version}}"\nsource = "{source}"\n`;
}}).join('\n');
const result = (value) => console.log(JSON.stringify(value));
{body}"#
    );
    let out = match std::process::Command::new("node")
        .args(["-e", &driver])
        .output()
    {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipped: no node on PATH");
            return None;
        }
        Err(e) => panic!("node: {e}"),
    };
    assert!(
        out.status.success(),
        "node failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    // The script logs what it does; the result is the last line.
    Some(serde_json::from_str(stdout.lines().last().expect("no result")).unwrap())
}

#[test]
fn an_added_version_beside_a_locked_one_is_a_duplicate() {
    let Some(found) = node(
        "const before = m.readLock(lock('windows-sys 0.60.2', 'windows-sys 0.61.2')).versions;
         const now = m.readLock(lock('windows-sys 0.60.2', 'windows-sys 0.61.2', 'windows-sys 0.101.0')).versions;
         result(m.duplicates(before, now));",
    ) else {
        return;
    };
    assert_eq!(
        found,
        serde_json::json!([{ "name": "windows-sys", "version": "0.101.0", "target": "0.61.2" }])
    );
}

#[test]
fn an_upgrade_a_new_crate_and_an_old_duplicate_are_left_alone() {
    let Some(found) = node(
        "const before = m.readLock(lock('tokio 1.54.2', 'syn 2.0.119', 'syn 3.0.10')).versions;
         const now = m.readLock(lock('tokio 1.55.0', 'syn 2.0.119', 'syn 3.0.10', 'fresh 1.0.0')).versions;
         result(m.duplicates(before, now));",
    ) else {
        return;
    };
    assert_eq!(found, serde_json::json!([]));
}

#[test]
fn an_upgrade_beside_an_older_line_is_not_a_duplicate() {
    // 0.12.3 replaces 0.12.2 on its own semver line; 0.10.4 was beside it all
    // along. Collapsing the two would downgrade block-buffer.
    let Some(found) = node(
        "const before = m.readLock(lock('block-buffer 0.10.4', 'block-buffer 0.12.2')).versions;
         const now = m.readLock(lock('block-buffer 0.10.4', 'block-buffer 0.12.3')).versions;
         result(m.duplicates(before, now));",
    ) else {
        return;
    };
    assert_eq!(found, serde_json::json!([]));
}

#[test]
fn a_duplicate_cargo_can_resolve_leaves_the_lockfile() {
    let Some(found) = node(
        "const original = lock('windows-sys 0.61.2');
         let file = lock('windows-sys 0.61.2', 'windows-sys 0.101.0');
         const calls = [];
         m.dropDuplicates(m.readLock(original).versions, {
           read: () => file,
           write: (text) => { file = text; },
           cargo: (args) => { calls.push(args.join(' ')); file = original; },
         });
         result({ calls, clean: file === original });",
    ) else {
        return;
    };
    assert_eq!(
        found,
        serde_json::json!({
            "calls": ["update -p windows-sys@0.101.0 --precise 0.61.2"],
            "clean": true
        })
    );
}

#[test]
fn a_duplicate_a_dependent_requires_stays() {
    let Some(found) = node(
        "const updated = lock('syn 2.0.119', 'syn 3.0.10');
         let file = updated;
         m.dropDuplicates(m.readLock(lock('syn 2.0.119')).versions, {
           read: () => file,
           write: (text) => { file = text; },
           cargo: () => { throw new Error('failed to select a version'); },
         });
         result(file === updated);",
    ) else {
        return;
    };
    assert_eq!(found, serde_json::json!(true));
}

#[test]
fn a_drop_that_brings_in_an_unchecked_version_is_undone() {
    // The ages were checked before this step: whatever cargo pulls in here
    // has not been, so it must not get past the cooldown.
    let Some(found) = node(
        "const updated = lock('windows-sys 0.61.2', 'windows-sys 0.101.0');
         let file = updated;
         m.dropDuplicates(m.readLock(lock('windows-sys 0.61.2')).versions, {
           read: () => file,
           write: (text) => { file = text; },
           cargo: () => { file = lock('windows-sys 0.61.2', 'windows-link 0.3.0'); },
         });
         result(file === updated);",
    ) else {
        return;
    };
    assert_eq!(found, serde_json::json!(true));
}

#[test]
fn a_duplicate_another_one_requires_is_retried_after_that_one_is_dropped() {
    // windows-sys 0.101 pins windows-link 0.101, which comes first in the
    // lockfile: cargo refuses to drop it until windows-sys 0.101 is gone.
    let Some(found) = node(
        "const original = lock('windows-link 0.2.1', 'windows-sys 0.61.2');
         let file = lock('windows-link 0.2.1', 'windows-link 0.101.0', 'windows-sys 0.61.2', 'windows-sys 0.101.0');
         m.dropDuplicates(m.readLock(original).versions, {
           read: () => file,
           write: (text) => { file = text; },
           cargo: (args) => {
             if (args[2] === 'windows-sys@0.101.0') {
               file = lock('windows-link 0.2.1', 'windows-link 0.101.0', 'windows-sys 0.61.2');
             } else if (file.includes('\"windows-sys\"\\nversion = \"0.101.0\"')) {
               throw new Error('failed to select a version');
             } else {
               file = original;
             }
           },
         });
         result(file === original);",
    ) else {
        return;
    };
    assert_eq!(found, serde_json::json!(true));
}

#[test]
fn a_duplicate_that_left_with_an_earlier_one_is_not_asked_about() {
    let Some(found) = node(
        "const original = lock('jiff 1.0.0', 'jiff-static 1.0.0');
         let file = lock('jiff 1.0.0', 'jiff 2.0.0', 'jiff-static 1.0.0', 'jiff-static 2.0.0');
         const calls = [];
         m.dropDuplicates(m.readLock(original).versions, {
           read: () => file,
           write: (text) => { file = text; },
           cargo: (args) => { calls.push(args[2]); file = original; },
         });
         result(calls);",
    ) else {
        return;
    };
    assert_eq!(found, serde_json::json!(["jiff@2.0.0"]));
}
