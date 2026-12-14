"""Measure the packaged video worker, without starting the server or opening a window."""
import argparse
import json
import os
from pathlib import Path
import plistlib
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[1]
RELEASE = ROOT / "target/release"


def default_binary():
    if sys.platform == "darwin":
        return RELEASE / "Lichtsaal.app/Contents/MacOS/Lichtsaal"
    if os.name == "nt":
        return RELEASE / "Lichtsaal.exe"
    return RELEASE / "Lichtsaal"


def gpu_reader():
    # Report the busiest device/engine, never attribute system activity to this app.
    def output(*args):
        return subprocess.check_output(args, timeout=3, stderr=subprocess.DEVNULL)

    if sys.platform == "darwin":
        def apple():
            entries = plistlib.loads(output("/usr/sbin/ioreg", "-a", "-r", "-c", "IOAccelerator"))
            return [entry["PerformanceStatistics"]["Device Utilization %"] for entry in entries
                    if "Device Utilization %" in entry.get("PerformanceStatistics", {})]
        return "IOAccelerator device", apple

    if os.name == "nt":
        def windows():
            command = ("Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine | "
                       "Where-Object { $_.Name -like '*_engtype_3D' -or $_.Name -like '*_engtype_VideoDecode' } | "
                       "ForEach-Object { $_.UtilizationPercentage }")
            return output("powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command).split()
        return "Windows busiest 3D or decode engine instance", windows

    files = list(Path("/sys/class/drm").glob("card[0-9]*/device/gpu_busy_percent"))
    if files:
        return "DRM device", lambda: [file.read_text() for file in files]
    if shutil.which("nvidia-smi"):
        return "NVIDIA device", lambda: output(
            "nvidia-smi", "--query-gpu=utilization.gpu", "--format=csv,noheader,nounits"
        ).split()
    return None, lambda: []


def sample_gpu(read, stop, samples):
    while not stop.is_set():
        try:
            values = [float(v) for v in read()]
            valid = [v for v in values if 0 <= v <= 100]
            if not valid or stop.is_set():
                return
            samples.append(max(valid))
        except (OSError, ValueError, TypeError, subprocess.SubprocessError, plistlib.InvalidFileException):
            return
        stop.wait(0.5)


def measure(binary, video, mode):
    source, read = gpu_reader()
    samples = []
    stop = threading.Event()
    sampler = threading.Thread(target=sample_gpu, args=(read, stop, samples), daemon=True)
    env = dict(os.environ, LICHTSAAL_VIDEO_OUTPUT=mode)
    sampler.start()
    try:
        result = subprocess.run([binary, "--benchmark-renderer", video], env=env, stdout=subprocess.PIPE,
                                timeout=45, check=True)
    finally:
        stop.set()
        sampler.join(timeout=4)
    report = json.loads(result.stdout)
    if report["output"].lower() != mode or report["frames"] <= 10 or report["processCpuPercent"] is None:
        raise ValueError("Incomplete renderer measurement")
    report["gpu"] = {
        "source": source, "samples": len(samples),
        "meanBusyPercent": round(statistics.mean(samples), 2) if samples else None,
        "peakBusyPercent": max(samples, default=None),
    }
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=default_binary())
    parser.add_argument("--video", type=Path)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--mode", action="append", choices=["image", "metal", "wgpu"])
    parser.add_argument("--quick", action="store_true", help="Run a short 720p24 smoke test")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    tools = binary.parent / "helpers/ffmpeg.exe" if os.name == "nt" else None
    reports = []
    with tempfile.TemporaryDirectory(prefix="Lichtsaal playback ") as folder:
        work = Path(folder)
        if sys.platform == "darwin" and binary.parent.name == "MacOS":
            # Use the packaged libraries without libmpv initializing the AppKit Touch Bar.
            contents = binary.parent.parent
            tools = contents / "Helpers/ffmpeg"
            (work / "Frameworks").symlink_to(contents / "Frameworks", target_is_directory=True)
            (work / "bin").mkdir()
            binary = Path(shutil.copy2(binary, work / "bin"))
        ffmpeg = tools if tools and tools.is_file() else "ffmpeg"
        sizes = ["1280x720"] if args.quick else ["1920x1080", "3840x2160"]
        for size in ([None] if args.video else sizes):
            if args.video:
                clip = args.video.resolve(strict=True)
            else:
                clip = work / f"Sample {size}.mkv"
                source = f"testsrc2=size={size}:rate={24 if args.quick else 60}:duration={2 if args.quick else 5}"
                subprocess.run([ffmpeg, "-v", "error", "-f", "lavfi", "-i", source, "-an",
                                "-c:v", "libx264", "-preset", "ultrafast", "-threads", "4", clip],
                               check=True, timeout=120)
            for mode in args.mode or ["image"]:
                report = measure(binary, clip, mode)
                print(json.dumps(report), flush=True)
                reports.append(report)
    if args.output:
        args.output.write_text(json.dumps(reports, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
