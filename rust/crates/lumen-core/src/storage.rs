//! State storage (`storage.py`): plain/DPAPI/passphrase encodings, backup
//! rotation, atomic writes, corrupt-file quarantine and path normalization.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value};

use crate::constants::{
    configs_dir, log_dir, runtime_dir, singbox_configs_dir, singbox_path_default,
    singbox_templates_dir, xray_configs_dir, xray_path_default, xray_templates_dir,
};
use crate::models::{AppSettings, AppState};
use crate::path_utils::normalize_configured_path;
use crate::routing_presets::{ROUTING_PRESET_BLOCKED, build_routing_preset};
use crate::security::{
    decode_encrypted, decrypt_with_passphrase, encode_encrypted, encrypt_with_passphrase,
    is_passphrase_encrypted,
};

const BACKUP_COUNT: usize = 3;
const PATH_MIGRATION_MARKER: &str = ".state_path_migration_v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateEncoding {
    Plain,
    Dpapi,
    Passphrase,
}

#[derive(Debug, thiserror::Error)]
pub enum StateLoadError {
    #[error("passphrase required")]
    PassphraseRequired,
    #[error("wrong passphrase or corrupted encrypted profile")]
    WrongPassphrase,
    #[error("{0}")]
    Corrupt(String),
    #[error("Не удалось защитить профиль или резервную копию: {0}")]
    Protection(String),
    #[error("Ошибка файла профиля или резервной копии: {0}")]
    Io(#[from] io::Error),
}

pub struct StateStorage {
    pub state_file: PathBuf,
    inner: Mutex<StorageInner>,
    encrypt: fn(&[u8], StateEncoding, &str) -> anyhow::Result<String>,
}

fn encrypt_payload(
    payload: &[u8],
    encoding: StateEncoding,
    passphrase: &str,
) -> anyhow::Result<String> {
    match encoding {
        StateEncoding::Passphrase => encrypt_with_passphrase(payload, passphrase),
        StateEncoding::Dpapi => encode_encrypted(payload),
        StateEncoding::Plain => anyhow::bail!("no protection selected"),
    }
}

struct StorageInner {
    passphrase: String,
    encoding: Option<StateEncoding>,
    load_state: LoadState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoadState {
    Unloaded,
    Loaded,
    Locked,
    Error,
}

pub fn is_legacy_bundled_singbox_path(value: &str) -> bool {
    let raw = value.trim();
    if raw.is_empty() {
        return false;
    }
    let normalized = raw
        .replace('/', "\\")
        .trim_start_matches(".\\")
        .to_lowercase();
    if normalized == "core\\sing-box.exe"
        || normalized == "core\\sing-box-extended-1.14.1-2.7.2\\sing-box.exe"
    {
        return true;
    }
    let candidate = PathBuf::from(raw);
    if !candidate.is_absolute() {
        return false;
    }
    let legacy_bundles = [
        singbox_path_default(),
        singbox_path_default()
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default()
            .parent()
            .map(|p| p.join("core").join("sing-box.exe"))
            .unwrap_or_default(),
    ];
    legacy_bundles.iter().any(|b| same_path(&candidate, b))
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase().replace('/', "\\")
        == b.to_string_lossy().to_lowercase().replace('/', "\\")
}

/// Canonicalize the parent even for a not-yet-created backup or staging file.
fn resolved_file(path: &Path) -> io::Result<PathBuf> {
    if path.try_exists()? {
        return fs::canonicalize(path);
    }
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("expected a file name"))?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(fs::canonicalize(parent)?.join(name))
}

fn ensure_dirs(state_file: &Path) -> io::Result<()> {
    if let Some(parent) = state_file.parent() {
        fs::create_dir_all(parent)?;
    }
    // A custom store (including a disposable test profile) must not initialize
    // unrelated directories in the user's default data root.
    if state_file != crate::constants::state_file() {
        return Ok(());
    }
    for dir in [
        configs_dir(),
        singbox_templates_dir(),
        xray_templates_dir(),
        singbox_configs_dir(),
        xray_configs_dir(),
        runtime_dir(),
        log_dir(),
    ] {
        fs::create_dir_all(dir)?;
    }
    Ok(())
}

/// Normalized profile reference: relative to the profile dir when possible.
fn normalize_profile_reference(value: &str, base: &Path) -> String {
    let text = value.trim();
    if text.is_empty() {
        return String::new();
    }
    let candidate = PathBuf::from(text);
    if !candidate.is_absolute() {
        return candidate.to_string_lossy().replace('\\', "/");
    }
    if let Ok(relative) = candidate.strip_prefix(base) {
        return relative.to_string_lossy().replace('\\', "/");
    }
    // Older builds stored full paths below data/configs or data/templates;
    // recover the relative suffix after the matching profile directory.
    let base_tail: Vec<String> = base
        .components()
        .rev()
        .take(2)
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    let base_tail: Vec<String> = base_tail.into_iter().rev().collect();
    let candidate_parts: Vec<String> = candidate
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    let candidate_folded: Vec<String> = candidate_parts.iter().map(|p| p.to_lowercase()).collect();
    let legacy_names = ["lumen kvn", "lumenkvn", "lumen-kvn", "lumen_kvn"];
    let contains_legacy_name = candidate_folded
        .iter()
        .any(|p| legacy_names.contains(&p.as_str()));
    if candidate_folded.len() >= base_tail.len() {
        for index in (0..=candidate_folded.len() - base_tail.len()).rev() {
            if &candidate_folded[index..index + base_tail.len()] != base_tail.as_slice() {
                continue;
            }
            let suffix = &candidate_parts[index + base_tail.len()..];
            if suffix.is_empty() || suffix.iter().any(|p| p.is_empty() || p == "." || p == "..") {
                continue;
            }
            let migrated: PathBuf = base.join(suffix.join("\\"));
            if contains_legacy_name || migrated.is_file() {
                return suffix.join("/").replace('\\', "/");
            }
        }
    }
    let fallback = base.join(
        candidate
            .file_name()
            .map(|n| PathBuf::from(n.to_os_string()))
            .unwrap_or_default(),
    );
    if fallback.is_file() {
        return candidate
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
    }
    text.to_string()
}

fn normalize_state_paths(mut state: AppState) -> AppState {
    let xray_default = xray_path_default();
    let singbox_default = singbox_path_default();
    let mut singbox = state.settings.singbox_path.clone();
    if is_legacy_bundled_singbox_path(&singbox) {
        singbox = String::new();
    }
    state.settings.xray_path =
        normalize_configured_path(&state.settings.xray_path, Some(&xray_default), true, true);
    state.settings.singbox_path =
        normalize_configured_path(&singbox, Some(&singbox_default), true, true);
    state.settings.xray_config_file =
        normalize_profile_reference(&state.settings.xray_config_file, &xray_configs_dir());
    state.settings.xray_template_file =
        normalize_profile_reference(&state.settings.xray_template_file, &xray_templates_dir());
    state.settings.singbox_config_file =
        normalize_profile_reference(&state.settings.singbox_config_file, &singbox_configs_dir());
    state.settings.singbox_template_file = normalize_profile_reference(
        &state.settings.singbox_template_file,
        &singbox_templates_dir(),
    );
    state
}

fn valid_backup_node(node: &Value) -> bool {
    let outbound = &node["outbound"];
    if node
        .get("outbound")
        .is_some_and(|value| !value.is_object() && !value.is_null())
    {
        return false;
    }
    // Complete configs can use selectors or endpoints without a single host.
    if let Some(kind @ ("xray_config" | "singbox_config")) = outbound["protocol"].as_str() {
        return ["outbounds", "endpoints"].iter().any(|key| {
            outbound[kind][*key].as_array().is_some_and(|list| {
                !list.is_empty()
                    && list
                        .iter()
                        .all(|v| v.as_object().is_some_and(|o| !o.is_empty()))
            })
        });
    }
    let has_server = node["server"]
        .as_str()
        .is_some_and(|v| !v.trim().is_empty());
    let port = match &node["port"] {
        Value::String(value) => value.trim().parse::<u16>().ok(),
        value => value.as_u64().and_then(|n| u16::try_from(n).ok()),
    };
    if outbound["protocol"] == "masque"
        && outbound["singbox"]["profile"]["id"]
            .as_str()
            .is_some_and(|id| !id.trim().is_empty())
    {
        return true;
    }
    has_server
        && port.is_some_and(|p| p > 0)
        && (node["scheme"]
            .as_str()
            .is_some_and(|v| !v.trim().is_empty())
            || node["link"].as_str().is_some_and(|v| !v.trim().is_empty())
            || outbound.as_object().is_some_and(|v| !v.is_empty()))
}

fn valid_backup(payload: &Value) -> bool {
    let Some(nodes) = payload["nodes"].as_array() else {
        return false;
    };
    if !payload["settings"].is_object() || !nodes.iter().all(valid_backup_node) {
        return false;
    }
    match payload.get("schema_version") {
        Some(version)
            if !matches!(
                version.as_i64(),
                Some(1..=crate::constants::STATE_SCHEMA_VERSION)
            ) =>
        {
            return false;
        }
        // Legacy copies may lack a schema number. Require some profile data
        // before treating an empty list as an intentional empty restore.
        None if nodes.is_empty()
            && !payload["routing"].is_object()
            && !payload["subscriptions"]
                .as_array()
                .is_some_and(|v| !v.is_empty()) =>
        {
            return false;
        }
        _ => (),
    }
    if ["routing", "security", "applied_migrations"]
        .iter()
        .any(|key| payload.get(*key).is_some_and(|v| !v.is_object()))
    {
        return false;
    }
    if let Some(records) = payload.get("subscriptions") {
        let Some(records) = records.as_array() else {
            return false;
        };
        if !records.iter().all(|record| {
            record["url"]
                .as_str()
                .is_some_and(|url| crate::deeplinks::validate_subscription_url(url).is_ok())
        }) {
            return false;
        }
    }
    true
}

fn default_state() -> AppState {
    let mut state = AppState::default();
    state.routing = build_routing_preset(&state.routing, ROUTING_PRESET_BLOCKED);
    normalize_state_paths(state)
}

impl StateStorage {
    pub fn new(state_file: PathBuf) -> Self {
        Self {
            state_file,
            encrypt: encrypt_payload,
            inner: Mutex::new(StorageInner {
                passphrase: String::new(),
                encoding: None,
                load_state: LoadState::Unloaded,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StorageInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_passphrase(&self, value: &str) {
        self.lock().passphrase = value.to_string();
    }

    pub fn passphrase(&self) -> String {
        self.lock().passphrase.clone()
    }

    fn backup_path(&self, index: usize) -> PathBuf {
        let mut name = self
            .state_file
            .file_name()
            .unwrap_or_default()
            .to_os_string();
        name.push(format!(".bak{index}"));
        self.state_file.with_file_name(name)
    }

    fn sidecar(&self, suffix: &str) -> PathBuf {
        let mut name = std::ffi::OsString::from(".");
        name.push(self.state_file.file_name().unwrap_or_default());
        name.push(suffix);
        self.state_file.with_file_name(name)
    }

    fn tmp_path(&self) -> PathBuf {
        self.sidecar(".tmp")
    }

    fn is_temporary(&self, candidate: &Path) -> bool {
        candidate == self.tmp_path() || candidate == self.sidecar(".migration.tmp")
    }

    pub(crate) fn candidates(&self) -> [PathBuf; 6] {
        [
            self.state_file.clone(),
            self.tmp_path(),
            self.sidecar(".migration.tmp"), // old releases wrote this instead
            self.backup_path(1),
            self.backup_path(2),
            self.backup_path(3),
        ]
    }

    fn serialize_state(state: &AppState) -> Result<String, StateLoadError> {
        let mut payload = state.to_dict();
        if let Some(settings) = payload.get_mut("settings").and_then(|v| v.as_object_mut()) {
            Self::normalize_settings_payload_paths(settings);
        }
        serde_json::to_string_pretty(&payload).map_err(|e| StateLoadError::Corrupt(e.to_string()))
    }

    fn normalize_settings_payload_paths(settings: &mut Map<String, Value>) {
        let xray_default = xray_path_default();
        let singbox_default = singbox_path_default();
        let get = |key: &str| -> String {
            settings
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        let xray = normalize_configured_path(&get("xray_path"), Some(&xray_default), true, true);
        let mut singbox = get("singbox_path");
        if is_legacy_bundled_singbox_path(&singbox) {
            singbox = String::new();
        }
        let singbox = normalize_configured_path(&singbox, Some(&singbox_default), true, true);
        let xray_config =
            normalize_profile_reference(&get("xray_config_file"), &xray_configs_dir());
        let xray_template =
            normalize_profile_reference(&get("xray_template_file"), &xray_templates_dir());
        let singbox_config =
            normalize_profile_reference(&get("singbox_config_file"), &singbox_configs_dir());
        let singbox_template =
            normalize_profile_reference(&get("singbox_template_file"), &singbox_templates_dir());
        settings.insert("xray_path".into(), Value::String(xray));
        settings.insert("singbox_path".into(), Value::String(singbox));
        settings.insert("xray_config_file".into(), Value::String(xray_config));
        settings.insert("xray_template_file".into(), Value::String(xray_template));
        settings.insert("singbox_config_file".into(), Value::String(singbox_config));
        settings.insert(
            "singbox_template_file".into(),
            Value::String(singbox_template),
        );
    }

    /// Decode raw state text, returning the state plus whether paths were
    /// rewritten (triggering an immediate re-encode) and the detected encoding.
    fn decode_state_details(
        &self,
        raw_text: &str,
        passphrase: &str,
        temporary: bool,
    ) -> Result<(AppState, bool, StateEncoding), StateLoadError> {
        let raw_text = raw_text.trim();
        if raw_text.is_empty() {
            return Err(StateLoadError::Corrupt("state file is empty".into()));
        }
        let (payload, encoding) = if is_passphrase_encrypted(raw_text) {
            if passphrase.is_empty() {
                return Err(StateLoadError::PassphraseRequired);
            }
            match decrypt_with_passphrase(raw_text, passphrase) {
                Ok(decrypted) => {
                    let parsed: Value = serde_json::from_slice(&decrypted)
                        .map_err(|e| StateLoadError::Corrupt(e.to_string()))?;
                    (parsed, StateEncoding::Passphrase)
                }
                Err(_) => return Err(StateLoadError::WrongPassphrase),
            }
        } else if raw_text.starts_with('{') {
            let parsed: Value = serde_json::from_str(raw_text)
                .map_err(|e| StateLoadError::Corrupt(e.to_string()))?;
            (parsed, StateEncoding::Plain)
        } else {
            match decode_encrypted(raw_text) {
                Ok(decrypted) => {
                    let parsed: Value = serde_json::from_slice(&decrypted)
                        .map_err(|e| StateLoadError::Corrupt(e.to_string()))?;
                    (parsed, StateEncoding::Dpapi)
                }
                Err(_) => {
                    let parsed: Value = serde_json::from_str(raw_text)
                        .map_err(|e| StateLoadError::Corrupt(e.to_string()))?;
                    (parsed, StateEncoding::Plain)
                }
            }
        };
        // A temporary file is not authoritative. Require the shape written by
        // serialize_state, not just syntactically valid JSON, before restoring it.
        if temporary && !(payload["settings"].is_object() && payload["nodes"].is_array()) {
            return Err(StateLoadError::Corrupt(
                "incomplete temporary profile".into(),
            ));
        }
        let state = AppState::from_dict(&payload);
        let before = state_path_values(&state.settings);
        let normalized = normalize_state_paths(state);
        let changed = state_path_values(&normalized.settings) != before;
        Ok((normalized, changed, encoding))
    }

    fn protected_payload(
        &self,
        payload: &str,
        encoding: StateEncoding,
        passphrase: &str,
    ) -> Result<String, StateLoadError> {
        (self.encrypt)(payload.as_bytes(), encoding, passphrase)
            .map_err(|e| StateLoadError::Protection(e.to_string()))
    }

    fn encode_state(
        &self,
        state: &AppState,
        encoding: StateEncoding,
        passphrase: &str,
    ) -> Result<String, StateLoadError> {
        let payload = Self::serialize_state(state)?;
        match encoding {
            StateEncoding::Plain => Ok(payload),
            _ => self.protected_payload(&payload, encoding, passphrase),
        }
    }

    fn write_new(
        path: &Path,
        write: impl FnOnce(&mut fs::File) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut file = fs::File::create_new(path)?;
        let result = write(&mut file).and_then(|_| file.sync_all());
        drop(file);
        if result.is_err() {
            let _ = fs::remove_file(path);
        }
        result
    }

    /// Exports and backups use a unique sibling, never an unrelated user sidecar.
    fn stage_and_replace(
        path: &Path,
        write: impl FnOnce(&mut fs::File) -> io::Result<()>,
    ) -> io::Result<()> {
        let scratch = path.with_file_name(format!(".lumen-{}.tmp", uuid::Uuid::new_v4()));
        Self::write_new(&scratch, write)?;
        let result = fs::rename(&scratch, path);
        if result.is_err() {
            let _ = fs::remove_file(&scratch);
        }
        result
    }

    fn atomic_write_path(path: &Path, content: &str) -> io::Result<()> {
        Self::stage_and_replace(path, |file| file.write_all(content.as_bytes()))
    }

    fn write_profile(&self, content: &str) -> io::Result<()> {
        let staged = self.tmp_path();
        if staged.try_exists()? {
            // Preserve a previous recovery candidate until its replacement is synced.
            Self::atomic_write_path(&staged, content)?;
        } else {
            // In particular, a first write is discoverable immediately after sync.
            Self::write_new(&staged, |file| file.write_all(content.as_bytes()))?;
        }
        fs::rename(staged, &self.state_file)
    }

    fn quarantine_unreadable_state(&self) -> Option<PathBuf> {
        if !self.state_file.exists() {
            return None;
        }
        let stamp = format!(
            "{}-{}",
            chrono::Utc::now().format("%Y%m%d-%H%M%S"),
            uuid::Uuid::new_v4()
        );
        let quarantine = self.state_file.with_file_name(format!(
            "{}.corrupt-{stamp}",
            self.state_file
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        ));
        fs::rename(&self.state_file, &quarantine).ok()?;
        Some(quarantine)
    }

    fn normalize_backup_paths_once(&self, passphrase: &str) -> Result<(), StateLoadError> {
        let marker = self.state_file.with_file_name(PATH_MIGRATION_MARKER);
        if marker.try_exists()? {
            return Ok(());
        }
        let mut complete = true;
        let mut changes = Vec::new();
        for index in 1..=BACKUP_COUNT {
            let backup = self.backup_path(index);
            if !backup.try_exists()? {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&backup) else {
                complete = false;
                continue;
            };
            match self.decode_state_details(&raw, passphrase, false) {
                Ok((state, true, encoding)) => {
                    let content = self.encode_state(&state, encoding, passphrase)?;
                    changes.push((backup, content));
                }
                Ok(_) => (),
                Err(_) => complete = false,
            }
        }
        // A later encryption failure must not partially migrate earlier snapshots.
        for (backup, content) in changes {
            Self::atomic_write_path(&backup, &content)?;
        }
        if complete {
            Self::atomic_write_path(&marker, "complete\n")?;
        }
        Ok(())
    }

    /// Prepare all encryption before touching the backup chain. On password
    /// enrollment protect both the former main file and any surviving plain
    /// backups, including noncontiguous ones. Preserve old encodings otherwise.
    fn rotate_backups(&self, passphrase: &str) -> Result<(), StateLoadError> {
        let rotate = self.state_file.try_exists()? && fs::metadata(&self.state_file)?.len() != 0;
        let mut plan = Vec::new();
        for index in (1..=BACKUP_COUNT).rev() {
            let current = self.backup_path(index);
            let previous = if index == 1 {
                self.state_file.clone()
            } else {
                self.backup_path(index - 1)
            };
            let source = if rotate && previous.try_exists()? {
                previous
            } else if !passphrase.is_empty() && current.try_exists()? {
                current.clone()
            } else {
                continue;
            };
            let mut protected = None;
            if !passphrase.is_empty() {
                let mut file = fs::File::open(&source)?;
                let mut prefix = [0; crate::security::ENCRYPTED_PREFIX.len() + 1];
                let len = file.read(&mut prefix)?;
                if !is_passphrase_encrypted(std::str::from_utf8(&prefix[..len]).unwrap_or("")) {
                    let raw = fs::read_to_string(&source)?;
                    if raw.trim_start().starts_with(['{', '[']) {
                        protected = Some(self.protected_payload(
                            &raw,
                            StateEncoding::Passphrase,
                            passphrase,
                        )?);
                    }
                }
            }
            plan.push((source, current, protected));
        }
        for (source, target, protected) in plan {
            if let Some(content) = protected {
                Self::atomic_write_path(&target, &content)?;
            } else if source == self.state_file {
                Self::stage_and_replace(&target, |file| {
                    io::copy(&mut fs::File::open(&source)?, file)?;
                    Ok(())
                })?;
            } else if source != target {
                fs::rename(source, target)?;
            }
        }
        Ok(())
    }

    fn restore_or_normalize(
        &self,
        candidate: &Path,
        raw: &str,
        state: &AppState,
        encoding: StateEncoding,
        changed: bool,
        passphrase: &str,
    ) -> Result<(), StateLoadError> {
        let replacement = if changed {
            Some(self.encode_state(state, encoding, passphrase)?)
        } else {
            None
        };
        // Finish every fallible encryption before moving an existing primary.
        self.normalize_backup_paths_once(passphrase)?;
        if candidate != self.state_file {
            if self.state_file.try_exists()? && self.quarantine_unreadable_state().is_none() {
                return Err(StateLoadError::Corrupt(
                    "Не удалось сохранить повреждённый профиль".into(),
                ));
            }
            Self::atomic_write_path(&self.state_file, replacement.as_deref().unwrap_or(raw))?;
            if self.is_temporary(candidate) {
                let _ = fs::remove_file(candidate);
            }
        } else if let Some(content) = replacement {
            self.write_profile(&content)?;
        }
        Ok(())
    }

    pub fn is_encrypted(&self) -> bool {
        match fs::read_to_string(&self.state_file) {
            Ok(raw) => is_passphrase_encrypted(raw.trim()),
            Err(_) => false,
        }
    }

    /// Load state; returns Err(PassphraseRequired) when locked.
    pub fn load(&self) -> Result<AppState, StateLoadError> {
        ensure_dirs(&self.state_file)?;
        let mut inner = self.lock();
        inner.load_state = LoadState::Unloaded;
        let passphrase = inner.passphrase.clone();
        let mut errors: Vec<String> = Vec::new();
        // Inspect fallbacks lazily: a stray or inaccessible temporary file
        // cannot displace or block a valid primary.
        for candidate in &self.candidates() {
            if !candidate.try_exists()? {
                continue;
            }
            let raw_text = match fs::read_to_string(candidate) {
                Ok(t) => t,
                Err(e)
                    if candidate == &self.state_file && e.kind() != io::ErrorKind::InvalidData =>
                {
                    inner.load_state = LoadState::Error;
                    return Err(e.into());
                }
                Err(e) => {
                    errors.push(format!("{}: {e}", candidate.display()));
                    continue;
                }
            };
            let (state, paths_migrated, encoding) = match self.decode_state_details(
                &raw_text,
                &passphrase,
                self.is_temporary(candidate),
            ) {
                Ok(v) => v,
                Err(StateLoadError::PassphraseRequired) => {
                    inner.load_state = LoadState::Locked;
                    return Err(StateLoadError::PassphraseRequired);
                }
                Err(StateLoadError::WrongPassphrase) => {
                    inner.load_state = LoadState::Locked;
                    return Err(StateLoadError::WrongPassphrase);
                }
                Err(e) => {
                    errors.push(format!("{}: {e}", candidate.display()));
                    continue;
                }
            };
            inner.load_state = LoadState::Error;
            self.restore_or_normalize(
                candidate,
                &raw_text,
                &state,
                encoding,
                paths_migrated,
                &passphrase,
            )?;
            inner.encoding = Some(encoding);
            inner.load_state = LoadState::Loaded;
            return Ok(state);
        }
        if errors.is_empty() {
            let state = default_state();
            inner.encoding = Some(StateEncoding::Plain);
            inner.load_state = LoadState::Loaded;
            return Ok(state);
        }
        let quarantine = self.quarantine_unreadable_state();
        inner.load_state = LoadState::Error;
        Err(StateLoadError::Corrupt(format!(
            "Не удалось восстановить {}.{} {}",
            self.state_file
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            quarantine
                .map(|q| format!(" Файл сохранён как {}.", q.display()))
                .unwrap_or_default(),
            errors
                .iter()
                .take(4)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        )))
    }

    fn save_encoding(
        &self,
        state: &AppState,
        encoding: Option<StateEncoding>,
        passphrase: &str,
    ) -> StateEncoding {
        // Keep the loaded encoding and protect newly stored proxy secrets.
        if !passphrase.is_empty() {
            return StateEncoding::Passphrase;
        }
        if encoding == Some(StateEncoding::Dpapi) {
            return StateEncoding::Dpapi;
        }
        if !state.settings.proxy_auth_password.is_empty() {
            return StateEncoding::Dpapi;
        }
        StateEncoding::Plain
    }

    pub fn save(&self, state: &AppState) -> Result<(), StateLoadError> {
        ensure_dirs(&self.state_file)?;
        let mut inner = self.lock();
        if inner.load_state != LoadState::Loaded {
            if inner.load_state != LoadState::Unloaded || self.has_pending_state() {
                return Err(StateLoadError::Corrupt(
                    "Профиль не загружен: запись заблокирована".into(),
                ));
            }
        }
        let passphrase = &inner.passphrase;
        let encoding = self.save_encoding(state, inner.encoding, passphrase);
        let content = self.encode_state(state, encoding, passphrase)?;
        self.rotate_backups(passphrase)?;
        self.write_profile(&content)?;
        inner.encoding = Some(encoding);
        inner.load_state = LoadState::Loaded;
        Ok(())
    }

    pub fn export_backup(&self, path: &Path) -> Result<(), StateLoadError> {
        self.export_snapshot(&self.load()?, path)
    }

    /// Export the caller's consistent snapshot, including edits not yet on disk.
    pub fn export_snapshot(&self, state: &AppState, path: &Path) -> Result<(), StateLoadError> {
        let destination = resolved_file(path)?;
        for live in self.candidates() {
            if same_path(&resolved_file(&live)?, &destination) {
                return Err(StateLoadError::Corrupt(
                    "Выберите отдельный файл для экспорта".into(),
                ));
            }
        }
        let content = Self::serialize_state(state)?;
        Self::atomic_write_path(path, &content)?;
        Ok(())
    }

    pub fn import_backup(&self, path: &Path, passphrase: &str) -> Result<AppState, StateLoadError> {
        let raw = fs::read_to_string(path)
            .map_err(|e| StateLoadError::Corrupt(e.to_string()))?
            .trim_start_matches('\u{feff}')
            .trim()
            .to_string();
        let payload: Value = if is_passphrase_encrypted(&raw) {
            if passphrase.is_empty() {
                return Err(StateLoadError::PassphraseRequired);
            }
            let decrypted = decrypt_with_passphrase(&raw, passphrase)
                .map_err(|_| StateLoadError::WrongPassphrase)?;
            serde_json::from_slice(&decrypted)
                .map_err(|e| StateLoadError::Corrupt(e.to_string()))?
        } else {
            serde_json::from_str(&raw).map_err(|e| StateLoadError::Corrupt(e.to_string()))?
        };
        // AppState::from_dict is intentionally permissive for old profiles.
        // Never allow its defaults to turn unrelated JSON into a restore.
        if !valid_backup(&payload) {
            return Err(StateLoadError::Corrupt(
                "Некорректная резервная копия Lumen".into(),
            ));
        }
        Ok(normalize_state_paths(AppState::from_dict(&payload)))
    }

    pub fn has_pending_state(&self) -> bool {
        self.candidates()
            .iter()
            .any(|path| path.try_exists().unwrap_or(true))
    }
}

fn state_path_values(settings: &AppSettings) -> [String; 6] {
    [
        settings.xray_path.clone(),
        settings.singbox_path.clone(),
        settings.xray_config_file.clone(),
        settings.xray_template_file.clone(),
        settings.singbox_config_file.clone(),
        settings.singbox_template_file.clone(),
    ]
}

#[cfg(test)]
mod quarantine_tests {
    use super::*;

    /// Python test_state_storage_safety: a broken profile is moved aside,
    /// never silently replaced by a fresh one.
    #[test]
    fn invalid_state_is_quarantined_instead_of_reset() {
        let dir = tempfile::tempdir().unwrap();
        let state_file = dir.path().join("state.json");
        fs::write(&state_file, r#"{"nodes": ["#).unwrap();
        assert!(StateStorage::new(state_file.clone()).load().is_err());
        assert!(!state_file.exists());
        let quarantined = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("state.json.corrupt-")
            });
        assert!(quarantined);
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    fn fake_protection(_: &[u8], encoding: StateEncoding, _: &str) -> anyhow::Result<String> {
        Ok(format!("XFENC1:fixture:{encoding:?}"))
    }

    fn deny_protection(_: &[u8], _: StateEncoding, _: &str) -> anyhow::Result<String> {
        anyhow::bail!("synthetic encryption failure")
    }

    fn snapshot(label: &str) -> AppState {
        let mut state = AppState::default();
        state.manual_groups = vec![label.to_string()];
        state
    }

    #[test]
    fn both_ciphers_fail_closed_before_save_rotation_and_migration() {
        for encoding in [StateEncoding::Passphrase, StateEncoding::Dpapi] {
            let temp = tempfile::tempdir().unwrap();
            let mut store = StateStorage::new(temp.path().join("test.enc"));
            store.encrypt = deny_protection;
            let password = if encoding == StateEncoding::Passphrase {
                "fixture"
            } else {
                ""
            };
            store.set_passphrase(password);
            store.lock().encoding = Some(encoding);
            store.lock().load_state = LoadState::Loaded;
            fs::write(&store.state_file, "previous").unwrap();
            fs::write(store.backup_path(1), "backup").unwrap();
            let state = snapshot("synthetic-profile");
            assert!(matches!(
                store.save(&state),
                Err(StateLoadError::Protection(_))
            ));
            for candidate in [&store.state_file, &store.backup_path(1)] {
                assert!(matches!(
                    store.restore_or_normalize(candidate, "raw", &state, encoding, true, password),
                    Err(StateLoadError::Protection(_))
                ));
            }
            assert_eq!(fs::read_to_string(&store.state_file).unwrap(), "previous");
            assert_eq!(fs::read_to_string(store.backup_path(1)).unwrap(), "backup");
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
        }
    }

    #[test]
    fn backup_protection_preflight_precedes_every_rotation() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = StateStorage::new(temp.path().join("test.enc"));
        store.lock().load_state = LoadState::Loaded;
        store.lock().encoding = Some(StateEncoding::Plain);
        store.set_passphrase("fixture");
        fs::write(&store.state_file, r#"{"old":1}"#).unwrap();
        fs::write(store.backup_path(1), r#"{"old":2}"#).unwrap();
        store.encrypt = |bytes, encoding, password| {
            if bytes == br#"{"old":1}"# {
                anyhow::bail!("synthetic backup error");
            }
            fake_protection(bytes, encoding, password)
        };
        let state = snapshot("new");
        assert!(store.save(&state).is_err());
        assert_eq!(
            fs::read_to_string(&store.state_file).unwrap(),
            r#"{"old":1}"#
        );
        assert_eq!(
            fs::read_to_string(store.backup_path(1)).unwrap(),
            r#"{"old":2}"#
        );
        assert!(!store.backup_path(2).exists());
        assert_eq!(store.lock().encoding, Some(StateEncoding::Plain));
        store.encrypt = fake_protection;
        store.save(&state).unwrap();
        assert_eq!(store.lock().encoding, Some(StateEncoding::Passphrase));
        for file in [
            &store.state_file,
            &store.backup_path(1),
            &store.backup_path(2),
        ] {
            assert!(is_passphrase_encrypted(&fs::read_to_string(file).unwrap()));
        }
    }

    #[test]
    fn first_write_recovers_after_interrupted_rename_and_reads_legacy_name() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStorage::new(temp.path().join("test.enc"));
        let raw = StateStorage::serialize_state(&snapshot("first")).unwrap();
        fs::create_dir(&store.state_file).unwrap(); // prevent final rename
        assert!(store.write_profile(&raw).is_err());
        assert_eq!(fs::read_to_string(store.tmp_path()).unwrap(), raw);
        fs::remove_dir(&store.state_file).unwrap();
        assert!(store.has_pending_state());
        assert_eq!(store.load().unwrap().manual_groups, ["first"]);
        assert!(!store.tmp_path().exists());
        let interrupted = StateStorage::new(temp.path().join("legacy.enc"));
        fs::write(interrupted.sidecar(".migration.tmp"), &raw).unwrap();
        assert!(interrupted.has_pending_state());
        assert!(interrupted.save(&snapshot("new")).is_err());
        assert_eq!(interrupted.load().unwrap().manual_groups, ["first"]);
        assert!(interrupted.state_file.is_file());
    }

    #[test]
    fn valid_primary_wins_and_unrelated_temporary_json_is_not_a_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStorage::new(temp.path().join("test.enc"));
        let write = |path, label| {
            fs::write(
                path,
                StateStorage::serialize_state(&snapshot(label)).unwrap(),
            )
            .unwrap()
        };
        write(store.state_file.clone(), "primary");
        write(store.tmp_path(), "stale");
        fs::create_dir(store.sidecar(".migration.tmp")).unwrap();
        assert_eq!(store.load().unwrap().manual_groups, ["primary"]);
        let fallback = StateStorage::new(temp.path().join("other.enc"));
        fs::write(fallback.tmp_path(), "{}").unwrap();
        write(fallback.backup_path(1), "backup");
        assert_eq!(fallback.load().unwrap().manual_groups, ["backup"]);
    }

    #[test]
    fn backup_validation_rejects_broken_records_and_keeps_legacy_profiles() {
        use serde_json::json;
        assert!(valid_backup(&AppState::default().to_dict()));
        assert!(!valid_backup(&json!({"settings":{}, "nodes":[]})));
        for node in [
            json!({}),
            json!({"scheme":"vless","server":"","port":443}),
            json!({"scheme":"vless","server":"host","port":65536}),
            json!({"server":"host","port":0}),
            json!({"outbound":{"protocol":"xray_config","xray_config":{}}}),
        ] {
            assert!(!valid_backup(&json!({"settings":{}, "nodes":[node]})));
        }
        let mut backup = json!({"settings":{}, "nodes":[
            {"scheme":"vless","server":"host","port":"443"},
            {"outbound":{"protocol":"singbox_config","singbox_config":{"outbounds":[{"type":"selector"}]}}}
        ],"subscriptions":[{"url":"https://example.test/sub"}]});
        assert!(valid_backup(&backup));
        for record in [json!({}), json!({"url":"bad"}), json!({"url":42})] {
            backup["subscriptions"] = json!([record]);
            assert!(!valid_backup(&backup));
        }
    }

    #[test]
    fn plain_export_and_legacy_encrypted_import() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStorage::new(temp.path().join("test.enc"));
        let path = temp.path().join("export.enc");
        fs::write(&store.state_file, "untouched").unwrap();
        fs::write(&path, "old export").unwrap();
        let error = StateStorage::stage_and_replace(&path, |file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("simulated write failure"))
        });
        assert!(error.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "old export");
        store
            .export_snapshot(&snapshot("synthetic-profile"), &path)
            .unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.contains("synthetic-profile"));
        assert_eq!(
            store.import_backup(&path, "").unwrap().manual_groups,
            ["synthetic-profile"]
        );
        for invalid in [
            r#"{"foo":"bar"}"#,
            r#"{"settings":{},"nodes":[1]}"#,
            r#"{"settings":{},"nodes":[],"schema_version":999}"#,
            "[]",
        ] {
            fs::write(&path, invalid).unwrap();
            assert!(store.import_backup(&path, "").is_err());
        }
        let legacy = store
            .protected_payload(&raw, StateEncoding::Passphrase, "fixture")
            .unwrap();
        fs::write(&path, legacy).unwrap();
        assert!(matches!(
            store.import_backup(&path, "wrong"),
            Err(StateLoadError::WrongPassphrase)
        ));
        assert_eq!(
            store.import_backup(&path, "fixture").unwrap().manual_groups,
            ["synthetic-profile"]
        );
        assert_eq!(fs::read_to_string(&store.state_file).unwrap(), "untouched");
    }

    #[test]
    fn export_cannot_replace_profile_or_private_sidecars() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStorage::new(temp.path().join("test.enc"));
        let folder = temp.path().join("nested");
        fs::create_dir(&folder).unwrap();
        fs::write(&store.state_file, "preserve").unwrap();
        for candidate in store.candidates() {
            let alias = folder.join("..").join(candidate.file_name().unwrap());
            assert!(store.export_snapshot(&snapshot("new"), &alias).is_err());
        }
        assert_eq!(fs::read_to_string(&store.state_file).unwrap(), "preserve");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
    }
}
