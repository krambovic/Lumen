#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::{ffi::OsStr, path::Path};

use lumen_core::constants::APP_VERSION;

/// Exercise the real window/renderer and a synthetic empty profile, without
/// constructing AppBridge (which owns OS integration and background services).
fn startup_probe() -> anyhow::Result<()> {
    use lumen_ui::shell::{tray::TrayController, win_native};
    use lumen_core::constants::APP_NAME;
    let args: Vec<_> = std::env::args().collect();
    let tray_mode = lumen_core::deeplinks::should_start_in_tray(&args, "");
    use lumen_ui::shell::theme::{self, Theme, ThemeInputs};
    use std::{cell::Cell, rc::Rc};
    struct Probe {
        first_frame: Option<u64>,
        tray: Option<TrayController>,
        ready: Rc<Cell<bool>>,
        profile: lumen_core::models::AppState,
    }
    impl eframe::App for Probe {
        fn ui(&mut self, root: &mut egui::Ui, _: &mut eframe::Frame) {
            root.label(format!("Lumen {APP_VERSION} · {}", self.profile.nodes.len()));
            let ctx = root.ctx();
            let frame = ctx.cumulative_frame_nr();
            if frame > *self.first_frame.get_or_insert(frame) {
                let hidden = self.tray.is_none() || win_native::main_window_visible(APP_NAME) == Some(false);
                self.ready.set(hidden);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                if let Some(tray) = &mut self.tray {
                    tray.start_hidden(ctx);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
                ctx.request_repaint();
            }
        }
    }
    let ready = Rc::new(Cell::new(false));
    let flag = ready.clone();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(if tray_mode { APP_NAME } else { "Lumen readiness" })
            .with_visible(false).with_active(false),
        ..Default::default()
    };
    let result = eframe::run_native("Lumen readiness", options, Box::new(move |cc| {
        let theme = Theme::resolve(&ThemeInputs::default());
        theme::apply_fonts(&cc.egui_ctx, &theme);
        theme::apply_visuals(&cc.egui_ctx, &theme);
        cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
        let profile = lumen_core::models::AppState::from_dict(&serde_json::json!({
            "schema_version": 1, "nodes": [], "subscriptions": [], "settings": {}
        }));
        let tray = if tray_mode { Some(TrayController::new().map_err(std::io::Error::other)?) } else { None };
        Ok(Box::new(Probe { first_frame: None, ready: flag, profile, tray }))
    }));
    result.map_err(|err| anyhow::anyhow!("window/renderer initialization failed: {err:?}"))?;
    anyhow::ensure!(ready.get(), "startup did not present a second frame with the expected visibility");
    Ok(())
}

fn write_probe(path: &Path, startup: bool, probe: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<()> {
    use std::io::Write;
    if !path.is_absolute() || path.parent().and_then(Path::parent).is_none() {
        anyhow::bail!("invalid marker path");
    }
    if !startup {
        return Ok(std::fs::write(path, APP_VERSION)?);
    }
    anyhow::ensure!(!path.try_exists()?, "marker already exists");
    probe()?;
    std::fs::File::create_new(path)?.write_all(APP_VERSION.as_bytes())?;
    Ok(())
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(debug_assertions)]
    if args.iter().any(|arg| arg == OsStr::new("--resource-paths")) {
        use lumen_core::constants::{app_icon_path, singbox_path_default, xray_path_default};
        use lumen_core::path_utils::resolve_configured_path;
        for path in [xray_path_default(), singbox_path_default(), app_icon_path()] {
            let resolved = resolve_configured_path("", Some(&path), true, true).unwrap_or(path);
            println!("{}", resolved.display());
        }
        return;
    }
    for flag in ["--version-file", "--startup-probe-file"] {
        if let Some(index) = args.iter().position(|arg| arg == OsStr::new(flag)) {
            let Some(path) = args.get(index + 1).map(Path::new) else {
                eprintln!("{flag} requires a marker path");
                std::process::exit(2);
            };
            if let Err(err) = write_probe(path, flag == "--startup-probe-file", startup_probe) {
                eprintln!("{flag} ({}): {err:#}", path.display());
                std::process::exit(2);
            }
            return;
        }
    }
    if args.iter().any(|arg| arg == OsStr::new("--version")) {
        println!("{APP_VERSION}");
        return;
    }
    std::process::exit(lumen_ui::run());
}

#[test]
fn readiness_marker_requires_an_actual_frame_and_never_overwrites_a_file() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("probe.txt");
    let err = write_probe(&marker, true, || anyhow::bail!("no renderer")).unwrap_err();
    assert_eq!(err.to_string(), "no renderer");
    assert!(!marker.exists());
    write_probe(&marker, true, || Ok(())).unwrap();
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), APP_VERSION);
    assert!(write_probe(&marker, true, || panic!("existing marker")).is_err());
    write_probe(&marker, false, || panic!("version must be headless")).unwrap();
}
