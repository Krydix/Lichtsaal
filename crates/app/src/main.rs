//! Native app: the built-in player window with the whole backend running inside it.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod board;
mod browse;
mod desktop;
mod frames;
mod output;
mod pairing;
mod player_view;
#[cfg(target_os = "macos")]
mod surface;

use std::sync::Arc;

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_platform::application;
use lichtsaal_server::{Config, Server};
use player::Player;

/// Runs the backend on its own threads for the lifetime of the app.
fn start_backend(output: Arc<dyn gateway::VideoOutput>) -> anyhow::Result<(tokio::runtime::Runtime, Server)> {
    let mut config = Config::from_env()?;
    config.output = Some(output);
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().thread_name("backend").build()?;
    let server = runtime.block_on(Server::start(config))?;
    Ok((runtime, server))
}

/// The app also runs directly from Cargo, without a macOS application bundle.
#[cfg(target_os = "macos")]
fn set_dock_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let Some(main_thread) = MainThreadMarker::new() else { return };
    let data = NSData::with_bytes(include_bytes!("dock.png"));
    if let Some(icon) = NSImage::initWithData(NSImage::alloc(), &data) {
        let app = NSApplication::sharedApplication(main_thread);
        // SAFETY: AppKit requires a non-nil image and main-thread access.
        unsafe { app.setApplicationIconImage(Some(&icon)) };
    }
}

fn main() {
    // `Lichtsaal mcp` connects an assistant to the app that is already open.
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("mcp")) {
        if let Err(error) = lichtsaal_server::mcp::stdio() {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return;
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--benchmark-renderer")) {
        if let Err(error) = frames::benchmark() {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return;
    }
    #[cfg(target_os = "macos")]
    let restart = desktop::updates::mac::startup().unwrap_or_else(|e| {
        eprintln!("Lichtsaal update failed: {e:#}");
        std::process::exit(1);
    });
    pairing::prepare();
    board::prepare();
    // A file named on the command line may be relative to where the app was started.
    let file = std::env::args().nth(1).map(|file| match std::fs::canonicalize(&file) {
        Ok(path) => path.to_string_lossy().into_owned(),
        Err(_) => file,
    });
    #[cfg(target_os = "macos")]
    let file = file.filter(|_| restart.is_none());
    let player = Player::new().and_then(|player| {
        let _ = player.prefer_audio(&platform::system_language());
        player.enable_video(|| {})?;
        Ok(player)
    });
    let (player, mut notice) = match player {
        Ok(player) => (Some(player), None),
        Err(problem) => (None, Some(format!("The player could not start: {problem}"))),
    };
    let mut backend = None;
    let mut pairing_url = None;
    let output: Arc<dyn gateway::VideoOutput> = match &player {
        Some(player) => Arc::new(output::Screen(player.clone())),
        None => Arc::new(output::Broken(notice.clone().unwrap_or_default())),
    };
    match start_backend(output) {
        Ok((runtime, server)) => {
            // Looked up again while the app runs, because the network changes.
            let (addr, code) = (server.addr, server.pairing.remote.clone());
            pairing_url = Some(Arc::new(move || {
                let url = lichtsaal_server::network::addresses(addr).into_iter().next()?;
                Some(format!("{url}/#pair={code}"))
            }) as player_view::PairingUrl);
            backend = Some((runtime, server));
        }
        Err(problem) => notice = Some(format!("{problem:#}")),
    }
    if let (Some(player), Some(file)) = (&player, &file)
        && let Err(problem) = player.play(file, None, 0.0, None)
    {
        notice = Some(problem.to_string());
    }

    let scene = backend.as_ref().map(|(runtime, server)| browse::start(runtime, server));
    let desktop = backend
        .as_ref()
        .and_then(|(runtime, server)| desktop::Services::new(runtime, server));
    #[cfg(target_os = "macos")]
    let (desktop, restart) = {
        let mut desktop = desktop;
        let restart = restart.map(|(session, pipe)| {
            let Some(services) = desktop.as_mut() else {
                eprintln!("Could not start the updated backend: {notice:?}");
                std::process::exit(1);
            };
            let window = session.window();
            services.restart = Some(session);
            (window, pipe)
        });
        (desktop, restart)
    };
    application().run(move |cx: &mut App| {
        #[cfg(target_os = "macos")]
        set_dock_icon();
        board::fonts(cx);
        let bounds = Bounds::centered(None, size(px(1120.0), px(680.0)), cx);
        let window_bounds = WindowBounds::Windowed(bounds);
        #[cfg(target_os = "macos")]
        let window_bounds = restart.as_ref().map_or(window_bounds, |r| r.0);
        let (player, notice, pairing_url) = (player.clone(), notice.clone(), pairing_url.clone());
        cx.open_window(
            WindowOptions { window_bounds: Some(window_bounds), ..Default::default() },
            move |window, cx| {
                window.set_window_title("Lichtsaal");
                let view = cx.new(|cx| player_view::PlayerView::new(player, notice, pairing_url, scene, desktop, cx));
                window.focus(&view.read(cx).focus.clone(), cx);
                #[cfg(target_os = "macos")]
                if let Some((_, pipe)) = restart {
                    window.on_next_frame(move |_, _| desktop::updates::mac::acknowledge(pipe));
                }
                view
            },
        )
        .detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        cx.on_app_quit(move |_| {
            if let Some((runtime, server)) = backend.take() {
                runtime.block_on(async {
                    if tokio::time::timeout(std::time::Duration::from_secs(5), server.shutdown()).await.is_err() {
                        eprintln!("Timed out while stopping the backend");
                    }
                });
                runtime.shutdown_timeout(std::time::Duration::from_secs(2));
            }
            async {}
        })
        .detach();
        cx.activate(true);
    });
}
