//! `cargo xtask dist`: builds the archive that users download.
//!
//! Panic messages contain the paths of the source files, and with them the name of the user who built the program, so the
//! build replaces those paths. The archive also holds the licenses of everything in the program.

use crate::{licenses, Result};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const PACKAGE: &str = "bictl";

pub fn run(root: &Path) -> Result<()> {
    let target = env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), |d| root.join(d));
    let program = build(root, &target)?;

    // Also the names that the installers and the release workflow use.
    let arch = match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    let name = format!("{PACKAGE}-{}-{arch}", env::consts::OS);
    let dist = target.join("dist");
    let dir = dist.join(&name);
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(&dir)?;
    fs::copy(&program, dir.join(program.file_name().ok_or("the program has no name")?))?;
    // README.md and its translations link to each other.
    let names = fs::read_dir(root)?.map(|e| Ok(e?.file_name())).collect::<Result<Vec<_>>>()?;
    let readmes = names.into_iter().filter(|n| n.to_str().is_some_and(|n| n.starts_with("README.") && n.ends_with(".md")));
    for file in ["LICENSE", "NOTICE.md"].into_iter().map(Into::into).chain(readmes) {
        fs::copy(root.join(&file), dir.join(&file))?;
    }
    fs::write(dir.join("THIRD-PARTY-LICENSES.txt"), licenses::third_party(root, PACKAGE, &host()?)?)?;
    fs::write(dir.join("RUST-LICENSES.html"), licenses::rust()?)?;

    println!("{}", archive(&dist, &name)?.display());
    Ok(())
}

fn build(root: &Path, target: &Path) -> Result<PathBuf> {
    let home = env::var_os("USERPROFILE").filter(|_| cfg!(windows)).or_else(|| env::var_os("HOME")).ok_or("no home directory")?;
    let home = Path::new(&home);
    let cargo_home = env::var_os("CARGO_HOME").map_or_else(|| home.join(".cargo"), Into::into);
    // The last matching prefix wins, so the most specific ones come last.
    let mut flags = Vec::new();
    for (path, name) in [(home, "/home"), (&cargo_home, "/cargo"), (root, "/bictl")] {
        flags.push(format!("--remap-path-prefix={}={name}", path.display()));
    }
    // Unlike RUSTFLAGS, this is added to the linker settings in .cargo/config.toml.
    let config = format!("target.'cfg(all())'.rustflags={}", serde_json::to_string(&flags)?);
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut build = Command::new(cargo);
    build.current_dir(root).args(["build", "--release", "--locked", "--package", PACKAGE, "--config", &config]);
    if !build.status()?.success() {
        return Err("the build failed".into());
    }

    let program = target.join("release").join(format!("{PACKAGE}{}", env::consts::EXE_SUFFIX));
    let data = String::from_utf8_lossy(&fs::read(&program)?).to_ascii_lowercase();
    for path in [home, &cargo_home, root] {
        let path = path.to_string_lossy();
        for form in [path.to_string(), path.replace('\\', "/")] {
            if data.contains(&form.to_ascii_lowercase()) {
                return Err(format!("{} contains the path {form}", program.display()).into());
            }
        }
    }
    Ok(program)
}

/// Packs `dist/name` with the `tar` of the system, which writes zip files on Windows.
fn archive(dist: &Path, name: &str) -> Result<PathBuf> {
    let (tar, file, format) = if cfg!(windows) {
        let system = env::var_os("SystemRoot").ok_or("SystemRoot is not set")?;
        (Path::new(&system).join("System32").join("tar.exe"), format!("{name}.zip"), "-acf")
    } else {
        (PathBuf::from("tar"), format!("{name}.tar.gz"), "-czf")
    };
    if !Command::new(tar).current_dir(dist).args([format, &file, name]).status()?.success() {
        return Err(format!("could not create {file}").into());
    }
    Ok(dist.join(file))
}

/// The target triple of this computer.
fn host() -> Result<String> {
    let out = String::from_utf8(Command::new("rustc").arg("-vV").output()?.stdout)?;
    let host = out.lines().find_map(|l| l.strip_prefix("host: ")).ok_or("rustc does not tell its host")?;
    Ok(host.into())
}
