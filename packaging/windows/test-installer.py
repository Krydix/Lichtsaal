"""Exercise the actual installer, in-place upgrade and removal on a disposable CI runner."""
import ctypes
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]


def running(executable):
    """Process ids of this very executable."""
    listed = subprocess.run(
        ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
         "ConvertTo-Json @(Get-CimInstance Win32_Process -Filter \"Name='Lichtsaal.exe'\" | "
         "Select-Object ProcessId, ExecutablePath, CommandLine)"],
        check=True, timeout=60, stdout=subprocess.PIPE).stdout
    return [row for row in json.loads(listed or b"[]")
            if row["ExecutablePath"] and os.path.samefile(row["ExecutablePath"], executable)]


def test_self_update(installer, flags, app):
    """As the app starts it: wait until the old process is gone, then open the new one."""
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.CreateMutexW.restype = ctypes.c_void_p
    kernel.CloseHandle.argtypes = [ctypes.c_void_p]
    name = f"Lichtsaal-update-{os.getpid()}"
    mutex = kernel.CreateMutexW(None, False, name)
    if not mutex:
        raise ctypes.WinError(ctypes.get_last_error())
    executable = app / "Lichtsaal.exe"
    executable.write_bytes(b"previous version")
    setup = subprocess.Popen([installer, *flags, "/NOCANCEL", f"/DIR={app}", f"/UPDATEFROM={name}"])
    time.sleep(5)
    if setup.poll() is not None or executable.read_bytes() != b"previous version":
        raise RuntimeError("Setup did not wait for the running app")
    kernel.CloseHandle(mutex)
    if setup.wait(timeout=180):
        raise RuntimeError(f"Self-update failed with exit code {setup.returncode}")
    for _ in range(20):
        if started := running(executable):
            break
        time.sleep(1)
    else:
        raise RuntimeError("Setup did not open the app again")
    if "--lichtsaal-update-restart" not in started[0]["CommandLine"]:
        raise RuntimeError(f"Unexpected start: {started[0]['CommandLine']}")
    for row in started:
        subprocess.run(["taskkill", "/F", "/T", "/PID", str(row["ProcessId"])], check=False)
    time.sleep(2)


def main():
    if os.name != "nt" or os.environ.get("GITHUB_ACTIONS") != "true":
        raise SystemExit("Run only on a disposable Windows CI runner.")
    installer = ROOT / "target/release/Lichtsaal-windows-x64-setup.exe"
    flags = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"]
    with tempfile.TemporaryDirectory(prefix="Lichtsaal setup ") as tmp:
        app = Path(tmp) / "Lichtsaal"
        for _ in range(2):
            subprocess.run([installer, *flags, f"/DIR={app}"], check=True, timeout=180)
            subprocess.run([sys.executable, ROOT / "packaging/test-playback.py", app], check=True)
        subprocess.run([sys.executable, ROOT / "packaging/benchmark.py", "--quick",
                        "--binary", app / "Lichtsaal.exe", "--output", ROOT / "target/release/windows-playback.json"],
                       check=True, timeout=180)
        test_self_update(installer, flags, app)
        subprocess.run([app / "unins000.exe", *flags], check=True, timeout=90)
        if (app / "Lichtsaal.exe").exists():
            raise RuntimeError("Installer did not remove the executable")


if __name__ == "__main__":
    main()
