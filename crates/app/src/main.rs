//! Native app: the built-in player window with the whole backend running inside it.

mod output;
mod player_view;

use std::sync::Arc;

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_platform::application;
use kodiyt_server::{Config, Server};
use player::Player;

/// Runs the backend on its own threads for the lifetime of the app.
fn start_backend(player: Player) -> anyhow::Result<u16> {
    let mut config = Config::from_env()?;
    config.output = Some(Arc::new(output::Screen(player)));
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().thread_name("backend").build()?;
    let server = runtime.block_on(Server::start(config))?;
    let port = server.addr.port();
    // Both live until the process exits.
    std::mem::forget(server);
    std::mem::forget(runtime);
    Ok(port)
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

fn main() {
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
    let mut address = None;
    if let Some(player) = &player {
        match start_backend(player.clone()) {
            Ok(port) => address = Some(format!("http://{}:{port}", lan_address())),
            Err(problem) => notice = Some(format!("{problem:#}")),
        }
        if let Some(file) = &file
            && let Err(problem) = player.play(file, None, 0.0, None)
        {
            notice = Some(problem.to_string());
        }
    }

    application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1120.0), px(680.0)), cx);
        let (player, notice, address) = (player.clone(), notice.clone(), address.clone());
        cx.open_window(WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() }, move |window, cx| {
            window.set_window_title("KodiYT");
            let view = cx.new(|cx| player_view::PlayerView::new(player, notice, address, cx));
            window.focus(&view.read(cx).focus.clone(), cx);
            view
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
