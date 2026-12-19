//! Hidden-window subprocess helpers.
//!
//! Port of `windows/xray_fluent/subprocess_utils.py`. The Qt event-pumping
//! variants (`run_text_pumped`, `wait_for_qprocess_*`) collapse into
//! [`run_text`]: the Rust UI never blocks its render thread on a child
//! process, every caller runs on a worker thread or a tokio blocking task.

use std::io::{PipeReader, Read, pipe};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// `CREATE_NO_WINDOW` creation flag applied to every spawned helper.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Result of [`run_text`]; mirrors `subprocess.CompletedProcess[bytes]`.
#[derive(Debug, Clone, Default)]
pub struct CompletedProcess {
    pub returncode: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CompletedProcess {
    /// `result_output_text`: stdout when present, otherwise stderr.
    pub fn output_text(&self) -> String {
        if !self.stdout.is_empty() {
            decode_output(&self.stdout)
        } else {
            decode_output(&self.stderr)
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("Command '{command}' timed out after {timeout} seconds")]
    Timeout { command: String, timeout: f64 },
    #[error("Command '{command}' returned non-zero exit status {code}.")]
    NonZero { command: String, code: i32, result: CompletedProcess },
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// True once Windows has started ending the interactive session
/// (`GetSystemMetrics(SM_SHUTTINGDOWN)`).
pub fn is_windows_shutting_down() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SYSTEM_METRICS_INDEX};
        GetSystemMetrics(SYSTEM_METRICS_INDEX(0x2000)) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
fn decode_codepage(data: &[u8], codepage: u32) -> Option<String> {
    use windows::Win32::Globalization::{MultiByteToWideChar, MB_ERR_INVALID_CHARS};
    if data.is_empty() {
        return Some(String::new());
    }
    unsafe {
        let needed = MultiByteToWideChar(codepage, MB_ERR_INVALID_CHARS, data, None);
        if needed <= 0 {
            return None;
        }
        let mut wide = vec![0u16; needed as usize];
        let written = MultiByteToWideChar(codepage, MB_ERR_INVALID_CHARS, data, Some(&mut wide));
        if written <= 0 {
            return None;
        }
        wide.truncate(written as usize);
        String::from_utf16(&wide).ok()
    }
}

/// Decode console output: UTF-8, then OEM cp866, the ANSI code page and
/// cp1251, finally lossy UTF-8 (same order as the Python helper).
pub fn decode_output(data: &[u8]) -> String {
    if data.is_empty() {
        return String::new();
    }
    if let Ok(text) = std::str::from_utf8(data) {
        return text.to_string();
    }
    #[cfg(windows)]
    {
        let ansi = unsafe { windows::Win32::Globalization::GetACP() };
        let mut pages = vec![866u32, ansi, 1251];
        pages.dedup();
        for page in pages {
            if let Some(text) = decode_codepage(data, page) {
                return text;
            }
        }
    }
    String::from_utf8_lossy(data).into_owned()
}

fn spawn_reader<R: Read + Send + 'static>(mut reader: R) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = reader.read_to_end(&mut out);
        out
    })
}

/// Build a hidden-window command (`creationflags=CREATE_NO_WINDOW`).
pub fn hidden_command<S: AsRef<std::ffi::OsStr>>(program: S) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

/// Start a child with a single output stream, as with Python's stderr=STDOUT.
pub fn spawn_merged(command: Command) -> std::io::Result<(Child, PipeReader)> {
    merged_with(command, Command::spawn)
}

/// Only VPN cores belong to this job. Updaters and elevated relaunches must survive exit.
pub fn spawn_core_merged(command: Command) -> std::io::Result<(Child, PipeReader)> {
    merged_with(command, |cmd| spawn_owned_core(cmd, true))
}

fn merged_with(
    mut command: Command,
    spawn: impl FnOnce(&mut Command) -> std::io::Result<Child>,
) -> std::io::Result<(Child, PipeReader)> {
    let (reader, writer) = pipe()?;
    command.stdin(Stdio::null()).stderr(writer.try_clone()?).stdout(writer);
    let child = spawn(&mut command)?;
    Ok((child, reader))
}

/// Start suspended so a core cannot open a cache, create a TUN adapter or
/// launch descendants until Windows has attached it to the lifetime of Lumen.
pub fn spawn_owned_core(command: &mut Command, primary: bool) -> std::io::Result<Child> {
    #[cfg(not(windows))]
    {
        let _ = primary;
        command.spawn()
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::os::windows::process::ChildExt;
        use std::sync::OnceLock;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        use windows::Win32::System::Threading::{CREATE_SUSPENDED, NORMAL_PRIORITY_CLASS, ResumeThread};

        // No name or inheritable handles. Windows closes the sole handle on
        // process teardown, including a crash or End Task in Task Manager.
        static JOB: OnceLock<OwnedHandle> = OnceLock::new();
        if JOB.get().is_none() {
            let handle = unsafe { CreateJobObjectW(None, None)? };
            let owned = unsafe { OwnedHandle::from_raw_handle(handle.0) };
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            unsafe {
                SetInformationJobObject(
                    handle, JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(), std::mem::size_of_val(&limits) as u32,
                )?;
            }
            // Concurrent first launches may create an extra, empty job.
            let _ = JOB.set(owned);
        }
        let job = HANDLE(JOB.get().unwrap().as_raw_handle());
        let priority = if primary {
            crate::runtime_priority::CORE_RUN_PRIORITY_FLAG
        } else {
            NORMAL_PRIORITY_CLASS.0
        };
        let mut child = command
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED.0 | priority)
            .spawn()?;
        let attach = || -> std::io::Result<()> {
            unsafe {
                AssignProcessToJobObject(job, HANDLE(child.as_raw_handle()))?;
                if ResumeThread(HANDLE(child.main_thread_handle().as_raw_handle())) == u32::MAX {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        };
        if let Err(error) = attach() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::other(format!("Windows core job: {error}")));
        }
        Ok(child)
    }
}

/// Run a configured command and capture stdout and stderr in arrival order.
pub fn run_merged(command: Command, timeout: f64) -> Result<CompletedProcess, RunError> {
    capture_merged(command, timeout, spawn_merged)
}

/// Short-lived config checks share the job but run at normal priority.
pub fn check_core(command: Command, timeout: f64) -> Result<CompletedProcess, RunError> {
    capture_merged(command, timeout, |cmd| merged_with(cmd, |cmd| spawn_owned_core(cmd, false)))
}

fn capture_merged(
    command: Command,
    timeout: f64,
    spawn: impl FnOnce(Command) -> std::io::Result<(Child, PipeReader)>,
) -> Result<CompletedProcess, RunError> {
    let display = format!("{command:?}");
    let (mut child, mut output) = spawn(command)?;
    let deadline = Instant::now() + Duration::from_secs_f64(timeout.max(0.0));
    let (finished, reader) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = output.read_to_end(&mut bytes);
        let _ = finished.send(bytes);
    });
    let status = wait_bounded(&mut child, deadline, timeout, &display)?;
    let stdout = reader
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| RunError::Timeout { command: display, timeout })?;
    Ok(CompletedProcess {
        returncode: status.code().unwrap_or(-1),
        stdout,
        stderr: Vec::new(),
    })
}

/// `run_text`: run `command`, capture raw stdout/stderr, enforce `timeout`.
/// The child is always started without a console window.
pub fn run_text(command: &[&str], timeout: f64, check: bool) -> Result<CompletedProcess, RunError> {
    let owned: Vec<String> = command.iter().map(|s| s.to_string()).collect();
    run_text_owned(&owned, timeout, check)
}

pub fn run_text_owned(command: &[String], timeout: f64, check: bool) -> Result<CompletedProcess, RunError> {
    let display = command.join(" ");
    let Some((program, args)) = command.split_first() else {
        return Err(RunError::Io(std::io::Error::new(std::io::ErrorKind::InvalidInput, "empty command")));
    };
    let mut child = hidden_command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().map(spawn_reader);
    let stderr = child.stderr.take().map(spawn_reader);
    let deadline = Instant::now() + Duration::from_secs_f64(timeout.max(0.0));
    let status = wait_bounded(&mut child, deadline, timeout, &display)?;
    let result = CompletedProcess {
        returncode: status.code().unwrap_or(-1),
        stdout: stdout.map(|h| h.join().unwrap_or_default()).unwrap_or_default(),
        stderr: stderr.map(|h| h.join().unwrap_or_default()).unwrap_or_default(),
    };
    if check && result.returncode != 0 {
        return Err(RunError::NonZero { command: display, code: result.returncode, result });
    }
    Ok(result)
}

fn wait_bounded(
    child: &mut Child,
    deadline: Instant,
    timeout: f64,
    command: &str,
) -> Result<ExitStatus, RunError> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RunError::Timeout {
                command: command.into(),
                timeout,
            });
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// `is_same_path`: both paths resolve to the same canonical location.
pub fn is_same_path(left: Option<&Path>, right: Option<&Path>) -> bool {
    let (Some(left), Some(right)) = (left, right) else {
        return false;
    };
    if left.as_os_str().is_empty() || right.as_os_str().is_empty() {
        return false;
    }
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn core_dies_when_its_owner_is_terminated() -> std::io::Result<()> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::{
            GetPriorityClass, HIGH_PRIORITY_CLASS, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        const MODE: &str = "LUMEN_TEST_JOB_MODE";
        const PID: &str = "LUMEN_TEST_JOB_PID_FILE";
        let mut cmd = hidden_command(std::env::current_exe()?);
        cmd.args(["--exact", "subprocess::tests::core_dies_when_its_owner_is_terminated"]);
        match std::env::var(MODE).as_deref() {
            Ok("core") => {
                std::thread::sleep(Duration::from_secs(30));
                return Ok(());
            }
            Ok("owner") => {
                cmd.env(MODE, "core");
                let (mut core, _output) = spawn_core_merged(cmd)?;
                assert_eq!(unsafe { GetPriorityClass(HANDLE(core.as_raw_handle())) }, HIGH_PRIORITY_CLASS.0);
                std::fs::write(std::env::var_os(PID).unwrap(), core.id().to_string())?;
                core.wait()?;
                return Ok(());
            }
            _ => {}
        }
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("pid");
        let mut owner = cmd.env(MODE, "owner").env(PID, &file).spawn()?;
        let start = Instant::now();
        let pid = loop {
            if let Some(pid) = std::fs::read_to_string(&file).ok().and_then(|v| v.parse::<u32>().ok()) {
                break pid;
            }
            if owner.try_wait()?.is_some() || start.elapsed() > Duration::from_secs(10) {
                let _ = owner.kill();
                let _ = owner.wait();
                panic!("test owner failed to start its core");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid)? };
        let _owned = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        assert_eq!(unsafe { WaitForSingleObject(handle, 0) }, WAIT_TIMEOUT);
        owner.kill()?;
        owner.wait()?;
        assert_eq!(unsafe { WaitForSingleObject(handle, 5000) }, WAIT_OBJECT_0);
        Ok(())
    }

    #[test]
    fn decode_utf8_and_cp866() {
        assert_eq!(decode_output(b""), "");
        assert_eq!(decode_output("Привет".as_bytes()), "Привет");
        // "Ок" in cp866: 0x8E 0xAA
        #[cfg(windows)]
        assert_eq!(decode_output(&[0x8E, 0xAA]), "Ок");
    }

    #[cfg(windows)]
    #[test]
    fn run_text_captures_output() {
        let result = run_text(&["cmd", "/c", "echo lumen"], 10.0, true).unwrap();
        assert_eq!(result.returncode, 0);
        assert!(result.output_text().contains("lumen"));
        let failed = run_text(&["cmd", "/c", "exit 3"], 10.0, true);
        assert!(matches!(failed, Err(RunError::NonZero { code: 3, .. })));
    }
}
