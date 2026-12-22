//! Rules from CLAUDE.md that clippy.toml can't express, checked by reading the source.
//! A failure names the rule and what to do instead.

use std::path::{Path, PathBuf};

/// Every `.rs` file under `src/` except the tests (`engine_tests/`, this file), with its code before the
/// `#[cfg(test)] mod tests` block (the code the app runs).
pub(crate) fn production_sources() -> Vec<(PathBuf, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n != "engine_tests") {
                    walk(&path, out);
                }
            } else if path.extension().is_some_and(|e| e == "rs")
                && path.file_name().is_some_and(|n| n != "architecture.rs")
            {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    files
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path)
                .unwrap()
                .replace("\r\n", "\n");
            let code = text
                .find("#[cfg(test)]\nmod tests")
                .map_or(text.as_str(), |cut| &text[..cut])
                .to_owned();
            (path, code)
        })
        .collect()
}

/// Whether the rest of a string literal after ".mediaopti." is a name `is_orphan_temp` knows:
/// one that is built (it has a `{}` slot) must go on with `w{` or `i{`.
fn temp_name_is_recognised(rest: &str) -> bool {
    let literal = rest.split('"').next().unwrap_or_default();
    !literal.contains('{') || literal.starts_with("w{") || literal.starts_with("i{")
}

fn location(path: &Path, code: &str, at: usize) -> String {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    format!(
        "{}:{}",
        path.strip_prefix(&src).unwrap_or(path).display(),
        code[..at].lines().count()
    )
}

#[test]
fn temp_names_are_the_ones_cleanup_recognises() {
    // `replace::is_orphan_temp` removes `<stem>.mediaopti.w<n>.<ext>` and `.i<n>` leftovers;
    // a name built any other way is either left behind or, worse, makes a user's own file
    // look like a temp.
    let mut wrong = Vec::new();
    for (path, code) in production_sources() {
        for (at, _) in code.match_indices(".mediaopti.") {
            let line_start = code[..at].rfind('\n').map_or(0, |i| i + 1);
            if code[line_start..].trim_start().starts_with("//") {
                continue;
            }
            if !temp_name_is_recognised(&code[at + ".mediaopti.".len()..]) {
                wrong.push(location(&path, &code, at));
            }
        }
    }
    // The rule reads the literal itself, so it holds however rustfmt lays out the call.
    assert!(temp_name_is_recognised("w{worker}.{ext}\","));
    assert!(temp_name_is_recognised("\") {"), "a name being read");
    assert!(!temp_name_is_recognised("t{n}.{ext}\","));
    assert!(
        wrong.is_empty(),
        "temp names must be `<stem>.mediaopti.w<n>.<ext>` or `.i<n>` so `replace::is_orphan_temp` \
         recognises them (CLAUDE.md, 'Temp names must match is_orphan_temp'); built differently at: {wrong:?}"
    );
}

#[test]
fn tests_work_in_folders_that_remove_themselves() {
    // A folder made by hand in the temp folder stays behind when its test fails before the
    // line that removes it (or never had one): 183 of them were found on 2026-12-22.
    fn walk(dir: &Path, wrong: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, wrong);
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (at, call) in text.match_indices("temp_dir()") {
                if makes_a_path(&text[at + call.len()..]) {
                    wrong.push(location(&path, &text, at));
                }
            }
        }
    }
    fn makes_a_path(after: &str) -> bool {
        after.trim_start().starts_with(".join(")
    }
    assert!(makes_a_path("\n            .join(name)"));
    assert!(!makes_a_path(");"));
    let mut wrong = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut wrong,
    );
    assert!(
        wrong.is_empty(),
        "a test makes its folder with `test_dir::TestDir`, which removes it however the test \
         ends; made by hand at: {wrong:?}"
    );
}

#[test]
fn every_exception_to_clippy_toml_says_why() {
    // `#[expect]` (not `allow`) so a stale exception fails the lint, and a reason so a
    // reviewer can check the site against the rule it bypasses.
    let mut bare = Vec::new();
    for (path, code) in production_sources() {
        for (at, _) in code.match_indices("clippy::disallowed_") {
            if path.ends_with("src/main.rs") && at < code.find("\nmod ").unwrap_or(0) {
                continue; // the crate-wide exception for tests, which set up files freely
            }
            let attr_start = code[..at].rfind("#[").unwrap_or(at);
            let attr_end = code[at..].find(']').map_or(code.len(), |i| at + i);
            let attr = &code[attr_start..attr_end];
            if !attr.starts_with("#[expect(") || !attr.contains("reason = \"") {
                bare.push(location(&path, &code, at));
            }
        }
    }
    assert!(
        bare.is_empty(),
        "an exception to clippy.toml's disallowed methods must be `#[expect(clippy::disallowed_methods, \
         reason = \"...\")]` at the narrowest scope; found without it at: {bare:?}"
    );
}
