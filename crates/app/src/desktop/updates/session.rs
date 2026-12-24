//! What a restarted app brings back, and the restart itself. How the app is
//! replaced is up to `restart`, which each system implements.
use super::{Installer, State, restart};
use crate::desktop::{Desktop, Location, model::Page};
use gpui::{Bounds, Context, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};

// Only navigation is handed over. Never serialize forms,
// passwords, pairing codes, or live API responses from Settings.
#[derive(Serialize, Deserialize)]
pub(super) struct Visit {
    page: Page,
    query: String,
    offset: usize,
    continuation: String,
    unwatched: bool,
    scroll: [f32; 2],
    rail: [f32; 2],
    focused: Option<usize>,
}

impl Visit {
    fn capture(loc: &Location) -> Self {
        Self {
            page: loc.page.clone(),
            query: loc.query.clone(),
            offset: loc.offset,
            continuation: loc.continuation.clone(),
            unwatched: loc.unwatched,
            scroll: loc.scroll.position(),
            rail: loc.rail.position(),
            focused: loc.focused,
        }
    }

    pub(super) fn location(self) -> Location {
        let mut loc = Location::new(self.page);
        loc.query = self.query;
        loc.offset = self.offset;
        loc.continuation = self.continuation;
        loc.unwatched = self.unwatched;
        loc.scroll.restore(self.scroll);
        loc.rail.restore(self.rail);
        loc.focused = self.focused;
        loc
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Session {
    pub(crate) desktop: bool,
    bounds: [f32; 4],
    fullscreen: bool,
    maximized: bool,
    tab: Option<String>,
    pub(super) current: Visit,
    pub(super) history: Vec<Visit>,
    pub(super) rolled_back: bool,
}

impl Session {
    pub(crate) fn window(&self) -> WindowBounds {
        let [x, y, w, h] = self.bounds;
        let bounds = Bounds::new(point(px(x), px(y)), size(px(w.max(400.)), px(h.max(300.))));
        if self.fullscreen {
            WindowBounds::Fullscreen(bounds)
        } else if self.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }
    }
}

impl Desktop {
    fn session(&self) -> Session {
        let (window, desktop) = self.update_window.get();
        let b = window.get_bounds();
        let mut current = Visit::capture(&self.location);
        current.focused = self.nav.focused.get();
        Session {
            desktop,
            bounds: [b.origin.x.into(), b.origin.y.into(), b.size.width.into(), b.size.height.into()],
            fullscreen: matches!(window, WindowBounds::Fullscreen(_)),
            maximized: matches!(window, WindowBounds::Maximized(_)),
            tab: self.setup.map(str::to_owned),
            current,
            history: self.history.iter().map(Visit::capture).collect(),
            rolled_back: false,
        }
    }

    pub(crate) fn restore_update_session(&mut self) {
        let Some(s) = self.services.restart.take() else { return };
        self.location = s.current.location();
        self.draft = self.location.query.clone();
        self.nav.restore.set(self.location.focused);
        self.history = s.history.into_iter().map(Visit::location).collect();
        self.setup = s.tab.as_deref().and_then(crate::desktop::view::settings_tab);
        self.live.update_state = if s.rolled_back { State::Restored } else { State::Current };
    }

    pub(crate) fn resume_pending_update(&mut self, cx: &mut Context<Self>) {
        if !self.playing
            && let State::Waiting(pkg) = &self.live.update_state
        {
            self.restart_update(pkg.clone(), cx);
        }
    }

    pub(in crate::desktop) fn restart_update(&mut self, pkg: Installer, cx: &mut Context<Self>) {
        if self.playing {
            self.live.update_state = State::Waiting(pkg);
            cx.notify();
            return;
        }
        self.live.update_state = State::Restarting;
        cx.notify();
        let copy = pkg.clone();
        let task = self.services.runtime.spawn_blocking(move || restart::prepare(&copy));
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |d, cx| {
                // A remote may have started playback while we were unpacking.
                if d.playing {
                    d.live.update_state = State::Waiting(pkg);
                } else if d.form.is_some() || d.editing || d.live.busy || d.confirm.is_some() {
                    d.live.update_state = State::Ready(pkg);
                } else if let Ok(Ok(handoff)) = result
                    && handoff.finish(&d.session()).is_ok()
                {
                    cx.quit();
                    return;
                } else {
                    d.live.update_state = State::RestartFailed;
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::desktop::model::Section;

    pub(in crate::desktop::updates) fn session() -> Session {
        let mut loc = Location::new(Page::Main(Section::Library));
        loc.query = "test query".into();
        loc.unwatched = true;
        loc.scroll.restore([0., -240.]);
        Session {
            desktop: true,
            bounds: [20., 80., 920., 720.],
            fullscreen: true,
            maximized: false,
            tab: None,
            current: Visit::capture(&loc),
            history: vec![Visit::capture(&Location::new(Page::Main(Section::Movies)))],
            rolled_back: false,
        }
    }
}
