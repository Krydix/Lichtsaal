"""Exercise the actual installer, in-place upgrade and removal on a disposable CI runner."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]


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
        subprocess.run([app / "unins000.exe", *flags], check=True, timeout=90)
        if (app / "Lichtsaal.exe").exists():
            raise RuntimeError("Installer did not remove the executable")


if __name__ == "__main__":
    main()
