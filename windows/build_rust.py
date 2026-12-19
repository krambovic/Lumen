"""Build and package the native Windows client using the existing Inno installer."""

from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from contextlib import contextmanager
from pathlib import Path

import build_qml as packaging
from scripts.stage_lumen_cores import WORKERS

RUST_DIR = packaging.REPO_ROOT / "rust"
DIST_DIR = RUST_DIR / "dist"


def read_rust_version() -> str:
    """The native client's own version: `[workspace.package] version`."""
    manifest = tomllib.loads((RUST_DIR / "Cargo.toml").read_text(encoding="utf-8"))
    version = manifest.get("workspace", {}).get("package", {}).get("version")
    if not version:
        raise RuntimeError("workspace.package.version not found in rust/Cargo.toml")
    return str(version)


def _resource_compiler() -> Path:
    if path := shutil.which("rc.exe"):
        return Path(path)
    program_files = Path(os.environ.get("ProgramFiles(x86)", "C:/Program Files (x86)"))
    sdk = Path(os.environ.get("WindowsSdkDir", program_files / "Windows Kits" / "10"))
    versions = sorted(sdk.glob("bin/*/x64/rc.exe"), reverse=True)
    if versions:
        return versions[0]
    raise RuntimeError("Windows SDK resource compiler (rc.exe) was not found")


def _compile_resources(work: Path, version: str) -> Path:
    resource_file = work / "lumen.rc"
    resource_object = work / "lumen.res"
    numeric = packaging._numeric_version(version).replace(".", ",")
    icon = (packaging.ASSETS_DIR / "Lumen.ico").as_posix()
    manifest = (packaging.ROOT / "app.manifest").as_posix()
    resource_file.write_text(
        f'''1 ICON "{icon}"
1 24 "{manifest}"
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILETYPE 1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "Lumen"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "Lumen"
            VALUE "OriginalFilename", "Lumen.exe"
            VALUE "ProductName", "Lumen"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
''',
        encoding="utf-8-sig",
    )
    packaging._run([str(_resource_compiler()), "/nologo", "/fo", str(resource_object), str(resource_file)])
    return resource_object


def build_executable(work: Path, version: str) -> Path:
    resources = _compile_resources(work, version)
    env = {**os.environ, "LUMEN_BUILD_VERSION": version, "LUMEN_PYTHON": sys.executable}
    packaging._run(
        ["cargo", "rustc", "--locked", "--release", "-p", "lumen-ui", "--bin", "Lumen",
         "--target-dir", str(RUST_DIR / "target"), "--", "-C", f"link-arg={resources}",
         "-C", "link-arg=/MANIFEST:NO"],
        cwd=str(RUST_DIR),
        env=env,
    )
    return RUST_DIR / "target" / "release" / "Lumen.exe"


def stage_release(executable: Path, app_dir: Path) -> None:
    app_dir.mkdir(parents=True, exist_ok=True)
    if any(app_dir.iterdir()):
        raise RuntimeError(f"The staging directory must be empty: {app_dir}")
    shutil.copy2(executable, app_dir / "Lumen.exe")
    packaging._install_legacy_update_bridge(app_dir)
    packaging._copy_tree_merge(packaging.CORE_DIR, app_dir / "core")
    packaging._remove_legacy_files(app_dir / "core", packaging.LEGACY_CORE_FILES)
    for name, _, dll in WORKERS:
        worker = executable.parent / "lumen-cores" / name
        if (worker / "Lumen.exe").is_file() and (worker / dll).is_file():
            dest = app_dir / "core" / "lumen-cores" / name
            dest.mkdir(parents=True, exist_ok=True)
            for file in ("Lumen.exe", dll):
                shutil.copy2(worker / file, dest / file)
    packaging._copy_tree_merge(packaging.ZAPRET_DIR, app_dir / "zapret")
    packaging._copy_tree_merge(packaging.DATA_TEMPLATES_DIR, app_dir / "data" / "templates")
    packaging._validate_droute_bundle(packaging.DROUTE_BUNDLE_DIR)
    packaging._copy_tree_merge(packaging.DROUTE_BUNDLE_DIR, app_dir / "data" / "external" / "droute")
    packaging._copy_tree_merge(packaging.ASSETS_DIR, app_dir / "assets")
    for notice in packaging.NOTICE_FILES:
        if notice.is_file():
            shutil.copy2(notice, app_dir / notice.name)


@contextmanager
def _probe_renderer(app_dir: Path):
    # Hosted runners may only expose OpenGL 1.1. WGL needs the standard DLL
    # name beside the executable. Never include the test driver in a release.
    source = os.environ.get("LUMEN_CI_OPENGL_DLL")
    if not source:
        yield
        return
    driver = app_dir / "opengl32.dll"
    with open(source, "rb") as src:
        dest = driver.open("xb")
        try:
            with dest:
                shutil.copyfileobj(src, dest)
            yield
        finally:
            driver.unlink()


def verify_executable(app_dir: Path, work: Path, version: str) -> None:
    for flag in ("--startup-probe-file", "--version-file"):
        probe = work / f"{flag[2:]}.txt"
        probe.unlink(missing_ok=True)
        result = subprocess.run([str(app_dir / "Lumen.exe"), flag, str(probe)],
                                cwd=app_dir, capture_output=True, timeout=45)
        if result.returncode:
            details = (result.stderr or result.stdout).decode("utf-8", errors="replace").strip()
            raise RuntimeError(f"{flag} failed (exit {result.returncode}): {details or 'no diagnostic output'}")
        actual = probe.read_text(encoding="utf-8").strip()
        if actual != version:
            raise RuntimeError(f"Packaged executable reports {actual!r} for {flag}, expected {version!r}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--no-zip", action="store_true", help="skip portable archive creation")
    parser.add_argument("--no-installer", action="store_true", help="skip the Inno Setup installer")
    parser.add_argument("--stage-dir", type=Path, help="retain the staged application in an empty directory")
    parser.add_argument("--version", help="override the package version with X.Y.Z or X.Y.Z-pre.N")
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("the native Windows package must be built on Windows")
    if args.version is not None and not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-pre\.[0-9]+)?", args.version):
        parser.error("--version must use X.Y.Z or X.Y.Z-pre.N")

    required_core_files = (
        "xray.exe",
        "wintun.dll",
        "sing-box-extended/sing-box.exe",
        "sing-box-extended/libcronet.dll",
    )
    for relative in required_core_files:
        if not (packaging.CORE_DIR / relative).is_file():
            parser.error(f"missing bundled core file: {packaging.CORE_DIR / relative}")

    version = args.version if args.version is not None else read_rust_version()
    DIST_DIR.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="lumen-rust-", dir=DIST_DIR) as temporary:
        work = Path(temporary)
        app_dir = args.stage_dir.resolve() if args.stage_dir else work / "Lumen"
        if args.stage_dir is None and args.no_zip and args.no_installer:
            app_dir = Path(tempfile.mkdtemp(prefix="Lumen-", dir=DIST_DIR))
        executable = build_executable(work, version)
        stage_release(executable, app_dir)
        with _probe_renderer(app_dir):
            verify_executable(app_dir, work, version)
        if not args.no_zip:
            packaging.pack_portable_zip(app_dir, dist_dir=DIST_DIR)
        if not args.no_installer:
            packaging.build_installer(app_dir, version, dist_dir=DIST_DIR)
        if args.stage_dir or (args.no_zip and args.no_installer):
            print(f"Staged Windows application: {app_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
