//! Native app: the built-in player window with the whole backend running inside it.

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
fn start_backend(player: Player) -> anyhow::Result<(tokio::runtime::Runtime, Server)> {
    let mut config = Config::from_env()?;
    config.output = Some(Arc::new(output::Screen(player)));
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().thread_name("backend").build()?;
    let server = runtime.block_on(Server::start(config))?;
    Ok((runtime, server))
}

/// This computer's address on the local network, so a phone can reach it.
fn lan_address() -> String {
    // Connecting a UDP socket sends nothing; it only makes the system pick the outgoing interface.
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect("192.0.2.1:9")?;
            socket.local_addr()
        })
        .ok()
        .filter(|address| !address.ip().is_loopback() && !address.ip().is_unspecified())
        .map(|address| address.ip().to_string())
        .unwrap_or_else(|| "localhost".into())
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
    pairing::prepare();
    // A file named on the command line may be relative to where the app was started.
    let file = std::env::args().nth(1).map(|file| match std::fs::canonicalize(&file) {
        Ok(path) => path.to_string_lossy().into_owned(),
        Err(_) => file,
    });
    let player = Player::new().and_then(|player| {
        player.enable_video(|| {})?;
        Ok(player)
    });
    let (player, mut notice) = match player {
        Ok(player) => (Some(player), None),
        Err(problem) => (None, Some(format!("The player could not start: {problem}"))),
    };
    let mut backend = None;
    let mut address = None;
    let mut codes = None;
    if let Some(player) = &player {
        match start_backend(player.clone()) {
            Ok((runtime, server)) => {
                let host = if server.addr.ip().is_unspecified() {
                    lan_address()
                } else if server.addr.is_ipv6() {
                    format!("[{}]", server.addr.ip())
                } else {
                    server.addr.ip().to_string()
                };
                address = Some(format!("http://{host}:{}", server.addr.port()));
                codes = Some((server.pairing.remote.clone(), server.pairing.admin.clone()));
                backend = Some((runtime, server));
            }
            Err(problem) => notice = Some(format!("{problem:#}")),
        }
        if let Some(file) = &file
            && let Err(problem) = player.play(file, None, 0.0, None)
        {
            notice = Some(problem.to_string());
        }
    }

    let scene = backend.as_ref().map(|(runtime, server)| browse::start(runtime, server));
    let desktop = backend
        .as_ref()
        .and_then(|(runtime, server)| desktop::Services::new(runtime, server));
    application().run(move |cx: &mut App| {
        #[cfg(target_os = "macos")]
        set_dock_icon();
        let bounds = Bounds::centered(None, size(px(1120.0), px(680.0)), cx);
        let (player, notice, address) = (player.clone(), notice.clone(), address.clone());
        cx.open_window(
            WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
            move |window, cx| {
                window.set_window_title("Lichtsaal");
                let view = cx.new(|cx| player_view::PlayerView::new(player, notice, address, codes, scene, desktop, cx));
                window.focus(&view.read(cx).focus.clone(), cx);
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
