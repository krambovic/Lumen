//! Preflight for a portable install without a trusted old file manifest.
//! Only the running executable and a byte-identical compatibility copy are
//! proven replaceable. Never merge package defaults into live user data.
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use zip::ZipArchive;

use super::{sha256_file, sha256_reader};

const MAX_FILES: usize = 8192;
const MAX_MEMBER: u64 = 512 * 1024 * 1024;
const MAX_PACKAGE: u64 = 2 * 1024 * 1024 * 1024;
const REQUIRED: &[&str] = &[
    "lumen.exe",
    "core/xray.exe",
    "core/sing-box-extended/sing-box.exe",
    "core/sing-box-extended/libcronet.dll",
    "core/wintun.dll",
    "zapret/exe/winws2.exe",
];

#[derive(Debug)]
pub struct PortablePlan {
    pub exe_hash: String,
    pub replace_bridge: bool,
}

fn regular_file(root: &Path, relative: &str) -> Result<std::path::PathBuf> {
    let path = root.join(relative);
    // Compare canonical paths by components, never by a string prefix. Fail
    // closed even on a junction to a different file under the same root.
    let canonical = path.canonicalize()?;
    ensure!(
        canonical == path && canonical.is_file(),
        "Не удалось подтвердить путь компонента portable: {relative}"
    );
    Ok(canonical)
}

fn package_member(name: &str) -> Result<()> {
    for component in name.split('/') {
        ensure!(
            !component.is_empty()
                && !component.ends_with(['.', ' '])
                && !component.contains(['\\', ':', '<', '>', '|', '"', '?', '*'])
                && !component.chars().any(char::is_control),
            "Недопустимый путь в архиве portable"
        );
        let stem = component
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        ensure!(
            !matches!(
                stem.as_str(),
                "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
            ) && !stem
                .strip_prefix("COM")
                .or_else(|| stem.strip_prefix("LPT"))
                .is_some_and(|s| matches!(
                    s,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )),
            "Недопустимое имя файла в архиве portable"
        );
    }
    Ok(())
}

/// Read only the package's named runtime components. Never enumerate the
/// installation or extract a ZIP-provided path, even into the staging area.
pub(super) fn prepare<R: Read + Seek>(
    reader: R,
    root: &Path,
    staging: &Path,
    running_hash: &str,
) -> Result<PortablePlan> {
    let root = root.canonicalize()?;
    let mut zip = ZipArchive::new(reader).context("Ошибка чтения архива portable")?;
    ensure!(
        (1..=MAX_FILES).contains(&zip.len()),
        "Неверный размер описи portable"
    );
    let prefix = ["", "Lumen/", "LumenKVN/"]
        .into_iter()
        .find(|prefix| {
            zip.file_names()
                .any(|name| name == format!("{prefix}Lumen.exe"))
        })
        .context("В архиве отсутствует Lumen.exe")?;
    let mut names = HashSet::new();
    let mut total = 0u64;
    let mut exe_hash = String::new();
    let mut bridge_hash = None;
    for index in 0..zip.len() {
        let member = zip.by_index(index)?;
        let name = member
            .name()
            .strip_prefix(prefix)
            .context("Смешанные корни архива portable")?;
        if member.is_dir() {
            if !name.is_empty() {
                package_member(name.trim_end_matches('/'))?;
            }
            continue;
        }
        package_member(name)?;
        let key = name.to_lowercase();
        ensure!(
            names.insert(key.clone()),
            "Повторяющийся файл в архиве portable"
        );
        let size = member.size();
        ensure!(
            size <= MAX_MEMBER
                && total <= MAX_PACKAGE - size
                && member
                    .unix_mode()
                    .is_none_or(|mode| matches!(mode & 0o170000, 0 | 0o100000)),
            "Недопустимый компонент portable"
        );
        total += size;
        match key.as_str() {
            "lumen.exe" => {
                let output = staging.join("candidate.exe");
                let mut file = File::create_new(&output)?;
                ensure!(
                    size > 0 && io::copy(&mut member.take(size + 1), &mut file)? == size,
                    "Повреждённый Lumen.exe"
                );
                file.sync_all()?;
                drop(file);
                exe_hash = sha256_file(&output)?;
            }
            "lumenkvn.exe" => bridge_hash = Some(sha256_reader(member.take(size + 1))?),
            "portable" | "portable.txt" | "license" | "notice.md" | "readme.md"
            | "readme-ru.md" => {}
            _ if key.starts_with("data/templates/") => {}
            _ => {
                ensure!(
                    ["assets/", "zapret/", "core/", "data/external/"]
                        .iter()
                        .any(|prefix| key.starts_with(prefix)),
                    "Неизвестный компонент portable: {name}. Требуется ручное обновление."
                );
                let existing = regular_file(&root, name).with_context(|| {
                    format!("Не удалось проверить {name}. Распакуйте обновление в отдельную папку.")
                })?;
                ensure!(
                    existing.metadata()?.len() == size
                        && sha256_file(&existing)? == sha256_reader(member.take(size + 1))?,
                    "Компоненты portable различаются. Распакуйте обновление в отдельную папку."
                );
            }
        }
    }
    ensure!(
        (names.contains("portable") || names.contains("portable.txt"))
            && REQUIRED.iter().all(|name| names.contains(*name)),
        "В архиве portable отсутствуют обязательные компоненты"
    );
    ensure!(
        bridge_hash.as_ref().is_none_or(|hash| hash == &exe_hash),
        "Неизвестная версия LumenKVN.exe в архиве"
    );
    let replace_bridge = match fs::symlink_metadata(root.join("LumenKVN.exe")) {
        Ok(_) => {
            ensure!(
                bridge_hash.is_some()
                    && sha256_file(&regular_file(&root, "LumenKVN.exe")?)? == running_hash,
                "Нельзя подтвердить принадлежность LumenKVN.exe. Требуется ручное обновление."
            );
            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    Ok(PortablePlan {
        exe_hash,
        replace_bridge,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;

    struct Fixture {
        root: tempfile::TempDir,
        staging: tempfile::TempDir,
        members: Vec<(&'static str, &'static [u8])>,
    }

    impl Fixture {
        fn new() -> Result<Self> {
            let root = tempfile::tempdir()?;
            let staging = tempfile::tempdir()?;
            let mut members: Vec<(&'static str, &'static [u8])> = vec![
                ("Lumen.exe", b"new"),
                ("LumenKVN.exe", b"new"),
                ("portable", b""),
                ("data/templates/xray/default.json", b"new default"),
            ];
            for &name in &REQUIRED[1..] {
                let file = root.path().join(name);
                fs::create_dir_all(file.parent().unwrap())?;
                fs::write(file, b"bundled")?;
                members.push((name, b"bundled"));
            }
            for (file, content) in [
                ("Lumen.exe", "old"),
                ("LumenKVN.exe", "old"),
                ("portable", ""),
                ("extra.txt", "user file"),
                ("data/templates/xray/default.json", "edited template"),
                ("data/current.json", "private"),
            ] {
                let file = root.path().join(file);
                fs::create_dir_all(file.parent().unwrap())?;
                fs::write(file, content)?;
            }
            Ok(Self {
                root,
                staging,
                members,
            })
        }

        fn check(&self) -> Result<PortablePlan> {
            let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for &(name, content) in &self.members {
                writer.start_file(name, SimpleFileOptions::default())?;
                writer.write_all(content)?;
            }
            let archive = writer.finish()?;
            let root = self.root.path();
            let hash = sha256_file(&root.join("Lumen.exe"))?;
            let result = prepare(archive, root, self.staging.path(), &hash);
            for (file, content) in [
                ("Lumen.exe", "old"),
                ("extra.txt", "user file"),
                ("data/templates/xray/default.json", "edited template"),
                ("data/current.json", "private"),
            ] {
                assert_eq!(fs::read_to_string(root.join(file))?, content);
            }
            result
        }
    }

    #[test]
    fn only_a_proven_executable_is_staged_and_user_files_survive() -> Result<()> {
        let fixture = Fixture::new()?;
        let plan = fixture.check()?;
        assert!(plan.replace_bridge);
        let candidate = fixture.staging.path().join("candidate.exe");
        assert_eq!(fs::read(&candidate)?, b"new");
        assert_eq!(sha256_file(&candidate)?, plan.exe_hash);
        assert_eq!(fs::read_dir(fixture.staging.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn missing_executable_or_component_is_rejected() -> Result<()> {
        for missing in ["Lumen.exe", "portable", "core/xray.exe"] {
            let mut fixture = Fixture::new()?;
            fixture.members.retain(|(name, _)| *name != missing);
            assert!(fixture.check().is_err(), "{missing}");
        }
        Ok(())
    }

    #[test]
    fn no_overwrite_if_package_or_ownership_is_ambiguous() -> Result<()> {
        for name in ["core/xray.exe", "LumenKVN.exe"] {
            let fixture = Fixture::new()?;
            let file = fixture.root.path().join(name);
            fs::write(&file, "user version")?;
            assert!(fixture.check().is_err());
            assert_eq!(fs::read_to_string(file)?, "user version");
        }
        let mut fixture = Fixture::new()?;
        fixture.members.push(("extra.txt", b"package file"));
        assert!(fixture.check().is_err());
        Ok(())
    }

    #[test]
    fn occupied_staging_slot_aborts_without_overwrite() -> Result<()> {
        let fixture = Fixture::new()?;
        let occupied = fixture.staging.path().join("candidate.exe");
        fs::write(&occupied, "existing file")?;
        assert!(fixture.check().is_err());
        assert_eq!(fs::read_to_string(occupied)?, "existing file");
        Ok(())
    }
}
