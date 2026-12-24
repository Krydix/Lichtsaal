"""Generate a signed installer manifest offline. Never uploads files, publishes releases or stores keys."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
PACKAGES = (
    # Never list Lichtsaal-macOS.zip: versions 0.2.4 to 0.2.7 fail to install it.
    "Lichtsaal-macOS-arm64.zip",
    "Lichtsaal-macOS-arm64.pkg", "Lichtsaal-macOS-x86_64.pkg",
    "Lichtsaal-linux-x86_64.AppImage", "Lichtsaal-windows-x64-setup.exe", "Lichtsaal-linux-amd64.deb", "Lichtsaal-linux-arm64.deb",
)


def public_key(key):
    der = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"])
    if len(der) != 44 or not der.startswith(bytes.fromhex("302a300506032b6570032100")):
        raise ValueError("An Ed25519 key is required")
    return der[-32:].hex()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--key", type=Path, required=True, help="Local Ed25519 private key")
    parser.add_argument("--public-only", action="store_true", help="Print the build-time public key")
    parser.add_argument("--directory", type=Path, default=ROOT / "target/release")
    parser.add_argument("--expected-public-key", help="Check the public key embedded in the installed app")
    args = parser.parse_args()
    public = public_key(args.key)
    if args.public_only:
        print(public)
        return
    if public != args.expected_public_key:
        parser.error("Pass --expected-public-key matching LICHTSAAL_UPDATE_PUBLIC_KEY for this release")
    with (ROOT / "Cargo.toml").open("rb") as cargo:
        version = tomllib.load(cargo)["workspace"]["package"]["version"]
    files = {}
    for name in PACKAGES:
        file = args.directory / name
        if file.is_file():
            size = file.stat().st_size
            if not 0 < size <= 512 * 1024 * 1024:
                raise ValueError(f"Invalid installer size for {name}")
            with file.open("rb") as data:
                files[name] = {"size": size, "sha256": hashlib.file_digest(data, "sha256").hexdigest()}
    if not files:
        parser.error("No supported installers found")
    manifest = json.dumps({"version": version, "files": files}, indent=2, sort_keys=True) + "\n"
    with tempfile.TemporaryDirectory(dir=args.directory) as work:
        doc = Path(work) / "Lichtsaal-updates.json"
        doc.write_bytes(manifest.encode("utf-8"))
        sig = doc.with_suffix(".json.sig")
        subprocess.run(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", args.key,
                        "-in", doc, "-out", sig], check=True)
        if sig.stat().st_size != 64:
            raise ValueError("Invalid Ed25519 signature length")
        for path in (doc, sig):
            path.replace(args.directory / path.name)
    print(f"Prepared v{version} for {', '.join(files)}")


if __name__ == "__main__":
    main()
