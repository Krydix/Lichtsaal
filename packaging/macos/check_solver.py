"""Offline smoke test for yt-dlp's provider API and the signed JS helper."""
import json
from pathlib import Path
import sys

# Import only the staged packages. The runtime locates its sibling via sys.executable.
sys.executable = str(Path(sys.argv[1]).resolve())
site = next((Path(sys.executable).parents[1] / "Resources/python/lib").glob("python*/site-packages"))
sys.path.insert(0, str(site))

import lichtsaal_jsc as jsc
from yt_dlp.extractor.youtube import YoutubeIE
from yt_dlp.extractor.youtube.jsc._director import initialize_jsc_director
from yt_dlp.extractor.youtube.jsc.provider import JsChallengeType, JsChallengeRequest, NChallengeInput

jsc.supported_js_runtimes.value["javascriptcore"] = jsc.SystemRuntime
with jsc.yt_dlp.YoutubeDL({"js_runtimes": {"javascriptcore": {}}, "quiet": True}, auto_init=False) as ydl:
    director = initialize_jsc_director(YoutubeIE(ydl))
    provider = next(p for p in director.providers.values() if isinstance(p, jsc.JavaScriptCoreJCP))
    if not provider.is_available():
        raise RuntimeError("Bundled JavaScriptCore provider unavailable")
    requests = [JsChallengeRequest(JsChallengeType.N, NChallengeInput("offline", ["test"]))]
    script = provider._construct_stdin("_result.n = value => value.toUpperCase()", True, requests)
    result = json.loads(provider._run_js_runtime(script))
    if result["responses"][0]["data"]["test"] != "TEST":
        raise RuntimeError("Unexpected JavaScriptCore solver result")
