"""Prepare and test a yt-dlp update for installed apps on macOS, Windows and Linux.
Run with python -I. Used by .github/workflows/yt-dlp.yml and the release workflow.

    check <published yt-dlp.json or ''>   print the yt-dlp version to ship, or nothing
    prepare <work> [version]                download and check everything, write work/manifest.json
    test-mac <work> <Lichtsaal.app>         run the update through the app's launcher
    test-linux <work>                       run the wheels with the system Python, as the app does
    test-windows <work>                     run the standalone executable
    envelope <work> <base64 signature>      write work/yt-dlp.json, the file the app downloads

Wheels and their hashes come from PyPI, the Windows executable from yt-dlp's
GitHub release and its SHA2-256SUMS. The app checks every hash again, refuses
native code in wheels and repeats a self-test before it switches.
"""
import base64
import os
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import urllib.request
import zipfile

LAUNCHER = 1  # Matches yt_dlp_updates::LAUNCHER in crates/server.
# Matches ytsession::PYTHON_YT_DLP, which the Linux app runs with /usr/bin/python3 -I -c.
PYTHON_YT_DLP = "import os,sys;sys.path.insert(0,os.environ.pop('LICHTSAAL_YT_DLP_PACKAGES'));import yt_dlp;yt_dlp.main()"
NATIVE = (".so", ".dylib", ".pyd", ".dll", ".exe", ".pth", ".bundle")
# A direct media link needs no network and no FFmpeg.
CLIP = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom" + bytes(range(256)) * 4


def fetch(url):
    with urllib.request.urlopen(url, timeout=120) as response:
        return response.read()


def pypi(name, version=None):
    path = f"{name}/{version}/json" if version else f"{name}/json"
    return json.loads(fetch(f"https://pypi.org/pypi/{path}"))


def numeric(version):
    return tuple(int(part) for part in version.split("."))


def check(published):
    latest = pypi("yt-dlp")["info"]["version"]
    if published:
        envelope = json.loads(Path(published).read_text())
        current = json.loads(base64.b64decode(envelope["manifest"]))["version"]
        if numeric(latest) <= numeric(current):
            return
    print(latest)


def wheel(name, version, work):
    release = pypi(name, version)
    files = [f for f in release["urls"] if f["packagetype"] == "bdist_wheel" and f["filename"].endswith("-py3-none-any.whl")]
    if len(files) != 1:
        raise SystemExit(f"Expected one pure-Python wheel for {name} {version}")
    info = files[0]
    data = fetch(info["url"])
    if hashlib.sha256(data).hexdigest() != info["digests"]["sha256"] or len(data) != info["size"]:
        raise SystemExit(f"{info['filename']} does not match PyPI's hash")
    (work / info["filename"]).write_bytes(data)
    entry = {"url": info["url"], "sha256": info["digests"]["sha256"], "size": info["size"]}
    return work / info["filename"], entry, release


def prepare(work, version=None):
    work = Path(work)
    work.mkdir(parents=True, exist_ok=True)
    main, entry, release = wheel("yt-dlp", version, work)
    version = release["info"]["version"]
    pins = [re.match(r"yt-dlp-ejs==([\w.]+);.*extra == \"default\"", r) for r in release["info"]["requires_dist"] or []]
    pin = next((m[1] for m in pins if m), None)
    if not pin:
        raise SystemExit("yt-dlp no longer pins yt-dlp-ejs; check the Mac launcher before shipping")
    ejs, ejs_entry, _ = wheel("yt-dlp-ejs", pin, work)

    site = work / "site"
    for path in (main, ejs):
        with zipfile.ZipFile(path) as archive:
            for name in archive.namelist():
                if name.lower().endswith(NATIVE) or name.startswith("/") or ".." in Path(name).parts:
                    raise SystemExit(f"{path.name} contains {name}")
            archive.extractall(site)
    # PyPI normalizes 2026.01.05 to 2026.1.5. Ship the version yt-dlp reports.
    reported = re.search(r"__version__ = '([^']+)'", (site / "yt_dlp/version.py").read_text())[1]
    if numeric(reported) != numeric(version):
        raise SystemExit(f"Wheel reports {reported}, PyPI {version}")

    base = f"https://github.com/yt-dlp/yt-dlp/releases/download/{reported}"
    sums = dict(reversed(line.split(None, 1)) for line in fetch(f"{base}/SHA2-256SUMS").decode().splitlines() if line.strip())
    exe = fetch(f"{base}/yt-dlp.exe")
    if hashlib.sha256(exe).hexdigest() != sums.get("yt-dlp.exe"):
        raise SystemExit("yt-dlp.exe does not match yt-dlp's SHA2-256SUMS")
    (work / "yt-dlp.exe").write_bytes(exe)
    windows = {"url": f"{base}/yt-dlp.exe", "sha256": sums["yt-dlp.exe"], "size": len(exe)}

    manifest = {"kind": "lichtsaal-yt-dlp", "launcher": LAUNCHER, "version": reported,
                "python": [entry, ejs_entry], "windows-x64": windows}
    (work / "manifest.json").write_text(json.dumps(manifest, separators=(",", ":")))
    print(f"Prepared yt-dlp {reported} with yt-dlp-ejs {pin}")


def expect(work):
    return json.loads((Path(work) / "manifest.json").read_text())["version"]


def run_checks(command, env, version):
    """Version first, then an offline download through yt-dlp's generic extractor."""
    with tempfile.TemporaryDirectory() as tmp:
        env = {**env, "HOME": tmp, "TMPDIR": tmp, "TEMP": tmp, "TMP": tmp}
        if sys.platform == "win32":
            env["SYSTEMROOT"] = os.environ.get("SYSTEMROOT", r"C:\Windows")

        def run(*args):
            return subprocess.run([*command, *args], cwd=tmp, env=env, check=True, timeout=120, stdout=subprocess.PIPE).stdout

        tested = run("--version").decode().strip()
        if tested != version:
            raise SystemExit(f"Ran yt-dlp {tested!r}, expected {version}")
        clip = Path(tmp) / "sample.mp4"
        clip.write_bytes(CLIP)
        if run("--enable-file-urls", "--no-cache-dir", "--quiet", "-o", "-", clip.as_uri()) != CLIP:
            raise SystemExit("yt-dlp did not return the offline test file")
    print(f"yt-dlp {version} passed with {command[0]}")


def test_mac(work, app):
    # Tests run in a temporary folder, so every path must be absolute.
    work, helpers = Path(work).resolve(), Path(app).resolve() / "Contents/Helpers"
    version = expect(work)
    env = {"PATH": "/usr/bin:/bin", "LICHTSAAL_YT_DLP_PACKAGES": str(work / "site")}
    # The app's own pre-switch test, including the JavaScript challenge solver.
    tested = subprocess.run([helpers / "yt-dlp", "--lichtsaal-self-test"], env=env, check=True, timeout=60,
                            stdout=subprocess.PIPE).stdout.decode().strip()
    if tested != version:
        raise SystemExit(f"Self-test ran yt-dlp {tested!r}, expected {version}")
    run_checks([str(helpers / "yt-dlp")], env, version)


def test_linux(work):
    work = Path(work).resolve()
    env = {"PATH": "/usr/bin:/bin", "LICHTSAAL_YT_DLP_PACKAGES": str(work / "site")}
    run_checks(["/usr/bin/python3", "-I", "-c", PYTHON_YT_DLP], env, expect(work))


def test_windows(work):
    work = Path(work).resolve()
    run_checks([str(work / "yt-dlp.exe"), "--ignore-config", "--no-plugin-dirs"], {}, expect(work))


def envelope(work, signature):
    work = Path(work)
    manifest = (work / "manifest.json").read_bytes()
    if len(base64.b64decode(signature, validate=True)) != 64:
        raise SystemExit("Expected a 64-byte Ed25519 signature")
    (work / "yt-dlp.json").write_text(json.dumps({"manifest": base64.b64encode(manifest).decode(), "signature": signature}))


if __name__ == "__main__":
    command, *args = sys.argv[1:]
    {"check": check, "prepare": prepare, "test-mac": test_mac, "test-linux": test_linux,
     "test-windows": test_windows, "envelope": envelope}[command](*args)
