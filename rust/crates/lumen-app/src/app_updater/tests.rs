use std::io::Read;
use std::io::Write;
use std::net::TcpListener;
use std::net::TcpStream;
use std::path::Path;
use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::app_update_check::should_auto_install;
use tokio::sync::mpsc;

fn update(download_url: &str) -> AppUpdate {
    AppUpdate {
        version: "2.0.0".into(),
        tag: "v2.0.0".into(),
        download_url: download_url.into(),
        size: 1,
        notes: String::new(),
        digest_sha256: String::new(),
        asset_name: "setup.exe".into(),
        channel: "stable".into(),
        is_downgrade: false,
    }
}

fn drain(receiver: &mut mpsc::UnboundedReceiver<AppUpdateDownloadEvent>) -> Vec<AppUpdateDownloadEvent> {
    let mut events = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        events.push(event);
    }
    events
}

struct TestServer {
    port: u16,
    shutdown: std_mpsc::Sender<()>,
    handle: Option<std::thread::JoinHandle<Vec<std::thread::JoinHandle<()>>>>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = self.shutdown.send(());
        if let Some(handle) = self.handle.take() {
            if let Ok(connections) = handle.join() {
                for connection in connections {
                    let _ = connection.join();
                }
            }
        }
    }
}

fn read_request(stream: &mut TcpStream) -> String {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buffer).into_owned()
}

fn header_value<'a>(request: &'a str, name: &str) -> Option<&'a str> {
    request.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then_some(value.trim())
    })
}

fn spawn_test_server(handler: impl Fn(&str, TcpStream) + Send + Sync + 'static) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let port = listener.local_addr().expect("local addr").port();
    let (shutdown_tx, shutdown_rx) = std_mpsc::channel::<()>();
    let handler = Arc::new(handler);
    let handle = std::thread::spawn(move || {
        let _ = listener.set_nonblocking(true);
        let mut connection_threads = Vec::new();
        loop {
            if shutdown_rx.try_recv().is_ok() {
                return connection_threads;
            }
            match listener.accept() {
                Ok((mut stream, _)) => {
                    // Handle every connection on its own thread: a stalled or
                    // abandoned body write must not block later connections.
                    stream.set_nonblocking(false).expect("blocking fixture connection");
                    let handler = Arc::clone(&handler);
                    connection_threads.push(std::thread::spawn(move || {
                        let request = read_request(&mut stream);
                        handler(&request, stream);
                    }));
                }
                Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return connection_threads,
            }
        }
    });
    TestServer {
        port,
        shutdown: shutdown_tx,
        handle: Some(handle),
    }
}

fn segment_payload() -> Vec<u8> {
    let total = NUM_SEGMENTS * CHUNK_SIZE;
    (0..total).map(|index| (index % 251) as u8).collect()
}

// ── module helpers ──────────────────────────────────────────────────────────

#[test]
fn auto_install_requires_permission_and_never_downgrades() {
    let update = update("https://example.test/setup.exe");
    assert!(should_auto_install(Some(&update), true));
    assert!(!should_auto_install(Some(&update), false));
    let mut downgrade = update.clone();
    downgrade.is_downgrade = true;
    assert!(!should_auto_install(Some(&downgrade), true));
    assert!(!should_auto_install(None, true));
}

#[test]
fn update_interpreter_is_launched_from_an_absolute_system_path() {
    let path = powershell_path();
    #[cfg(windows)]
    {
        let system_root = std::env::var("SystemRoot")
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| r"C:\Windows".to_string());
        let expected = PathBuf::from(system_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        assert_eq!(PathBuf::from(&path), expected);
        assert!(Path::new(&path).is_absolute());
    }
    #[cfg(not(windows))]
    assert_eq!(path, "powershell");
}

#[test]
fn setup_asset_name_cannot_escape_the_download_directory() {
    for candidate in [
        "..\\..\\evil.exe",
        "../../evil.exe",
        "C:\\Windows\\System32\\evil.exe",
        "",
        "..",
        "Lumen Setup.exe",
    ] {
        let name = safe_asset_name(candidate, "Lumen-Setup-windows-x64.exe");
        assert_eq!(
            Path::new("/staging").join(name).parent(),
            Some(Path::new("/staging"))
        );
        assert!(!name.is_empty());
        assert_ne!(name, "..");
    }
    assert_eq!(
        safe_asset_name("Lumen-Setup-windows-x64.exe", "default.exe"),
        "Lumen-Setup-windows-x64.exe"
    );
}

#[test]
fn powershell_literal_escapes_single_quotes() {
    assert_eq!(
        powershell_literal(r"C:\Temp\Lumen's Setup"),
        r"'C:\Temp\Lumen''s Setup'"
    );
    assert_eq!(powershell_literal("plain"), "'plain'");
}

#[test]
fn bom_text_writer_prefixes_the_byte_order_mark() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("script.ps1");
    write_utf8_bom_text(&path, "готово")?;
    let raw = std::fs::read(&path)?;
    assert!(raw.starts_with(&[0xef, 0xbb, 0xbf]));
    assert_eq!(String::from_utf8(raw[3..].to_vec())?, "готово");
    Ok(())
}

#[test]
fn digest_extraction_keeps_only_a_full_64_char_hash() {
    let hash = "a".repeat(64);
    assert_eq!(extract_digest(&format!("sha256: {hash}")), hash);
    assert_eq!(extract_digest(&format!("SHA256:{}", hash.to_uppercase())), hash);
    assert_eq!(extract_digest(&format!("{hash}abcd")), "");
    assert_eq!(extract_digest(""), "");
}

#[test]
fn sha256_file_matches_known_digests() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("payload.bin");
    std::fs::write(&path, b"")?;
    assert_eq!(
        sha256_file(&path)?,
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    std::fs::write(&path, b"installer-payload")?;
    let digest = Sha256::digest(b"installer-payload");
    assert_eq!(sha256_file(&path)?, format!("{digest:x}"));
    Ok(())
}

#[test]
fn portable_marker_detection() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    assert!(!is_portable_at(directory.path()));
    std::fs::write(directory.path().join("portable.txt"), b"")?;
    assert!(is_portable_at(directory.path()));
    std::fs::remove_file(directory.path().join("portable.txt"))?;
    std::fs::write(directory.path().join("portable"), b"")?;
    assert!(is_portable_at(directory.path()));
    Ok(())
}

#[test]
fn target_dir_rules() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;

    // Even legacy-named portable roots stay put; a neighbour is not evidence
    // of an application's ownership of user files.
    let legacy = root.path().join("Lumen KVN");
    std::fs::create_dir(&legacy)?;
    assert_eq!(target_app_dir_in(&legacy, true), legacy);
    std::fs::create_dir(root.path().join("Lumen"))?;
    assert_eq!(target_app_dir_in(&legacy, true), legacy);

    // Non-legacy portable directories stay as they are.
    let normal = root.path().join("Tools");
    std::fs::create_dir(&normal)?;
    assert_eq!(target_app_dir_in(&normal, true), normal);

    // An installed build resolved to the bare Program root moves to the
    // Program Files application directory.
    assert_eq!(
        target_app_dir_in(Path::new(r"C:\Program"), false),
        program_files_app_dir()
    );

    assert!(is_legacy_app_dir(Path::new(r"C:\Apps\lumen-kvn")));
    assert!(is_legacy_app_dir(Path::new(r"C:\Apps\Lumen_KVN")));
    assert!(!is_legacy_app_dir(Path::new(r"C:\Apps\Lumen")));
    assert!(is_root_program_dir(Path::new(r"C:\Program")));
    assert!(!is_root_program_dir(Path::new(r"C:\Program Files")));
    assert_eq!(
        renamed_app_dir(Path::new(r"C:\Apps\Lumen KVN")),
        PathBuf::from(r"C:\Apps\Lumen")
    );
    Ok(())
}

// ── script building ─────────────────────────────────────────────────────────

fn script_context(portable: bool) -> UpdateScriptContext {
    UpdateScriptContext {
        pid: 4242,
        setup_path: PathBuf::from(r"C:\Temp\lumen_update_1").join(default_asset_name(portable)),
        current_app_dir: PathBuf::from(r"C:\Program Files\Lumen's test"),
        temp_dir: PathBuf::from(r"C:\Temp\lumen_update_1"),
        expected_version: "2.2.0".into(),
        expected_hash: "a".repeat(64),
        running_hash: "b".repeat(64),
        portable: portable.then(|| PortablePlan {
            exe_hash: "c".repeat(64),
            replace_bridge: true,
            components: Vec::new(),
        }),
    }
}

#[test]
fn update_scripts_require_matching_registration_for_installed_builds() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let installed = parent.path().join("Lumen");
    let neighbour = parent.path().join("Lumen Other");
    for dir in [&installed, &neighbour] {
        std::fs::create_dir(dir)?;
        std::fs::write(dir.join("Lumen.exe"), "old")?;
        std::fs::write(dir.join("extra.txt"), "preserve")?;
    }
    let exe = installed.join("Lumen.exe");
    assert!(validate_installation(&installed, &exe, false, Some(&installed)).is_ok());
    assert!(validate_installation(&installed, &exe, false, Some(&neighbour)).is_err());
    assert!(validate_installation(&installed, &exe, false, None).is_err());
    assert!(validate_installation(&installed, &exe, true, None).is_err());
    assert!(validate_installation(
        &installed, &neighbour.join("Lumen.exe"), false, Some(&installed)
    ).is_err());
    for dir in [&installed, &neighbour] {
        assert_eq!(std::fs::read_to_string(dir.join("extra.txt"))?, "preserve");
        assert_eq!(std::fs::read_to_string(dir.join("Lumen.exe"))?, "old");
    }
    Ok(())
}

#[test]
fn update_scripts_never_manage_services_or_remove_user_files() {
    for portable in [true, false] {
        let script = build_update_script(&script_context(portable));
        assert!(script.starts_with("$ErrorActionPreference = 'Stop'\r\n$pidToWait = 4242"));
        assert!(script.contains(r"$appDir = 'C:\Program Files\Lumen''s test'"));
        assert!(script.ends_with("\r\n"));
        assert!(!script.replace("\r\n", "").contains('\n'));
        for forbidden in [
            "Get-ChildItem", "Remove-Item", "-Recurse", "Copy-Item", "Stop-Process",
            "sc.exe", "Get-ItemProperty", ".Contains(", "/FORCECLOSEAPPLICATIONS",
            "Stop-Service", "Remove-Service", "ImagePath", "InstallLocation", "Lumen KVN",
            "$currentDataDir", "$bundledDataDir", "$legacyRootProgram",
        ] {
            assert!(!script.contains(forbidden), "{forbidden}");
        }
        let hash = script.find("Get-LumenHash $setupPath").unwrap();
        assert!(hash < script.find("$parent = Get-Process").unwrap());
        assert!(hash < script.find("Assert-LumenHash $exePath $runningHash").unwrap());
        assert!(script.contains("::ReparsePoint"));
        assert!(script.contains("--version-file"));
        assert!(script.contains("--startup-probe-file"));
        assert!(script.contains("$probe.WaitForExit(30000)"));
        assert!(script.contains("$probe.ExitCode -ne 0"));
        assert!(script.contains("$reported -cne $expectedVersion"));
        assert!(script.contains("'--relaunched'"));
        assert!(script.contains(r"Local\Lumen.UpdateReady."));
        assert!(script.contains("'--update-ready='"));
        assert!(script.contains("$clock.Elapsed.TotalSeconds -ge 60"));
        assert!(script.contains("$canRestore = ($null -eq $started -or $started.HasExited)"));
    }
}

#[test]
fn installed_update_script_waits_for_the_version_probe() {
    let script = build_update_script(&script_context(false));
    assert!(script.contains(r#"$installDirArg = '/DIR="' + $appDir + '"'"#));
    assert!(script.contains("IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)"));
    assert!(script.contains("/NOCLOSEAPPLICATIONS"));
    assert!(script.contains("/NORESTARTAPPLICATIONS"));
    let install = script.find("Start-Process -FilePath $setupPath").unwrap();
    let probe = script.find("Test-LumenReadiness $exePath $appDir").unwrap();
    assert!(script.find("Update payload failed SHA-256").unwrap() < install);
    assert!(install < probe && probe < script.find("$started = Start-Process").unwrap());
}

#[test]
fn portable_update_script_verifies_staging_and_keeps_backups_until_start() {
    let script = build_update_script(&script_context(true));
    let position = |value: &str| script.find(value).unwrap_or_else(|| panic!("{value}"));
    assert!(!script.contains("Expand-Archive"));
    assert!(!script.contains("$installerArgs"));
    let ready = position("Test-LumenReadiness ($work[0].Next) $stage");
    let replace = position("[IO.File]::Replace($item.Next, $item.Live, $item.Backup");
    let started = position("$started = Start-Process");
    let rollback = position("[IO.File]::Replace($item.Backup, $item.Live, $item.Rejected");
    assert!(position("Assert-LumenHash $candidate $newHash") < ready);
    assert!(ready < replace && replace < started);
    assert!(position("$item.Attempted = $true") < replace);
    assert!(position("Assert-LumenHash $item.Live $runningHash") < replace);
    assert!(position("Assert-LumenHash $item.Backup $item.Old") < started);
    let confirmed = position("$ready.WaitOne(100)");
    assert!(started < confirmed && confirmed < position("$completed = $true"));
    assert!(position("for ($i = $work.Count - 1;") < rollback);
    assert!(rollback < position("if ($restored)"));
    assert!(position("if ($completed)") < position("[IO.File]::Delete($item.Backup)"));
}

#[tokio::test]
async fn staged_script_reverifies_the_installer_hash() -> anyhow::Result<()> {
    let payload = b"installer-payload";
    let digest = format!("{:x}", Sha256::digest(payload));
    let directory = tempfile::tempdir()?;
    let setup_path = directory.path().join("Lumen-Setup-windows-x64.exe");
    std::fs::write(&setup_path, payload)?;
    let mut staged_update = update("https://example.test/Lumen-Setup-windows-x64.exe");
    staged_update.digest_sha256 = digest.clone();
    staged_update.asset_name = "Lumen-Setup-windows-x64.exe".into();

    let (events, mut receiver) = mpsc::unbounded_channel();
    let current = tempfile::tempdir()?;
    std::fs::write(current.path().join("Lumen.exe"), b"previous executable")?;
    let (script, expected_hash) = verify_and_stage_in(
        directory.path(), &setup_path, &staged_update, false, &events,
        || Ok(current.path().to_path_buf()),
    )?;
    assert_eq!(expected_hash, digest);

    let raw = std::fs::read(&script)?;
    assert!(raw.starts_with(&[0xef, 0xbb, 0xbf]));
    let text = String::from_utf8(raw[3..].to_vec())?;
    assert!(text.contains("Get-LumenHash $setupPath"));
    assert!(text.contains(&digest));
    assert!(text.contains("--version-file"));
    assert!(text.contains("--startup-probe-file"));
    assert!(text.contains("$probe.WaitForExit(30000)"));
    assert!(text.contains(&sha256_file(&current.path().join("Lumen.exe"))?));
    assert_eq!(
        drain(&mut receiver),
        vec![
            AppUpdateDownloadEvent::Status("Проверка установщика...".into()),
            AppUpdateDownloadEvent::Progress(100),
            AppUpdateDownloadEvent::Status("Подготовка установки...".into()),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn staged_script_rejects_a_checksum_mismatch() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let setup_path = directory.path().join("setup.exe");
    std::fs::write(&setup_path, b"installer-payload")?;
    let mut staged_update = update("https://example.test/setup.exe");
    staged_update.digest_sha256 = "b".repeat(64);

    let (events, mut receiver) = mpsc::unbounded_channel();
    let result =
        verify_and_stage_script(directory.path(), &setup_path, &staged_update, false, &events).await;
    assert!(result.is_err());
    assert_eq!(
        drain(&mut receiver),
        vec![
            AppUpdateDownloadEvent::Status("Проверка установщика...".into()),
            AppUpdateDownloadEvent::Error("Контрольная сумма установщика не совпадает".into()),
        ]
    );
    assert!(!directory.path().join("_update.ps1").exists());
    Ok(())
}

#[tokio::test]
async fn staged_script_requires_a_digest() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let setup_path = directory.path().join("setup.exe");
    std::fs::write(&setup_path, b"installer-payload")?;
    let staged_update = update("https://example.test/setup.exe");

    let (events, mut receiver) = mpsc::unbounded_channel();
    let result =
        verify_and_stage_script(directory.path(), &setup_path, &staged_update, false, &events).await;
    assert!(result.is_err());
    assert_eq!(
        drain(&mut receiver),
        vec![
            AppUpdateDownloadEvent::Status("Проверка установщика...".into()),
            AppUpdateDownloadEvent::Error("У релизного установщика отсутствует SHA-256".into()),
        ]
    );
    Ok(())
}

// ── downloads ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn download_to_path_streams_a_single_connection_file() -> anyhow::Result<()> {
    let payload = b"Lumen setup payload".to_vec();
    let expected = payload.clone();
    let payload_len = payload.len();
    let server = spawn_test_server(move |request, mut stream| {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {payload_len}\r\nConnection: close\r\n\r\n");
        let _ = stream.write_all(head.as_bytes());
        if !request.starts_with("HEAD") {
            let _ = stream.write_all(&payload);
        }
        let _ = stream.flush();
    });
    let directory = tempfile::tempdir()?;
    let target = directory.path().join("setup.exe");
    let cancellation = AppUpdateCancellation::default();
    let (events, mut receiver) = mpsc::unbounded_channel();

    download_to_path(
        &format!("http://127.0.0.1:{}/setup.exe", server.port),
        &target,
        None,
        &cancellation,
        &events,
    )
    .await?;

    assert_eq!(std::fs::read(&target)?, expected);
    let mut progress = Vec::new();
    for event in drain(&mut receiver) {
        if let AppUpdateDownloadEvent::Progress(percent) = event {
            progress.push(percent);
        }
    }
    assert_eq!(progress.last(), Some(&100));
    Ok(())
}

#[tokio::test]
async fn segmented_download_reassembles_all_ranges() -> anyhow::Result<()> {
    let payload = segment_payload();
    let expected = payload.clone();
    let total = payload.len();
    let server = spawn_test_server(move |request, mut stream| {
        if request.starts_with("HEAD") {
            let head = format!(
                "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.flush();
            return;
        }
        let Some(range) = header_value(&request, "Range") else {
            return;
        };
        let (start, end) = range.trim_start_matches("bytes=").split_once('-').expect("range spec");
        let (start, end) = (
            start.parse::<usize>().expect("range start"),
            end.parse::<usize>().expect("range end"),
        );
        let slice = &payload[start..=end];
        let head = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            slice.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(slice);
        let _ = stream.flush();
    });
    let directory = tempfile::tempdir()?;
    let target = directory.path().join("setup.exe");
    let cancellation = AppUpdateCancellation::default();
    let (events, mut receiver) = mpsc::unbounded_channel();

    download_to_path(
        &format!("http://127.0.0.1:{}/setup.exe", server.port),
        &target,
        None,
        &cancellation,
        &events,
    )
    .await?;

    assert_eq!(std::fs::read(&target)?, expected);
    let mut progress = Vec::new();
    for event in drain(&mut receiver) {
        if let AppUpdateDownloadEvent::Progress(percent) = event {
            progress.push(percent);
        }
    }
    assert_eq!(progress.last(), Some(&100));
    assert!(!directory.path().join("_segments").exists());
    Ok(())
}

#[tokio::test]
async fn segmented_download_falls_back_to_a_single_connection_when_ranges_are_ignored()
-> anyhow::Result<()> {
    // HEAD advertises a 4 MiB file so the client starts a segmented download;
    // GET then ignores Range and answers with the small real payload, like a
    // server that lies about range support.
    let payload = b"Lumen fallback payload".to_vec();
    let expected = payload.clone();
    let payload_len = payload.len();
    let advertised_total = NUM_SEGMENTS * CHUNK_SIZE;
    let server = spawn_test_server(move |request, mut stream| {
        if request.starts_with("HEAD") {
            let head = format!(
                "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {advertised_total}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
        } else {
            // Ignore the Range header entirely and answer with the whole file.
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {payload_len}\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&payload);
        }
        let _ = stream.flush();
    });
    let directory = tempfile::tempdir()?;
    let target = directory.path().join("setup.exe");
    let cancellation = AppUpdateCancellation::default();
    let (events, mut receiver) = mpsc::unbounded_channel();

    download_to_path(
        &format!("http://127.0.0.1:{}/setup.exe", server.port),
        &target,
        None,
        &cancellation,
        &events,
    )
    .await?;

    assert_eq!(std::fs::read(&target)?, expected);
    let events = drain(&mut receiver);
    assert!(events.contains(&AppUpdateDownloadEvent::Progress(0)));
    assert_eq!(events.last(), Some(&AppUpdateDownloadEvent::Progress(100)));
    Ok(())
}

// The worker task is spawned on the runtime while this test blocks on the
// std channel, so the runtime must have spare worker threads.
#[tokio::test(flavor = "multi_thread")]
async fn downloader_cancel_interrupts_blocking_response() {
    let (started_tx, started_rx) = std_mpsc::channel::<()>();
    let (release_tx, release_rx) = std_mpsc::channel::<()>();
    let release_rx = std::sync::Mutex::new(release_rx);
    let server = spawn_test_server(move |request, mut stream| {
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 1048576\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.flush();
        if request.starts_with("HEAD") {
            return;
        }
        let _ = started_tx.send(());
        // Hold the body back like the Python test handler does.
        let _ = release_rx
            .lock()
            .expect("release lock")
            .recv_timeout(Duration::from_secs(5));
    });
    let mut staged_update = update(&format!("http://127.0.0.1:{}/setup.exe", server.port));
    staged_update.digest_sha256 = "0".repeat(64);
    staged_update.asset_name = "setup.exe".into();

    let worker = AppUpdateDownloader::start(staged_update, None);
    assert!(started_rx.recv_timeout(Duration::from_secs(3)).is_ok());
    let started = std::time::Instant::now();
    worker.cancel();
    tokio::time::timeout(Duration::from_secs(3), worker.join())
        .await
        .expect("worker finished after cancel")
        .expect("worker joined");
    assert!(started.elapsed() < Duration::from_secs(1));
    let _ = release_tx.send(());
}

#[tokio::test]
async fn cancelled_flow_reports_cancellation_without_events() {
    let cancellation = AppUpdateCancellation::default();
    cancellation.cancel();
    let (events, mut receiver) = mpsc::unbounded_channel();
    let result = run_update_flow(
        &update("https://example.test/setup.exe"),
        None,
        &cancellation,
        &events,
    )
    .await;
    assert!(matches!(result, Err(UpdateOperationCancelled)));
    assert!(receiver.try_recv().is_err());
}

// ── launch ──────────────────────────────────────────────────────────────────

#[cfg(windows)]
#[test]
fn non_elevated_launch_spawns_a_hidden_powershell_child() -> anyhow::Result<()> {
    // Leak the directory: the detached PowerShell child reads the script
    // asynchronously, after this test has finished.
    let directory = Box::leak(Box::new(tempfile::tempdir()?));
    let script = directory.path().join("noop.ps1");
    std::fs::write(&script, "exit 0\r\n")?;
    assert!(launch_update_script(&script, false)?);
    Ok(())
}

#[cfg(windows)]
#[test]
fn portable_transaction_restores_components_on_failed_launch() -> anyhow::Result<()> {
    use std::fs;
    for fail in [true, false] {
        let root = tempfile::tempdir()?;
        let mut ctx = script_context(true);
        ctx.pid = 2_000_000_000;
        ctx.current_app_dir = root.path().join("Lumen's test");
        // Exercise equivalent path spellings even on volumes without 8.3 names.
        ctx.temp_dir = root.path().join(".").join("stage");
        ctx.setup_path = ctx.temp_dir.join("package.zip");
        let app = &ctx.current_app_dir;
        fs::create_dir_all(app.join("core"))?;
        fs::create_dir(&ctx.temp_dir)?;
        fs::write(&ctx.setup_path, "package")?;
        ctx.expected_hash = sha256_file(&ctx.setup_path)?;
        fs::write(app.join("Lumen.exe"), "old")?;
        ctx.running_hash = sha256_file(&app.join("Lumen.exe"))?;
        fs::write(ctx.temp_dir.join("candidate.exe"), "new")?;
        let plan = ctx.portable.as_mut().unwrap();
        plan.replace_bridge = false;
        plan.exe_hash = sha256_file(&ctx.temp_dir.join("candidate.exe"))?;
        fs::write(app.join("core/xray.exe"), "local")?;
        for (i, name) in ["core/xray.exe", "assets/new/file.txt"].into_iter().enumerate() {
            let path = ctx.temp_dir.join(format!("component-{i}"));
            fs::write(&path, "incoming")?;
            plan.components.push(portable::Component {
                slot: i,
                name: name.into(),
                previous: if i == 0 { Some(sha256_file(&app.join(name))?) } else { None },
                incoming: sha256_file(&path)?,
                preserve: i == 0,
            });
        }
        // Exercise the real Windows file transaction with inert fixtures.
        // Substitute only the renderer and process launch.
        let launch = if fail { "throw 'simulated failure'" } else {
            "$null = $ready.Set(); $started = [pscustomobject]@{HasExited=$false}"
        };
        let script = build_update_script(&ctx).lines().map(|line| {
            let line = line.trim();
            if line.starts_with("Test-LumenReadiness ") || line.starts_with("Start-Process ") {
                ""
            } else if line.starts_with("$started = Start-Process") {
                launch
            } else {
                line
            }
        }).collect::<Vec<_>>().join("\r\n");
        let path = root.path().join("stage").join("_update.ps1");
        write_utf8_bom_text(&path, &script)?;
        let result = std::process::Command::new(powershell_path())
            .args(update_script_arguments(&path)).output()?;
        let error = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.success(), !fail, "{error}");
        if fail {
            assert!(error.contains("simulated failure"), "{error}");
        }
        assert_eq!(fs::read_to_string(app.join("Lumen.exe"))?, if fail { "old" } else { "new" });
        assert_eq!(fs::read_to_string(app.join("core/xray.exe"))?, if fail { "local" } else { "incoming" });
        assert_eq!(app.join("assets/new/file.txt").exists(), !fail);
        if !fail {
            let original = fs::read_dir(app.join("core"))?.flatten()
                .find(|f| f.path().extension().is_some_and(|ext| ext == "bak")).unwrap();
            assert_eq!(fs::read_to_string(original.path())?, "local");
        }
    }
    Ok(())
}
