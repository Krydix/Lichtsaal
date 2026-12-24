//! The system's wish for less animation.

/// Whether the user asked the desktop for fewer animations. Cheap enough to
/// ask for every frame. The Mac window asks AppKit instead.
#[cfg(target_os = "macos")]
pub fn reduce_motion() -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn reduce_motion() -> bool {
    use std::{
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    };
    static REDUCED: AtomicBool = AtomicBool::new(false);
    static ASKED: Mutex<Option<Instant>> = Mutex::new(None);
    if let Ok(mut asked) = ASKED.try_lock()
        && asked.is_none_or(|at| at.elapsed() > Duration::from_secs(10))
    {
        *asked = Some(Instant::now());
        // The answer can take a moment on Linux, so a frame never waits for it.
        let _ = std::thread::Builder::new()
            .name("reduce-motion".into())
            .spawn(|| REDUCED.store(read(), Ordering::Relaxed));
    }
    REDUCED.load(Ordering::Relaxed)
}

/// "Animation effects" in the accessibility settings.
#[cfg(windows)]
fn read() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW};
    let mut animated: windows_sys::core::BOOL = 1;
    // SAFETY: this query writes one BOOL to the given address.
    let done = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut animated).cast(), 0) };
    done != 0 && animated == 0
}

/// GNOME and the desktops that share its settings, and KDE Plasma.
#[cfg(all(unix, not(target_os = "macos")))]
fn read() -> bool {
    let gnome = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "enable-animations"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|out| out.status.success() && out.stdout.trim_ascii() == b"false");
    gnome
        || dirs::config_dir()
            .and_then(|config| std::fs::read_to_string(config.join("kdeglobals")).ok())
            .is_some_and(|settings| kde_is_still(&settings))
}

/// Plasma's animation speed at "Instant".
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn kde_is_still(settings: &str) -> bool {
    let mut section = "";
    settings.lines().map(str::trim).any(|line| {
        if line.starts_with('[') {
            section = line;
        }
        section == "[KDE]"
            && line
                .split_once('=')
                .is_some_and(|(key, value)| key.trim() == "AnimationDurationFactor" && value.trim().parse() == Ok(0.0f32))
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn plasma_animation_speed() {
        assert!(super::kde_is_still("[General]\nx=1\n[KDE]\nAnimationDurationFactor=0\n"));
        assert!(!super::kde_is_still("[KDE]\nAnimationDurationFactor=0.5\n"));
        assert!(!super::kde_is_still("[Other]\nAnimationDurationFactor=0\n"));
    }
}
