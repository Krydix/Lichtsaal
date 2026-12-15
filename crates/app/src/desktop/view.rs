use super::nav::{Stop, Zone};
use super::*;
use crate::player_view::clock;
use Section::*;
use gpui::{
    Div, FontWeight, Hsla, ObjectFit, Stateful, Window, canvas, div, img, linear_color_stop, linear_gradient, prelude::*,
    px, relative, rgb, rgba, svg,
};
use std::cell::{Cell, RefCell};

mod settings;
mod videos;

// The phone remote's palette: charcoal with a cool glow, one red accent.
const BG: u32 = 0x0b0d10;
const TEXT: u32 = 0xf4f5f7;
const DIM: u32 = 0x9aa3ae;
const FAINT: u32 = 0x6f7883;
const SURFACE: u32 = 0x181c21;
const RAISED: u32 = 0x22272e;
const PANEL: u32 = 0x12161a;
const FIELD: u32 = 0x14181d;
const LINE: u32 = 0xffffff18;
const ACCENT: u32 = 0xff334f;
const ACCENT_HOVER: u32 = 0xff4b64;
const GOOD: u32 = 0x35d07f;
const INK: u32 = 0x111418;

fn row() -> Div {
    div().flex().items_center().gap_2().flex_none()
}
fn column() -> Div {
    div().flex().flex_col().gap_3().flex_none()
}
fn label(s: impl Into<String>) -> Div {
    div().text_size(px(13.)).text_color(rgb(DIM)).child(s.into())
}
fn title(s: impl Into<String>) -> Div {
    div()
        .text_size(px(20.))
        .font_weight(FontWeight::BOLD)
        .child(s.into())
}
fn eyebrow(s: impl Into<String>) -> Div {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(DIM))
        .child(s.into().to_uppercase())
}
// A shelf heading with a hairline that runs to the edge, as on the phone.
fn shelf(s: impl Into<String>) -> Div {
    row()
        .gap_3()
        .mt_2()
        .child(title(s))
        .child(div().flex_1().h(px(1.)).bg(linear_gradient(
            90.,
            linear_color_stop(rgba(0xffffff26), 0.),
            linear_color_stop(rgba(0xffffff00), 1.),
        )))
}
fn shade(angle: f32, from: u32, to: u32) -> gpui::Background {
    linear_gradient(angle, linear_color_stop(rgba(from), 0.), linear_color_stop(rgba(to), 1.))
}
fn transparent() -> Hsla {
    gpui::transparent_black()
}
fn spacer() -> Div {
    div().flex_1()
}
fn icon(path: &str) -> gpui::Svg {
    tinted(path, TEXT)
}
// An SVG takes its colour from its own style, not from the parent's text colour.
fn tinted(path: &str, color: u32) -> gpui::Svg {
    let source = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path d="{path}" fill="none" stroke="white" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
    );
    svg().data(source.as_bytes()).size(px(18.)).flex_none().text_color(rgb(color))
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
/// Year, genres and runtime in one quiet line.
fn meta(item: &Value) -> String {
    let mut parts = vec![];
    if let Some(year) = item["year"].as_u64().filter(|y| *y > 0) {
        parts.push(year.to_string());
    }
    let genres: Vec<_> = list(&item["genre"])
        .iter()
        .chain(list(&item["genres"]))
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .take(3)
        .collect();
    if !genres.is_empty() {
        parts.push(genres.join(", "));
    }
    if let Some(minutes) = item["runtime"].as_f64().map(|s| (s / 60.).round()).filter(|m| *m > 0.) {
        parts.push(if minutes >= 60. {
            format!("{}h {}m", (minutes / 60.).floor(), minutes % 60.)
        } else {
            format!("{minutes}m")
        });
    }
    parts.join("  ·  ")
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
    zone: Cell<Zone>,
    artwork: RefCell<Vec<String>>,
}
impl Ui<'_, '_> {
    fn next_id(&self) -> usize {
        let id = self.id.get();
        self.id.set(id + 1);
        id
    }
    fn control(&self) -> Stateful<Div> {
        self.stop(None)
    }
    /// A focusable control. Arrows reach it, and it shows a ring under keyboard focus.
    fn stop(&self, item: Option<&Value>) -> Stateful<Div> {
        let id = self.next_id();
        let nav = &self.d.nav;
        let handle = nav.handle(id, self.cx);
        if handle.is_focused(self.window) {
            nav.focused.set(Some(id));
            if let Some(item) = item {
                *nav.spotlight.borrow_mut() = item.clone();
            }
        }
        nav.stops.borrow_mut().push(Some(Stop {
            bounds: None,
            zone: self.zone.get(),
            item: item.cloned(),
        }));
        let stops = nav.stops.clone();
        div()
            .id(("desktop", id))
            .track_focus(&handle)
            .tab_index(id as isize + 1)
            .border_2()
            .border_color(transparent())
            .focus_visible(|s| s.border_color(rgb(TEXT)))
            .child(
                canvas(
                    move |bounds, _, _| {
                        if let Some(Some(stop)) = stops.borrow_mut().get_mut(id) {
                            stop.bounds = Some(bounds);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }
    /// Reachable with the mouse only. The keyboard gets the same action elsewhere.
    fn quiet(&self) -> Stateful<Div> {
        let id = self.next_id();
        self.d.nav.stops.borrow_mut().push(None);
        div().id(("desktop", id))
    }
    fn on_activate(&self, control: Stateful<Div>, action: Action) -> Stateful<Div> {
        control
            .cursor_pointer()
            .active(|s| s.opacity(0.65))
            // A press on a control is never the start of a window drag.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(self.cx.listener(move |v, event: &gpui::ClickEvent, window, cx| {
                // Keep keyboard focus in place unless the page changes. A mouse
                // click returns typing and transport shortcuts to the window.
                if event.mouse_position().is_some() || action.navigates() {
                    window.focus(&v.focus, cx);
                }
                cx.stop_propagation();
                v.blur();
                v.act(action.clone(), cx);
            }))
    }
    fn click(&self, action: Action) -> Stateful<Div> {
        self.on_activate(self.control(), action)
    }
    fn card(&self, item: &Value, action: Action) -> Stateful<Div> {
        self.on_activate(self.stop(Some(item)), action)
    }
    fn quiet_click(&self, action: Action) -> Stateful<Div> {
        self.on_activate(self.quiet(), action)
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
                    .when(selected, |s| s.bg(rgba(0xff334f55)))
                    .child(text),
            )
    }

    fn button(&self, s: impl Into<String>, action: Action) -> Stateful<Div> {
        self.styled_button(s, action, SURFACE, RAISED)
            .border_color(rgba(LINE))
    }
    fn primary(&self, s: impl Into<String>, action: Action) -> Stateful<Div> {
        self.styled_button(s, action, ACCENT, ACCENT_HOVER)
            .text_color(rgb(0xffffff))
            .font_weight(FontWeight::BOLD)
    }
    // GPUI allows one hover style per element, so the colours come in together.
    fn styled_button(&self, s: impl Into<String>, action: Action, bg: u32, hover: u32) -> Stateful<Div> {
        self.click(action)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .h(px(38.))
            .px_4()
            .rounded(px(12.))
            .bg(rgb(bg))
            .hover(move |s| s.bg(rgb(hover)))
            .child(s.into())
    }
    fn image(&self, src: &str) -> Option<Arc<gpui::RenderImage>> {
        if src.is_empty() {
            return None;
        }
        self.artwork.borrow_mut().push(src.to_owned());
        self.d.images.get(src).cloned()
    }

    /// The phone's section tabs, laid out across the top for a big screen.
    fn topbar(&self, compact: bool) -> Div {
        let active_section = self.d.location.page.section();
        let tab = |s: Section, path: &str| {
            let active = active_section == s;
            self.click(Action::Open(Page::Main(s)))
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px(px(if compact && !active { 10. } else { 14. }))
                .h(px(38.))
                .rounded(px(10.))
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(if active { TEXT } else { DIM }))
                .when(active, |d| d.bg(rgba(0xffffff1a)))
                .hover(|s| s.text_color(rgb(TEXT)))
                .child(tinted(path, if active { 0xff6b7e } else { DIM }))
                .when(!compact || active, |d| d.child(s.title()))
        };
        let group = |items: &[(Section, &str)]| {
            let mut g = row()
                .gap(px(2.))
                .p(px(3.))
                .rounded(px(13.))
                .border_1()
                .border_color(rgba(LINE))
                .bg(rgba(0xffffff08));
            for &(s, path) in items {
                g = g.child(tab(s, path));
            }
            g
        };
        let round = |path: &str, action: Action, active: bool| {
            self.click(action)
                .size(px(42.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(12.))
                .bg(rgb(if active { RAISED } else { SURFACE }))
                .border_color(rgba(LINE))
                .text_color(rgb(if active { TEXT } else { DIM }))
                .hover(|s| s.bg(rgb(RAISED)).text_color(rgb(TEXT)))
                .child(tinted(path, if active { TEXT } else { DIM }))
        };
        let mut bar = row()
            .gap_3()
            .px_6()
            .h(px(72.))
            .flex_none()
            .child(
                div()
                    .text_size(px(22.))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .mr_2()
                    .child("Lichtsaal"),
            )
            .child(spacer())
            .child(group(&[
                (Library, "M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z"),
                (Movies, "M3 4h18v16H3z M7 4v16 M17 4v16 M3 9h4 M3 15h4 M17 9h4 M17 15h4"),
                (Shows, "M2 5h20v13H2z M8 21h8"),
                (Youtube, "M2 5Q12 3 22 5v14Q12 21 2 19z M10 9l5 3-5 3z"),
                (Queue, "M3 5h17 M3 11h10 M3 17h8 M16 12l6 4-6 4z"),
            ]))
            .child(group(&[
                (Films, "M3 5h18v14H3z M8 12h8 M12 8v8"),
                (Series, "M3 8h18v13H3z M6 4h12 M9 14h6 M12 11v6"),
                (Activity, "M2 12h5l3-9 4 18 3-9h5"),
            ]))
            .child(spacer());
        if self.d.playing {
            bar = bar.child(
                self.click(Action::Watch)
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(42.))
                    .px_4()
                    .rounded(px(12.))
                    .bg(rgba(0xff334f1f))
                    .text_color(rgb(0xff8494))
                    .text_size(px(13.))
                    .font_weight(FontWeight::BOLD)
                    .hover(|s| s.bg(rgba(0xff334f33)))
                    .child(tinted("M7 4l12 8-12 8z", 0xff8494))
                    .when(!compact, |d| d.child("Now playing")),
            );
        }
        bar.child(round("M3 7h7l2 2h9v10H3z", Action::File, false))
            .map(|b| {
                if self.d.tv_mode() {
                    b.child(round("M2 5h20v13H2z M8 21h8 M12 18v3", Action::Theatre, false))
                } else {
                    // Keep later controls on the same focus ids when TV mode is off.
                    self.quiet();
                    b
                }
            })
            .child(round(
                "M3 6h4 M11 6h10 M3 12h11 M18 12h3 M3 18h6 M13 18h8 M7 4h4v4H7z M14 10h4v4h-4z M9 16h4v4H9z",
                Action::Open(Page::Main(Settings)),
                active_section == Settings,
            )
            // An update is waiting in Settings.
            .when(matches!(self.d.update_state, updates::State::Available(_) | updates::State::Ready(_)),
                |button| button.border_2().border_color(rgb(0xff6b7e))))
    }

    fn picture(&self, item: &Value, w: f32, h: f32) -> Div {
        let mut tile = div()
            .flex_none()
            .relative()
            .w(px(w))
            .h(px(h))
            .rounded(px(14.))
            .overflow_hidden()
            .bg(rgb(SURFACE))
            .flex()
            .justify_center()
            .items_center();
        tile = if let Some(image) = self.image(art(item)) {
            tile.child(img(image).size_full().rounded(px(14.)).object_fit(ObjectFit::Cover))
        } else {
            tile.child(
                div()
                    .px_3()
                    .text_center()
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(17.))
                    .text_color(rgb(FAINT))
                    .child(text(item, "title").chars().take(50).collect::<String>()),
            )
        };
        let watched = item["watched"] == true;
        let duration = item["duration"].as_f64().unwrap_or_default();
        if watched && item["offline"] != true {
            tile = tile.child(
                div()
                    .absolute()
                    .top_2()
                    .right_2()
                    .size(px(24.))
                    .rounded_full()
                    .bg(rgb(GOOD))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(tinted("M4 12l5 5L20 6", 0x0d2518).size(px(14.))),
            );
        }
        if item["offline"] == true || duration > 0. {
            tile = tile.child(
                div()
                    .absolute()
                    .bottom_2()
                    .right_2()
                    .px(px(6.))
                    .rounded(px(6.))
                    .bg(rgba(0x0b0d10d9))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if item["offline"] == true {
                        "Offline".to_owned()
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
                    .child(div().h_full().bg(rgb(ACCENT)).w(relative(progress(target) as f32))),
            )
        })
    }

    fn grid(&self, items: &[&Value], video: bool) -> Div {
        let columns = ((self.width + 18.) / if video { 300. } else { 186. }).floor().max(1.);
        let width = ((self.width + 18.) / columns - 18.)
            .floor()
            .clamp(110., if video { 460. } else { 250. });
        let section = self.d.location.page.section();
        let mut grid = div().flex().flex_wrap().gap(px(18.)).flex_none();
        for &item in items {
            if video {
                grid = grid.child(self.video_card(item, width, width * 0.5625));
                continue;
            }
            // One stop per title, so each arrow press moves exactly one poster.
            let inner = width - 10.;
            let kind = if item["type"] == "tvshows" || item["media"]["type"] == "tv" {
                "Series"
            } else {
                "Movie"
            };
            let year = item["year"]
                .as_u64()
                .filter(|y| *y > 0)
                .map(|y| format!("  ·  {y}"))
                .unwrap_or_default();
            grid = grid.child(
                self.card(item, Action::Open(details(section, item)))
                    .w(px(width))
                    .p(px(3.))
                    .rounded(px(18.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .hover(|s| s.bg(rgba(0xffffff0a)))
                    .focus_visible(|s| s.border_color(rgb(TEXT)).bg(rgba(0xffffff0d)))
                    .child(self.picture(item, inner, inner * 1.5))
                    .child(
                        div()
                            .mt_2()
                            .px_1()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(text(item, "title").to_owned()),
                    )
                    .child(label(format!("{kind}{year}")).px_1().pb_1().text_size(px(12.)).text_color(rgb(0x7d8691))),
            );
        }
        grid
    }

    /// A wide card with the title over the artwork, like the phone's shelves.
    fn feature(&self, item: &Value, action: Action, heading: &str, subtitle: String, w: f32) -> Stateful<Div> {
        let h = (w * 0.5625).round();
        let backdrop = [text(item, "fanart"), art(item)]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        let mut art = div()
            .relative()
            .w(px(w))
            .h(px(h))
            .rounded(px(13.))
            .overflow_hidden()
            .bg(rgb(SURFACE));
        if let Some(image) = self.image(backdrop) {
            art = art.child(img(image).size_full().rounded(px(13.)).object_fit(ObjectFit::Cover));
        }
        let target = if item["nextEpisode"].is_object() {
            &item["nextEpisode"]
        } else {
            item
        };
        art = art
            .child(div().absolute().top_0().left_0().size_full().bg(shade(180., 0x0b0d1000, 0x0b0d10f0)))
            .child(
                column()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .w_full()
                    .gap_1()
                    .p_4()
                    .child(
                        div()
                            .text_size(px(21.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .line_height(px(23.))
                            .truncate()
                            .child(heading.to_owned()),
                    )
                    .child(div().text_size(px(12.)).text_color(rgb(0xe3e6ea)).truncate().child(subtitle)),
            )
            .when(progress(target) > 0., |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .w_full()
                        .h(px(3.))
                        .bg(rgba(0xffffff26))
                        .child(div().h_full().bg(rgb(ACCENT)).w(relative(progress(target) as f32))),
                )
            });
        self.card(item, action)
            .flex_none()
            .rounded(px(16.))
            .p(px(2.))
            .hover(|s| s.opacity(0.85))
            .child(art)
    }

    /// The selected title lights the top of the page, Kodi style.
    fn spotlight(&self, item: &Value, eyebrow_text: String, buttons: Div) -> Div {
        let height = 330.;
        let backdrop = [text(item, "fanart"), text(item, "backdropUrl")]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        let mut hero = div()
            .relative()
            .w_full()
            .h(px(height))
            .flex_none()
            .rounded(px(20.))
            .overflow_hidden()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgba(0xffffff0e));
        if let Some(image) = self.image(backdrop) {
            hero = hero.child(
                img(image)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(px(20.))
                    .object_fit(ObjectFit::Cover),
            );
        } else if let Some(image) = self.image(art(item)) {
            hero = hero.child(
                img(image)
                    .absolute()
                    .top(px(24.))
                    .right(px(28.))
                    .h(px(height - 48.))
                    .w(px((height - 48.) / 1.5))
                    .rounded(px(14.))
                    .object_fit(ObjectFit::Cover),
            );
        }
        let plot = [text(item, "plot"), text(item, "overview")]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        hero.child(div().absolute().top_0().left_0().size_full().bg(shade(90., 0x0b0d10f7, 0x0b0d1033)))
            .child(div().absolute().top_0().left_0().size_full().bg(shade(180., 0x0b0d1000, 0x0b0d10b3)))
            .child(
                column()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .p_8()
                    .gap_2()
                    .w(relative(0.6))
                    .min_w(px(320.))
                    .child(eyebrow(eyebrow_text).text_color(rgb(0xff8494)))
                    .child(
                        div()
                            .text_size(px(42.))
                            .line_height(px(44.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .line_clamp(2)
                            .child(text(item, "title").to_owned()),
                    )
                    .when(!meta(item).is_empty(), |d| d.child(label(meta(item)).text_color(rgb(0xbcc2c9))))
                    .when(!plot.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(21.))
                                .text_color(rgb(0xd2d5da))
                                .line_clamp(2)
                                .child(plot.to_owned()),
                        )
                    })
                    .child(buttons.mt_2()),
            )
    }

    fn library(&self) -> Div {
        let loc = &self.d.location;
        let data = list(&self.d.data["items"]);
        let items = library_items(data, &loc.query, loc.unwatched);
        let body = column().gap_5();
        if items.is_empty() && !self.d.loading {
            return body.child(
                column()
                    .pt_12()
                    .items_center()
                    .gap_2()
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
                            .mt_4()
                            .flex_wrap()
                            .child(self.primary("Open file…", Action::File))
                            .child(self.button("Library settings", Action::LibrarySettings))
                            .child(self.button("Scan library", post("/api/kodi/scan", Value::Null))),
                    ),
            );
        }
        let home = loc.offset == 0 && loc.query.is_empty() && !loc.unwatched;
        let mut active: Vec<_> = items
            .iter()
            .copied()
            .filter(|v| v["offline"] != true && (progress(v) > 0. || v["nextEpisode"].is_object()))
            .collect();
        active.sort_by_key(|v| std::cmp::Reverse(v["lastPlayed"].as_u64().unwrap_or_default()));
        // Build the cards first. Focus during this pass picks the spotlight.
        let mut rail = None;
        if home && !active.is_empty() {
            self.zone.set(Zone::Rail);
            let card = 300.;
            let mut strip = row().gap(px(14.)).w(px(active.len().min(10) as f32 * (card + 18.) - 14.));
            for item in active.iter().copied().take(10) {
                let episode = &item["nextEpisode"];
                let target = if episode.is_object() { episode } else { item };
                let subtitle = if episode.is_object() {
                    format!("S{} E{}  ·  {}", episode["season"], episode["episode"], text(episode, "title"))
                } else {
                    format!(
                        "Resume at {}",
                        clock(item["resume"]["position"].as_f64().unwrap_or_default())
                    )
                };
                strip = strip.child(self.feature(
                    item,
                    play(target, progress(target) > 0.),
                    text(item, "title"),
                    subtitle,
                    card,
                ));
            }
            self.zone.set(Zone::Content);
            rail = Some(loc.rail.pane("continue", true, strip.pb_1(), self.window, self.cx).flex_none());
        }
        let start = loc.offset.min(items.len().saturating_sub(1) / PAGE * PAGE);
        let end = (start + PAGE).min(items.len());
        let grid = self.grid(&items[start..end], false);
        let pager = (items.len() > PAGE).then(|| {
            row()
                .when(start > 0, |r| {
                    r.child(self.button("‹  Previous", Action::Offset(start.saturating_sub(PAGE))))
                })
                .child(label(format!("{}–{} of {}", start + 1, end, items.len())).px_2())
                .when(end < items.len(), |r| r.child(self.button("Next  ›", Action::Offset(end))))
        });

        let same = |a: &Value, b: &Value| a["id"] == b["id"] && a["type"] == b["type"];
        let lit = self.d.nav.spotlight.borrow().clone();
        let chosen = items
            .iter()
            .copied()
            .find(|v| !lit.is_null() && same(v, &lit))
            .or_else(|| active.first().copied())
            .or_else(|| items.first().copied());
        let mut body = body;
        if let Some(item) = chosen
            && self.width > 640.
        {
            let episode = &item["nextEpisode"];
            let started = progress(item) > 0.;
            let (heading, action, play_label) = if episode.is_object() {
                (
                    format!("Next up  ·  S{} E{}", episode["season"], episode["episode"]),
                    Some(play(episode, progress(episode) > 0.)),
                    format!("Play  S{} E{}", episode["season"], episode["episode"]),
                )
            } else if item["type"] == "movies" && item["offline"] != true {
                (
                    if started { "Continue watching".into() } else { "Movie".into() },
                    Some(play(item, started)),
                    if started {
                        format!(
                            "Resume  {}",
                            clock(item["resume"]["position"].as_f64().unwrap_or_default())
                        )
                    } else {
                        "Play".into()
                    },
                )
            } else {
                (
                    if item["type"] == "movies" { "Movie" } else { "TV show" }.into(),
                    None,
                    String::new(),
                )
            };
            let buttons = row()
                .when_some(action, |r, action| r.child(self.primary(play_label, action)))
                .child(self.button("Details", Action::Open(details(loc.page.section(), item))));
            body = body.child(self.spotlight(item, heading, buttons));
        }
        if let Some(rail) = rail {
            body = body.child(column().gap_3().child(shelf("Continue watching")).child(rail));
        }
        body.child(
            column()
                .gap_4()
                .child(shelf(if home {
                    match loc.page.section() {
                        Movies => "All movies".to_owned(),
                        Shows => "All shows".to_owned(),
                        _ => "All titles".to_owned(),
                    }
                } else {
                    format!("{} titles", items.len())
                }))
                .child(grid),
        )
        .children(pager)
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
        let plot = text(item, if section.library() { "plot" } else { "overview" });
        let mut summary = column()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(eyebrow(
                if item["type"] == "movies" || section == Films {
                    "Movie"
                } else {
                    "TV show"
                },
            ))
            .child(
                div()
                    .text_size(px(if self.width > 700. { 46. } else { 32. }))
                    .line_height(px(if self.width > 700. { 48. } else { 34. }))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .child(text(item, "title").to_owned()),
            );
        if !meta(item).is_empty() {
            summary = summary.child(label(meta(item)).text_size(px(14.)).text_color(rgb(0xbcc2c9)));
        }
        if !plot.is_empty() {
            summary = summary.child(
                div()
                    .max_w(px(680.))
                    .text_color(rgb(0xd2d5da))
                    .line_height(px(23.))
                    .child(plot.to_owned()),
            );
        }
        let mut actions = row().flex_wrap().mt_2();
        if item["type"] == "movies" {
            actions = actions.child(self.library_buttons(item));
        }
        if item["canMatch"] == true
            && let Some(id) = item["id"].as_i64()
        {
            actions = actions.child(self.button("Fix match…", Action::Open(Page::Match(item["type"] == "movies", id))));
        }
        if section == Films {
            actions = actions.child(self.request(item, item, json!({"kind":"movie"})));
        }
        summary = summary.child(actions);
        let backdrop = [text(item, "fanart"), text(item, "backdropUrl")]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        let mut hero = div()
            .relative()
            .w_full()
            .flex_none()
            .rounded(px(20.))
            .overflow_hidden()
            .bg(rgb(PANEL));
        if let Some(image) = self.image(backdrop) {
            hero = hero
                .child(
                    img(image)
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .rounded(px(20.))
                        .object_fit(ObjectFit::Cover),
                )
                .child(div().absolute().top_0().left_0().size_full().bg(shade(90., 0x0b0d10f5, 0x0b0d1066)))
                .child(div().absolute().top_0().left_0().size_full().bg(shade(180., 0x0b0d1000, 0x0b0d10e6)));
        }
        let poster = if self.width > 560. { 210. } else { 0. };
        let mut body = column().gap_4().child(
            hero.child(
                row()
                    .relative()
                    .items_end()
                    .gap_8()
                    .p_8()
                    .pt(px(80.))
                    .when(poster > 0., |r| r.child(self.picture(item, poster, poster * 1.5).shadow_lg()))
                    .child(summary),
            ),
        );
        let mut season = None;
        for episode in list(&item["episodes"]) {
            if season != episode["season"].as_u64() {
                season = episode["season"].as_u64();
                body = body.child(shelf(format!("Season {}", episode["season"])).mt_4());
            }
            body = body.child(
                row()
                    .flex_wrap()
                    .gap_4()
                    .px_4()
                    .py_3()
                    .rounded(px(13.))
                    .bg(rgb(PANEL))
                    .border_1()
                    .border_color(rgba(0xffffff0e))
                    .child(
                        div()
                            .w(px(44.))
                            .text_color(rgb(DIM))
                            .font_weight(FontWeight::BOLD)
                            .child(format!("E{}", episode["episode"])),
                    )
                    .child(
                        column()
                            .gap_1()
                            .flex_1()
                            .min_w(px(140.))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(text(episode, "title").to_owned()),
                            )
                            .when(progress(episode) > 0., |c| {
                                c.child(
                                    div()
                                        .w(px(140.))
                                        .h(px(3.))
                                        .rounded_full()
                                        .bg(rgba(0xffffff1a))
                                        .child(div().h_full().rounded_full().bg(rgb(ACCENT)).w(relative(progress(episode) as f32))),
                                )
                            }),
                    )
                    .when(episode["watched"] == true, |r| r.child(tinted("M4 12l5 5L20 6", GOOD)))
                    .child(self.library_buttons(episode)),
            );
        }
        for season in list(&item["seasons"]) {
            let number = season["number"].as_u64().unwrap_or_default();
            body = body.child(
                row()
                    .flex_wrap()
                    .px_4()
                    .py_3()
                    .rounded(px(13.))
                    .bg(rgb(PANEL))
                    .border_1()
                    .border_color(rgba(0xffffff0e))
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
                    b.child(label(if cfg!(target_os = "macos") {
                        "No matching releases yet. Press ⌘R to check again once the search finishes."
                    } else {
                        "No matching releases yet. Press Ctrl+R to check again once the search finishes."
                    }))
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
                // More results load on their own near the end. The button only
                // returns when the last attempt failed.
                if self.d.paging {
                    body = body.child(row().justify_center().py_4().child(label("Loading more…")));
                } else if self.d.next_page().is_none() && self.d.more_failed.is_some() {
                    body = body.child(row().child(self.button("Try again   ›", Action::More)));
                }
                body
            }
        }
    }

    fn main(&self) -> Div {
        let d = self.d;
        let loc = &d.location;
        let section = loc.page.section();
        let heading = if matches!(loc.page, Page::Match(..)) {
            "Fix match"
        } else if d.welcome && matches!(loc.page, Page::Main(Settings)) {
            "Welcome to Lichtsaal"
        } else {
            section.title()
        };
        // Detail pages carry their own big title over the artwork.
        let hero_page = matches!(loc.page, Page::Detail(..));
        let mut header = row().flex_wrap().gap_3();
        if !d.history.is_empty() {
            header = header.child(
                self.button("‹  Back", Action::Back)
                    .rounded_full()
                    .bg(rgba(0xffffff0b)),
            );
        }
        if !hero_page {
            header = header.child(
                div()
                    .text_size(px(34.))
                    .line_height(px(38.))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .child(heading),
            );
        }
        header = header.child(spacer());
        let mut main = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .max_w(px(1680.))
            .mx_auto()
            .px_6()
            .pt_2()
            .gap_4()
            .child(header);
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
                .min_w(px(160.))
                .max_w(px(560.))
                .h(px(42.))
                .flex()
                .gap_2()
                .items_center()
                .px_3()
                .rounded(px(12.))
                .bg(rgb(FIELD))
                .border_color(rgba(if d.editing { 0xff6074ff } else { LINE }))
                .when(d.draft.is_empty() && !d.editing, |s| s.text_color(rgb(DIM)));
            let mut search = row().flex_wrap().child(input);
            if !d.draft.is_empty() || !loc.query.is_empty() {
                search = search.child(self.button("Clear", Action::Clear));
            }
            search = search.child(self.button("Search", Action::Submit));
            if section.library() {
                search = search
                    .child(spacer())
                    .child(
                        self.button(if loc.unwatched { "✓  Unwatched" } else { "Unwatched" }, Action::Filter)
                            .when(loc.unwatched, |s| s.bg(rgba(0xffffff1a))),
                    )
                    .child(self.button("Scan", post("/api/kodi/scan", Value::Null)));
            }
            main = main.child(search);
        }
        if matches!(section, Films | Series) {
            let mut nav = row()
                .gap(px(2.))
                .p(px(3.))
                .rounded(px(13.))
                .border_1()
                .border_color(rgba(LINE))
                .bg(rgba(0xffffff08));
            for q in ["1080p", "4k", "any"] {
                nav = nav.child(
                    self.click(Action::Quality(q))
                        .h(px(34.))
                        .px_4()
                        .flex()
                        .items_center()
                        .rounded(px(10.))
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(if d.quality == q { TEXT } else { DIM }))
                        .when(d.quality == q, |s| s.bg(rgba(0xffffff1a)))
                        .child(q),
                );
            }
            main = main.child(row().child(eyebrow("Quality").mr_2()).child(nav));
        }
        let notice = || row().gap_3().px_4().py_3().rounded(px(12.)).border_1();
        if let Some((question, action)) = &d.confirm {
            main = main.child(
                notice()
                    .border_color(rgba(LINE))
                    .bg(rgb(PANEL))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(question.clone()))
                    .child(self.button("Cancel", Action::Dismiss))
                    .child(self.primary("Confirm", action.clone())),
            );
        } else if d.busy || d.loading {
            main = main.child(label(if d.busy { "Working…" } else { "Loading…" }));
        } else if !d.message.is_empty() {
            main = main.child(
                notice()
                    .border_color(rgba(0xffc65c30))
                    .bg(rgba(0xffc65c0c))
                    .child(div().flex_1().text_size(px(14.)).text_color(rgb(0xd5bd8e)).child(d.message.clone()))
                    .child(self.button("Dismiss", Action::Dismiss)),
            );
        }
        // An empty loading frame would clamp a restored Back position to zero.
        if d.loading && d.data.is_null() && d.form.is_none() && !matches!(loc.page, Page::Video(_)) {
            return main;
        }
        self.zone.set(Zone::Content);
        let pane = if let Some(form) = &d.form {
            d.form_scroll
                .pane("form-scroll", false, self.form(form), self.window, self.cx)
        } else {
            loc.scroll
                .pane("desktop-scroll", false, self.content().pb_6(), self.window, self.cx)
        };
        self.zone.set(Zone::Chrome);
        main.child(pane.flex_1().min_h_0())
    }

    /// The keys that work here, always on screen like a console's button guide.
    fn hints(&self) -> Div {
        let d = self.d;
        let key = |k: &str, what: &str| {
            row()
                .gap_2()
                .child(
                    div()
                        .px(px(7.))
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgba(LINE))
                        .text_size(px(11.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(TEXT))
                        .child(k.to_owned()),
                )
                .child(div().text_size(px(12.)).text_color(rgb(DIM)).child(what.to_owned()))
        };
        let mut bar = row().gap_5().px_6().h(px(46.)).flex_none().border_t_1().border_color(rgba(0xffffff0e));
        if d.editing {
            bar = bar
                .child(key("⏎", "Search"))
                .child(key("esc", "Stop typing"))
                .child(key("tab", "Next field"));
        } else {
            let on_card = d
                .nav
                .focused
                .get()
                .and_then(|i| d.nav.stops.borrow().get(i).cloned().flatten())
                .and_then(|s| s.item);
            bar = bar
                .child(key("← ↑ → ↓", "Move"))
                .child(key("⏎", "Select"))
                .child(key("esc", "Back"))
                .when(on_card.is_some(), |b| b.child(key("I", "Details")))
                .when(on_card.as_ref().is_some_and(|v| !v["channelId"].is_null()), |b| {
                    b.child(key("C", "Options"))
                })
                .when(d.tv_mode(), |b| b.child(key("T", "TV mode")))
                .when(d.location.page.section().searchable(), |b| {
                    b.child(key(if cfg!(target_os = "macos") { "⌘F" } else { "Ctrl F" }, "Search"))
                })
                .child(key(if cfg!(target_os = "macos") { "⌘1–8" } else { "Ctrl 1–8" }, "Sections"));
        }
        bar.child(spacer())
            .when(d.playing && d.history.is_empty(), |b| b.child(key("esc", "Back to the film")))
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
        self.nav.begin();
        let overlay = self.overlay();
        let ui = Ui {
            d: self,
            window,
            cx,
            width: (w.min(1680.) - 48. - 4.).max(110.),
            id: Cell::new(0),
            zone: Cell::new(Zone::Chrome),
            artwork: RefCell::new(vec![]),
        };
        // Playback options float over the running film, so changes to speed,
        // audio and subtitles show while they are made.
        if overlay {
            let body = ui.tracks();
            let done = ui.primary("Done", Action::Back);
            drop(ui);
            return div()
                .id("playback-overlay")
                .size_full()
                .flex()
                .flex_col()
                .justify_end()
                .p_4()
                .text_color(rgb(TEXT))
                .text_size(px(14.))
                // A click on the picture above the panel returns to the film.
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|v, _, window, cx| {
                        window.focus(&v.focus, cx);
                        v.act(Action::Back, cx);
                    }),
                )
                .child(
                    div()
                        .id("playback-panel")
                        .max_h(gpui::relative(0.7))
                        .overflow_y_scroll()
                        .p_4()
                        .rounded(px(20.))
                        .bg(rgba(0x0b0d10d9))
                        .border_1()
                        .border_color(rgba(0xffffff14))
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .mb_3()
                                .child(div().text_size(px(20.)).font_weight(FontWeight::BOLD).child("Playback"))
                                .child(done),
                        )
                        .child(body),
                )
                .into_any_element();
        }
        let topbar = ui.topbar(w < 1240.);
        let main = ui.main();
        let hints = ui.hints();
        let root = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .text_size(px(14.))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|v, event: &gpui::MouseDownEvent, window, cx| {
                    window.focus(&v.focus, cx);
                    // Empty space moves the window, as on the video.
                    v.drag_from = (!window.is_fullscreen() && event.click_count == 1).then_some(event.position);
                    if v.editing {
                        v.blur();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|v, event: &gpui::MouseMoveEvent, window, _| {
                // Start on the first movement, so a plain click stays a click.
                if let Some(from) = v.drag_from {
                    if event.pressed_button != Some(gpui::MouseButton::Left) {
                        v.drag_from = None;
                    } else if from != event.position {
                        v.drag_from = None;
                        window.start_window_move();
                    }
                }
            }))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|v, _, _, _| v.drag_from = None))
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
            // The phone's cool glow from the top left corner.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(520.))
                    .bg(shade(180., 0x1c2834d9, 0x0b0d1000)),
            )
            .child(topbar.relative())
            .child(main.relative())
            .child(hints.relative())
            .children(self.menu.as_ref().map(|menu| ui.video_menu(menu)));
        let wanted = ui.artwork.into_inner();
        self.artwork(wanted, window, cx);
        // Endless YouTube lists: fetch the next page before the end comes into view.
        if matches!(self.location.page, Page::Main(Youtube) | Page::Channel(_))
            && self.form.is_none()
            && self.location.scroll.near_end(900.)
        {
            self.load_more(cx);
        }
        // After Back, return focus to the card that opened the page.
        if !self.loading
            && !self.data.is_null()
            && let Some(id) = self.nav.restore.take()
            && let Some(handle) = self.nav.get(id)
        {
            cx.defer_in(window, move |_, window, cx| window.focus(&handle, cx));
        }
        root.into_any_element()
    }
}
