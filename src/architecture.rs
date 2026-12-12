//! Rules from CLAUDE.md that clippy.toml can't express, checked by reading the source.
//! A failure names the rule and what to do instead.

use std::path::{Path, PathBuf};

/// Every `.rs` file under `src/` except the tests (`engine_tests/`, this file), with its code before the
/// `#[cfg(test)] mod tests` block (the code the app runs).
fn production_sources() -> Vec<(PathBuf, String)> {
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
            let line = code[line_start..].lines().next().unwrap_or_default();
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") || !line.contains("format!") {
                continue; // comments, and code that reads names rather than building them
            }
            let rest = &code[at + ".mediaopti.".len()..];
            if !(rest.starts_with("w{") || rest.starts_with("i{")) {
                wrong.push(location(&path, &code, at));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "temp names must be `<stem>.mediaopti.w<n>.<ext>` or `.i<n>` so `replace::is_orphan_temp` \
         recognises them (CLAUDE.md, 'Temp names must match is_orphan_temp'); built differently at: {wrong:?}"
    );
}

#[test]
fn every_exception_to_clippy_toml_says_why() {
    // `#[expect]` (not `allow`) so a stale exception fails the lint, and a reason so a
    // reviewer can check the site against the rule it bypasses.
    let mut bare = Vec::new();
    for (path, code) in production_sources() {
        for (at, _) in code.match_indices("clippy::disallowed_") {
            let line_start = code[..at].rfind('\n').map_or(0, |i| i + 1);
            if code[line_start..].starts_with("#![cfg_attr(test, allow(") {
                continue; // main.rs: tests set up files freely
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
