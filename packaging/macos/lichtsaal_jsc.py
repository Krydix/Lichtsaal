"""Use the system JavaScript engine with yt-dlp's verified EJS scripts."""
from pathlib import Path
import subprocess
import sys

import yt_dlp
from yt_dlp.extractor.youtube.jsc._builtin.ejs import EJSBaseJCP
from yt_dlp.extractor.youtube.jsc.provider import JsChallengeProviderError, register_provider
from yt_dlp.extractor.youtube.pot._provider import BuiltinIEContentProvider
from yt_dlp.globals import supported_js_runtimes
from yt_dlp.utils._jsruntime import JsRuntime, JsRuntimeInfo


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


def main():
    supported_js_runtimes.value["javascriptcore"] = SystemRuntime
    # A later --no-js-runtimes from the gateway still disables JavaScript.
    yt_dlp.main(["--ignore-config", "--no-plugin-dirs", "--no-js-runtimes",
                 "--js-runtimes", "javascriptcore", *sys.argv[1:]])
