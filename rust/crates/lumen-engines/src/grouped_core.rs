//! Windows Task Manager groups our workers by image basename. Only use the
//! labelled copy while it matches the exact bundle used for this build.
#[cfg(any(test, not(windows)))]
use crate::xray::core_updater::{UpdateCancellation, sha256_file};
use lumen_core::constants;
use std::path::{Path, PathBuf};

pub(crate) fn singbox(exe: &Path) -> Option<PathBuf> {
    select(
        exe,
        constants::singbox_path_default(),
        "sing-box",
        "libcronet.dll",
        option_env!("LUMEN_SINGBOX_WORKER"),
    )
}

pub(crate) fn xray(exe: &Path) -> Option<PathBuf> {
    select(
        exe,
        constants::xray_path_default(),
        "Xray",
        "wintun.dll",
        option_env!("LUMEN_XRAY_WORKER"),
    )
}

fn select(
    exe: &Path,
    bundled: PathBuf,
    name: &str,
    dll: &str,
    hashes: Option<&str>,
) -> Option<PathBuf> {
    let hashes = hashes?;
    if !std::env::current_exe()
        .ok()?
        .file_name()?
        .eq_ignore_ascii_case("Lumen.exe")
        || exe.canonicalize().ok()? != bundled.canonicalize().ok()?
    {
        return None;
    }
    verified(
        &bundled,
        &constants::grouped_cores_dir().join(name),
        dll,
        hashes,
    )
}

// Keep startup latency low even with unoptimized Cargo debug builds.
#[cfg(windows)]
fn digest(path: &Path) -> Option<String> {
    use std::io::Read;
    use windows::Win32::Security::Cryptography::{
        BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash, BCryptDestroyHash,
        BCryptFinishHash, BCryptHashData,
    };

    struct Hash(BCRYPT_HASH_HANDLE);
    impl Drop for Hash {
        fn drop(&mut self) {
            // SAFETY: this owns the successful BCryptCreateHash result.
            unsafe {
                let _ = BCryptDestroyHash(self.0);
            }
        }
    }
    let mut file = std::fs::File::open(path).ok()?;
    let mut handle = BCRYPT_HASH_HANDLE::default();
    let mut result = [0u8; 32];
    let mut buf = vec![0; 256 * 1024];
    // SAFETY: CNG owns the hash object. Slices stay live for each call,
    // and the guard releases the handle on every return path.
    unsafe {
        BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut handle, None, None, 0)
            .ok()
            .ok()?;
        let hash = Hash(handle);
        loop {
            let n = file.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            BCryptHashData(hash.0, &buf[..n], 0).ok().ok()?;
        }
        BCryptFinishHash(hash.0, &mut result, 0).ok().ok()?;
    }
    Some(result.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(not(windows))]
fn digest(path: &Path) -> Option<String> {
    sha256_file(path, &UpdateCancellation::default()).ok()
}

fn verified(source: &Path, dir: &Path, dll: &str, hashes: &str) -> Option<PathBuf> {
    let image = dir.join("Lumen.exe");
    let mut parts = hashes.split(',');
    let original = parts.next()?;
    let staged = parts.next()?;
    let library = parts.next()?;
    for (path, expected) in [
        (source, original),
        (&image, staged),
        (&source.with_file_name(dll), library),
        (&dir.join(dll), library),
    ] {
        if digest(path)? != expected {
            return None;
        }
    }
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fallback_on_changed_or_missing_bundle_files() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("original.exe");
        let dir = root.path().join("group");
        std::fs::create_dir(&dir).unwrap();
        let files = [
            source.clone(),
            dir.join("Lumen.exe"),
            source.with_file_name("test.dll"),
            dir.join("test.dll"),
        ];
        let hashes = files
            .iter()
            .enumerate()
            .map(|(i, path)| {
                std::fs::write(path, [i.min(2) as u8]).unwrap();
                sha256_file(path, &UpdateCancellation::default()).unwrap()
            })
            .collect::<Vec<_>>();
        let expected = hashes[..3].join(",");
        let check = || verified(&source, &dir, "test.dll", &expected);
        assert_eq!(check(), Some(files[1].clone()));
        for (i, path) in files.iter().enumerate() {
            std::fs::write(path, b"updated").unwrap();
            assert_eq!(check(), None);
            std::fs::remove_file(path).unwrap();
            assert_eq!(check(), None);
            std::fs::write(path, [i.min(2) as u8]).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires bundled Windows cores and debug staging"]
    fn bundled_workers() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        for (name, source, dll, hashes) in [
            (
                "sing-box",
                "sing-box-extended/sing-box.exe",
                "libcronet.dll",
                option_env!("LUMEN_SINGBOX_WORKER"),
            ),
            (
                "Xray",
                "xray.exe",
                "wintun.dll",
                option_env!("LUMEN_XRAY_WORKER"),
            ),
        ] {
            let start = std::time::Instant::now();
            let worker = verified(
                &root.join("../../../windows/core").join(source),
                &root.join("../../target/debug/lumen-cores").join(name),
                dll,
                hashes.unwrap(),
            )
            .unwrap();
            println!("{name} verified in {:?}", start.elapsed());
            let output = lumen_platform::subprocess::hidden_command(worker)
                .arg("version")
                .output()
                .unwrap();
            assert!(output.status.success());
            assert!(
                String::from_utf8_lossy(&output.stdout)
                    .to_ascii_lowercase()
                    .contains(&name.to_ascii_lowercase())
            );
        }
    }
}
