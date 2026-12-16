//! Bind each released executable to the files bundled alongside it.
use sha2::{Digest, Sha256};
use std::{env, fs, io, path::Path};

fn collect(dir: &Path, root: &Path, entries: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect(&path, root, entries)?;
        } else if kind.is_file() {
            let name = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
                .to_lowercase();
            let mut hash = Sha256::new();
            io::copy(&mut fs::File::open(&path)?, &mut hash)?;
            entries.push(format!("{:x} {name}", hash.finalize()));
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let root = Path::new("../../../windows");
    let mut entries = Vec::new();
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("PROFILE").unwrap() == "release" {
        for relative in [
            "core",
            "assets",
            "zapret",
            "data/external/droute",
            "data/templates",
        ] {
            let path = root.join(relative);
            println!("cargo:rerun-if-changed={}", path.display());
            if path.is_dir() {
                collect(&path, root, &mut entries)?;
            }
        }
    }
    entries.sort();
    fs::write(
        Path::new(&env::var_os("OUT_DIR").unwrap()).join("bundled.txt"),
        entries.join("\n"),
    )
}
