//! Window-local browsing. Keep the page and scroll position alive behind mpv.
mod form;
mod languages;
mod model;
mod nav;
mod scroll;
mod setup;
mod view;
pub(crate) mod updates;
use form::Form;
use scroll::Scroll;

use gateway::FolderKind;
use gpui::{Context, EventEmitter, KeyDownEvent, PathPromptOptions, RenderImage};
use lichtsaal_server::{DesktopApi, FolderEdit, Server};
use model::*;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{runtime::Handle, task::AbortHandle};

pub struct Services {
    #[cfg(target_os = "macos")]
    pub(crate) restart: Option<updates::mac::Session>,
    runtime: Handle,
    addr: std::net::SocketAddr,
    owner_code: String,
    gateway: gateway::Gateway,
    api: DesktopApi,
    player: Arc<dyn gateway::Player>,
}
impl Services {
    pub fn starts_in_desktop(&self) -> bool {
        let preferences = self.api.preferences();
        // A first launch opens on the projector, the app's main feature,
        // unless TV mode is switched off for plain desktop use.
        preferences["tvMode"] == false || preferences["desktop"] == true
    }
    pub fn new(runtime: &tokio::runtime::Runtime, server: &Server) -> Option<Self> {
        Some(Self {
            #[cfg(target_os = "macos")]
            restart: None,
            runtime: runtime.handle().clone(),
            addr: server.addr,
            owner_code: server.pairing.admin.clone(),
            gateway: server.playback_gateway(),
            api: server.desktop.clone()?,
            player: server.artwork_player(),
        })
    }
}

pub enum Event {
    Theatre,
    Watch,
    Open(PathBuf),
    Error(String),
}
impl EventEmitter<Event> for Desktop {}

struct Location {
    page: Page,
    query: String,
    continuation: String,
    offset: usize,
    unwatched: bool,
    scroll: Scroll,
    rail: Scroll,
    /// The control that had focus when this page was left.
    focused: Option<usize>,
}
impl Location {
    fn new(page: Page) -> Self {
        Self {
            page,
            query: String::new(),
            continuation: String::new(),
            offset: 0,
            unwatched: false,
            scroll: Scroll::default(),
            rail: Scroll::default(),
            focused: None,
        }
    }
}

#[derive(Clone)]
enum After {
    Refresh,
    Test,
    Saved,
    Queued,
    Watch,
    Activity,
    /// Open the releases found for this request.
    Releases(String),
}
#[derive(Clone)]
enum Action {
    Open(Page),
    Back,
    Refresh,
    Search,
    Submit,
    Clear,
    Filter,
    More,
    Offset(usize),
    File,
    Setup(Option<&'static str>),
    ToggleOwnerCode,
    Finish,
    Pref(&'static str, Value),
    Guide(usize),
    Visit(&'static str),
    ImportVpn,
    Backup(bool),
    LibrarySettings,
    Diagnostics,
    UpdateYtDlp,
    CheckUpdate,
    InstallUpdate,
    Match(Option<String>),
    ChooseFolder(Option<FolderKind>),
    /// Show a folder in the system's file manager.
    Browse(PathBuf),
    EditFolder(FolderEdit),
    Theatre,
    Watch,
    Quality(&'static str),
    Form(Form),
    Field(usize),
    Close,
    Save(bool),
    Toggle,
    Forget,
    Send(&'static str, String, Value, After),
    Confirm(String, Box<Action>),
    Dismiss,
    CopyLink(String),
}
impl Action {
    /// Whether the action replaces what is on screen, so focus can't stay put.
    fn navigates(&self) -> bool {
        matches!(
            self,
            Action::Open(_)
                | Action::Back
                | Action::Submit
                | Action::Clear
                | Action::Filter
                | Action::Offset(_)
                | Action::Form(_)
                | Action::Close
                | Action::Watch
                | Action::Theatre
                | Action::File
                | Action::Match(_)
                | Action::Quality(_)
                | Action::LibrarySettings
                | Action::Send(_, _, _, After::Watch | After::Activity | After::Releases(_))
        )
    }
}
fn post(path: impl Into<String>, body: Value) -> Action {
    Action::Send("POST", path.into(), body, After::Refresh)
}
fn put(path: &str, body: Value) -> Action {
    Action::Send("PUT", path.into(), body, After::Refresh)
}
fn remove(path: impl Into<String>) -> Action {
    Action::Send("DELETE", path.into(), Value::Null, After::Refresh)
}
fn confirm(title: &str, action: Action) -> Action {
    Action::Confirm(title.to_owned(), Box::new(action))
}

/// A line in a menu.
struct Choice {
    name: gpui::SharedString,
    /// The current value of a setting carries a tick.
    checked: bool,
    action: Action,
}
impl Choice {
    fn new(name: impl Into<gpui::SharedString>, checked: bool, action: Action) -> Self {
        Self { name: name.into(), checked, action }
    }
}

struct Menu {
    /// What it opens beside: a control, or the point that was pressed.
    target: gpui::Bounds<gpui::Pixels>,
    items: Vec<Choice>,
    selected: Option<usize>,
    /// The control that opened it, which gets keyboard focus back.
    opener: Option<usize>,
    scroll: gpui::ScrollHandle,
}
impl Menu {
    fn select(&mut self, i: usize) {
        self.selected = Some(i);
        self.scroll.scroll_to_item(i);
    }
    /// The next item that starts with this letter, as in a system menu.
    fn find(&self, letter: &str) -> Option<usize> {
        let from = self.selected.map_or(0, |i| i + 1);
        let count = self.items.len();
        (0..count)
            .map(|i| (from + i) % count)
            .find(|&i| self.items[i].name.to_lowercase().starts_with(letter))
    }
}

/// Asynchronous results that can change layout without a user action.
/// A camera move uses one copy. Image pixels stay shared through Arc.
#[derive(Clone, Default)]
pub(crate) struct PageFrame {
    update_state: updates::State,
    unavailable: HashSet<String>,
    data: Value,
    images: HashMap<String, Arc<RenderImage>>,
    videos: VideoStatus,
    found: Value,
    looking: bool,
    loading: bool,
    busy: bool,
    message: String,
}

pub struct Desktop {
    live: PageFrame,
    #[cfg(target_os = "macos")]
    pub(crate) update_window: std::cell::Cell<(gpui::WindowBounds, bool)>,
    art_revision: u64,
    preparing_art: bool,
    diagnostics: crate::frames::Diagnostics,
    services: Services,
    welcome: bool,
    show_owner_code: bool,
    setup: Option<&'static str>,
    guide: Option<usize>,
    preferences: Value,
    focus: gpui::FocusHandle,
    location: Location,
    history: Vec<Location>,
    form: Option<Form>,
    form_scroll: Scroll,
    nav: nav::Nav,
    editing: bool,
    draft: String,
    selected: bool,
    cursor: usize,
    polling: bool,
    queue_pending: bool,
    queue_revision: u64,
    menu: Option<Menu>,
    confirm: Option<(String, Action)>,
    pub playing: bool,
    paging: bool,
    drag_from: Option<gpui::Point<gpui::Pixels>>,
    more_failed: Option<String>,
    generation: u64,
    request: Option<AbortHandle>,
    quality: &'static str,
    attempted: HashSet<String>,
    /// Artwork on its way, with a number that tells a repeated request from the first.
    art_jobs: HashMap<String, (u64, AbortHandle)>,
    art_slots: Arc<tokio::sync::Semaphore>,
    http: Option<reqwest::Client>,
}

impl Desktop {
    pub fn display_height(&self, height: u32) {
        self.services.gateway.display_height(height);
    }
    pub fn new(services: Services, focus: gpui::FocusHandle, diagnostics: crate::frames::Diagnostics) -> Self {
        let preferences = services.api.preferences();
        let welcome = preferences["welcomed"] != true;
        Self {
            diagnostics,
            live: PageFrame::default(),
            #[cfg(target_os = "macos")]
            update_window: Default::default(),
            art_revision: 0,
            preparing_art: false,
            preferences,
            welcome,
            show_owner_code: false,
            setup: None,
            guide: None,
            services,
            focus,
            location: Location::new(Page::Main(if welcome { Section::Settings } else { Section::Library })),
            history: vec![],
            form: None,
            form_scroll: Scroll::default(),
            nav: nav::Nav::default(),
            editing: false,
            draft: String::new(),
            selected: false,
            cursor: 0,
            polling: false,
            queue_pending: false,
            queue_revision: 0,
            menu: None,
            confirm: None,
            playing: false,
            paging: false,
            drag_from: None,
            more_failed: None,
            generation: 0,
            request: None,
            quality: "1080p",
            attempted: HashSet::new(),
            art_jobs: HashMap::new(),
            art_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(7))
                .build()
                .ok(),
        }
    }

    // Search once per visit to Settings, and again after the folders change.
    fn discover(&mut self, cx: &mut Context<Self>) {
        if self.live.looking || !self.live.found.is_null() {
            return;
        }
        self.live.looking = true;
        let api = self.services.api.clone();
        let task = self.services.runtime.spawn(async move { api.discover_folders().await });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                v.live.looking = false;
                v.live.found = match result {
                    Ok(Ok(found)) => found,
                    _ => json!({"items":[]}),
                };
                cx.notify();
            });
        })
        .detach();
    }

    // A phone can change the badges while we browse. Read only the local
    // snapshot, never re-fetch recommendations or comments to update them.
    fn read_badges(&mut self, cx: &mut Context<Self>) {
        let api = self.services.api.clone();
        self.queue_revision += 1;
        let revision = self.queue_revision;
        let task = self.services.runtime.spawn(async move { api.get("/api/queue").await });
        cx.spawn(async move |view, cx| {
            if let Ok(Ok(data)) = task.await {
                let _ = view.update(cx, |v, cx| {
                    if v.queue_revision == revision {
                        let next = VideoStatus::from_snapshot(&data);
                        if next != v.live.videos {
                            v.live.videos = next;
                            cx.notify();
                        }
                    }
                });
            }
        })
        .detach();
    }

    // Queue and Activity can change on a phone or a worker. Schedule a single
    // quiet read per render cycle. Hidden views do not schedule another poll.
    fn poll(&mut self, cx: &mut Context<Self>) {
        if self.polling
            || (self.location.page.section() == Section::Settings && self.setup != Some("Downloads"))
            || !matches!(
                self.location.page.section(),
                Section::Queue | Section::Activity | Section::Youtube | Section::Settings
            )
        {
            return;
        }
        self.polling = true;
        let timer = cx.background_executor().timer(Duration::from_secs(3));
        cx.spawn(async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |v, cx| {
                v.polling = false;
                if v.location.page.section() == Section::Youtube {
                    v.read_badges(cx);
                    cx.notify();
                    return;
                }
                if matches!(v.location.page, Page::Main(Section::Settings)) && v.setup == Some("Downloads") {
                    let api = v.services.api.clone();
                    let task = v
                        .services
                        .runtime
                        .spawn(async move { api.get("/api/vpn/status").await });
                    cx.spawn(async move |view, cx| {
                        let result = task.await;
                        let _ = view.update(cx, |v, cx| {
                            if matches!(v.location.page, Page::Main(Section::Settings))
                                && !v.live.data.is_null()
                                && let Ok(Ok(status)) = result
                            {
                                v.live.data["vpn"] = status;
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                    return;
                }
                if !matches!(v.location.page, Page::Main(Section::Queue | Section::Activity)) {
                    return;
                }
                if !v.live.loading && !v.live.busy && v.confirm.is_none() {
                    v.read_page(true, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.location.page.section() == Section::Youtube {
            self.read_badges(cx);
        }
        self.read_page(false, cx);
    }

    fn read_page(&mut self, quiet: bool, cx: &mut Context<Self>) {
        if let Some(task) = self.request.take() {
            task.abort();
        }
        self.generation += 1;
        let generation = self.generation;
        self.live.loading = !quiet;
        if !quiet {
            self.live.message.clear();
        }
        if matches!(self.location.page, Page::Main(Section::Settings)) {
            self.discover(cx);
        }
        let loc = &self.location;
        let (page, query, next) = (loc.page.clone(), loc.query.clone(), loc.continuation.clone());
        let api = self.services.api.clone();
        let addr = self.services.addr;
        let task = self.services.runtime.spawn(async move {
            let mut data = load(&api, &page, &query, &next).await?;
            if matches!(page, Page::Main(Section::Settings)) {
                data["addresses"] = json!(lichtsaal_server::network::addresses(addr));
            }
            Ok::<_, anyhow::Error>(data)
        });
        self.request = Some(task.abort_handle());
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                if v.generation != generation {
                    return;
                }
                v.live.loading = false;
                match result {
                    Ok(Ok(data)) => v.live.data = data,
                    Ok(Err(err)) => v.live.message = err.to_string(),
                    Err(err) => v.live.message = err.to_string(),
                }
                cx.notify();
            });
        })
        .detach();
        if !quiet {
            cx.notify();
        }
    }

    fn navigate(&mut self, to: Location, cx: &mut Context<Self>) {
        self.menu = None;
        self.form = None;
        self.confirm = None;
        self.blur();
        self.draft = to.query.clone();
        self.nav.reset();
        self.nav.restore.set(to.focused);
        self.show_owner_code = false;
        self.location = to;
        self.live.data = Value::Null;
        self.more_failed = None;
        if !matches!(self.location.page, Page::Main(Section::Settings)) {
            self.live.found = Value::Null;
        }
        self.refresh(cx);
    }
    pub fn playback_changed(&mut self, playing: bool, cx: &mut Context<Self>) {
        self.show_owner_code = false;
        self.playing = playing;
        self.menu = None;
        if self.location.page.section() == Section::Youtube {
            self.read_badges(cx);
        }
        if !playing && matches!(self.location.page, Page::Main(Section::Tracks)) {
            self.act(Action::Back, cx);
        } else if !playing && (self.location.page.section().library() || self.location.page.section() == Section::Queue)
        {
            self.refresh(cx);
        }
        cx.notify();
    }

    pub fn browse(&mut self, cx: &mut Context<Self>) {
        self.preparing_art = false;
        if self.location.page.section() == Section::Youtube {
            self.read_badges(cx);
        }
        if matches!(self.location.page, Page::Main(Section::Tracks)) {
            self.act(Action::Back, cx);
        } else if self.live.data.is_null()
            || self.location.page.section().library()
            || matches!(
                self.location.page,
                Page::Main(Section::Settings | Section::Queue | Section::Activity)
            )
        {
            self.refresh(cx);
        }
    }

    /// Playback options shown over the running film instead of as a page.
    pub fn overlay(&self) -> bool {
        self.playing && matches!(self.location.page, Page::Main(Section::Tracks))
    }
    pub fn tracks(&mut self, cx: &mut Context<Self>) {
        if matches!(self.location.page, Page::Main(Section::Tracks)) {
            self.refresh(cx);
            return;
        }
        self.act(Action::Open(Page::Main(Section::Tracks)), cx);
    }
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        let api = self.services.api.clone();
        let task = self
            .services
            .runtime
            .spawn(async move { api.request("POST", "/api/kodi/input", json!({"action":"stop"})).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Err(e)) = task.await {
                let _ = this.update(cx, |_, cx| cx.emit(Event::Error(e.to_string())));
            }
        })
        .detach();
    }

    fn send(&mut self, method: &'static str, path: String, body: Value, after: After, cx: &mut Context<Self>) {
        let queue = matches!(after, After::Queued);
        if self.live.busy || (queue && self.queue_pending) {
            return;
        }
        // Avoid inserting a loading row and shifting the grid under the pointer.
        if queue {
            self.queue_pending = true;
        } else {
            self.live.busy = true;
        }
        self.live.message.clear();
        let generation = self.generation;
        let api = self.services.api.clone();
        let task = self
            .services
            .runtime
            .spawn(async move { api.request(method, &path, body).await });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                if queue {
                    v.queue_pending = false;
                } else {
                    v.live.busy = false;
                }
                match result {
                    Ok(Ok(data)) => match after {
                        After::Test => {
                            v.live.message = if data["healthy"] == false {
                                format!("Test failed. {}", text(&data, "error"))
                            } else {
                                "Connection successful".into()
                            }
                        }
                        After::Saved if generation == v.generation => {
                            v.close_form();
                            v.refresh(cx);
                        }
                        After::Watch => cx.emit(Event::Watch),
                        After::Queued => {
                            v.queue_revision += 1;
                            v.live.videos = VideoStatus::from_snapshot(&data);
                            if matches!(v.location.page, Page::Main(Section::Queue)) {
                                v.live.data = data;
                            }
                        }
                        After::Activity if generation == v.generation => {
                            v.act(Action::Open(Page::Main(Section::Activity)), cx)
                        }
                        After::Releases(id) if generation == v.generation => {
                            v.act(Action::Open(Page::Releases(id)), cx)
                        }
                        After::Refresh if generation == v.generation => v.refresh(cx),
                        _ => {}
                    },
                    Ok(Err(e)) => v.live.message = e.to_string(),
                    Err(e) => v.live.message = e.to_string(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether this computer also drives a TV. Off, the app is a plain desktop browser.
    fn tv_mode(&self) -> bool {
        self.preferences["tvMode"] != false
    }

    /// The token for the next page of a YouTube list, unless it already failed.
    fn next_page(&self) -> Option<String> {
        let token = self.live.data["nextOffset"]
            .as_u64()
            .map(|n| n.to_string())
            .or_else(|| self.live.data["nextPageToken"].as_str().map(str::to_string))
            .filter(|t| !t.is_empty())?;
        (self.more_failed.as_deref() != Some(token.as_str())).then_some(token)
    }

    /// Append the next page of YouTube results in place, for endless scrolling.
    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.paging || self.live.loading {
            return;
        }
        let Some(token) = self.next_page() else { return };
        self.paging = true;
        let generation = self.generation;
        let api = self.services.api.clone();
        let (page, query) = (self.location.page.clone(), self.location.query.clone());
        let next = token.clone();
        let task = self
            .services
            .runtime
            .spawn(async move { load(&api, &page, &query, &next).await });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                v.paging = false;
                if v.generation != generation {
                    return;
                }
                match result {
                    Ok(Ok(more)) => {
                        let mut seen: HashSet<String> =
                            list(&v.live.data["items"]).iter().map(|i| i["id"].to_string()).collect();
                        let fresh: Vec<Value> = list(&more["items"])
                            .iter()
                            .filter(|i| seen.insert(i["id"].to_string()))
                            .cloned()
                            .collect();
                        if let Some(items) = v.live.data["items"].as_array_mut() {
                            items.extend(fresh);
                        }
                        v.live.data["nextOffset"] = more["nextOffset"].clone();
                        v.live.data["nextPageToken"] = more["nextPageToken"].clone();
                    }
                    Ok(Err(e)) => {
                        v.more_failed = Some(token);
                        v.live.message = e.to_string();
                    }
                    Err(e) => {
                        v.more_failed = Some(token);
                        v.live.message = e.to_string();
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn blur(&mut self) {
        self.editing = false;
        self.selected = false;
    }

    fn close_form(&mut self) {
        self.form = None;
        self.blur();
        self.draft = self.location.query.clone();
        self.live.message.clear();
    }
    fn focus_field(&mut self, i: usize) {
        if let Some(form) = self.form.as_mut() {
            form.active = i;
            self.editing = true;
            self.draft = form.fields[i].1.clone();
            self.selected = !self.draft.is_empty();
            self.cursor = self.draft.len();
        }
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        self.menu = None;
        self.confirm = None;
        self.show_owner_code = matches!(action, Action::ToggleOwnerCode) && !self.show_owner_code;
        match action {
            Action::ToggleOwnerCode => {}
            Action::Open(page) => {
                let mut old = std::mem::replace(&mut self.location, Location::new(page.clone()));
                old.focused = self.nav.focused.get();
                if matches!(page,Page::Main(s) if s!=Section::Tracks) {
                    self.history.clear();
                } else {
                    self.history.push(old);
                }
                self.navigate(Location::new(page), cx);
            }
            Action::Back => {
                // Playback options belong to the film: Back returns to it.
                let from_tracks = matches!(self.location.page, Page::Main(Section::Tracks));
                if let Some(previous) = self.history.pop() {
                    self.navigate(previous, cx);
                }
                if from_tracks && self.playing {
                    cx.emit(Event::Watch);
                }
            }
            Action::Refresh => self.refresh(cx),
            Action::Search => {
                self.editing = true;
                self.cursor = self.draft.len();
                self.selected = false;
            }
            Action::Submit | Action::Clear => {
                if matches!(action, Action::Clear) {
                    self.draft.clear();
                }
                let mut to = Location::new(self.location.page.clone());
                to.query = self.draft.trim().to_owned();
                to.unwatched = self.location.unwatched;
                if to.page.section().library() {
                    self.location = to;
                    self.blur();
                } else {
                    self.navigate(to, cx);
                }
            }
            Action::Filter => {
                self.location.unwatched = !self.location.unwatched;
                self.location.offset = 0;
                self.location.scroll = Scroll::default();
            }
            Action::Offset(n) => {
                self.location.offset = n;
                self.location.scroll = Scroll::default();
            }
            Action::More => {
                self.more_failed = None;
                self.load_more(cx);
            }
            Action::ChooseFolder(kind) => {
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some(if kind.is_some() { "Add folder" } else { "Choose storage" }.into()),
                });
                cx.spawn(async move |view, cx| {
                    let result = paths.await;
                    let _ = view.update(cx, |v, cx| {
                        match result {
                            Ok(Ok(Some(paths))) => {
                                if let Some(path) = paths.into_iter().next() {
                                    match kind {
                                        Some(kind) => v.act(Action::EditFolder(FolderEdit::Add(kind, path)), cx),
                                        None => v.act(confirm(
                                            "Change storage on restart? Existing files stay in the old folder and leave the library.",
                                            Action::EditFolder(FolderEdit::Storage(path)),
                                        ), cx),
                                    }
                                }
                            }
                            Ok(Ok(None)) => {}
                            _ => v.live.message = "Couldn’t open the folder picker.".into(),
                        }
                        cx.notify();
                    });
                }).detach();
            }
            Action::EditFolder(edit) => {
                if self.live.busy {
                    return;
                }
                self.live.busy = true;
                self.live.message.clear();
                let api = self.services.api.clone();
                let task = self.services.runtime.spawn(async move { api.edit_folder(edit).await });
                cx.spawn(async move |view, cx| {
                    let result = task.await;
                    let _ = view.update(cx, |v, cx| {
                        v.live.busy = false;
                        match result {
                            Ok(Ok(())) => {
                                v.live.found = Value::Null;
                                v.refresh(cx)
                            }
                            Ok(Err(e)) => v.live.message = e.to_string(),
                            Err(e) => v.live.message = e.to_string(),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Action::Setup(key) => {
                if self.form.is_some() {
                    self.close_form();
                }
                self.setup = key;
                self.location.scroll = Scroll::default();
            }
            Action::Guide(index) => {
                self.guide = if self.guide == Some(index) { None } else { Some(index) };
            }
            Action::Visit(url) => cx.open_url(url),
            Action::Browse(folder) => cx.open_with_system(&folder),
            Action::ImportVpn => self.import_vpn(cx),
            Action::Backup(restore) => self.backup(restore, cx),
            Action::LibrarySettings => {
                self.setup = Some("Library");
                self.act(Action::Open(Page::Main(Section::Settings)), cx);
            }
            Action::CheckUpdate => self.check_update(cx),
            Action::InstallUpdate => self.install_update(cx),
            Action::UpdateYtDlp => {
                let Some(updates) = self.services.api.yt_dlp_updates() else { return };
                if self.live.busy {
                    return;
                }
                self.live.busy = true;
                self.live.message = "Checking for a newer yt-dlp…".into();
                let task = self.services.runtime.spawn(async move { updates.check().await });
                cx.spawn(async move |view, cx| {
                    let result = task.await;
                    let _ = view.update(cx, |v, cx| {
                        v.live.busy = false;
                        v.live.message = match result {
                            Ok(Ok(version)) => format!("yt-dlp {version} is the latest tested version."),
                            Ok(Err(e)) => format!("{e:#}"),
                            Err(e) => e.to_string(),
                        };
                        v.refresh(cx);
                        cx.notify();
                    });
                })
                .detach();
            }
            Action::Diagnostics => {
                let snapshot = json!({
                    "os":std::env::consts::OS, "lastPlayback": self.diagnostics.snapshot(),
                    "lichtsaal": env!("CARGO_PKG_VERSION"), "architecture":std::env::consts::ARCH,
                    "ytDlp":self.live.data["ytDlp"]["active"],
                    "player":self.live.data["player"],"vpn":self.live.data["vpn"]["phase"],
                    "folders":list(&self.live.data["folders"]["sources"]).len(),
                    "offlineFolders":list(&self.live.data["folders"]["sources"]).iter().filter(|s|s["online"]==false).count(),
                    "managedOnline":self.live.data["folders"]["managedOnline"],
                    "sourcesEnabled":list(&self.live.data["sources"]["items"]).iter().filter(|s|s["enabled"]==true).count()
                });
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(snapshot.to_string()));
                self.live.message = "Copied system and playback diagnostics without media titles or paths.".into();
            }
            Action::Match(tag) => {
                let Page::Match(movie, id) = self.location.page else {
                    return;
                };
                if self.live.busy {
                    return;
                }
                self.live.busy = true;
                let api = self.services.api.clone();
                let generation = self.generation;
                let task = self
                    .services
                    .runtime
                    .spawn(async move { api.fix_match(movie, id, tag).await });
                cx.spawn(async move |view, cx| {
                    let result = task.await;
                    let _ = view.update(cx, |v, cx| {
                        v.live.busy = false;
                        if generation == v.generation {
                            match result {
                                Ok(Ok(())) => v.act(Action::Back, cx),
                                Ok(Err(e)) => v.live.message = e.to_string(),
                                Err(e) => v.live.message = e.to_string(),
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Action::Pref(key, value) => match self.services.api.preference(key, value.clone()) {
                Ok(()) => {
                    if key == "tvMode" && value == false {
                        self.remember_mode(true);
                    }
                    self.preferences[key] = value;
                    if key == "autoUpdate" && self.preferences[key] == true { self.check_update(cx); }
                    if key == "autoMatch" {
                        self.act(post("/api/kodi/scan", Value::Null), cx);
                    }
                }
                Err(e) => self.live.message = e.to_string(),
            },
            Action::Finish => {
                if let Err(e) = self.services.api.preference("welcomed", json!(true)) {
                    self.live.message = e.to_string();
                } else {
                    self.welcome = false;
                    self.setup = None;
                    self.remember_mode(true);
                    self.act(Action::Open(Page::Main(Section::Library)), cx);
                }
            }
            Action::File => {
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Play".into()),
                });
                let api = self.services.api.clone();
                let runtime = self.services.runtime.clone();
                cx.spawn(async move |view, cx| {
                    if let Ok(Ok(Some(files))) = paths.await
                        && let Some(file) = files.into_iter().next()
                    {
                        // Close the previous library/YouTube session before mpv replaces its file.
                        // A file picked on this Mac must never be sent to a different player.
                        let ready = runtime
                            .spawn(async move {
                                anyhow::ensure!(
                                    api.get("/api/player").await?["player"] == "builtin",
                                    "Choose the built-in player in Settings before opening a file."
                                );
                                api.request("POST", "/api/kodi/input", json!({"action":"stop"})).await
                            })
                            .await;
                        let _ = view.update(cx, |v, cx| {
                            match ready {
                                Ok(Ok(_)) => cx.emit(Event::Open(file)),
                                Ok(Err(e)) => v.live.message = e.to_string(),
                                Err(e) => v.live.message = e.to_string(),
                            }
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Action::Watch => cx.emit(Event::Watch),
            Action::Theatre if !self.tv_mode() => {}
            Action::Theatre => {
                self.remember_mode(false);
                self.close_form();
                cx.emit(Event::Theatre);
            }
            Action::Quality(q) => self.quality = q,
            Action::Confirm(label, action) => self.confirm = Some((label, *action)),
            Action::Dismiss => self.live.message.clear(),
            Action::CopyLink(id) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(format!("https://youtu.be/{id}")))
            }
            Action::Form(form) => {
                self.form_scroll = Scroll::default();
                self.form = Some(form);
                self.live.message.clear();
                self.focus_field(0);
            }
            Action::Field(i) => self.focus_field(i),
            Action::Close => self.close_form(),
            Action::Toggle => {
                if let Some(form) = &mut self.form {
                    form.enabled = !form.enabled;
                }
            }
            Action::Save(test) => {
                if let Some(form) = &self.form {
                    let (method, path, body) = form.payload(test);
                    self.send(method, path, body, if test { After::Test } else { After::Saved }, cx);
                }
            }
            Action::Forget => {
                let api = self.services.api.clone();
                let task = self.services.runtime.spawn(async move { api.forget_all().await });
                cx.spawn(async move |view, cx| {
                    let result = task.await;
                    let _ = view.update(cx, |v, cx| {
                        v.live.message = if matches!(result, Ok(Ok(()))) {
                            "All paired devices removed."
                        } else {
                            "Could not remove devices."
                        }
                        .into();
                        cx.notify();
                    });
                })
                .detach();
            }
            Action::Send(method, path, body, after) => self.send(method, path, body, after, cx),
        }
        cx.notify();
    }

    /// Move keyboard focus to the nearest control in a direction and scroll it into view.
    fn step(&mut self, direction: nav::Direction, window: &mut gpui::Window, cx: &mut Context<Self>) -> bool {
        let pane = if self.form.is_some() {
            &self.form_scroll
        } else {
            &self.location.scroll
        };
        let next = {
            let stops = self.nav.stops.borrow();
            match self.nav.current(window) {
                Some(i) => nav::nearest(&stops, i, direction),
                None => nav::first(&stops, pane.bounds()),
            }
        };
        let Some(n) = next else { return false };
        let Some(stop) = self.nav.stops.borrow().get(n).cloned().flatten() else {
            return false;
        };
        let Some(bounds) = stop.bounds else { return false };
        match stop.zone {
            nav::Zone::Rail => {
                self.location.rail.reveal(bounds, true);
                pane.reveal(bounds, false);
            }
            nav::Zone::Content => pane.reveal(bounds, false),
            nav::Zone::Chrome | nav::Zone::Side => {}
        }
        let Some(handle) = self.nav.get(n) else { return false };
        window.focus(&handle, cx);
        cx.notify();
        true
    }

    /// Kodi's keys for the focused title: I for its details, C for its options.
    fn card_key(&mut self, key: &str, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(i) = self.nav.current(window) else { return };
        let Some(stop) = self.nav.stops.borrow().get(i).cloned().flatten() else {
            return;
        };
        let (Some(item), Some(bounds)) = (stop.item, stop.bounds) else { return };
        let section = self.location.page.section();
        let video = !item["channelId"].is_null() || section == Section::Youtube;
        match key {
            "i" => {
                let page = if video { Page::Video(item) } else { details(section, &item) };
                window.focus(&self.focus, cx);
                self.act(Action::Open(page), cx);
            }
            "c" if video => self.open_menu(&item, bounds.bottom_left(), true, window, cx),
            _ => {}
        }
    }

    pub fn key(&mut self, event: &KeyDownEvent, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let key = stroke.key.as_str();
        // Windows reports AltGr as Ctrl+Alt. "@" on a German keyboard is text.
        let command = !event.prefer_character_input && (stroke.modifiers.platform || stroke.modifiers.control);
        if let Some(menu) = &mut self.menu {
            let count = menu.items.len();
            match key {
                "up" | "down" | "tab" => {
                    let back = key == "up" || (key == "tab" && stroke.modifiers.shift);
                    menu.select(if back {
                        (menu.selected.unwrap_or(0) + count - 1) % count
                    } else {
                        menu.selected.map_or(0, |i| (i + 1) % count)
                    });
                }
                _ if menu.opener.is_some() && !command && key.len() == 1 => {
                    if let Some(i) = menu.find(key) {
                        menu.select(i);
                    }
                }
                _ => {
                    let chosen = menu.selected.filter(|_| matches!(key, "enter" | "space"));
                    let action = chosen.map(|i| menu.items[i].action.clone());
                    // A form or another page takes the focus with it.
                    let opener = menu.opener.filter(|_| !action.as_ref().is_some_and(Action::navigates));
                    self.menu = None;
                    if let Some(action) = action {
                        self.act(action, cx);
                    }
                    if let Some(handle) = opener.and_then(|id| self.nav.get(id)) {
                        window.focus(&handle, cx);
                    }
                }
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if command && self.form.is_none() {
            let action = match key {
                "1" => Some(Action::Open(Page::Main(Section::Library))),
                "2" => Some(Action::Open(Page::Main(Section::Movies))),
                "3" => Some(Action::Open(Page::Main(Section::Shows))),
                "4" => Some(Action::Open(Page::Main(Section::Youtube))),
                "5" => Some(Action::Open(Page::Main(Section::Queue))),
                "6" => Some(Action::Open(Page::Main(Section::Films))),
                "7" => Some(Action::Open(Page::Main(Section::Series))),
                "8" => Some(Action::Open(Page::Main(Section::Activity))),
                "," => Some(Action::Open(Page::Main(Section::Settings))),
                "o" => Some(Action::File),
                "r" => Some(Action::Refresh),
                "[" => Some(Action::Back),
                _ => None,
            };
            if let Some(action) = action {
                self.act(action, cx);
                return;
            }
        }
        if command && key == "s" && self.form.is_some() {
            self.act(Action::Save(false), cx);
            return;
        }
        if key == "tab"
            && !self.editing
            && let Some(form) = &self.form
        {
            window.focus(&self.focus, cx);
            self.focus_field(if stroke.modifiers.shift {
                form.fields.len() - 1
            } else {
                0
            });
            cx.stop_propagation();
        } else if key == "tab" && self.form.is_none() {
            self.blur();
            if stroke.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
        } else if key == "escape" {
            if self.confirm.take().is_none() {
                if self.form.is_some() {
                    self.close_form();
                } else if self.editing {
                    self.draft = self.location.query.clone();
                    self.blur();
                } else if !self.history.is_empty() {
                    self.act(Action::Back, cx);
                } else if self.playing {
                    cx.emit(Event::Watch);
                }
            }
        } else if command && key == "f" && matches!(self.location.page,Page::Main(s) if s.searchable()) {
            self.act(Action::Search, cx);
            self.selected = !self.draft.is_empty();
        } else if !self.editing
            && !command
            && let Some(direction) = nav::Direction::from_key(key)
        {
            if !self.step(direction, window, cx) && matches!(key, "up" | "down") {
                let scroll = if self.form.is_some() {
                    &self.form_scroll
                } else {
                    &self.location.scroll
                };
                scroll.key(key);
            }
            cx.stop_propagation();
        } else if !self.editing && !command && self.form.is_none() && key == "t" && self.tv_mode() {
            self.act(Action::Theatre, cx);
        } else if !self.editing && !command && self.form.is_none() && matches!(key, "c" | "i") {
            self.card_key(key, window, cx);
        } else if !self.editing && matches!(key, "up" | "down" | "pageup" | "pagedown" | "home" | "end") {
            let scroll = if self.form.is_some() {
                &self.form_scroll
            } else {
                &self.location.scroll
            };
            scroll.key(key);
        } else if self.editing {
            let insert = match (command, key) {
                (true, "a") => {
                    self.selected = !self.draft.is_empty();
                    None
                }
                (true, "c" | "x") if self.selected && !self.form.as_ref().is_some_and(|f| f.fields[f.active].2) => {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(self.draft.clone()));
                    (key == "x").then(String::new)
                }
                (true, "left" | "right") => {
                    self.cursor = if key == "left" { 0 } else { self.draft.len() };
                    self.selected = false;
                    None
                }
                (true, "v") => cx.read_from_clipboard().and_then(|c| c.text()),
                (true, _) => None,
                (_, "enter" | "tab") if self.form.is_some() => {
                    cx.stop_propagation();
                    let f = self.form.as_ref().unwrap();
                    let step = if stroke.modifiers.shift { f.fields.len() - 1 } else { 1 };
                    self.focus_field((f.active + step) % f.fields.len());
                    None
                }
                (_, "enter") => {
                    self.act(Action::Submit, cx);
                    return;
                }
                (_, "left" | "home") => {
                    self.cursor = if self.selected || key == "home" {
                        0
                    } else {
                        self.draft[..self.cursor]
                            .char_indices()
                            .next_back()
                            .map_or(0, |(i, _)| i)
                    };
                    self.selected = false;
                    None
                }
                (_, "right" | "end") => {
                    self.cursor = if self.selected || key == "end" {
                        self.draft.len()
                    } else {
                        self.cursor + self.draft[self.cursor..].chars().next().map_or(0, char::len_utf8)
                    };
                    self.selected = false;
                    None
                }
                (_, "backspace" | "delete") => Some(String::new()),
                (_, "space") => Some(" ".into()),
                _ => stroke.key_char.clone(),
            };
            if let Some(value) = insert {
                if self.selected {
                    self.draft.clear();
                    self.cursor = 0;
                    self.selected = false;
                } else if key == "backspace" && self.cursor > 0 {
                    let i = self.draft[..self.cursor].char_indices().next_back().unwrap().0;
                    self.draft.remove(i);
                    self.cursor = i;
                } else if key == "delete" && self.cursor < self.draft.len() {
                    self.draft.remove(self.cursor);
                }
                let multiline = self.form.as_ref().is_some_and(|f| f.kind == "wireguard");
                let limit: usize = if multiline { 65536 } else { 2048 };
                let value: String = value
                    .chars()
                    .filter(|c| !c.is_control() || (multiline && matches!(c, '\n' | '\t')))
                    .take(limit.saturating_sub(self.draft.chars().count()))
                    .collect();
                self.draft.insert_str(self.cursor, &value);
                self.cursor += value.len();
                if let Some(f) = &mut self.form {
                    f.fields[f.active].1 = self.draft.clone();
                }
            }
        }
        cx.notify();
    }
}
