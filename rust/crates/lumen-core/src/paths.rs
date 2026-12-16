//! Data directory resolution and legacy brand-name migration (`data_paths.py`).

use crate::storage::StateStorage;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

pub const PORTABLE_MARKERS: [&str; 2] = ["portable.txt", "portable"];
pub const LEGACY_APP_NAMES: [&str; 4] = ["Lumen KVN", "lumen-kvn", "LumenKVN", "Lumen_KVN"];
pub const NAME_MIGRATION_MARKER: &str = ".lumen_name_migration_v1";
pub const MIGRATION_BACKUP_SUFFIX: &str = ".pre_lumen_migration";
pub const MIGRATION_CONFLICTS_DIR: &str = ".legacy_migration_conflicts";
pub const MIGRATION_ROOT_BACKUPS_DIR: &str = ".legacy_root_files";
pub const LEGACY_EPHEMERAL_ROOT_NAMES: [&str; 5] = ["cache", "logs", "runtime", "temp", "tmp"];

pub fn is_writable(path: &Path) -> bool {
    if fs::create_dir_all(path).is_err() {
        return false;
    }
    // Never truncate an unrelated .write_test left by another program.
    let probe = path.join(format!(".lumen-write-{}", uuid::Uuid::new_v4()));
    match fs::File::create_new(&probe) {
        Ok(file) => {
            drop(file);
            fs::remove_file(probe).is_ok()
        }
        Err(_) => false,
    }
}

fn migration_source_id(source: &Path) -> String {
    let normalized = source.to_string_lossy().replace('\\', "/").to_lowercase();
    format!("{:x}", Sha256::digest(normalized.as_bytes()))
}

fn is_migration_id(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit())
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Entry {
    Directory,
    File([u8; 32]),
}

type Inventory = BTreeMap<PathBuf, Entry>;

/// A missing entry is distinct from an inaccessible one. Never follow links
/// (including Windows junctions) during migration.
fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("reparse point in migration path"));
        }
    }
    if meta.is_symlink() || !(meta.is_dir() || meta.is_file()) {
        return Err(io::Error::other("unsupported migration entry"));
    }
    Ok(Some(meta))
}

fn digest(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(hash.finalize().into());
        }
        hash.update(&buffer[..n]);
    }
}

fn inventory(root: &Path) -> io::Result<Inventory> {
    inventory_with(root, |dir| fs::read_dir(dir))
}

fn inventory_with(
    root: &Path,
    read: impl Fn(&Path) -> io::Result<fs::ReadDir>,
) -> io::Result<Inventory> {
    let mut entries = BTreeMap::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(dir) = pending.pop() {
        for child in read(&root.join(&dir))? {
            let child = child?;
            let relative = dir.join(child.file_name());
            let meta =
                metadata(&child.path())?.ok_or_else(|| io::Error::other("entry disappeared"))?;
            let value = if meta.is_dir() {
                pending.push(relative.clone());
                Entry::Directory
            } else {
                Entry::File(digest(&child.path())?)
            };
            entries.insert(relative, value);
        }
    }
    Ok(entries)
}

fn snapshot_id(source: &Path, entries: &Inventory) -> String {
    let mut hash = Sha256::new();
    hash.update(migration_source_id(source));
    for (relative, entry) in entries {
        let name = relative.as_os_str().as_encoded_bytes();
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name);
        match entry {
            Entry::Directory => hash.update([0]),
            Entry::File(bytes) => {
                hash.update([1]);
                hash.update(bytes);
            }
        }
    }
    format!("{:x}", hash.finalize())
}

/// Create only missing components. A file in the way is a conflict, not a
/// reason to remove it or to follow an unexpected directory link.
fn ensure_subdir(root: &Path, relative: &Path) -> io::Result<bool> {
    let mut dir = root.to_path_buf();
    for component in relative.components() {
        dir.push(component);
        match metadata(&dir)? {
            Some(m) if !m.is_dir() => return Ok(false),
            Some(_) => (),
            None => fs::create_dir(&dir)?,
        }
    }
    Ok(true)
}

fn matches(path: &Path, expected: &Entry) -> io::Result<bool> {
    let Some(meta) = metadata(path)? else {
        return Ok(false);
    };
    match expected {
        Entry::Directory => Ok(meta.is_dir()),
        Entry::File(hash) => Ok(meta.is_file() && digest(path)? == *hash),
    }
}

fn place_entry(source: &Path, root: &Path, relative: &Path, entry: &Entry) -> io::Result<bool> {
    if !ensure_subdir(root, relative.parent().unwrap_or(Path::new("")))? {
        return Ok(false);
    }
    let dest = root.join(relative);
    if metadata(&dest)?.is_some() {
        return matches(&dest, entry);
    }
    match entry {
        Entry::Directory => fs::create_dir(&dest)?,
        Entry::File(_) => {
            let mut input = fs::File::open(source.join(relative))?;
            let mut output = fs::File::create_new(&dest)?;
            let copied = io::copy(&mut input, &mut output).and_then(|_| output.sync_all());
            drop(output);
            if let Err(e) = copied {
                let _ = fs::remove_file(&dest);
                return Err(e);
            }
        }
    }
    if !matches(&dest, entry)? {
        return Err(io::Error::other("migration copy failed verification"));
    }
    Ok(true)
}

fn write_marker(marker: &Path, content: &str) -> io::Result<()> {
    let tmp = marker.with_file_name(format!(".migration-{}.tmp", uuid::Uuid::new_v4()));
    let mut file = fs::File::create_new(&tmp)?;
    let result = file
        .write_all(content.as_bytes())
        .and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| fs::rename(&tmp, marker));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn migrate_legacy_data(source: &Path, target: &Path) -> io::Result<()> {
    if metadata(source)?.is_none() {
        return Ok(());
    }
    let entries = inventory(source)?;
    if !entries
        .values()
        .any(|entry| matches!(entry, Entry::File(_)))
    {
        return Ok(());
    }
    fs::create_dir_all(target)?;
    let _ = metadata(target)?;
    let (src, dst) = (fs::canonicalize(source)?, fs::canonicalize(target)?);
    if src == dst {
        return Ok(());
    }
    if src.starts_with(&dst) || dst.starts_with(&src) {
        return Err(io::Error::other("overlapping migration directories"));
    }
    let marker = target.join(NAME_MIGRATION_MARKER);
    let old = match metadata(&marker)? {
        Some(_) => fs::read_to_string(&marker)?,
        None => String::new(),
    };
    let id = snapshot_id(&src, &entries);
    let source_id = migration_source_id(&src);
    // Older builds also issued receipts for empty directories. Those
    // receipts must not prevent the first real profile from being imported.
    let empty_id = snapshot_id(&src, &Inventory::new());
    let was_empty = old.lines().any(|line| line.trim() == empty_id);
    let previously_imported = !was_empty && old.lines().any(|line| line.trim() == source_id);
    if old.lines().any(|line| line.trim() == id) {
        if !previously_imported {
            write_marker(&marker, &format!("{old}\n{source_id}"))?;
        }
        return Ok(());
    }
    let archive = Path::new(MIGRATION_CONFLICTS_DIR).join(&id);
    let mut copied = Vec::new();
    // A recoverable first save is already a profile. Do not mix in legacy
    // sidecars or let a legacy main file take priority over a pending save.
    let store = StateStorage::new(target.join("state.enc"));
    let profile_files = store.candidates();
    let has_profile = store.has_pending_state();
    // Markers are receipts, not proof that the current source was migrated.
    // Keep the live version in place and archive every different incoming version.
    for (relative, entry) in &entries {
        let live = target.join(relative);
        // Later revisions of a migrated source belong in the archive. A
        // missing live file may have been deliberately deleted by the user.
        let reserved = (previously_imported && !live.try_exists()?)
            || relative.starts_with(NAME_MIGRATION_MARKER)
            || relative.starts_with(MIGRATION_CONFLICTS_DIR)
            || (has_profile && profile_files.contains(&live) && !live.try_exists()?);
        let destination = if !reserved && place_entry(source, target, relative, entry)? {
            target.join(relative)
        } else {
            if !ensure_subdir(target, &archive)?
                || !place_entry(source, &target.join(&archive), relative, entry)?
            {
                return Err(io::Error::other("migration conflict backup unavailable"));
            }
            target.join(&archive).join(relative)
        };
        copied.push((destination, entry));
    }
    if inventory(source)? != entries {
        return Err(io::Error::other("legacy data changed while copying"));
    }
    for (path, entry) in copied {
        if !matches(&path, entry)? {
            return Err(io::Error::other("migration destination changed"));
        }
    }
    let mut ids: Vec<_> = old
        .lines()
        .map(str::trim)
        .filter(|s| is_migration_id(s) && *s != empty_id && *s != source_id)
        .collect();
    ids.push(&source_id);
    ids.push(&id);
    write_marker(&marker, &ids.join("\n"))?;
    // No implicit cleanup. The untouched source is the recoverable original.
    Ok(())
}

fn copy_tree(source: &Path, target: &Path) -> io::Result<()> {
    let entries = inventory(source)?;
    fs::create_dir_all(target)?;
    for (relative, entry) in entries {
        if !place_entry(source, target, &relative, &entry)? {
            return Err(io::Error::other("template destination conflict"));
        }
    }
    Ok(())
}

fn env_path(name: &str) -> Option<PathBuf> {
    let value = std::env::var(name).unwrap_or_default();
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

fn user_bases() -> Vec<PathBuf> {
    let mut bases = Vec::new();
    for name in ["LOCALAPPDATA", "APPDATA"] {
        if let Some(base) = env_path(name) {
            if !bases.contains(&base) {
                bases.push(base);
            }
        }
    }
    bases
}

pub fn user_data_dir(app_name: &str) -> PathBuf {
    user_bases()
        .first()
        .map(|base| base.join(app_name))
        .unwrap_or_else(|| home_dir().join(format!(".{app_name}")))
        .join("data")
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn portable_marker_present(base_dir: &Path) -> bool {
    PORTABLE_MARKERS
        .iter()
        .any(|name| base_dir.join(name).is_file())
}

fn migrate_from(base: &Path, hidden: bool, target: &Path) -> io::Result<()> {
    for name in LEGACY_APP_NAMES {
        let root = if hidden {
            base.join(format!(".{name}"))
        } else {
            base.join(name)
        };
        if metadata(&root)?.is_some() {
            migrate_legacy_data(&root.join("data"), target)?;
        }
    }
    Ok(())
}

pub fn migrate_legacy_roots_near(base_dir: &Path, install_data: &Path) -> io::Result<()> {
    migrate_from(base_dir.parent().unwrap_or(base_dir), false, install_data)
}

/// Path resolution never probes writability, migrates or seeds data.
pub fn resolve_data_dir(base_dir: &Path, install_data_dir: &Path, app_name: &str) -> PathBuf {
    if portable_marker_present(base_dir) {
        install_data_dir.to_path_buf()
    } else {
        user_data_dir(app_name)
    }
}

/// A read-only portable profile can be used from a dedicated local copy
/// after confirmation. Never merge it into the installed application's profile.
pub(crate) fn local_portable_copy(source: &Path, local: &Path) -> io::Result<PathBuf> {
    let source = source.canonicalize()?;
    let parent = local.join("portable-profiles");
    let target = parent.join(migration_source_id(&source));
    if metadata(&target)?.is_none() {
        fs::create_dir_all(&parent)?;
        let stage = tempfile::tempdir_in(&parent)?;
        let store = StateStorage::new(source.join("state.enc"));
        for file in store
            .candidates()
            .into_iter()
            .chain([source.join("traffic_history.json")])
        {
            if metadata(&file)?.is_some() {
                let name = Path::new(file.file_name().unwrap());
                place_entry(&source, stage.path(), name, &Entry::File(digest(&file)?))?;
            }
        }
        for name in ["configs", "templates"] {
            let from = source.join(name);
            if metadata(&from)?.is_some() {
                copy_tree(&from, &stage.path().join(name))?;
            }
        }
        if !StateStorage::new(stage.path().join("state.enc")).has_pending_state() {
            return Err(io::Error::other("missing portable profile"));
        }
        fs::rename(stage.path(), &target)?;
    }
    if !is_writable(&target) || !StateStorage::new(target.join("state.enc")).has_pending_state() {
        return Err(io::Error::other("local portable profile unavailable"));
    }
    Ok(target)
}

/// Run explicitly at startup. Failure must not silently select a fresh profile.
pub fn prepare_data_dir(base: &Path, install_data: &Path, app_name: &str) -> io::Result<PathBuf> {
    let mut target = resolve_data_dir(base, install_data, app_name);
    if !is_writable(&target) {
        // Never silently switch away from a portable profile, even a
        // recoverable temporary one. Support read-only media with no profile.
        if target == install_data
            && !StateStorage::new(target.join("state.enc")).has_pending_state()
        {
            target = user_data_dir(app_name);
        }
        if target == install_data || !is_writable(&target) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "profile directory not writable",
            ));
        }
    }
    let existing = StateStorage::new(target.join("state.enc")).has_pending_state();
    let migrate = |result: io::Result<()>| match result {
        Err(error) if existing => {
            eprintln!("Lumen: skipped legacy migration: {error}");
            Ok(())
        }
        other => other,
    };
    if target == install_data {
        migrate(migrate_legacy_roots_near(base, &target))?;
    } else {
        let bases = user_bases();
        if bases.is_empty() {
            migrate(migrate_from(&home_dir(), true, &target))?;
        }
        for base in bases {
            migrate(migrate_from(&base, false, &target))?;
        }
        seed_user_data(install_data, &target).map_err(|e| io::Error::other(e.to_string()))?;
    }
    Ok(target)
}

/// Seed a fresh user data dir from the packaged templates (`seed_user_data`).
pub fn seed_user_data(src: &Path, dst: &Path) -> anyhow::Result<()> {
    if src == dst || !src.try_exists()? {
        return Ok(());
    }
    fs::create_dir_all(dst)?;
    let configs = src.join("configs");
    if configs.is_dir() && !dst.join("configs").exists() {
        copy_tree(&configs, &dst.join("configs"))?;
    }
    refresh_pristine_singbox_default(src, dst);
    if let Err(error) = seed_template_updates(&src.join("templates"), &dst.join("templates")) {
        if !StateStorage::new(dst.join("state.enc")).has_pending_state() {
            return Err(error.into());
        }
        // A locked optional template must not block opening a working profile.
        // Leave the receipt unchanged so the next start retries the update.
        eprintln!("Lumen: template refresh deferred: {error}");
    }
    for name in ["state.enc", "traffic_history.json"] {
        let source = src.join(name);
        let target = dst.join(name);
        if !source.is_file() {
            continue;
        }
        if name == "state.enc" && StateStorage::new(target.clone()).has_pending_state() {
            continue;
        }
        if !target.try_exists()?
            && !place_entry(src, dst, Path::new(name), &Entry::File(digest(&source)?))?
        {
            return Err(io::Error::other("seed destination conflict").into());
        }
    }
    Ok(())
}

/// Installed builds keep templates in the user profile. Offer changed factory
/// files beside the originals, never replace active configs or edited templates.
fn seed_template_updates(src: &Path, dst: &Path) -> io::Result<()> {
    if !src.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst)?;
    metadata(dst)?;
    let entries = inventory(src)?;
    let receipt = dst.with_file_name(".lumen_template_offers_v1");
    let previous = if metadata(&receipt)?.is_some() {
        fs::read_to_string(&receipt)?
    } else {
        String::new()
    };
    let mut offered = previous
        .lines()
        .filter(|s| is_migration_id(s))
        .map(str::to_owned)
        .collect::<std::collections::BTreeSet<_>>();
    let initial_count = offered.len();
    for (relative, entry) in entries {
        let Entry::File(hash) = &entry else { continue };
        if relative.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let mut version = Sha256::new();
        version.update(relative.as_os_str().as_encoded_bytes());
        version.update(hash);
        let id = format!("{:x}", version.finalize());
        if offered.contains(&id) {
            continue;
        }
        let source = src.join(&relative);
        if !serde_json::from_slice::<serde_json::Value>(&fs::read(&source)?)
            .is_ok_and(|value| value.is_object())
        {
            continue;
        }
        offered.insert(id);
        if place_entry(src, dst, &relative, &entry)? {
            continue;
        }
        let tag = hash[..6]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let alternate = relative.with_extension(format!("updated-{tag}.json"));
        if ensure_subdir(dst, alternate.parent().unwrap_or(Path::new("")))?
            && metadata(&dst.join(&alternate))?.is_none()
        {
            let mut input = fs::File::open(source)?;
            let mut output = tempfile::NamedTempFile::new_in(dst)?;
            io::copy(&mut input, &mut output)?;
            output.as_file().sync_all()?;
            output.persist_noclobber(dst.join(alternate))?;
        }
    }
    if offered.len() != initial_count {
        write_marker(
            &receipt,
            &offered.into_iter().collect::<Vec<_>>().join("\n"),
        )?;
    }
    Ok(())
}

fn refresh_pristine_singbox_default(src: &Path, dst: &Path) {
    let source = src.join("templates").join("sing-box").join("default.json");
    let target = dst.join("templates").join("sing-box").join("default.json");
    if !source.is_file() || !target.is_file() {
        return;
    }
    let (Ok(source_payload), Ok(target_payload)) =
        (fs::read_to_string(&source), fs::read_to_string(&target))
    else {
        return;
    };
    let (Ok(source_json), Ok(target_json)) = (
        serde_json::from_str::<serde_json::Value>(&source_payload),
        serde_json::from_str::<serde_json::Value>(&target_payload),
    ) else {
        return;
    };
    let source_tun = match source_json
        .get("inbounds")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter().find(|item| {
                item.get("type")
                    .and_then(|t| t.as_str())
                    .map(|t| t.eq_ignore_ascii_case("tun"))
                    .unwrap_or(false)
            })
        }) {
        Some(v) => v.clone(),
        None => return,
    };
    if source_tun.get("interface_name").and_then(|v| v.as_str()) != Some("singbox_tun") {
        return;
    }
    // Compare the target against a legacy-shaped copy of the packaged file.
    let mut legacy_json = source_json.clone();
    if let Some(inbounds) = legacy_json
        .get_mut("inbounds")
        .and_then(|v| v.as_array_mut())
    {
        if let Some(legacy_tun) = inbounds.iter_mut().find(|item| {
            item.get("type")
                .and_then(|t| t.as_str())
                .map(|t| t.eq_ignore_ascii_case("tun"))
                .unwrap_or(false)
        }) {
            legacy_tun["interface_name"] = serde_json::Value::String("tun0".into());
        }
    }
    if target_json == legacy_json {
        let _ = fs::copy(&source, &target);
    }
}

static INSTALL_ID: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);

/// Stable anonymous client id used to correlate diagnostics.
pub fn get_install_id() -> String {
    let mut guard = INSTALL_ID.lock();
    if let Some(value) = guard.as_ref() {
        return value.clone();
    }
    let path = crate::constants::data_dir().join("install_id");
    let mut value = fs::read_to_string(&path)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if value.is_empty() {
        value = uuid::Uuid::new_v4().simple().to_string();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&path, &value);
    }
    *guard = Some(value.clone());
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_id_is_hex64() {
        let id = migration_source_id(Path::new(r"C:\Program Files\Lumen"));
        assert_eq!(id.len(), 64);
        assert!(is_migration_id(&id));
    }

    #[test]
    fn resolves_without_migration_and_rechecks_each_legacy_version() {
        let sandbox = tempfile::tempdir().unwrap();
        let base = sandbox.path().join("Lumen");
        let target = base.join("data");
        let source = sandbox.path().join(LEGACY_APP_NAMES[0]).join("data");
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("portable.txt"), "").unwrap();
        fs::create_dir_all(source.join("empty")).unwrap();
        let old = source.join("state.enc");
        fs::write(&old, "first").unwrap();
        fs::write(source.join("deleted.json"), "{}").unwrap();
        assert_eq!(resolve_data_dir(&base, &target, "Lumen"), target);
        assert!(!target.exists());
        prepare_data_dir(&base, &target, "Lumen").unwrap();
        assert_eq!(fs::read_to_string(&old).unwrap(), "first");
        assert!(target.join("empty").is_dir());
        fs::remove_file(target.join("deleted.json")).unwrap();
        prepare_data_dir(&base, &target, "Lumen").unwrap();
        assert!(!target.join("deleted.json").exists());
        let live = target.join("state.enc");
        fs::write(&live, "current").unwrap();
        for version in ["second", "third", "third"] {
            fs::write(&old, version).unwrap();
            prepare_data_dir(&base, &target, "Lumen").unwrap();
            assert_eq!(fs::read_to_string(&old).unwrap(), version);
            assert_eq!(fs::read_to_string(&live).unwrap(), "current");
            assert!(!target.join("deleted.json").exists());
        }
        let mut saved: Vec<_> = fs::read_dir(target.join(MIGRATION_CONFLICTS_DIR))
            .unwrap()
            .map(|dir| fs::read_to_string(dir.unwrap().path().join("state.enc")).unwrap())
            .collect();
        saved.sort();
        assert_eq!(saved, ["second", "third"]);
    }

    #[test]
    fn read_only_portable_copy_is_isolated_and_resumes_local_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("portable");
        let local = tmp.path().join("installed");
        fs::create_dir_all(source.join("configs")).unwrap();
        fs::create_dir_all(&local).unwrap();
        fs::write(source.join("state.enc"), "original").unwrap();
        fs::write(source.join("configs/custom.json"), "{}").unwrap();
        fs::write(local.join("state.enc"), "installed").unwrap();
        let copy = local_portable_copy(&source, &local).unwrap();
        assert_eq!(
            fs::read_to_string(copy.join("state.enc")).unwrap(),
            "original"
        );
        assert!(copy.join("configs/custom.json").is_file());
        fs::write(copy.join("state.enc"), "edit").unwrap();
        assert_eq!(local_portable_copy(&source, &local).unwrap(), copy);
        assert_eq!(fs::read_to_string(copy.join("state.enc")).unwrap(), "edit");
        assert_eq!(
            fs::read_to_string(source.join("state.enc")).unwrap(),
            "original"
        );
        assert_eq!(
            fs::read_to_string(local.join("state.enc")).unwrap(),
            "installed"
        );
    }

    #[test]
    fn broken_legacy_directory_does_not_block_an_existing_profile() {
        let sandbox = tempfile::tempdir().unwrap();
        let base = sandbox.path().join("Lumen");
        let target = base.join("data");
        let old = sandbox.path().join(LEGACY_APP_NAMES[0]).join("data");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        fs::write(&old, "not a directory").unwrap();
        fs::write(base.join("portable"), "").unwrap();
        assert!(prepare_data_dir(&base, &target, "Lumen").is_err());
        fs::write(target.join("state.enc"), "{}").unwrap();
        assert_eq!(prepare_data_dir(&base, &target, "Lumen").unwrap(), target);
    }

    #[test]
    fn startup_never_seeds_over_an_interrupted_first_save() {
        let sandbox = tempfile::tempdir().unwrap();
        let source = sandbox.path().join("old");
        let target = sandbox.path().join("live");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(source.join("state.enc"), "old").unwrap();
        for name in [".state.enc.tmp", ".state.enc.migration.tmp"] {
            let pending = target.join(name);
            fs::write(&pending, "new").unwrap();
            migrate_legacy_data(&source, &target).unwrap();
            seed_user_data(&source, &target).unwrap();
            assert!(!target.join("state.enc").exists());
            assert_eq!(fs::read_to_string(&pending).unwrap(), "new");
            fs::remove_file(pending).unwrap();
        }
    }

    #[test]
    fn template_update_keeps_user_copy_and_active_config() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("install");
        let dst = tmp.path().join("user");
        let name = "templates/xray/default.json";
        fs::create_dir_all(src.join("templates/xray")).unwrap();
        fs::create_dir_all(dst.join("templates/xray")).unwrap();
        fs::create_dir_all(dst.join("configs/xray")).unwrap();
        fs::write(src.join(name), r#"{"version":2}"#).unwrap();
        fs::write(dst.join(name), r#"{"user":true}"#).unwrap();
        fs::write(dst.join("configs/xray/default.json"), "active").unwrap();
        for _ in 0..2 {
            seed_user_data(&src, &dst).unwrap();
        }
        assert_eq!(
            fs::read_to_string(dst.join(name)).unwrap(),
            r#"{"user":true}"#
        );
        assert_eq!(fs::read_dir(dst.join("templates/xray")).unwrap().count(), 2);
        assert_eq!(
            fs::read_to_string(dst.join("configs/xray/default.json")).unwrap(),
            "active"
        );
    }

    #[test]
    fn deleted_factory_offer_only_returns_for_a_new_version() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("install");
        let dst = tmp.path().join("user");
        for dir in [&src, &dst] {
            fs::create_dir_all(dir.join("templates")).unwrap();
        }
        fs::write(dst.join("templates/default.json"), "{}").unwrap();
        let factory = src.join("templates/default.json");
        fs::write(&factory, r#"{"version":1}"#).unwrap();
        seed_user_data(&src, &dst).unwrap();
        let offered = fs::read_dir(dst.join("templates"))
            .unwrap()
            .flatten()
            .find(|f| f.file_name().to_string_lossy().contains(".updated-"))
            .unwrap()
            .path();
        fs::remove_file(&offered).unwrap();
        fs::write(src.join("templates/another.json"), "{}").unwrap();
        seed_user_data(&src, &dst).unwrap();
        assert!(!offered.exists());
        fs::remove_file(dst.join("templates/another.json")).unwrap();
        fs::write(factory, r#"{"version":2}"#).unwrap();
        seed_user_data(&src, &dst).unwrap();
        assert_eq!(fs::read_dir(dst.join("templates")).unwrap().count(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn locked_template_never_blocks_profile_and_is_retried() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("install");
        let dst = tmp.path().join("user");
        for dir in [&src, &dst] {
            fs::create_dir_all(dir.join("templates")).unwrap();
        }
        fs::write(dst.join("state.enc"), "{}").unwrap();
        fs::write(src.join("templates/default.json"), r#"{"new":true}"#).unwrap();
        let path = dst.join("templates/default.json");
        fs::write(&path, "{}").unwrap();
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap();
        seed_user_data(&src, &dst).unwrap();
        assert!(!dst.join(".lumen_template_offers_v1").exists());
        drop(lock);
        seed_user_data(&src, &dst).unwrap();
        assert_eq!(fs::read_dir(dst.join("templates")).unwrap().count(), 2);
    }

    #[test]
    fn empty_legacy_root_does_not_consume_first_migration() {
        for prior_receipt in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path().join("old");
            let dst = tmp.path().join("user");
            fs::create_dir(&src).unwrap();
            fs::create_dir(&dst).unwrap();
            migrate_legacy_data(&src, &dst).unwrap();
            assert!(!dst.join(NAME_MIGRATION_MARKER).exists());
            if prior_receipt {
                let root = src.canonicalize().unwrap();
                write_marker(
                    &dst.join(NAME_MIGRATION_MARKER),
                    &format!(
                        "{}\n{}",
                        migration_source_id(&root),
                        snapshot_id(&root, &Inventory::new())
                    ),
                )
                .unwrap();
            }
            fs::write(src.join("state.enc"), "first").unwrap();
            migrate_legacy_data(&src, &dst).unwrap();
            assert_eq!(fs::read_to_string(dst.join("state.enc")).unwrap(), "first");
        }
    }

    #[test]
    fn inventory_denied_subdirectory_is_not_silently_skipped() {
        let sandbox = tempfile::tempdir().unwrap();
        let nested = sandbox.path().join("nested");
        fs::create_dir(&nested).unwrap();
        let err = inventory_with(sandbox.path(), |dir| {
            if dir == nested {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            fs::read_dir(dir)
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn marker_or_conflict_failure_keeps_originals_and_prior_receipt() {
        let sandbox = tempfile::tempdir().unwrap();
        let src = sandbox.path().join("old");
        let dst = sandbox.path().join("new");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        fs::write(src.join("state.enc"), "incoming").unwrap();
        fs::write(dst.join("state.enc"), "live").unwrap();
        let marker = dst.join(NAME_MIGRATION_MARKER);
        fs::create_dir(&marker).unwrap();
        assert!(migrate_legacy_data(&src, &dst).is_err());
        fs::remove_dir(&marker).unwrap();
        let legacy = migration_source_id(&src);
        fs::write(&marker, &legacy).unwrap();
        fs::write(dst.join(MIGRATION_CONFLICTS_DIR), "occupied").unwrap();
        assert!(migrate_legacy_data(&src, &dst).is_err());
        assert_eq!(fs::read_to_string(&marker).unwrap(), legacy);
        assert_eq!(
            fs::read_to_string(src.join("state.enc")).unwrap(),
            "incoming"
        );
        assert_eq!(fs::read_to_string(dst.join("state.enc")).unwrap(), "live");
    }
}
