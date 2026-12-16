from __future__ import annotations

from pathlib import Path
import sys
import zipfile

import pytest

import build_qml
import build_rust


def test_probe_driver_is_temporary_and_errors_are_reported(tmp_path, monkeypatch):
    source = tmp_path / "opengl32sw.dll"
    source.write_bytes(b"mesa")
    driver = tmp_path / "opengl32.dll"
    monkeypatch.setenv("LUMEN_CI_OPENGL_DLL", str(source))

    def failed_probe(args, **kwargs):
        assert driver.read_bytes() == b"mesa"
        return build_rust.subprocess.CompletedProcess(args, 2, b"", b"renderer failed")

    monkeypatch.setattr(build_rust.subprocess, "run", failed_probe)
    with pytest.raises(RuntimeError, match="startup-probe-file.*exit 2.*renderer failed"):
        with build_rust._probe_renderer(tmp_path):
            build_rust.verify_executable(tmp_path, tmp_path, "3.0.0")
    assert not driver.exists()
    driver.write_bytes(b"existing")
    with pytest.raises(FileExistsError):
        with build_rust._probe_renderer(tmp_path):
            pytest.fail("unexpected overwrite")
    assert driver.read_bytes() == b"existing"


@pytest.mark.skipif(sys.platform != "win32", reason="Windows packaging command")
def test_rust_build_requires_naiveproxy_runtime(tmp_path: Path, monkeypatch, capsys) -> None:
    core = tmp_path / "core"
    singbox = core / "sing-box-extended"
    singbox.mkdir(parents=True)
    for binary in (core / "xray.exe", core / "wintun.dll", singbox / "sing-box.exe"):
        binary.touch()
    monkeypatch.setattr(build_qml, "CORE_DIR", core)
    monkeypatch.setattr(sys, "argv", ["build.py"])

    with pytest.raises(SystemExit, match="2"):
        build_rust.main()
    assert "libcronet.dll" in capsys.readouterr().err


def test_rust_staging_keeps_legacy_launcher_and_uses_fresh_data(tmp_path: Path, monkeypatch) -> None:
    executable = tmp_path / "compiled-lumen.exe"
    executable.write_bytes(b"rust-launcher")
    core = tmp_path / "core"
    core.mkdir()
    (core / "xray.exe").write_bytes(b"core-fixture")
    monkeypatch.setattr(build_qml, "CORE_DIR", core)
    for name in ("ZAPRET_DIR", "DATA_TEMPLATES_DIR", "DROUTE_BUNDLE_DIR", "ASSETS_DIR"):
        directory = tmp_path / name.lower()
        directory.mkdir()
        monkeypatch.setattr(build_qml, name, directory)
    monkeypatch.setattr(build_qml, "_validate_droute_bundle", lambda _: "fixture")
    app = tmp_path / "app"

    build_rust.stage_release(executable, app)

    assert (app / "Lumen.exe").read_bytes() == executable.read_bytes()
    assert (app / "LumenKVN.exe").read_bytes() == executable.read_bytes()
    assert (app / "core" / "xray.exe").is_file()
    assert not (app / "_internal").exists()
    with pytest.raises(RuntimeError, match="must be empty"):
        build_rust.stage_release(executable, app)


def test_bundled_droute_matches_latest_verified_release() -> None:
    assert build_qml._validate_droute_bundle() == "2.2.1"


def test_droute_bundle_validation_rejects_missing_payload(tmp_path: Path) -> None:
    (tmp_path / "version.txt").write_text("2.2.1\n", encoding="utf-8")
    with pytest.raises(RuntimeError, match="incomplete"):
        build_qml._validate_droute_bundle(tmp_path)


def test_subscription_fetcher_is_copied_into_packaged_app(tmp_path: Path) -> None:
    main_executable = tmp_path / "Lumen.exe"
    main_executable.write_bytes(b"pyinstaller-launcher")

    helper = build_qml._install_subscription_fetcher(tmp_path)

    assert helper == tmp_path / "lumen-subscription-fetcher.exe"
    assert helper.read_bytes() == b"pyinstaller-launcher"


def test_legacy_update_bridge_is_copied_into_packaged_app(tmp_path: Path) -> None:
    main_executable = tmp_path / "Lumen.exe"
    main_executable.write_bytes(b"new-lumen-binary")

    bridge = build_qml._install_legacy_update_bridge(tmp_path)

    assert bridge == tmp_path / "LumenKVN.exe"
    assert bridge.read_bytes() == b"new-lumen-binary"


def test_portable_zip_has_flat_root_for_legacy_updater(tmp_path: Path, monkeypatch) -> None:
    app_dir = tmp_path / "Lumen"
    app_dir.mkdir()
    (app_dir / "Lumen.exe").write_bytes(b"binary")
    templates = app_dir / "data" / "templates"
    templates.mkdir(parents=True)
    (templates / "example.json").write_text("{}", encoding="utf-8")
    source_templates = tmp_path / "source-templates"
    source_templates.mkdir()
    (source_templates / "example.json").write_text("{}", encoding="utf-8")
    monkeypatch.setattr(build_qml, "DATA_TEMPLATES_DIR", source_templates)
    archive = tmp_path / "portable.zip"
    monkeypatch.setattr(build_qml, "APP_DIR", app_dir)

    build_qml._pack_zip(archive)

    with zipfile.ZipFile(archive) as zf:
        names = set(zf.namelist())
    assert "Lumen.exe" in names
    assert "data/templates/example.json" in names
    assert not any(name.startswith("Lumen/") for name in names)


def test_installer_installs_transition_bridge_for_legacy_updater() -> None:
    installer = build_qml.INNO_SCRIPT.read_text(encoding="utf-8")

    assert "LicenseFile=..\\..\\LICENSE" in installer
    assert "UsePreviousAppDir=no" in installer
    assert "UsePreviousGroup=no" in installer
    assert 'Excludes: "zapret\\exe\\*.sys,portable"' in installer
    assert 'Excludes: "zapret\\exe\\*.sys,portable,LumenKVN.exe"' not in installer
    assert 'Type: files; Name: "{app}\\LumenKVN.exe"' not in installer
    assert 'Type: files; Name: "{app}\\assets\\LumenKVN.ico"' in installer
    assert "WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\LumenKVN_is1" in installer
    assert "procedure UseCanonicalInstallDir;" in installer
    assert "function PrepareToInstall(var NeedsRestart: Boolean): String;" in installer
    assert "Notifications\\Settings\\Lumen.LumenKVN" in installer
    assert "Classes\\Applications\\LumenKVN.exe" in installer
    assert "HKLM\\Software\\Classes\\lumen-kvn" in installer
    assert "Leave legacy startup state intact until the new application starts" in installer
    assert "AppName={#AppNameValue}" in installer
    assert "UninstallDisplayIcon={app}\\Lumen.exe" in installer


def test_installer_license_file_resolves_from_repository_root() -> None:
    installer = build_qml.INNO_SCRIPT.read_text(encoding="utf-8")
    license_setting = next(
        line for line in installer.splitlines() if line.startswith("LicenseFile=")
    )
    license_path = Path(license_setting.split("=", 1)[1].strip().replace("\\", "/"))

    resolved_license = (build_qml.INNO_SCRIPT.parent / license_path).resolve()

    assert resolved_license == (build_qml.REPO_ROOT / "LICENSE").resolve()
    assert resolved_license.is_file()


def test_installer_registers_lumen_deep_link_protocol() -> None:
    installer = build_qml.INNO_SCRIPT.read_text(encoding="utf-8")

    assert '[Registry]' in installer
    assert 'Subkey: "Software\\Classes\\lumen"' in installer
    assert 'ValueName: "URL Protocol"' in installer
    assert '"""{app}\\Lumen.exe"" ""%1"""' in installer


def test_only_current_brand_assets_are_tracked() -> None:
    assert (build_qml.ASSETS_DIR / "Lumen.ico").is_file()
    assert (build_qml.ASSETS_DIR / "Lumen.png").is_file()
    assert not (build_qml.ASSETS_DIR / "LumenKVN.ico").exists()
    assert not (build_qml.ASSETS_DIR / "LumenKVN.png").exists()


def test_zapret2_runtime_binaries_have_matching_x64_architecture() -> None:
    exe_dir = build_qml.ROOT / "zapret" / "exe"

    def pe_machine(path: Path) -> int:
        image = path.read_bytes()
        assert image[:2] == b"MZ"
        pe_offset = int.from_bytes(image[0x3C:0x40], "little")
        assert image[pe_offset : pe_offset + 4] == b"PE\0\0"
        return int.from_bytes(image[pe_offset + 4 : pe_offset + 6], "little")

    winws2 = (exe_dir / "winws2.exe").read_bytes()
    assert b"cygwin1.dll" in winws2.lower()
    assert pe_machine(exe_dir / "winws2.exe") == 0x8664
    assert pe_machine(exe_dir / "cygwin1.dll") == 0x8664
    assert pe_machine(exe_dir / "WinDivert.dll") == 0x8664


def test_packaged_launcher_runs_without_forced_elevation() -> None:
    spec = build_qml.SPEC_FILE.read_text(encoding="utf-8")
    manifest = (build_qml.ROOT / "app.manifest").read_text(encoding="utf-8")

    assert "uac_admin=False" in spec
    assert 'manifest=str(root / "app.manifest")' in spec
    assert "requireAdministrator" not in manifest
    assert 'requestedExecutionLevel level="asInvoker"' in manifest
    assert "win32comext" not in spec


def test_release_workflow_replaces_existing_assets() -> None:
    workflow = (build_qml.REPO_ROOT / ".github" / "workflows" / "build.yml").read_text(
        encoding="utf-8"
    )

    assert "softprops/action-gh-release@v3" in workflow
    assert "overwrite_files: true" in workflow
    assert "RELEASE_EXISTS" not in workflow
