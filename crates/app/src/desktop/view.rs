use super::*;
use crate::player_view::clock;
use Section::*;
use gpui::{Div, FontWeight, ObjectFit, Stateful, Window, div, img, prelude::*, px, relative, rgb, rgba, svg};
use std::cell::{Cell, RefCell};

mod settings;
mod videos;

const PAPER: u32 = 0xf5f3ed;
const MUTED: u32 = 0xa7a7a9;
const SURFACE: u32 = 0x262629;
fn row() -> Div {
    div().flex().items_center().gap_2().flex_none()
}
fn column() -> Div {
    div().flex().flex_col().gap_3().flex_none()
}
fn label(s: impl Into<String>) -> Div {
    div().text_size(px(13.)).text_color(rgb(MUTED)).child(s.into())
}
fn title(s: impl Into<String>) -> Div {
    div()
        .text_size(px(19.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(s.into())
}
fn spacer() -> Div {
    div().flex_1()
}
fn icon(path: &str) -> impl IntoElement {
    let source = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path d="{path}" fill="none" stroke="white" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
    );
    svg().data(source.as_bytes()).size(px(18.)).flex_none()
}
fn play(item: &Value, resume: bool) -> Action {
    Action::Send(
        "POST",
        "/api/kodi/play".into(),
        json!({"type":item["type"],"id":item["id"],"resume":resume}),
        After::Watch,
    )
}
fn youtube(item: &Value) -> Action {
    Action::Send("POST", "/api/playback/play".into(), item.clone(), After::Watch)
}
fn queue(item: &Value, next: bool) -> Action {
    let mut body = item.clone();
    body["playNext"] = json!(next);
    Action::Send("POST", "/api/queue".into(), body, After::Queued)
}
fn progress(item: &Value) -> f64 {
    item["progress"].as_f64().unwrap_or_default().clamp(0., 1.)
}

struct Ui<'a, 'b> {
    d: &'a Desktop,
    window: &'a Window,
    cx: &'a Context<'b, Desktop>,
    width: f32,
    id: Cell<usize>,
    artwork: RefCell<Vec<String>>,
}
impl Ui<'_, '_> {
    fn control(&self) -> Stateful<Div> {
        let id = self.id.get();
        self.id.set(id + 1);
        div()
            .id(("desktop", id))
            .tab_index(id as isize + 1)
            .focus_visible(|s| s.border_1().border_color(rgb(PAPER)))
    }

    fn click(&self, action: Action) -> Stateful<Div> {
        self.control()
            .cursor_pointer()
            .active(|s| s.opacity(0.65))
            .on_click(self.cx.listener(move |v, _, window, cx| {
                // Return typing and transport shortcuts to the window after activation.
                window.focus(&v.focus, cx);
                cx.stop_propagation();
                v.blur();
                v.act(action.clone(), cx);
            }))
    }
    fn field(&self, action: Action, display: String, caret: Option<usize>, secret: bool) -> Stateful<Div> {
        let selected = self.d.editing
            && self.d.selected
            && match action {
                Action::Field(i) => self.d.form.as_ref().is_some_and(|f| f.active == i),
                _ => self.d.form.is_none(),
            };
        let text = gpui::StyledText::new(display);
        let layout = text.layout().clone();
        self.control()
            .cursor_text()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(self.cx.listener(move |v, event: &gpui::ClickEvent, window, cx| {
                window.focus(&v.focus, cx);
                cx.stop_propagation();
                v.act(action.clone(), cx);
                if event.click_count() >= 2 {
                    v.selected = !v.draft.is_empty();
                } else if secret {
                    v.selected = false;
                } else if let Some(mut point) = event.mouse_position()
                    && !v.draft.is_empty()
                {
                    // Hit-test the actual glyphs. The displayed caret isn't part of the draft.
                    point.y = layout.bounds().center().y;
                    let index = layout.index_for_position(point).unwrap_or_else(|i| i);
                    let index = if caret.is_some_and(|at| index > at) {
                        index.saturating_sub('│'.len_utf8())
                    } else {
                        index
                    };
                    v.cursor = v.draft.floor_char_boundary(index.min(v.draft.len()));
                    v.selected = false;
                }
            }))
            .when(self.d.form.is_none(), |s| {
                s.child(icon("M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0 M15 15l6 6"))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(selected, |s| s.bg(rgb(0x455b77)))
                    .child(text),
            )
    }

    fn button(&self, s: impl Into<String>, action: Action) -> Stateful<Div> {
        self.click(action)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .h(px(31.))
            .px_3()
            .rounded_md()
            .bg(rgb(SURFACE))
            .hover(|s| s.bg(rgb(0x424246)))
            .child(s.into())
    }
    fn primary(&self, s: impl Into<String>, action: Action) -> Stateful<Div> {
        self.button(s, action)
            .text_color(rgb(0x151515))
            .bg(rgb(PAPER))
            .hover(|s| s.bg(rgb(0xd7d5cf)))
    }
    fn sidebar(&self, narrow: bool) -> Div {
        let mut nav = column()
            .gap_1()
            .px_3()
            .py_5()
            .w(px(if narrow { 156. } else { 194. }))
            .bg(rgb(0x19191b))
            .child(
                div()
                    .px_2()
                    .mb_4()
                    .font_family("Bodoni 72")
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(if narrow { 25. } else { 31. }))
                    .child("Lichtsaal"),
            );
        for (group, items) in [
            (
                "BROWSE",
                &[
                    (Library, "M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z"),
                    (Movies, "M3 4h18v16H3z M7 4v16 M17 4v16 M3 9h4 M3 15h4 M17 9h4 M17 15h4"),
                    (Shows, "M2 5h20v13H2z M8 21h8"),
                    (Youtube, "M2 5Q12 3 22 5v14Q12 21 2 19z M10 9l5 3-5 3z"),
                    (Queue, "M3 5h17 M3 11h10 M3 17h8 M16 12l6 4-6 4z"),
                ][..],
            ),
            (
                "REQUESTS",
                &[
                    (Films, "M3 5h18v14H3z M8 12h8 M12 8v8"),
                    (Series, "M3 8h18v13H3z M6 4h12 M9 14h6 M12 11v6"),
                    (Activity, "M2 12h5l3-9 4 18 3-9h5"),
                ][..],
            ),
            (
                "",
                &[(
                    Settings,
                    "M3 6h4 M11 6h10 M3 12h11 M18 12h3 M3 18h6 M13 18h8 M7 4h4v4H7z M14 10h4v4h-4z M9 16h4v4H9z",
                )][..],
            ),
        ] {
            if !group.is_empty() {
                nav = nav.child(
                    label(group)
                        .px_2()
                        .mt_2()
                        .mb_1()
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD),
                );
            }
            for &(s, path) in items {
                let active = self.d.location.page.section() == s;
                nav = nav.child(
                    self.click(Action::Open(Page::Main(s)))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .h(px(34.))
                        .rounded_md()
                        .text_color(rgb(if active { PAPER } else { 0xc6c6c8 }))
                        .when(active, |d| d.bg(rgb(0x39393c)))
                        .hover(|s| s.bg(rgb(0x343436)))
                        .child(icon(path))
                        .child(s.title())
                        .when(s == Settings && matches!(self.d.update_state, updates::State::Available(_) | updates::State::Ready(_)),
                            |item| item.child(label("↑").text_color(rgb(PAPER)))),
                );
            }
        }
        nav.child(spacer())
            .child(self.button("Open file…", Action::File))
            .child(self.button("TV mode", Action::Theatre))
    }
    fn picture(&self, item: &Value, w: f32, h: f32) -> Div {
        let src = art(item);
        let mut tile = div()
            .flex_none()
            .relative()
            .w(px(w))
            .h(px(h))
            .rounded_lg()
            .overflow_hidden()
            .bg(rgb(0x232327))
            .flex()
            .justify_center()
            .items_center();
        if !src.is_empty() {
            self.artwork.borrow_mut().push(src.to_owned());
        }
        tile = if let Some(image) = self.d.images.get(src) {
            tile.child(img(image.clone()).size_full().object_fit(ObjectFit::Cover))
        } else {
            tile.child(
                div()
                    .px_3()
                    .text_center()
                    .font_family("Bodoni 72")
                    .text_size(px(21.))
                    .text_color(rgb(0xbfbdb8))
                    .child(text(item, "title").chars().take(50).collect::<String>()),
            )
        };
        let watched = item["watched"] == true;
        let duration = item["duration"].as_f64().unwrap_or_default();
        if item["offline"] == true || watched || duration > 0. {
            tile = tile.child(
                div()
                    .absolute()
                    .bottom_2()
                    .right_2()
                    .px_1()
                    .rounded_sm()
                    .bg(rgba(0x080808d9))
                    .text_xs()
                    .child(if item["offline"] == true {
                        "Offline".to_owned()
                    } else if watched {
                        "✓".to_owned()
                    } else {
                        clock(duration)
                    }),
            );
        }
        let target = if item["nextEpisode"].is_object() {
            &item["nextEpisode"]
        } else {
            item
        };
        tile.when(progress(target) > 0., |tile| {
            tile.child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .h(px(4.))
                    .bg(rgba(0x00000099))
                    .child(div().h_full().bg(rgb(PAPER)).w(relative(progress(target) as f32))),
            )
        })
    }
    fn grid(&self, items: &[&Value], video: bool) -> Div {
        let columns = ((self.width + 16.) / if video { 260. } else { 150. }).floor().max(1.);
        let width = ((self.width + 16.) / columns - 16.)
            .floor()
            .clamp(100., if video { 440. } else { 220. });
        let height = if video { width * 0.5625 } else { width * 1.48 };
        let section = self.d.location.page.section();
        let mut grid = div().flex().flex_wrap().gap_4().flex_none();
        for &item in items {
            if video {
                grid = grid.child(self.video_card(item, width, height));
                continue;
            }
            let action = Action::Open(details(section, item));
            let mut card = column()
                .gap_1()
                .w(px(width))
                .mb_2()
                .child(
                    self.click(action)
                        .rounded_lg()
                        .hover(|s| s.opacity(0.8))
                        .child(self.picture(item, width, height)),
                )
                .child(
                    self.click(Action::Open(details(section, item)))
                        .mt_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .hover(|s| s.underline())
                        .child(text(item, "title").to_owned()),
                );
            let kind = if item["type"] == "tvshows" || item["media"]["type"] == "tv" {
                "Series"
            } else {
                "Movie"
            };
            let year = item["year"]
                .as_u64()
                .filter(|y| *y > 0)
                .map(|y| format!("   ·   {y}"))
                .unwrap_or_default();
            card = card.child(label(format!("{kind}{year}")));
            grid = grid.child(card);
        }
        grid
    }

    fn library(&self) -> Div {
        let loc = &self.d.location;
        let data = list(&self.d.data["items"]);
        let items = library_items(data, &loc.query, loc.unwatched);
        let mut body = column();
        if items.is_empty() && !self.d.loading {
            return body.child(
                column()
                    .pt_12()
                    .items_center()
                    .gap_4()
                    .child(title(if !data.is_empty() {
                        "No matching titles"
                    } else {
                        "Your library is empty"
                    }))
                    .child(label(
                        "Open a video from this computer or scan your Movies and TV Shows folders.",
                    ))
                    .child(
                        row()
                            .flex_wrap()
                            .child(self.primary("Open file…", Action::File))
                            .child(self.button("Library settings", Action::LibrarySettings))
                            .child(self.button("Scan library", post("/api/kodi/scan", Value::Null))),
                    ),
            );
        }
        if loc.offset == 0 && loc.query.is_empty() && !loc.unwatched {
            let mut active: Vec<_> = items
                .iter()
                .copied()
                .filter(|v| v["offline"] != true && (progress(v) > 0. || v["nextEpisode"].is_object()))
                .collect();
            active.sort_by_key(|v| std::cmp::Reverse(v["lastPlayed"].as_u64().unwrap_or_default()));
            if !active.is_empty() {
                let strip_width = active.len().min(10) as f32 * 266. - 16.;
                let mut strip = row().gap(px(16.)).w(px(strip_width));
                for item in active.into_iter().take(10) {
                    let episode = &item["nextEpisode"];
                    let target = if episode.is_object() { episode } else { item };
                    let subtitle = if episode.is_object() {
                        format!(
                            "S{} E{}   ·   {}",
                            episode["season"],
                            episode["episode"],
                            text(episode, "title")
                        )
                    } else {
                        format!(
                            "Resume at {}",
                            clock(item["resume"]["position"].as_f64().unwrap_or_default())
                        )
                    };
                    let mut wide = item.clone();
                    if !text(item, "fanart").is_empty() {
                        wide["poster"] = item["fanart"].clone();
                    }
                    strip = strip.child(
                        self.click(play(target, progress(target) > 0.))
                            .w(px(250.))
                            .flex_none()
                            .hover(|s| s.opacity(0.8))
                            .child(self.picture(&wide, 250., 140.))
                            .child(div().mt_2().truncate().child(text(item, "title").to_owned()))
                            .child(label(subtitle).truncate()),
                    );
                }
                body = body
                    .child(title("Continue watching"))
                    .child(loc.rail.pane("continue", true, strip, self.window, self.cx).flex_none())
                    .child(title("All titles").mt_3());
            }
        }
        let start = loc.offset.min(items.len().saturating_sub(1) / PAGE * PAGE);
        let end = (start + PAGE).min(items.len());
        body.child(self.grid(&items[start..end], false))
            .when(items.len() > PAGE, |d| {
                d.child(
                    row()
                        .when(start > 0, |r| {
                            r.child(self.button("Previous", Action::Offset(start.saturating_sub(PAGE))))
                        })
                        .child(label(format!("{}–{} of {}", start + 1, end, items.len())))
                        .when(end < items.len(), |r| r.child(self.button("Next", Action::Offset(end)))),
                )
            })
    }

    fn library_buttons(&self, item: &Value) -> Div {
        if item["offline"] == true {
            return row().child(label("Offline · Reconnect the drive and scan the library."));
        }
        let started = progress(item) > 0.;
        let watched = item["watched"] == true;
        row()
            .flex_wrap()
            .child(self.primary(
                if started {
                    format!(
                        "Resume  {}",
                        clock(item["resume"]["position"].as_f64().unwrap_or_default())
                    )
                } else {
                    "Play".to_owned()
                },
                play(item, started),
            ))
            .when(started, |r| r.child(self.button("Start over", play(item, false))))
            .child(self.button(
                if watched { "Unwatch" } else { "Mark watched" },
                post(
                    "/api/kodi/watched",
                    json!({"type":item["type"],"id":item["id"],"watched":!watched}),
                ),
            ))
    }

    fn detail(&self, section: Section) -> Div {
        let item = &self.d.data;
        let mut summary = column().flex_1().min_w_0().child(title(text(item, "title")).text_2xl());
        if let Some(year) = item["year"].as_u64().filter(|y| *y > 0) {
            summary = summary.child(label(year.to_string()));
        }
        summary =
            summary.child(label(text(item, if section.library() { "plot" } else { "overview" })).line_height(px(20.)));
        if item["type"] == "movies" {
            summary = summary.child(self.library_buttons(item));
        }
        if item["canMatch"] == true
            && let Some(id) = item["id"].as_i64()
        {
            summary = summary
                .child(row().child(self.button("Fix match…", Action::Open(Page::Match(item["type"] == "movies", id)))));
        }
        if section == Films {
            summary = summary.child(self.request(item, item, json!({"kind":"movie"})));
        }
        let mut body = column().child(
            row()
                .items_start()
                .gap_5()
                .when(self.width > 470., |r| r.child(self.picture(item, 160., 237.)))
                .child(summary),
        );
        let mut season = None;
        for episode in list(&item["episodes"]) {
            if season != episode["season"].as_u64() {
                season = episode["season"].as_u64();
                body = body.child(title(format!("Season {}", episode["season"])).mt_4());
            }
            body = body.child(
                row()
                    .flex_wrap()
                    .child(label(format!("E{}", episode["episode"])))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(110.))
                            .truncate()
                            .child(text(episode, "title").to_owned()),
                    )
                    .child(self.library_buttons(episode)),
            );
        }
        for season in list(&item["seasons"]) {
            let number = season["number"].as_u64().unwrap_or_default();
            body = body.child(
                row()
                    .flex_wrap()
                    .child(self.button(
                        format!("Season {number}   ›"),
                        Action::Open(Page::Season(item.clone(), number)),
                    ))
                    .child(spacer())
                    .child(self.request(item, season, json!({"kind":"season","season":number}))),
            );
        }
        body
    }

    fn video(&self, item: &Value) -> Div {
        let mut body = column().child(title(text(item, "title"))).child(
            row()
                .flex_wrap()
                .child(self.primary("Play", youtube(item)))
                .when(self.d.videos.playing != text(item, "id"), |r| {
                    if self.d.videos.queued.contains(text(item, "id")) {
                        r.child(label("✓ Queued"))
                    } else {
                        r.child(self.button("Add to queue", queue(item, false)))
                    }
                })
                .when(self.d.videos.can_play_next(text(item, "id")), |r| {
                    r.child(self.button("Play next", queue(item, true)))
                })
                .when(!text(item, "channelId").is_empty(), |r| {
                    r.child(self.button(
                        text(item, "channelName"),
                        Action::Open(Page::Channel(text(item, "channelId").into())),
                    ))
                }),
        );
        let related: Vec<_> = list(&self.d.data["recommendations"]).iter().take(12).collect();
        if !related.is_empty() {
            body = body.child(title("Up next")).child(self.grid(&related, true));
        }
        for comment in list(&self.d.data["comments"]) {
            body = body.child(
                column()
                    .gap_1()
                    .child(label(text(comment, "author")))
                    .child(text(comment, "text").to_owned()),
            );
        }
        body
    }

    fn queue(&self) -> Div {
        let mut body = column();
        let items = list(&self.d.data["queue"]);
        if items.is_empty() {
            return body.child(label("Add a video from YouTube to play it next."));
        }
        for (i, item) in items.iter().enumerate() {
            let path = format!("/api/queue/{}", encode(text(item, "queueId")));
            body = body.child(
                row()
                    .flex_wrap()
                    .child(label(format!("{:02}", i + 1)))
                    .child(
                        self.click(youtube(item))
                            .flex_1()
                            .min_w(px(110.))
                            .truncate()
                            .hover(|s| s.underline())
                            .child(text(item, "title").to_owned()),
                    )
                    .child(self.button("Play", youtube(item)))
                    .when(i > 0, |r| {
                        r.child(self.button("↑", post(format!("{path}/move"), json!({"direction":"up"}))))
                    })
                    .when(i + 1 < items.len(), |r| {
                        r.child(self.button("↓", post(format!("{path}/move"), json!({"direction":"down"}))))
                    })
                    .child(self.button("Remove", remove(path))),
            );
        }
        body
    }
}

impl Ui<'_, '_> {
    fn request(&self, item: &Value, target: &Value, scope: Value) -> Div {
        if target["inLibrary"] == true {
            return label("In library");
        }
        if !text(target, "requestId").is_empty() {
            return label("Requested");
        }
        let body = json!({"media":item["media"],"title":item["title"],"scope":scope,"qualityProfile":self.d.quality,"requestedBy":"user:local"});
        row().child(self.primary(
            format!("Request · {}", self.d.quality),
            Action::Send("POST", "/api/media/v1/requests".into(), body, After::Activity),
        ))
    }
    fn activity(&self) -> Div {
        let mut body = column();
        let requests = list(&self.d.data["requests"]);
        if requests.is_empty() {
            return body.child(label("No requests yet."));
        }
        for item in requests {
            let id = text(item, "id");
            let path = format!("/api/media/v1/requests/{}", encode(id));
            let status = text(item, "status");
            let scope = &item["scope"];
            let subtitle = match text(scope, "kind") {
                "season" => format!("Season {}", scope["season"]),
                "episode" => format!("S{} E{}", scope["season"], scope["episode"]),
                _ => text(item, "qualityProfile").into(),
            };
            let mut line = row().flex_wrap().child(
                column()
                    .flex_1()
                    .min_w(px(130.))
                    .gap_1()
                    .child(text(item, "title").to_owned())
                    .child(label(format!("{subtitle}   ·   {}", status.replace('_', " ")))),
            );
            if let Some(download) = list(&self.d.data["downloads"])
                .iter()
                .find(|row| row["requestId"] == id)
            {
                line = line.child(label(format!("{:.0}%", 100. * progress(download))));
            }
            if matches!(status, "requested" | "searching") && scope["kind"] != "show" {
                line = line
                    .child(self.button("Search releases", post(format!("{path}/releases/search"), Value::Null)))
                    .child(self.button("Results", Action::Open(Page::Releases(id.into()))));
            }
            if !matches!(
                status,
                "kodi_scanning" | "seeding" | "available" | "failed" | "cancelled"
            ) {
                line = line.child(self.button("Cancel", confirm("Cancel this request?", remove(path))));
            }
            body = body.child(line);
        }
        body
    }

    fn content(&self) -> Div {
        let loc = &self.d.location;
        let data = &self.d.data;
        if data.is_null() && !matches!(loc.page, Page::Video(_)) {
            return column();
        }
        match &loc.page {
            Page::Main(Library | Movies | Shows) => self.library(),
            Page::Main(Queue) => self.queue(),
            Page::Match(_, _) => {
                let mut body = column()
                    .child(label(
                        "Search the online catalog by title. The original files stay untouched.",
                    ))
                    .child(row().child(self.button("Use original tags", Action::Match(None))));
                for item in list(&data["items"]) {
                    let media = &item["media"];
                    let tag = format!("{}={}", text(media, "source"), text(media, "id"));
                    body = body.child(
                        row()
                            .child(
                                div()
                                    .flex_1()
                                    .child(format!("{}   ·   {}", text(item, "title"), item["year"])),
                            )
                            .child(self.button("Use this title", Action::Match(Some(tag)))),
                    );
                }
                body.when(!loc.query.is_empty() && list(&data["items"]).is_empty(), |r| {
                    r.child(label("No matches found."))
                })
            }
            Page::Devices => {
                let mut body = column().child(title("Kodi devices"));
                for device in list(&data["devices"]) {
                    body = body.child(row().child(self.button(
                        format!("{}    {}", text(device, "name"), text(device, "address")),
                        Action::Form(Form::new("kodi", device)),
                    )));
                }
                body.when(list(&data["devices"]).is_empty(), |d| {
                    d.child(label("No devices found."))
                })
            }
            Page::Main(Settings) => self.settings(),
            Page::Main(Tracks) => self.tracks(),
            Page::Main(Activity) => self.activity(),
            Page::Detail(section, _) => self.detail(*section),
            Page::Video(video) => self.video(video),
            Page::Season(show, number) => {
                let mut body = column().child(title(format!("{}   ·   Season {number}", text(show, "title"))));
                for episode in list(&data["episodes"]) {
                    body = body.child(
                        row()
                            .child(
                                div()
                                    .flex_1()
                                    .child(format!("{}   {}", episode["number"], text(episode, "name"))),
                            )
                            .child(self.request(
                                show,
                                episode,
                                json!({"kind":"episode","season":number,"episode":episode["number"]}),
                            )),
                    );
                }
                body
            }
            Page::Releases(id) => {
                let mut body = column().child(title("Available releases"));
                let mut found = false;
                for item in list(&data["items"])
                    .iter()
                    .filter(|v| v["decision"]["accepted"] == true)
                {
                    found = true;
                    let path = format!(
                        "/api/media/v1/requests/{}/releases/{}/select",
                        encode(id),
                        encode(text(item, "id"))
                    );
                    body = body.child(row().child(div().flex_1().child(text(item, "title").to_owned())).child(
                        self.button(
                            "Select",
                            confirm(
                                "Download this release?",
                                Action::Send("POST", path, Value::Null, After::Activity),
                            ),
                        ),
                    ));
                }
                body.when(!found, |b| {
                    b.child(label("No matching releases yet. Refresh after the search finishes."))
                })
            }
            Page::Main(Youtube | Films | Series) | Page::Channel(_) => {
                let mut body = column();
                if let Some(name) = data["title"].as_str() {
                    body = body.child(title(name));
                }
                if let Some(id) = data["channel"]["channelId"].as_str() {
                    body = body.child(row().child(self.button(
                        format!("{}   ›", text(&data["channel"], "channelName")),
                        Action::Open(Page::Channel(id.into())),
                    )));
                }
                let items: Vec<_> = list(&data["items"]).iter().collect();
                if items.is_empty() {
                    return body.child(label("No results."));
                }
                body = body.child(self.grid(&items, loc.page.section() == Youtube));
                let next = data["nextOffset"].as_u64().map(|n| n.to_string()).or_else(|| {
                    data["nextPageToken"]
                        .as_str()
                        .filter(|v| !v.is_empty())
                        .map(str::to_string)
                });
                if let Some(next) = next {
                    body = body.child(row().child(self.button("More   ›", Action::Next(next))));
                }
                body
            }
        }
    }

    fn main(&self) -> Div {
        let d = self.d;
        let loc = &d.location;
        let section = loc.page.section();
        let mut header = row()
            .flex_wrap()
            .when(!d.history.is_empty(), |r| r.child(self.button("‹  Back", Action::Back)))
            .child(
                title(if matches!(loc.page, Page::Match(..)) {
                    "Fix match"
                } else if d.welcome && matches!(loc.page, Page::Main(Settings)) {
                    "Welcome to Lichtsaal"
                } else {
                    section.title()
                })
                .text_size(px(26.)),
            )
            .child(spacer());
        if d.playing {
            header = header.child(self.primary("Now playing   ›", Action::Watch));
        }
        header = header.child(self.button("Refresh", Action::Refresh));
        let mut main = div().flex().flex_col().flex_1().min_w_0().p_5().gap_4().child(header);
        if matches!(loc.page,Page::Main(s) if s.searchable()) || matches!(loc.page, Page::Match(..)) {
            let placeholder = match section {
                Youtube => "Search YouTube or paste a link",
                Films | Series => "Search the catalog",
                _ => "Search by title or genre",
            };
            let caret = (d.editing && !d.selected).then_some(d.cursor);
            let display = if let Some(i) = caret {
                format!("{}│{}", &d.draft[..i], &d.draft[i..])
            } else if d.draft.is_empty() {
                placeholder.to_owned()
            } else {
                d.draft.clone()
            };
            let input = self
                .field(Action::Search, display, caret, false)
                .flex_1()
                .min_w(px(110.))
                .h(px(33.))
                .flex()
                .gap_2()
                .items_center()
                .px_3()
                .rounded_md()
                .bg(rgb(0x202023))
                .border_1()
                .border_color(rgb(if d.editing { 0x999999 } else { 0x303033 }))
                .when(d.draft.is_empty() && !d.editing, |s| s.text_color(rgb(MUTED)));
            let mut search = row().flex_wrap().child(input);
            if !d.draft.is_empty() || !loc.query.is_empty() {
                search = search.child(self.button("Clear", Action::Clear));
            }
            search = search.child(self.button("Search", Action::Submit));
            if section.library() {
                search = search
                    .child(self.button(if loc.unwatched { "✓ Unwatched" } else { "Unwatched" }, Action::Filter))
                    .child(self.button("Scan", post("/api/kodi/scan", Value::Null)));
            }
            main = main.child(search);
        }
        if matches!(section, Films | Series) {
            let mut nav = row().child(label("Quality"));
            for q in ["1080p", "4k", "any"] {
                nav = nav.child(
                    self.button(q, Action::Quality(q))
                        .when(d.quality == q, |s| s.bg(rgb(0x48484c))),
                );
            }
            main = main.child(nav);
        }
        if let Some((question, action)) = &d.confirm {
            main = main.child(
                row()
                    .child(div().flex_1().child(question.clone()))
                    .child(self.button("Cancel", Action::Dismiss))
                    .child(self.primary("Confirm", action.clone())),
            );
        } else if d.busy || d.loading {
            main = main.child(label(if d.busy { "Working…" } else { "Loading…" }));
        } else if !d.message.is_empty() {
            main = main.child(
                row()
                    .child(label(&d.message).flex_1().text_color(rgb(PAPER)))
                    .child(self.button("Dismiss", Action::Dismiss)),
            );
        }
        // An empty loading frame would clamp a restored Back position to zero.
        if d.loading && d.data.is_null() && d.form.is_none() && !matches!(loc.page, Page::Video(_)) {
            return main;
        }
        let pane = if let Some(form) = &d.form {
            d.form_scroll
                .pane("form-scroll", false, self.form(form), self.window, self.cx)
        } else {
            loc.scroll
                .pane("desktop-scroll", false, self.content().pb_5(), self.window, self.cx)
        };
        main.child(pane.flex_1().min_h_0())
    }
}

impl Desktop {
    // Limit both concurrent downloads and texture lifetime to the visible page.
    fn artwork(&mut self, mut wanted: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        wanted.truncate(48);
        let set: HashSet<_> = wanted.iter().cloned().collect();
        if self.attempted == set {
            return;
        }
        self.attempted = set;
        if let Some(task) = self.art_job.take() {
            task.abort();
        }
        self.images.retain(|url, image| {
            if self.attempted.contains(url) {
                return true;
            }
            cx.drop_image(image.clone(), Some(window));
            false
        });
        let Some(http) = self.http.clone() else { return };
        let player = self.services.player.clone();
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let mut unique = HashSet::new();
        wanted.retain(|s| !self.images.contains_key(s) && unique.insert(s.clone()));
        self.art_job = Some(
            self.services
                .runtime
                .spawn(async move {
                    let mut tasks = tokio::task::JoinSet::new();
                    for url in wanted {
                        if tasks.len() >= 4 {
                            tasks.join_next().await;
                        }
                        let (http, player, tx) = (http.clone(), player.clone(), tx.clone());
                        tasks.spawn(async move {
                            if let Ok(Some(image)) = tokio::time::timeout(
                                Duration::from_secs(8),
                                crate::browse::fetch(&url, &http, player.as_ref()),
                            )
                            .await
                            {
                                let _ = tx.send((url, image)).await;
                            }
                        });
                    }
                    while tasks.join_next().await.is_some() {}
                })
                .abort_handle(),
        );
        cx.spawn(async move |view, cx| {
            while let Some((url, image)) = rx.recv().await {
                if view
                    .update(cx, |v, cx| {
                        if v.attempted.contains(&url) && !v.images.contains_key(&url) {
                            v.images.insert(url, image);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.poll(cx);
        let w = f32::from(window.viewport_size().width);
        let narrow = w < 860.;
        let ui = Ui {
            d: self,
            window,
            cx,
            width: (w - if narrow { 156. } else { 194. } - 42.).max(110.),
            id: Cell::new(0),
            artwork: RefCell::new(vec![]),
        };
        let root = div()
            .size_full()
            .flex()
            .bg(rgb(0x101012))
            .text_color(rgb(PAPER))
            .text_size(px(14.))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|v, _, window, cx| {
                    window.focus(&v.focus, cx);
                    if v.editing {
                        v.blur();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                gpui::MouseButton::Navigate(gpui::NavigationDirection::Back),
                cx.listener(|v, _, window, cx| {
                    window.focus(&v.focus, cx);
                    if v.form.is_some() {
                        v.act(Action::Close, cx);
                    } else {
                        v.act(Action::Back, cx);
                    }
                }),
            )
            .child(
                self.sidebar
                    .pane("desktop-nav", false, ui.sidebar(narrow).min_h_full(), window, cx)
                    .w(px(if narrow { 156. } else { 194. }))
                    .bg(rgb(0x19191b))
                    .h_full()
                    .flex_none(),
            )
            .child(ui.main())
            .children(self.menu.as_ref().map(|menu| ui.video_menu(menu)));
        let wanted = ui.artwork.into_inner();
        self.artwork(wanted, window, cx);
        root
    }
}
