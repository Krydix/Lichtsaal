//! Native app entry point. For now: a player window for one file or stream.

mod player_view;

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_platform::application;

fn main() {
    let source = std::env::args().nth(1);
    application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1120.0), px(680.0)), cx);
        let source = source.clone();
        cx.open_window(WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() }, move |window, cx| {
            let view = cx.new(|cx| player_view::PlayerView::new(source.as_deref(), cx));
            window.focus(&view.read(cx).focus.clone(), cx);
            view
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
