// Homebrew's yt-dlp is a script with an absolute venv shebang. Embed the
// matching interpreter, isolated from the user's Python and shell settings.
#include <Python.h>
#include <libgen.h>
#include <mach-o/dyld.h>

static void check(PyStatus status) {
    if (PyStatus_Exception(status)) Py_ExitStatusException(status);
}

int main(int argc, char **argv) {
    char executable[PATH_MAX], resolved[PATH_MAX], home[PATH_MAX], path[PATH_MAX];
    uint32_t size = sizeof(executable);
    if (_NSGetExecutablePath(executable, &size) || !realpath(executable, resolved)) return 1;
    const char *helpers = dirname(resolved);
    if (snprintf(home, sizeof(home), "%s/../Resources/python", helpers) >= sizeof(home) ||
        snprintf(path, sizeof(path), "%s:/usr/bin:/bin:/usr/sbin:/sbin", helpers) >= sizeof(path) ||
        setenv("PATH", path, 1)) return 1;

    PyConfig config;
    PyConfig_InitIsolatedConfig(&config);
    config.write_bytecode = 0;
    config.parse_argv = 0;
    check(PyConfig_SetBytesString(&config, &config.home, home));
    check(PyConfig_SetBytesString(&config, &config.program_name, executable));
    check(PyConfig_SetBytesArgv(&config, argc, argv));
    check(PyConfig_SetString(&config, &config.run_command,
        L"import sys, yt_dlp\n"
        L"yt_dlp.main(['--ignore-config', '--no-plugin-dirs', *sys.argv[1:]])\n"));
    check(Py_InitializeFromConfig(&config));
    PyConfig_Clear(&config);
    return Py_RunMain();
}
