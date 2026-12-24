//! OS integration shared by the desktop and standalone server.
use std::{
    fs, io,
    path::{Path, PathBuf},
};

mod awake;
pub use awake::Awake;
pub mod devtools;
#[cfg(windows)]
pub mod dpapi;
pub mod files;
mod motion;
pub use motion::reduce_motion;

pub fn system_language() -> String {
    #[cfg(target_os = "macos")]
    if let Ok(out) = std::process::Command::new("/usr/bin/defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
    {
        let locale = String::from_utf8_lossy(&out.stdout);
        if let Some(first) = locale
            .split('"')
            .nth(1)
            .filter(|s| s.len() <= 16 && s.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-'))
        {
            return first.to_string();
        }
    }
    sys_locale::get_locale()
        .filter(|locale| locale.len() <= 16 && locale.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-'))
        .unwrap_or_else(|| "en-US".into())
}

/// Lets a file have holes, so that writing its end first does not fill
/// everything before it with zeros. Unix filesystems do this on their own;
/// NTFS has to be told.
#[cfg(not(windows))]
pub fn allow_sparse(_: &fs::File) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
pub fn allow_sparse(file: &fs::File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE};
    let mut returned = 0u32;
    // SAFETY: the handle is open for writing for the whole call, and this
    // control code takes and returns no buffer.
    let done = unsafe {
        DeviceIoControl(file.as_raw_handle(), FSCTL_SET_SPARSE, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut returned, std::ptr::null_mut())
    };
    if done == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

pub fn data_base() -> Option<PathBuf> {
    dirs::data_local_dir()
}

/// Folders that hold the Firefox profiles of this user, including those of
/// the Snap and Flatpak packages.
pub fn firefox_profiles() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        return data_base().map(|base| base.join("Firefox/Profiles")).into_iter().collect();
    }
    if cfg!(windows) {
        return dirs::config_dir().map(|base| base.join("Mozilla/Firefox/Profiles")).into_iter().collect();
    }
    let home = dirs::home_dir().map(|home| {
        [".mozilla/firefox", "snap/firefox/common/.mozilla/firefox", ".var/app/org.mozilla.firefox/.mozilla/firefox"]
            .map(|folder| home.join(folder))
    });
    let config = dirs::config_dir().map(|base| base.join("mozilla/firefox"));
    home.into_iter().flatten().chain(config).collect()
}

pub fn video_base() -> Option<PathBuf> {
    // Preserve the established ~/Movies location on macOS, including
    // machines where the directory has not been created yet.
    if cfg!(target_os = "macos") {
        dirs::home_dir().map(|home| home.join("Movies"))
    } else {
        dirs::video_dir().or_else(|| dirs::home_dir().map(|home| home.join("Videos")))
    }
}

pub fn browser_candidates(explicit: Option<&str>) -> Vec<PathBuf> {
    if let Some(path) = explicit.filter(|path| !path.is_empty()) {
        return vec![path.into()];
    }
    if cfg!(target_os = "macos") {
        return vec![
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into(),
            "/Applications/Chromium.app/Contents/MacOS/Chromium".into(),
        ];
    }
    if cfg!(windows) {
        return ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .filter(|root| root.is_absolute())
            .flat_map(|root| {
                [
                    "Google/Chrome/Application/chrome.exe",
                    "Chromium/Application/chrome.exe",
                ]
                .map(|name| root.join(name))
            })
            .collect();
    }
    ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"]
        .map(|name| Path::new("/usr/bin").join(name))
        .into()
}

/// Avoid flashing a console window while a GUI app waits for a helper.
pub fn background_command(program: &str) -> std::process::Command {
    let command = std::process::Command::new(program);
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let mut command = command;
        command.creation_flags(CREATE_NO_WINDOW);
        command
    };
    command
}

pub fn private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(path)?;
    // Windows inherits the user's profile ACL. Keys are also protected by DPAPI.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub fn private_file() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.write(true).create_new(true);
    options
}

/// Windows junctions and other reparse points can redirect a path even
/// when file_type().is_symlink() is false. Use symlink_metadata here.
pub fn plain_directory(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    meta.is_dir()
}

fn windows_component(name: &str) -> bool {
    if name.ends_with([' ', '.']) || name.contains(['<', '>', ':', '"', '|', '?', '*']) || name.chars().any(|c| c < ' ')
    {
        return false;
    }
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$") {
        return false;
    }
    !matches!(
        stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")),
        Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
    )
}

/// A single untrusted path component. Reject drive prefixes, streams and
/// device aliases before Path::join on Windows.
pub fn safe_component(part: &str) -> bool {
    !matches!(part, "" | "." | "..") && !part.contains(['/', '\\', '\0']) && (!cfg!(windows) || windows_component(part))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_windows_aliases_and_streams() {
        for name in [
            "D:",
            "C:film",
            "film.mkv:ads",
            "NUL.txt",
            "con .mkv",
            "Com1",
            "lpt².bin",
            "bad.",
            "a ",
            "a?",
            "a*",
        ] {
            assert!(!windows_component(name), "{name}");
        }
        for name in ["Arrival (2016).mkv", "COM10", "console.mp4", "München"] {
            assert!(windows_component(name));
        }
    }

    #[test]
    fn private_creation_is_exclusive() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        private_dir(&data).unwrap();
        let key = data.join("key");
        private_file().open(&key).unwrap();
        assert_eq!(
            private_file().open(&key).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(key).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(fs::metadata(data).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }
}
