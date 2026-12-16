//! Windows self-update launcher. No service or driver is managed here: there
//! is no trustworthy installed service inventory, so leave those to the OS.
//! Only the installer requires elevation. Portable updates are in-place.
use std::path::PathBuf;

use super::{PortablePlan, powershell_literal};

pub const EXE_NAME: &str = "Lumen.exe";

pub struct UpdateScriptContext {
    pub pid: u32,
    pub setup_path: PathBuf,
    pub current_app_dir: PathBuf,
    pub temp_dir: PathBuf,
    pub expected_version: String,
    pub expected_hash: String,
    pub running_hash: String,
    pub portable: Option<PortablePlan>,
}

/// Build a script with literal paths and the hashes captured by Rust. All
/// executable paths below are fixed names, never taken from an archive entry.
pub fn build_update_script(ctx: &UpdateScriptContext) -> String {
    let literal = powershell_literal;
    let mut lines = vec![
        "$ErrorActionPreference = 'Stop'".to_string(),
        format!("$pidToWait = {}", ctx.pid),
        format!(
            "$setupPath = {}",
            literal(&ctx.setup_path.to_string_lossy())
        ),
        format!(
            "$appDir = {}",
            literal(&ctx.current_app_dir.to_string_lossy())
        ),
        format!("$tempDir = {}", literal(&ctx.temp_dir.to_string_lossy())),
        format!("$expectedVersion = {}", literal(&ctx.expected_version)),
        format!("$expectedHash = {}", literal(&ctx.expected_hash)),
        format!("$runningHash = {}", literal(&ctx.running_hash)),
    ];
    let body = if let Some(plan) = &ctx.portable {
        lines.push(format!("$newHash = {}", literal(&plan.exe_hash)));
        let bridge = if plan.replace_bridge {
            "$true"
        } else {
            "$false"
        };
        lines.push(format!("$replaceBridge = {bridge}"));
        lines.push("$components = @(".into());
        for file in &plan.components {
            let index = file.slot;
            let name = literal(&file.name);
            let previous = literal(file.previous.as_deref().unwrap_or(""));
            let incoming = literal(&file.incoming);
            let keep = if file.preserve { "$true" } else { "$false" };
            lines.push(format!(
                "    [pscustomobject]@{{ Name={name}; Source='component-{index}'; Old={previous}; New={incoming}; Keep={keep} }}"
            ));
        }
        lines.push(")".into());
        include_str!("portable.ps1.in")
    } else {
        include_str!("installed.ps1.in")
    };
    for part in [
        include_str!("verify.ps1.in"),
        body,
        include_str!("finish.ps1.in"),
    ] {
        lines.extend(part.lines().map(str::to_owned));
    }
    lines.push(String::new());
    lines.join("\r\n")
}
