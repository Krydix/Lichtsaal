"""Run with the Homebrew yt-dlp venv's Python. Only modify staged copies."""
from pathlib import Path
import os
import re
import tempfile
import shutil
import subprocess
import sys
import sysconfig

contents = Path(sys.argv[1]).resolve() / "Contents"
helpers = contents / "Helpers"
frameworks = contents / "Frameworks"
resources = contents / "Resources"
brew = Path(sys.argv[2])
kegs = set()
otool = subprocess.check_output(["xcrun", "-f", "otool"], text=True).strip()
install_name_tool = subprocess.check_output(["xcrun", "-f", "install_name_tool"], text=True).strip()


def record(source):
    path = source.resolve()
    for parent in (path, *path.parents):
        if parent.parent.parent.name == "Cellar":
            kegs.add(parent)
            break


def bundle_python():
    base = Path(sys.base_prefix)
    version = f"python{sys.version_info.major}.{sys.version_info.minor}"
    lib = resources / "python/lib" / version
    # Do not include user packages, caches, development tools or .pth files
    # that would reintroduce absolute paths to the build machine.
    ignore = shutil.ignore_patterns(
        "__pycache__", "*.pyc", "*.pth", "config-*", "site-packages", "test",
        "tests", "_test*", "idlelib", "tkinter", "turtledemo", "ensurepip", "venv",
        "build-details.json", "cacert.pem",
    )
    shutil.copytree(base / "lib" / version, lib, ignore=ignore)
    site = lib / "site-packages"
    for prefix in [Path(sys.executable).parent.parent, *(brew / "opt" / dep for dep in ("cffi", "pycparser", "certifi"))]:
        record(prefix)
        shutil.copytree(prefix / "lib" / version / "site-packages", site, ignore=ignore, dirs_exist_ok=True)
    shutil.copyfile(Path(__file__).with_name("lichtsaal_jsc.py"), site / "lichtsaal_jsc.py")
    subprocess.run([
        "clang", "-O2", "-fobjc-arc", "-framework", "Foundation", "-framework", "JavaScriptCore",
        Path(__file__).with_name("solver.m"), "-o", helpers / "lichtsaal-js",
    ], check=True)
    # Use the packaged CA list, never the build machine's local trust additions.
    certs = brew / "opt/ca-certificates/share/ca-certificates/cacert.pem"
    record(certs)
    shutil.copyfile(certs, site / "certifi/cacert.pem")
    subprocess.run([
        "clang", "-O2", "-I", sysconfig.get_path("include"), Path(__file__).with_name("yt-dlp.c"),
        base / "Python", "-o", helpers / "yt-dlp",
    ], check=True)


def load_commands(binary):
    output = subprocess.check_output([otool, "-l", binary], text=True)
    for cmd, name in re.findall(r"\bcmd (LC_\w+)\n\s+cmdsize \d+\n\s+(?:name|path) (.*?) \(offset ", output):
        if cmd.endswith("_DYLIB") or cmd == "LC_RPATH":
            yield cmd, name


def resolve(name, original, rpaths):
    def expand(path):
        return Path(path.replace("@loader_path", str(original.parent)))

    if name.startswith("@rpath/"):
        for path in rpaths:
            candidate = expand(path) / name.removeprefix("@rpath/")
            if candidate.is_absolute() and candidate.is_file():
                return candidate
    else:
        candidate = expand(name)
        if candidate.is_absolute() and candidate.is_file():
            return candidate
    raise RuntimeError(f"Unresolved dependency of {original}: {name}")


def rewrite(*args):
    # Both tools report expected signature replacement on stderr for every file.
    result = subprocess.run(args, stderr=subprocess.PIPE, text=True)
    if result.returncode:
        raise RuntimeError(result.stderr)


def vendor_libraries():
    main = contents / "MacOS/Lichtsaal"
    pending = [main, *helpers.iterdir(), *resources.rglob("*.so")]
    sources = {}
    # Traversing staged copies also handles cycles and dependencies shared by
    # libmpv, the CLI tools and native Python extensions.
    for binary in pending:
        changes = []
        prefix = "@loader_path/" if binary.parent == frameworks else "@executable_path/../Frameworks/"
        commands = list(load_commands(binary))
        rpaths = [path for cmd, path in commands if cmd == "LC_RPATH"]
        for cmd, name in commands:
            if cmd == "LC_ID_DYLIB":
                changes.extend(["-id", "@loader_path/" + binary.name])
            elif cmd == "LC_RPATH":
                changes.extend(["-delete_rpath", name])
            elif not name.startswith(("/usr/lib/", "/System/Library/")):
                source = resolve(name, sources.get(binary, binary), rpaths)
                dest = frameworks / ("libpython.dylib" if source.name == "Python" else source.name)
                if dest not in sources:
                    record(source)
                    sources[dest] = source.resolve()
                    shutil.copyfile(source, dest)
                    pending.append(dest)
                elif sources[dest] != source.resolve():
                    raise RuntimeError(f"Conflicting libraries: {sources[dest]} and {source}")
                changes.extend(["-change", name, prefix + dest.name])
        binary.chmod(0o755)
        if changes:
            rewrite(install_name_tool, *changes, binary)
        if binary != main:
            identity = os.getenv("LICHTSAAL_SIGN_IDENTITY") or "-"
            flags = ["--timestamp=none"] if identity == "-" else ["--options", "runtime", "--timestamp"]
            rewrite("codesign", "--force", "--sign", identity, *flags, binary)
    if not any(lib.name.startswith("libmpv.") for lib in sources):
        raise RuntimeError("Missing linked libmpv")
    # Independently inspect the actual load paths, including Python extensions.
    linked = subprocess.check_output([otool, "-L", *pending], text=True)
    for line in linked.splitlines():
        if not line.startswith("\t"):
            continue
        name = line.strip().split(" (compatibility version")[0]
        if name.startswith(("/usr/lib/", "/System/Library/")):
            continue
        if not name.startswith(("@loader_path/", "@executable_path/../Frameworks/")) or not (frameworks / Path(name).name).is_file():
            raise RuntimeError(f"Unbundled dependency: {name}")
    print(f"Bundled {len(sources)} shared libraries and {len(list(helpers.iterdir()))} helpers")


def notices():
    root = resources / "ThirdParty"
    root.mkdir()
    for keg in sorted(kegs):
        folder = root / f"{keg.parent.name}-{keg.name}"
        for file in keg.iterdir():
            if file.is_file() and file.name.lower().startswith(("license", "copying", "copyright", "notice", "authors")):
                folder.mkdir(exist_ok=True)
                shutil.copyfile(file, folder / file.name)
    (root / "packages.txt").write_text("".join(f"{p.parent.name} {p.name}\n" for p in sorted(kegs)))


def check_tools():
    # Simulate a Finder launch from a fresh account with no external media tools.
    with tempfile.TemporaryDirectory(dir=contents.parent.parent) as tmp:
        env = {"HOME": tmp, "PATH": "/usr/bin:/bin", "TMPDIR": tmp}

        def run(tool, *args, **kwargs):
            return subprocess.run([helpers / tool, *args], cwd=tmp, env=env, check=True,
                                  timeout=30, stdout=subprocess.PIPE, **kwargs)

        details = run("yt-dlp", "--verbose", "--list-impersonate-targets", stderr=subprocess.PIPE).stderr
        for required in (b"javascriptcore-system", b"yt_dlp_ejs-", b"certifi-", b"ffmpeg ", b"ffprobe "):
            if required not in details:
                raise RuntimeError(f"Missing {required!r} in yt-dlp diagnostics: {details.decode()}")
        subprocess.run([
            sys.executable, "-I", "-S", "-B", Path(__file__).with_name("check_solver.py"), helpers / "yt-dlp",
        ], env=env, check=True, timeout=30)
        # The same offline check the app runs before it switches to a yt-dlp update.
        tested = run("yt-dlp", "--lichtsaal-self-test").stdout.decode().strip()
        bundled = re.search(r"__version__ = '([^']+)'", (next(resources.glob("python/lib/python*/site-packages/yt_dlp/version.py"))).read_text())
        if not bundled or tested != bundled[1]:
            raise RuntimeError(f"yt-dlp self-test reported {tested!r}, expected the bundled version")
        clip = Path(tmp) / "sample.mp4"
        run("ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=duration=1:size=160x90:rate=12",
            "-c:v", "libx264", clip)
        data = run("yt-dlp", "--enable-file-urls", "--no-cache-dir", "--quiet", "-o", "-", clip.as_uri())
        run("ffmpeg", "-v", "error", "-i", "pipe:0", "-c", "copy", "result.mkv", input=data.stdout)
        probe = run("ffprobe", "-v", "error", "-show_entries", "stream=codec_name,width,height",
                    "-of", "csv=p=0", "result.mkv")
        if probe.stdout.strip() != b"h264,160,90":
            raise RuntimeError(f"Invalid offline media test output: {probe.stdout!r}")
        print("Verified offline yt-dlp, JavaScriptCore, FFmpeg and ffprobe with system-only PATH")


helpers.mkdir()
frameworks.mkdir()
for name in ("ffmpeg", "ffprobe"):
    tool = brew / "bin" / name
    record(tool)
    shutil.copyfile(tool, helpers / name)
bundle_python()
vendor_libraries()
notices()
check_tools()
