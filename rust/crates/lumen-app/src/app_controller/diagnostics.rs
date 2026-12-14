//! Diagnostics bundle export and upload (`AppController.build_diagnostics`).

use std::path::PathBuf;
use std::sync::Arc;

use lumen_core::models::AppState;

use crate::app_controller::AppController;
use crate::diagnostics_service::DiagnosticsExport;

impl AppController {
    /// Python `build_diagnostics`: capture state/logs/consent, then write and
    /// optionally upload on a background thread. The completed archive path is
    /// reported through a `ControllerTask` so callers can surface it.
    pub fn build_diagnostics(
        &mut self,
        include: Option<serde_json::Value>,
        upload: bool,
        logs: Option<Vec<String>>,
        on_done: Option<Box<dyn FnOnce(&mut AppController, Result<PathBuf, String>) + Send>>,
    ) {
        self.build_diagnostics_with(include, upload, logs, on_done, |job| {
            std::thread::Builder::new().name("diagnostics-export".into()).spawn(job)
        });
    }

    fn build_diagnostics_with(
        &mut self,
        include: Option<serde_json::Value>,
        upload: bool,
        logs: Option<Vec<String>>,
        on_done: Option<Box<dyn FnOnce(&mut AppController, Result<PathBuf, String>) + Send>>,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>,
    ) {
        let source: AppState = self.state.clone();
        let log_snapshot = logs.unwrap_or_else(|| self.recent_logs.snapshot());
        let shutting_down = Arc::clone(&self.shutting_down);
        let request = DiagnosticsExport::capture(&source, &log_snapshot, include, upload);
        let tasks = self.tasks.0.clone();
        self.reap_diagnostics_exports();
        let callback = Arc::new(parking_lot::Mutex::new(on_done));
        let in_worker = Arc::clone(&callback);
        let spawn = spawn(Box::new(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<PathBuf, String> {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|error| error.to_string())?;
                    runtime
                        .block_on(request.run(shutting_down.clone()))
                        .map_err(|error| error.to_string())
                })).unwrap_or_else(|_| Err("Ошибка потока экспорта диагностики".into()));
                let _ = tasks.send(Box::new(move |controller: &mut AppController| {
                    if let Some(on_done) = in_worker.lock().take() {
                        on_done(controller, result);
                    }
                }));
            }));
        match spawn {
            Ok(handle) => self.diagnostics_exports.push(handle),
            Err(error) => {
                if let Some(on_done) = callback.lock().take() {
                    on_done(self, Err(format!("Не удалось запустить экспорт: {error}")));
                }
            }
        }
    }

    pub(super) fn reap_diagnostics_exports(&mut self) {
        reap_finished(&mut self.diagnostics_exports);
    }
}

fn reap_finished(handles: &mut Vec<std::thread::JoinHandle<()>>) {
    let mut index = 0;
    while index < handles.len() {
        if handles[index].is_finished() {
            let _ = handles.swap_remove(index).join();
        } else {
            index += 1;
        }
    }
}

#[test]
fn audit_spawn_failure_completes_the_export_once() {
    let (mut c, _root) = super::tests::test_controller();
    let mut ui = c.subscribe_control();
    c.build_diagnostics_with(None, false, Some(Vec::new()),
        Some(Box::new(|controller, result| controller.report_diagnostics(result))),
        |_| Err(std::io::Error::other("simulated failure")),
    );
    assert!(matches!(ui.try_recv(), Ok(super::AppEvent::DiagnosticsFinished(Err(_)))));
    assert!(ui.try_recv().is_err());
    assert!(c.diagnostics_exports.is_empty());
}

#[test]
fn finished_exports_do_not_consume_the_shutdown_budget() {
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let mut handles = vec![std::thread::spawn(move || { let _ = wait.recv(); })];
    handles.extend((0..3).map(|_| std::thread::spawn(|| {})));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while handles.len() > 1 && std::time::Instant::now() < deadline {
        reap_finished(&mut handles);
        std::thread::yield_now();
    }
    assert_eq!(handles.len(), 1);
    let _ = release.send(());
    while !handles.is_empty() && std::time::Instant::now() < deadline {
        reap_finished(&mut handles);
        std::thread::yield_now();
    }
    assert!(handles.is_empty());
}
