"""Decode a generated clip from an unpacked desktop build without starting a server."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile


def run(*args, **kwargs):
    return subprocess.run(args, check=True, timeout=60, **kwargs)


def test_package(package, work):
    env = dict(os.environ, LICHTSAAL_VIDEO_OUTPUT="image")
    if os.name == "nt":
        if package.is_dir():
            app = package
        else:
            with zipfile.ZipFile(package) as archive:
                archive.extractall(work)
            app = work / "Lichtsaal"
        executable = app / "Lichtsaal.exe"
        ffmpeg = app / "helpers/ffmpeg.exe"
        # Catch accidentally picking up libraries or tools from the build environment.
        # Windows variable lookup is case-insensitive only on os.environ.
        system = Path(os.environ["SystemRoot"])
        env["PATH"] = os.pathsep.join(map(str, (system / "System32", system)))
        for helper in ("yt-dlp.exe", "deno.exe"):
            run(app / "helpers" / helper, "--version", cwd=work, env=env)
    elif package.suffix == ".AppImage":
        # Runs without FUSE, as on a system that has none. Only the image's own
        # tools may be found, not those of the build environment.
        run(package, "--appimage-extract", cwd=work, stdout=subprocess.DEVNULL)
        app = work / "squashfs-root/usr/lib/lichtsaal"
        executable = package
        ffmpeg = app / "helpers/ffmpeg"
        env.update(PATH="/usr/bin:/bin", APPIMAGE_EXTRACT_AND_RUN="1", TMPDIR=str(work))
        for helper in ("yt-dlp", "deno"):
            run(app / "helpers" / helper, "--version", cwd=work, env=env)
    else:
        run("dpkg-deb", "-x", package, work)
        executable = work / "usr/bin/lichtsaal"
        app = executable.resolve().parent
        ffmpeg = "ffmpeg"
    if not (app / "ui/index.html").is_file():
        raise RuntimeError("Missing phone remote")
    clip = work / "Film test 01.mkv"
    run(ffmpeg, "-v", "error", "-f", "lavfi", "-i", "testsrc2=duration=2:size=320x180:rate=24",
        "-c:v", "ffv1", clip, cwd=work, env=env)
    result = run(executable, "--benchmark-renderer", clip, cwd=work, env=env, stdout=subprocess.PIPE)
    report = json.loads(result.stdout)
    print(report)
    if report["processCpuPercent"] is None or report["codec"] != "ffv1":
        raise RuntimeError("Missing or unexpected playback diagnostics")
    if (report["output"], report["width"], report["height"]) != ("Image", 320, 180) or report["frames"] <= 10:
        raise RuntimeError("Packaged player did not decode the expected clip")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="Lichtsaal test ") as directory:
        test_package(Path(sys.argv[1]).resolve(), Path(directory))
