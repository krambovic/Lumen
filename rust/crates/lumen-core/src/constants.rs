//! Global constants matching `windows/xray_fluent/constants.py`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const APP_NAME: &str = "Lumen";
pub const APP_VERSION: &str = match option_env!("LUMEN_BUILD_VERSION") {
    Some(version) => version,
    None => "3.0.0",
};
pub const STATE_SCHEMA_VERSION: i64 = 1;
/// Bump when parsing/reconciliation semantics change; cached validators remain
/// useful, while the value lets future migrations force one clean reconcile.
pub const SUBSCRIPTION_PARSER_REVISION: i64 = 5;
/// Onboarding revision. Users whose saved revision is lower walk through the
/// setup part of the welcome flow on the next launch.
pub const ONBOARDING_REVISION: i64 = 2;
pub const RECOMMENDED_VPN_URL: &str = "https://t.me/zapretvpns_bot";
pub const SUBSCRIPTION_FETCHER_EXE_NAME: &str = "lumen-subscription-fetcher.exe";

pub const DIAGNOSTICS_UPLOAD_URL: &str = "https://diagnostics.lumen-kvn.eu.cc/api/ingest";
/// Noise filter tag, not a client authentication secret.
pub const DIAGNOSTICS_SECRET: &str =
    "07f7d005166286e354645dcbce892998987bd8d8d20f296026dbb01ff05a9b8a";

pub const PROXY_HOST: &str = "127.0.0.1";
pub const DEFAULT_SOCKS_PORT: u16 = 10808;
pub const DEFAULT_HTTP_PORT: u16 = 10809;
pub const DEFAULT_DISCORD_SOCKS_PORT: u16 = 10818;
pub const DEFAULT_XRAY_STATS_API_PORT: u16 = 19085;
pub const XRAY_GITHUB_RELEASES_API: &str =
    "https://api.github.com/repos/XTLS/Xray-core/releases";

pub const ROUTING_GLOBAL: &str = "global";
pub const ROUTING_RULE: &str = "rule";
pub const ROUTING_DIRECT: &str = "direct";
pub const ROUTING_MODES: [&str; 3] = [ROUTING_GLOBAL, ROUTING_RULE, ROUTING_DIRECT];

pub const XRAY_DEFAULT_CONFIG_NAME: &str = "default.json";
pub const SINGBOX_DEFAULT_CONFIG_NAME: &str = "default.json";
pub const SINGBOX_CLASH_API_PORT: u16 = 19090;
pub const SINGBOX_CLASH_API_SELECTOR: &str = "proxy";
pub const SINGBOX_XRAY_RELAY_PORT: u16 = 11808;
pub const SINGBOX_TUN_INTERFACE_NAME: &str = "singbox_tun";
pub const SINGBOX_LEGACY_TUN_INTERFACE_NAMES: [&str; 2] = ["tun0", "xftun*"];

pub const SPEED_TEST_DEFAULT_URL: &str = "https://cachefly.cachefly.net/50mb.test";
pub const SPEED_TEST_PING_URL: &str = "https://www.google.com/generate_204";
pub const SPEED_TEST_TIMEOUT: f64 = 10.0;
pub const SPEED_TEST_MIXED_CONCURRENCY: usize = 10;
pub const SPEED_TEST_STARTUP_TIMEOUT: f64 = 5.0;
pub const SPEED_TEST_PING_TIMEOUT: f64 = 3.0;
pub const SPEED_TEST_MAX_PING_MS: u32 = 3500;
pub const SPEED_TEST_DOWNLOAD_IDLE_TIMEOUT: f64 = 3.0;
pub const SPEED_TEST_SLOW_GRACE_SECONDS: f64 = 2.5;
pub const SPEED_TEST_MIN_BYTES_AFTER_GRACE: u64 = 128 * 1024;
pub const SPEED_TEST_MIN_MBPS_AFTER_GRACE: f64 = 0.2;

pub const PING_METHODS: [&str; 4] = ["tcping", "icmp", "http", "real"];
pub const ICMP_PING_TIMEOUT_MS: u32 = 1500;
pub const SPEED_TEST_MAX_CONCURRENCY: usize = 32;

pub const SS_PROTECT_PORT_START: u16 = 19200;
pub const SS_PROTECT_PORT_END: u16 = 19300;

static BASE_DIR: OnceLock<PathBuf> = OnceLock::new();
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Use `path` as the install root instead of the executable's directory.
/// Must run before anything reads `base_dir()`; returns `false` when the
/// root was already fixed. Test harnesses use it to resolve the bundled
/// `core`, `zapret` and `data` folders from a source checkout (as the Python
/// client does when started from `windows/`).
pub fn set_base_dir(path: PathBuf) -> bool {
    BASE_DIR.set(path).is_ok()
}

/// Install root: directory containing the running executable.
pub fn base_dir() -> &'static PathBuf {
    BASE_DIR.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."))
    })
}

fn install_data_dir() -> PathBuf {
    base_dir().join("data")
}

/// Resolve paths only. Reading a path must never move, seed or delete a profile.
pub fn init_data_dir() -> &'static PathBuf {
    DATA_DIR.get_or_init(|| crate::paths::resolve_data_dir(base_dir(), &install_data_dir(), APP_NAME))
}

/// Explicit primary-instance startup step, never called by probes or helpers.
pub fn prepare_data_dir() -> std::io::Result<()> {
    prepare_data_dir_with(|| false)
}

pub fn prepare_data_dir_with(confirm_local_copy: impl FnOnce() -> bool) -> std::io::Result<()> {
    let install = install_data_dir();
    let prepared = match crate::paths::prepare_data_dir(base_dir(), &install, APP_NAME) {
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied
            && crate::paths::portable_marker_present(base_dir())
            && !crate::paths::is_writable(&install)
            && crate::storage::StateStorage::new(install.join("state.enc")).has_pending_state()
            && confirm_local_copy() => {
                crate::paths::local_portable_copy(&install, &crate::paths::user_data_dir(APP_NAME))?
            }
        result => result?,
    };
    if DATA_DIR.get_or_init(|| prepared.clone()) != &prepared {
        return Err(std::io::Error::other("unexpected profile migration target"));
    }
    Ok(())
}

pub fn data_dir() -> &'static PathBuf {
    init_data_dir()
}

pub fn templates_dir() -> PathBuf {
    data_dir().join("templates")
}
pub fn configs_dir() -> PathBuf {
    data_dir().join("configs")
}
pub fn singbox_templates_dir() -> PathBuf {
    templates_dir().join("sing-box")
}
pub fn xray_templates_dir() -> PathBuf {
    templates_dir().join("xray")
}
pub fn singbox_configs_dir() -> PathBuf {
    configs_dir().join("sing-box")
}
pub fn xray_configs_dir() -> PathBuf {
    configs_dir().join("xray")
}
pub fn runtime_dir() -> PathBuf {
    data_dir().join("runtime")
}
pub fn log_dir() -> PathBuf {
    data_dir().join("logs")
}
pub fn state_file() -> PathBuf {
    data_dir().join("state.enc")
}
pub fn xray_config_file() -> PathBuf {
    runtime_dir().join("xray_config.json")
}
pub fn singbox_config_file() -> PathBuf {
    runtime_dir().join("singbox_config.json")
}

/// Only resource paths follow the source checkout. Keep profile and updater
/// paths rooted at the actual executable, even when running under Cargo.
fn checkout_resources(bin: &Path) -> Option<PathBuf> {
    if !matches!(bin.file_name()?.to_str()?, "debug" | "release") {
        return None;
    }
    // Both target/debug and target/<target-triple>/debug are supported.
    let target = bin.ancestors().skip(1).take(2).find(|p| p.ends_with("target"))?;
    let workspace = target.parent()?;
    if !workspace.ends_with("rust") || !workspace.join("crates/lumen-ui/Cargo.toml").is_file() {
        return None;
    }
    let windows = workspace.parent()?.join("windows");
    windows.is_dir().then_some(windows)
}

pub(crate) fn resource_root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| checkout_resources(base_dir()).unwrap_or_else(|| base_dir().clone()))
}

/// Cargo stages the labelled workers alongside the build profile.
/// Installed packages ship them inside the bundled core directory.
pub fn grouped_cores_dir() -> PathBuf {
    if resource_root() == base_dir() {
        resource_root().join("core/lumen-cores")
    } else {
        let profile = base_dir().file_name().unwrap();
        resource_root().parent().unwrap().join("rust/target").join(profile).join("lumen-cores")
    }
}

/// Default Xray core path.
pub fn xray_path_default() -> PathBuf {
    let candidate = resource_root().join("core").join("xray.exe");
    if candidate.exists() {
        return candidate;
    }
    resource_root()
        .parent()
        .map(|p| p.join("core").join("xray.exe"))
        .unwrap_or(candidate)
}

pub fn singbox_path_default() -> PathBuf {
    let candidate = resource_root()
        .join("core")
        .join("sing-box-extended")
        .join("sing-box.exe");
    if candidate.exists() {
        return candidate;
    }
    resource_root()
        .parent()
        .map(|p| p.join("core").join("sing-box-extended").join("sing-box.exe"))
        .unwrap_or(candidate)
}

pub fn assets_dir() -> PathBuf {
    resource_root().join("assets")
}

pub fn app_icon_path() -> PathBuf {
    assets_dir().join("Lumen.ico")
}

#[test]
fn cargo_resources_require_a_lumen_checkout() {
    let repo = tempfile::tempdir().unwrap();
    let windows = repo.path().join("windows");
    let rust = repo.path().join("rust");
    std::fs::create_dir(&windows).unwrap();
    assert_eq!(checkout_resources(&rust.join("target/debug")), None);
    std::fs::create_dir_all(rust.join("crates/lumen-ui")).unwrap();
    std::fs::write(rust.join("crates/lumen-ui/Cargo.toml"), "").unwrap();
    for path in ["target/debug", "target/release", "target/x86_64-pc-windows-msvc/debug"] {
        assert_eq!(checkout_resources(&rust.join(path)), Some(windows.clone()));
    }
    assert_eq!(checkout_resources(&rust.join("dist/Lumen")), None);
}
