"""Build labelled Windows workers for the Lumen Task Manager group.

Only stage unsigned bundled binaries. Never edit an upstream executable or
replace its update target. Windows groups by image basename, but displays the
worker's own FileDescription in the expanded group.
"""
from __future__ import annotations

import ctypes
import hashlib
import os
from pathlib import Path
import shutil
import struct
import tempfile

ROOT = Path(__file__).resolve().parents[2]
CORES = ROOT / "windows" / "core"
OUTPUT = ROOT / "rust" / "target" / os.environ.get("PROFILE", "debug") / "lumen-cores"
WORKERS = (
    ("sing-box", "sing-box-extended/sing-box.exe", "libcronet.dll"),
    ("Xray", "xray.exe", "wintun.dll"),
)


def digest(path: Path) -> str:
    with path.open("rb") as stream:
        hasher = hashlib.sha256()
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            hasher.update(chunk)
        return hasher.hexdigest()


def unsigned_without_resources(path: Path) -> bool:
    # Leave signed files and upstream version resources intact.
    with path.open("rb") as stream:
        stream.seek(60)
        pe, = struct.unpack("<I", stream.read(4))
        stream.seek(pe)
        if stream.read(4) != b"PE\0\0":
            return False
        stream.seek(pe + 24)
        magic, = struct.unpack("<H", stream.read(2))
        if magic not in (0x10B, 0x20B):
            return False
        stream.seek(pe + 24 + (112 if magic == 0x20B else 96))
        directories = stream.read(40)
        return len(directories) == 40 and not any(directories[16:24] + directories[32:40])


def add_version_info(path: Path, name: str, original: str) -> None:
    # VS_VERSIONINFO, including the original filename for Details / Properties.
    def wide(value):
        return (value + "\0").encode("utf-16le")

    def align(data):
        return data + bytes(-len(data) % 4)

    def block(key, value=b"", children=(), text=True):
        data = align(struct.pack("<HHH", 0, len(value) // (2 if text else 1), text) + wide(key))
        data += value
        for child in children:
            data = align(data) + child
        return struct.pack("<H", len(data)) + data[2:]

    strings = {"FileDescription": name, "InternalName": name,
               "OriginalFilename": original, "ProductName": "Lumen",
               "FileVersion": "Lumen " + os.environ.get("LUMEN_BUILD_VERSION", "dev")}
    table = block("040904b0", children=[block(k, wide(v)) for k, v in strings.items()])
    translation = block("Translation", struct.pack("<HH", 0x409, 1200), text=False)
    fixed = struct.pack("<13I", 0xFEEF04BD, 0x10000, 0, 0, 0, 0, 0x3F, 0, 0x40004, 1, 0, 0, 0)
    version = block("VS_VERSION_INFO", fixed, [
        block("StringFileInfo", children=[table]),
        block("VarFileInfo", children=[translation]),
    ], text=False)
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    ptr = ctypes.c_void_p
    kernel.BeginUpdateResourceW.argtypes = [ctypes.c_wchar_p, ctypes.c_int]
    kernel.BeginUpdateResourceW.restype = ptr
    kernel.UpdateResourceW.argtypes = [ptr, ptr, ptr, ctypes.c_ushort, ptr, ctypes.c_uint]
    kernel.EndUpdateResourceW.argtypes = [ptr, ctypes.c_int]
    handle = kernel.BeginUpdateResourceW(str(path), False)
    if not handle:
        raise ctypes.WinError(ctypes.get_last_error())
    if not kernel.UpdateResourceW(handle, 16, 1, 0x409, version, len(version)):
        error = ctypes.get_last_error()
        kernel.EndUpdateResourceW(handle, True)
        raise ctypes.WinError(error)
    if not kernel.EndUpdateResourceW(handle, False):
        raise ctypes.WinError(ctypes.get_last_error())


def stage(name: str, source: Path, dll: str, dest: Path) -> str:
    if not unsigned_without_resources(source):
        raise ValueError("signed or resource-bearing executable")
    dest.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dest) as work:
        image = Path(work) / "Lumen.exe"
        shutil.copyfile(source, image)
        original = digest(image)
        add_version_info(image, name, source.name)
        companion = Path(work) / dll
        shutil.copyfile(source.with_name(dll), companion)
        hashes = [original]
        for item in (image, companion):
            target = dest / item.name
            hashes.append(digest(item))
            if not target.is_file() or hashes[-1] != digest(target):
                os.replace(item, target)
        return ",".join(hashes)


if __name__ == "__main__":
    for name, relative, dll in WORKERS:
        try:
            hashes = stage(name, CORES / relative, dll, OUTPUT / name)
            print(name, hashes)
        except (OSError, ValueError, struct.error) as error:
            print(name, "skipped", error)
