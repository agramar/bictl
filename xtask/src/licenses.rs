//! The license texts of everything that is compiled into the program.
//!
//! Nearly all of these licenses ask for a copy of their text next to a binary, so `cargo xtask dist` adds this file.

use crate::Result;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
    process::Command,
};

/// Texts of the crates that `package` links on `target`, which is a target triple.
pub fn third_party(root: &Path, package: &str, target: &str) -> Result<String> {
    let meta = cargo(root, &["metadata", "--format-version", "1", "--locked", "--filter-platform", target])?;
    let meta: Value = serde_json::from_slice(&meta)?;

    // Many crates share a text word for word, so each text is printed once.
    let mut texts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut index = Vec::new();
    for (name, version) in linked(root, package, target)? {
        let p = list(&meta["packages"]).find(|p| text(p, "name") == name && text(p, "version") == version);
        let p = p.ok_or_else(|| format!("cargo metadata does not list {name} {version}"))?;
        let name = format!("{name} {version}");
        index.push(format!("{name} - {} - {}", text(p, "license"), text(p, "repository")));
        let dir = Path::new(p["manifest_path"].as_str().unwrap_or_default()).parent().ok_or("no manifest directory")?;
        let found = license_files(dir)?;
        if found.is_empty() {
            texts.entry(format!("No license file; licensed as {}.", text(p, "license"))).or_default().push(name.clone());
        }
        for t in found {
            texts.entry(t).or_default().push(name.clone());
        }
    }
    let mut out = format!("Third-party software in {package} ({target})\n\n{}\n", index.join("\n"));
    out.push_str("\nThe Rust standard library is covered by RUST-LICENSES.html.\n");
    for (t, names) in &texts {
        out.push_str(&format!("\n{}\n{}\n\n{t}\n", "=".repeat(80), names.join(", ")));
    }
    Ok(out)
}

/// Names and versions of the normal dependencies; build and test tools do not end up in the program.
///
/// `cargo metadata` also lists dependencies of features that are off, so this asks `cargo tree`.
fn linked(root: &Path, package: &str, target: &str) -> Result<BTreeSet<(String, String)>> {
    let args = ["tree", "--locked", "--package", package, "--target", target, "--edges", "normal", "--prefix", "none"];
    let tree = String::from_utf8(cargo(root, &args)?)?;
    let crates = tree.lines().filter_map(|l| {
        let mut words = l.split_whitespace();
        Some((words.next()?.to_string(), words.next()?.trim_start_matches('v').to_string()))
    });
    Ok(crates.filter(|(name, _)| name != package).collect())
}

fn cargo(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let out = Command::new(cargo).current_dir(root).args(args).output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    Ok(out.stdout)
}

fn license_files(dir: &Path) -> Result<Vec<String>> {
    let mut names: Vec<_> = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    names.sort_by_key(|e| e.file_name());
    let mut out = Vec::new();
    for e in names {
        let name = e.file_name().to_string_lossy().to_uppercase();
        let is_license =
            ["LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE"].iter().any(|p| name.starts_with(p));
        if is_license && e.path().is_file() {
            out.push(String::from_utf8_lossy(&fs::read(e.path())?).replace("\r\n", "\n").trim().to_string());
        }
    }
    Ok(out)
}

/// The notices of the Rust standard library, which ship with the compiler.
pub fn rust() -> Result<Vec<u8>> {
    let out = Command::new("rustc").args(["--print", "sysroot"]).output()?;
    let file = Path::new(String::from_utf8(out.stdout)?.trim()).join("share/doc/rust/COPYRIGHT-library.html");
    fs::read(&file).map_err(|e| format!("{}: {e}", file.display()).into())
}

fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn text<'a>(p: &'a Value, key: &str) -> &'a str {
    p[key].as_str().unwrap_or("unknown")
}
