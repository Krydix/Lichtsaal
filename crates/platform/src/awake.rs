//! Keep the display awake only for the lifetime of active playback.
#[cfg(windows)]
pub struct Awake {
    previous: u32,
    // SetThreadExecutionState is scoped to the calling thread.
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[cfg(windows)]
impl Awake {
    pub fn start() -> Option<Self> {
        use windows_sys::Win32::System::Power::*;
        // SAFETY: this operation takes only flags and returns the previous state.
        let previous = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED) };
        (previous != 0).then_some(Self {
            previous,
            _thread: std::marker::PhantomData,
        })
    }
}

#[cfg(windows)]
impl Drop for Awake {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Power::*;
        // SAFETY: this guard cannot move to another thread.
        unsafe {
            SetThreadExecutionState(self.previous | ES_CONTINUOUS);
        }
    }
}

#[cfg(not(windows))]
pub struct Awake(std::process::Child);

#[cfg(not(windows))]
impl Awake {
    pub fn start() -> Option<Self> {
        use std::process::{Command, Stdio};
        let mut command = if cfg!(target_os = "macos") {
            let mut child = Command::new("/usr/bin/caffeinate");
            child.args(["-di", "-w", &std::process::id().to_string()]);
            child
        } else {
            // logind releases the inhibition when cat reaches EOF, including
            // an unexpected exit of the parent. Optional on non-systemd hosts.
            let mut child = Command::new("/usr/bin/systemd-inhibit");
            child
                .args([
                    "--what=idle:sleep",
                    "--mode=block",
                    "--who=Lichtsaal",
                    "--why=Playing video",
                    "/usr/bin/cat",
                ])
                .stdin(Stdio::piped());
            child
        };
        command
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()
            .map(Self)
    }
}

#[cfg(not(windows))]
impl Drop for Awake {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
