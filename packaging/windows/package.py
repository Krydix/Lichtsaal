"""Build the x64 test ZIP. Python and the archive extractor are build tools only."""
import argparse
import hashlib
import mmap
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import tomllib
import os
import zipfile

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / "target"
CACHE = TARGET / "windows-runtime"
# Pin the non-AVX2 builds so the package also works on older media PCs.
MPV_RELEASE = "https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261210/"
ASSETS = {
    # libmpv and FFmpeg import this DLL even for software rendering.
    "vulkan-1.dll": (
        "https://sdk.lunarg.com/sdk/download/1.4.363.0/windows/VulkanRT-X64-1.4.363.0-Components.zip",
        "a25a927aa8b9f0371048f1861cf88ac3b9bc9b1fb332c42d897c8ab32695769a",
    ),
    "libmpv-2.dll": (
        MPV_RELEASE + "mpv-dev-x86_64-20261210-git-afd386480c.7z",
        "9f7cb0c52e4e1297aa5ab2e33fe59273b81646a8d93b9361042d8d4c875d3af5",
    ),
    "helpers/ffmpeg.exe": (
        MPV_RELEASE + "ffmpeg-x86_64-git-a08586ab6.7z",
        "88538a10a86184e29afbeae821af0939fef3bcbd4e704c018876a3c2d24a8cee",
    ),
    "helpers/yt-dlp.exe": (
        "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp.exe",
        "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6",
    ),
    "helpers/deno.exe": (
        "https://github.com/denoland/deno/releases/download/v2.9.9/deno-x86_64-pc-windows-msvc.zip",
        "efdeb5d780faba02b4af2dddaaae6b360c188f97f0e43774df56e0240b7aeade",
    ),
}


def check_binary(path):
    with path.open("rb") as f:
        if f.read(2) != b"MZ":
            raise ValueError(f"Expected Windows executable at {path}")
        f.seek(60)
        f.seek(struct.unpack("<I", f.read(4))[0])
        if f.read(6) != b"PE\0\0\x64\x86":
            raise ValueError(f"Expected an x64 PE binary at {path}")


def check_shaders(path):
    # GPUI emits empty shader placeholders for non-Windows debug builds.
    # Refuse to distribute a binary that would fail on window creation.
    with path.open("rb") as file, mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ) as data:
        offset = 0
        while (pos := data.find(b"DXBC", offset)) >= 0:
            offset = pos + 4
            if pos + 32 <= len(data):
                version, size, count = struct.unpack_from("<III", data, pos + 20)
                if version == 1 and count > 0 and 32 + count * 4 < size <= len(data) - pos:
                    return
    raise ValueError("Missing compiled Direct3D shaders. Build on Windows with the Windows SDK.")


def install(name, url, expected, dest):
    archive = CACHE / url.rsplit("/", 1)[-1]
    def verified(path):
        with path.open("rb") as file:
            return hashlib.file_digest(file, "sha256").hexdigest() == expected

    if not archive.is_file() or not verified(archive):
        with tempfile.TemporaryDirectory(dir=CACHE) as tmp:
            download = Path(tmp) / archive.name
            print(f"Fetching {archive.name}", flush=True)
            # LunarG rejects urllib's default client. Keep redirects HTTPS-only
            # and never promote an incomplete or unexpected download into cache.
            subprocess.run([
                "curl", "--disable", "--fail", "--silent", "--show-error", "--location",
                "--proto", "=https", "--retry", "3", "--connect-timeout", "20",
                "--max-time", "180", "--output", str(download), url,
            ], check=True)
            if not verified(download):
                raise ValueError(f"Checksum mismatch for {archive.name}")
            download.replace(archive)
    output = dest / name
    output.parent.mkdir(exist_ok=True, parents=True)
    if archive.suffix == ".7z":
        seven = shutil.which("7z") or shutil.which("7zz")
        command = ([seven, "x", "-so"] if seven else ["bsdtar", "-xOf"]) + [str(archive), output.name]
        with output.open("wb") as file:
            subprocess.run(command, stdout=file, check=True)
    elif archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as source:
            member = output.name
            if name == "vulkan-1.dll":
                member = f"{archive.stem}/x64/{name}"
                (dest / "VulkanRT-License.txt").write_bytes(source.read(f"{archive.stem}/VulkanRT-License.txt"))
            with source.open(member) as src, output.open("wb") as file:
                shutil.copyfileobj(src, file)
            if name == "vulkan-1.dll":
                # Each Windows loader looks next to its own executable.
                (dest / "helpers").mkdir(exist_ok=True)
                shutil.copyfile(output, dest / "helpers" / name)
    else:
        shutil.copyfile(archive, output)
    check_binary(output)


def build_installer(app, output):
    iscc = shutil.which("ISCC.exe") or str(Path(os.environ["ProgramFiles(x86)"]) / "Inno Setup 6/ISCC.exe")
    with (ROOT / "Cargo.toml").open("rb") as cargo:
        version = tomllib.load(cargo)["workspace"]["package"]["version"]
    subprocess.run([
        iscc, "/Qp", f"/DProductVersion={version}", f"/DPackageDir={app}", f"/O{app.parent}",
        str(Path(__file__).with_name("Lichtsaal.iss")),
    ], check=True)
    (app.parent / output.name).replace(output)
    print(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--installer", action="store_true", help="Also build a per-user installer with Inno Setup 6")
    parser.add_argument("--binary", type=Path, default=TARGET / "release/Lichtsaal.exe")
    parser.add_argument("--prepare", action="store_true", help="Extract verified dependencies for Windows tests")
    args = parser.parse_args()
    CACHE.mkdir(parents=True, exist_ok=True)
    if args.prepare:
        for name, (url, digest) in ASSETS.items():
            install(name, url, digest, CACHE)
        return
    check_binary(args.binary)
    check_shaders(args.binary)
    if not (ROOT / "dist/index.html").is_file():
        parser.error("Build the remote with pnpm build first")
    with tempfile.TemporaryDirectory(dir=TARGET) as tmp:
        app = Path(tmp) / "Lichtsaal"
        app.mkdir()
        shutil.copyfile(args.binary, app / "Lichtsaal.exe")
        shutil.copytree(ROOT / "dist", app / "ui")
        shutil.copyfile(ROOT / "LICENSE", app / "LICENSE.txt")
        for name, (url, digest) in ASSETS.items():
            install(name, url, digest, app)
        (app / "Third-party-builds.txt").write_text(
            "".join(f"{name}\n{url}\nSHA-256 {digest}\n\n" for name, (url, digest) in ASSETS.items()),
            encoding="utf-8",
        )
        output = TARGET / "release/Lichtsaal-windows-x64.zip"
        output.parent.mkdir(exist_ok=True, parents=True)
        archive = Path(tmp) / output.name
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, compresslevel=4) as zip_file:
            for file in sorted(app.rglob("*")):
                if file.is_file():
                    zip_file.write(file, file.relative_to(tmp))
        with zipfile.ZipFile(archive) as zip_file:
            if bad := zip_file.testzip():
                raise RuntimeError(f"Invalid ZIP entry {bad}")
        if args.installer:
            build_installer(app, output.with_name("Lichtsaal-windows-x64-setup.exe"))
        archive.replace(output)
        print(output)


if __name__ == "__main__":
    main()
