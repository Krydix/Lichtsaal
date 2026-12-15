"""Use the system JavaScript engine with yt-dlp's verified EJS scripts."""
import os
from pathlib import Path
import subprocess
import sys


def _use_updated_packages():
    # The app passes a verified, pure-Python yt-dlp update here. If it cannot be
    # imported, keep working with the copy that was signed into the app.
    packages = os.environ.pop("LICHTSAAL_YT_DLP_PACKAGES", "")
    if not packages or not os.path.isdir(packages):
        return
    sys.path.insert(0, packages)
    try:
        import yt_dlp.extractor.youtube.jsc._builtin.ejs  # noqa: F401
        import yt_dlp.utils._jsruntime  # noqa: F401
    except Exception as error:  # noqa: BLE001
        print(f"Lichtsaal: using the bundled yt-dlp because the update failed to load: {error}", file=sys.stderr)
        sys.path.remove(packages)
        for name in list(sys.modules):
            if name.split(".")[0] in ("yt_dlp", "yt_dlp_ejs"):
                del sys.modules[name]


_use_updated_packages()

import yt_dlp  # noqa: E402
from yt_dlp.extractor.youtube.jsc._builtin.ejs import EJSBaseJCP  # noqa: E402
from yt_dlp.extractor.youtube.jsc.provider import JsChallengeProviderError, register_provider  # noqa: E402
from yt_dlp.extractor.youtube.pot._provider import BuiltinIEContentProvider  # noqa: E402
from yt_dlp.globals import supported_js_runtimes  # noqa: E402
from yt_dlp.utils._jsruntime import JsRuntime, JsRuntimeInfo  # noqa: E402


class SystemRuntime(JsRuntime):
    def _info(self):
        path = Path(sys.executable).with_name("lichtsaal-js")
        if path.is_file():
            return JsRuntimeInfo("javascriptcore", str(path), "system", ())


@register_provider
class JavaScriptCoreJCP(EJSBaseJCP, BuiltinIEContentProvider):
    PROVIDER_NAME = JS_RUNTIME_NAME = "javascriptcore"

    def _run_js_runtime(self, stdin, /):
        try:
            return subprocess.run(
                [self.runtime_info.path], input=stdin, encoding="utf-8", stdout=subprocess.PIPE,
                timeout=15, check=True, env={"PATH": "/usr/bin:/bin"},
            ).stdout
        except (OSError, subprocess.SubprocessError) as error:
            raise JsChallengeProviderError("JavaScriptCore could not run the solver") from error


def self_test():
    """Offline check that this yt-dlp still works with the app's solver bridge.

    The app runs it before switching to a downloaded yt-dlp. It prints the
    version that was actually imported, so a fallback to the bundled copy
    cannot pass for the update.
    """
    import json
    from yt_dlp.extractor.youtube import YoutubeIE
    from yt_dlp.extractor.youtube.jsc._director import initialize_jsc_director
    from yt_dlp.extractor.youtube.jsc.provider import JsChallengeType, JsChallengeRequest, NChallengeInput

    supported_js_runtimes.value["javascriptcore"] = SystemRuntime
    with yt_dlp.YoutubeDL({"js_runtimes": {"javascriptcore": {}}, "quiet": True}, auto_init=False) as ydl:
        director = initialize_jsc_director(YoutubeIE(ydl))
        provider = next(p for p in director.providers.values() if isinstance(p, JavaScriptCoreJCP))
        if not provider.is_available():
            raise RuntimeError("Bundled JavaScriptCore provider unavailable")
        requests = [JsChallengeRequest(JsChallengeType.N, NChallengeInput("offline", ["test"]))]
        script = provider._construct_stdin("_result.n = value => value.toUpperCase()", True, requests)
        result = json.loads(provider._run_js_runtime(script))
        if result["responses"][0]["data"]["test"] != "TEST":
            raise RuntimeError("Unexpected JavaScriptCore solver result")
    from yt_dlp.version import __version__
    print(__version__)


def main():
    if sys.argv[1:] == ["--lichtsaal-self-test"]:
        self_test()
        return
    supported_js_runtimes.value["javascriptcore"] = SystemRuntime
    # A later --no-js-runtimes from the gateway still disables JavaScript.
    yt_dlp.main(["--ignore-config", "--no-plugin-dirs", "--no-js-runtimes",
                 "--js-runtimes", "javascriptcore", *sys.argv[1:]])
