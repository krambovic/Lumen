//! Compare the incoming bundle with the running build's embedded inventory.
//! Only individual validated members enter the replacement transaction.
use std::collections::{HashMap, HashSet};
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
    pub(crate) components: Vec<Component>,
}

#[derive(Debug)]
pub(crate) struct Component {
    pub slot: usize,
    pub name: String,
    pub previous: Option<String>,
    pub incoming: String,
    pub preserve: bool,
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

fn existing_hash(root: &Path, name: &str) -> Result<Option<String>> {
    let mut path = root.to_path_buf();
    for part in name.split('/') {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
            Ok(_) => ensure!(
                path.canonicalize()? == path,
                "Недопустимый путь portable: {name}"
            ),
        }
    }
    Ok(Some(sha256_file(&path)?))
}

pub(super) fn prepare<R: Read + Seek>(
    reader: R,
    root: &Path,
    staging: &Path,
    running_hash: &str,
) -> Result<PortablePlan> {
    let bundled: HashMap<_, _> = include_str!(concat!(env!("OUT_DIR"), "/bundled.txt"))
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(hash, name)| (name, hash)))
        .collect();
    prepare_with_inventory(reader, root, staging, running_hash, &bundled)
}

fn prepare_with_inventory<R: Read + Seek>(
    reader: R,
    root: &Path,
    staging: &Path,
    running_hash: &str,
    bundled: &HashMap<&str, &str>,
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
    // A standalone engine update can be newer than the next application
    // release. Keep a locally managed engine and its matching libraries.
    let mut local_singbox = false;
    let mut components = Vec::new();
    let mut names = HashSet::new();
    let mut total = 0u64;
    let mut exe_hash = String::new();
    let mut bridge_hash = None;
    for index in 0..zip.len() {
        let member = zip.by_index(index)?;
        let member_name = member.name().to_owned();
        let name = member_name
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
            _ => {
                ensure!(
                    [
                        "assets/",
                        "zapret/",
                        "core/",
                        "data/external/droute/",
                        "data/templates/"
                    ]
                    .iter()
                    .any(|prefix| key.starts_with(prefix)),
                    "Неизвестный компонент portable: {name}. Требуется ручное обновление."
                );
                let mut destination = name.to_owned();
                let mut previous = existing_hash(&root, name)?;
                let pristine = previous.as_deref() == bundled.get(key.as_str()).copied();
                if previous.is_some() && !pristine {
                    if key == "core/xray.exe" {
                        continue;
                    }
                    if key.starts_with("core/sing-box-extended/") {
                        local_singbox = true;
                    }
                }
                let candidate = staging.join(format!("component-{}", components.len()));
                let mut output = File::create_new(&candidate)?;
                ensure!(
                    io::copy(&mut member.take(size + 1), &mut output)? == size,
                    "Повреждённый компонент portable: {name}"
                );
                output.sync_all()?;
                drop(output);
                let incoming = sha256_file(&candidate)?;
                if previous.as_ref() == Some(&incoming) {
                    fs::remove_file(candidate)?;
                    continue;
                }
                if key.starts_with("data/templates/") {
                    if previous.is_some()
                        && bundled.get(key.as_str()).copied() == Some(incoming.as_str())
                    {
                        // This factory version was already offered by the running build.
                        fs::remove_file(candidate)?;
                        continue;
                    }
                    ensure!(
                        key.ends_with(".json")
                            && serde_json::from_reader::<_, serde_json::Value>(File::open(
                                &candidate
                            )?)?
                            .is_object(),
                        "Некорректный шаблон: {name}"
                    );
                    if previous.is_some() && !pristine {
                        // Expose an edited template's new factory version separately.
                        destination = format!(
                            "{}.updated-{}.json",
                            &name[..name.len() - 5],
                            &incoming[..12]
                        );
                        ensure!(
                            names.insert(destination.to_lowercase()),
                            "Повторяющийся шаблон"
                        );
                        previous = existing_hash(&root, &destination)?;
                        if previous.as_ref() == Some(&incoming) {
                            fs::remove_file(candidate)?;
                            continue;
                        }
                        ensure!(previous.is_none(), "Конфликт версий шаблона: {name}");
                    }
                }
                let preserve = previous.is_some() && !pristine;
                ensure!(
                    !preserve
                        || bundled.contains_key(key.as_str())
                        || REQUIRED.contains(&key.as_str()),
                    "Файл пользователя совпадает с новым компонентом: {name}"
                );
                components.push(Component {
                    slot: components.len(),
                    name: destination,
                    previous,
                    incoming,
                    preserve,
                });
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
    if local_singbox {
        // ZIP ordering is arbitrary, so decide for the entire group after scanning.
        for item in &components {
            if item
                .name
                .to_lowercase()
                .starts_with("core/sing-box-extended/")
            {
                fs::remove_file(staging.join(format!("component-{}", item.slot)))?;
            }
        }
        components.retain(|item| {
            !item
                .name
                .to_lowercase()
                .starts_with("core/sing-box-extended/")
        });
    }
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
        components,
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
                ("data/templates/xray/default.json", br#"{"new":true}"#),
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
            let original = sha256_reader(&b"bundled"[..])?;
            let inventory = REQUIRED[1..]
                .iter()
                .map(|name| (*name, original.as_str()))
                .collect();
            let result =
                prepare_with_inventory(archive, root, self.staging.path(), &hash, &inventory);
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
    fn edited_template_gets_a_separate_factory_copy() -> Result<()> {
        let fixture = Fixture::new()?;
        let plan = fixture.check()?;
        assert!(plan.replace_bridge);
        let candidate = fixture.staging.path().join("candidate.exe");
        assert_eq!(fs::read(&candidate)?, b"new");
        assert_eq!(sha256_file(&candidate)?, plan.exe_hash);
        assert_eq!(plan.components.len(), 1);
        assert!(
            plan.components[0]
                .name
                .starts_with("data/templates/xray/default.updated-")
        );
        assert!(plan.components[0].previous.is_none());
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
        for name in ["LumenKVN.exe"] {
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
    fn changed_and_new_components_are_staged_without_touching_live_files() -> Result<()> {
        let mut fixture = Fixture::new()?;
        let path = fixture.root.path().join("core/xray.exe");
        fs::write(&path, "custom")?;
        fixture.members.push(("assets/new/icon.png", b"icon"));
        let plan = fixture.check()?;
        assert_eq!(fs::read(&path)?, b"custom");
        assert!(!plan.components.iter().any(|c| c.name == "core/xray.exe"));
        assert!(
            plan.components
                .iter()
                .any(|c| c.name == "assets/new/icon.png" && c.previous.is_none())
        );
        Ok(())
    }

    #[test]
    fn standalone_singbox_keeps_libraries_even_when_they_appear_first() -> Result<()> {
        let mut fixture = Fixture::new()?;
        fs::write(
            fixture
                .root
                .path()
                .join("core/sing-box-extended/sing-box.exe"),
            "standalone",
        )?;
        for (name, bytes) in &mut fixture.members {
            if name.starts_with("core/") {
                *bytes = b"next release";
            }
        }
        fixture.members.reverse();
        let plan = fixture.check()?;
        assert!(
            !plan
                .components
                .iter()
                .any(|c| c.name.starts_with("core/sing-box-extended/"))
        );
        assert!(plan.components.iter().any(|c| c.name == "core/xray.exe"));
        for item in &plan.components {
            assert_eq!(
                sha256_file(
                    &fixture
                        .staging
                        .path()
                        .join(format!("component-{}", item.slot))
                )?,
                item.incoming
            );
        }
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
