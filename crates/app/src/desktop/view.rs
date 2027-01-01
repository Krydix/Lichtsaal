use super::nav::{Stop, Zone};
use super::*;
use crate::player_view::clock;
use Section::*;
use gpui::{
    Div, FontWeight, Hsla, ObjectFit, Stateful, Window, canvas, div, img, linear_color_stop, linear_gradient, prelude::*,
    StyledImage, relative, rgb, rgba, svg,
};
use std::cell::{Cell, RefCell};

mod activity;
mod settings;
mod videos;
pub(super) use settings::tab as settings_tab;

// All desktop measurements scale with the same rem as GPUI's spacing utilities.
fn unit(pixels: f32) -> gpui::Rems {
    gpui::rems(pixels / 16.)
}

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

/// The border that marks keyboard focus.
const RING: f32 = 2.;
/// The width of a menu, and of the control in Settings that opens one.
const MENU: f32 = 220.;

fn row() -> Div {
    div().flex().items_center().gap_2().flex_none()
}
fn column() -> Div {
    div().flex().flex_col().gap_3().flex_none()
}
fn title(s: impl Into<String>) -> Div {
    div()
        .text_size(unit(20.))
        .font_weight(FontWeight::BOLD)
        .child(s.into())
}
// A shelf heading with a hairline that runs to the edge, as on the phone.
fn shelf(s: impl Into<String>) -> Div {
    row()
        .gap_3()
        .mt_2()
        .child(title(s))
        .child(div().flex_1().h(unit(1.)).bg(linear_gradient(
            90.,
            linear_color_stop(rgba(0xffffff26), 0.),
            linear_color_stop(rgba(0xffffff00), 1.),
        )))
}
fn transparent() -> Hsla {
    gpui::transparent_black()
}
fn spacer() -> Div {
    div().flex_1()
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

fn grid_metrics(width: f32, video: bool) -> (usize, f32) {
    let columns = ((width + 18.) / if video { 300. } else { 186. }).floor().max(1.);
    let card = ((width + 18.) / columns - 18.).floor().clamp(110., if video { 460. } else { 250. });
    (columns as usize, card)
}

struct Ui<'a, 'b> {
    d: &'a Desktop,
    page: &'a PageFrame,
    projected: bool,
    window: &'a Window,
    cx: &'a Context<'b, Desktop>,
    width: f32,
    mono: f32,
    id: Cell<usize>,
    zone: Cell<Zone>,
    artwork: RefCell<Vec<String>>,
}
impl Ui<'_, '_> {
    fn backdrop(&self, src: &str) -> Option<Arc<gpui::RenderImage>> {
        // The selected title is built after the grid. Decode it first.
        if src.is_empty() {
            return None;
        }
        self.artwork.borrow_mut().insert(0, src.to_owned());
        self.page.images.get(src).cloned()
    }

    fn rgb(&self, value: u32) -> gpui::Rgba {
        rgb(crate::browse::tint(value, self.mono))
    }

    fn rgba(&self, value: u32) -> gpui::Rgba {
        rgba((crate::browse::tint(value >> 8, self.mono) << 8) | (value & 255))
    }

    fn artwork_layer(&self, image: Arc<gpui::RenderImage>, radius: f32) -> Div {
        // Both exposures use the exact same crop. Neither image participates
        // in flex sizing, even when the second layer fades in or out.
        let layer = || img(image.clone()).absolute().top_0().left_0()
            .size_full().rounded(unit(radius)).object_fit(ObjectFit::Cover);
        div().relative().size_full().flex_none().overflow_hidden()
            .child(layer().grayscale(self.mono == 1.))
            .when(self.mono > 0. && self.mono < 1., |d| {
                d.child(layer().grayscale(true).opacity(self.mono))
            })
    }

    /// One entry of a list, as a card of its own.
    fn line(&self) -> Div {
        row()
            .flex_wrap()
            .gap_3()
            .px_4()
            .py_3()
            .rounded(unit(13.))
            .bg(self.rgb(PANEL))
            .border(unit(1.))
            .border_color(self.rgba(0xffffff0e))
    }
    fn label(&self, s: impl Into<String>) -> Div {
        div().text_size(unit(13.)).text_color(self.rgb(DIM)).child(s.into())
    }
    fn eyebrow(&self, s: impl Into<String>) -> Div {
        div()
            .text_size(unit(11.))
            .font_weight(FontWeight::BOLD)
            .text_color(self.rgb(DIM))
            .child(s.into().to_uppercase())
    }
    fn shade(&self, angle: f32, from: u32, to: u32) -> gpui::Background {
        linear_gradient(angle, linear_color_stop(self.rgba(from), 0.), linear_color_stop(self.rgba(to), 1.))
    }
    fn icon(&self, path: &str) -> gpui::Svg {
        self.tinted(path, TEXT)
    }
    // An SVG takes its colour from its own style, not from the parent's text colour.
    fn tinted(&self, path: &str, color: u32) -> gpui::Svg {
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path d="{path}" fill="none" stroke="white" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
        );
        svg().data(source.as_bytes()).size(unit(18.)).flex_none().text_color(self.rgb(color))
    }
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
            if !self.projected && let Some(item) = item {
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
            .border(unit(RING))
            .border_color(transparent())
            .focus_visible(|s| s.border_color(self.rgb(TEXT)))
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
                s.child(self.icon("M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0 M15 15l6 6"))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(selected, |s| s.bg(self.rgba(0xff334f55)))
                    .child(text),
            )
    }

    fn button(&self, s: impl Into<String>, action: Action) -> Stateful<Div> {
        self.styled_button(s, action, SURFACE, RAISED)
            .border_color(self.rgba(LINE))
    }
    fn primary(&self, s: impl Into<String>, action: Action) -> Stateful<Div> {
        self.styled_button(s, action, ACCENT, ACCENT_HOVER)
            .text_color(self.rgb(0xffffff))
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
            .text_size(unit(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .h(unit(38.))
            .px_4()
            .rounded(unit(12.))
            .bg(self.rgb(bg))
            .hover(move |s| s.bg(self.rgb(hover)))
            .child(s.into())
    }
    fn image(&self, src: &str) -> Option<Arc<gpui::RenderImage>> {
        if src.is_empty() {
            return None;
        }
        self.artwork.borrow_mut().push(src.to_owned());
        self.page.images.get(src).cloned()
    }

    /// The phone's section tabs, laid out across the top for a big screen.
    fn topbar(&self) -> Div {
        // Names matter more than icons, so the icons give way first. In a
        // small window only the open section keeps its name.
        let room = f32::from(self.window.viewport_size().width) - if self.d.playing { 150. } else { 0. };
        let compact = room < 1100.;
        let icons = compact || room >= 1360.;
        let active_section = self.d.location.page.section();
        let tab = |s: Section, path: &str| {
            let active = active_section == s;
            let tab = self.click(Action::Open(Page::Main(s)))
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px(unit(if compact && !active { 10. } else if icons { 14. } else { 11. }))
                .h(unit(38.))
                .rounded(unit(10.))
                .text_size(unit(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(self.rgb(if active { TEXT } else { DIM }))
                .when(active, |d| d.bg(self.rgba(0xffffff1a)))
                .hover(|s| s.text_color(self.rgb(TEXT)))
                .when(icons, |d| d.child(self.tinted(path, if active { 0xff6b7e } else { DIM })))
                .when(!compact || active, |d| d.child(s.title()));
            if compact && !active { activity::tip(tab, s.title()) } else { tab }
        };
        let group = |items: &[(Section, &str)]| {
            let mut g = row()
                .gap(unit(2.))
                .p(unit(3.))
                .rounded(unit(13.))
                .border(unit(1.))
                .border_color(self.rgba(LINE))
                .bg(self.rgba(0xffffff08));
            for &(s, path) in items {
                g = g.child(tab(s, path));
            }
            g
        };
        let round = |path: &str, action: Action, active: bool| {
            self.click(action)
                .size(unit(42.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(unit(12.))
                .bg(self.rgb(if active { RAISED } else { SURFACE }))
                .border_color(self.rgba(LINE))
                .text_color(self.rgb(if active { TEXT } else { DIM }))
                .hover(|s| s.bg(self.rgb(RAISED)).text_color(self.rgb(TEXT)))
                .child(self.tinted(path, if active { TEXT } else { DIM }))
        };
        let mut bar = row()
            .gap_3()
            .px_6()
            .h(unit(72.))
            .flex_none()
            .when(room >= 860., |bar| {
                bar.child(
                    div()
                        .text_size(unit(22.))
                        .font_weight(FontWeight::EXTRA_BOLD)
                        .mr_2()
                        .child("Lichtsaal"),
                )
            })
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
                    .h(unit(42.))
                    .px_4()
                    .rounded(unit(12.))
                    .bg(self.rgba(0xff334f1f))
                    .text_color(self.rgb(0xff8494))
                    .text_size(unit(13.))
                    .font_weight(FontWeight::BOLD)
                    .hover(|s| s.bg(self.rgba(0xff334f33)))
                    .child(self.tinted("M7 4l12 8-12 8z", 0xff8494))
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
            .when(matches!(self.page.update_state, updates::State::Available(_) | updates::State::Ready(_)),
                |button| button.border(unit(2.)).border_color(self.rgb(0xff6b7e))))
    }

    fn picture(&self, item: &Value, w: f32, h: f32) -> Div {
        let mut tile = div()
            .flex_none()
            .relative()
            .w(unit(w))
            .h(unit(h))
            .rounded(unit(14.))
            .overflow_hidden()
            .bg(self.rgb(SURFACE))
            .flex()
            .justify_center()
            .items_center();
        tile = if let Some(image) = self.image(art(item)) {
            tile.child(self.artwork_layer(image, 14.))
        } else {
            tile.child(
                div()
                    .px_3()
                    .text_center()
                    .font_weight(FontWeight::BOLD)
                    .text_size(unit(17.))
                    .text_color(self.rgb(FAINT))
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
                    .size(unit(24.))
                    .rounded_full()
                    .bg(self.rgb(GOOD))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(self.tinted("M4 12l5 5L20 6", 0x0d2518).size(unit(14.))),
            );
        }
        if item["offline"] == true || duration > 0. {
            tile = tile.child(
                div()
                    .absolute()
                    .bottom_2()
                    .right_2()
                    .px(unit(6.))
                    .rounded(unit(6.))
                    .bg(self.rgba(0x0b0d10d9))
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
                    .h(unit(4.))
                    .bg(self.rgba(0x00000099))
                    .child(div().h_full().bg(self.rgb(ACCENT)).w(relative(progress(target) as f32))),
            )
        })
    }

    fn grid(&self, items: &[&Value], video: bool) -> Div {
        let (columns, width) = grid_metrics(self.width, video);
        let section = self.d.location.page.section();
        // Flex wrap would recompute the last card in a row at every zoom tick
        // as gaps and card widths round to physical pixels independently.
        let mut grid = column().gap(unit(18.));
        let mut line = row().items_stretch().gap(unit(18.));
        for (index, &item) in items.iter().enumerate() {
            if index != 0 && index % columns == 0 {
                grid = grid.child(line);
                line = row().items_stretch().gap(unit(18.));
            }
            if video {
                line = line.child(self.video_card(item, width, width * 0.5625));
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
            line = line.child(
                self.card(item, Action::Open(details(section, item)))
                    .flex_none()
                    .w(unit(width))
                    .p(unit(3.))
                    .rounded(unit(18.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .hover(|s| s.bg(self.rgba(0xffffff0a)))
                    .focus_visible(|s| s.border_color(self.rgb(TEXT)).bg(self.rgba(0xffffff0d)))
                    .child(self.picture(item, inner, inner * 1.5))
                    .child(
                        div()
                            .mt_2()
                            .px_1()
                            .text_size(unit(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(text(item, "title").to_owned()),
                    )
                    .child(self.label(format!("{kind}{year}")).px_1().pb_1().text_size(unit(12.)).text_color(self.rgb(0x7d8691))),
            );
        }
        grid.when(!items.is_empty(), |g| g.child(line))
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
            .w(unit(w))
            .h(unit(h))
            .rounded(unit(13.))
            .overflow_hidden()
            .bg(self.rgb(SURFACE));
        if let Some(image) = self.image(backdrop) {
            art = art.child(self.artwork_layer(image, 13.));
        }
        let target = if item["nextEpisode"].is_object() {
            &item["nextEpisode"]
        } else {
            item
        };
        art = art
            .child(div().absolute().top_0().left_0().size_full().bg(self.shade(180., 0x0b0d1000, 0x0b0d10f0)))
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
                            .text_size(unit(21.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .line_height(unit(23.))
                            .truncate()
                            .child(heading.to_owned()),
                    )
                    .child(div().text_size(unit(12.)).text_color(self.rgb(0xe3e6ea)).truncate().child(subtitle)),
            )
            .when(progress(target) > 0., |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .w_full()
                        .h(unit(3.))
                        .bg(self.rgba(0xffffff26))
                        .child(div().h_full().bg(self.rgb(ACCENT)).w(relative(progress(target) as f32))),
                )
            });
        self.card(item, action)
            .flex_none()
            .rounded(unit(16.))
            .p(unit(2.))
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
            .h(unit(height))
            .flex_none()
            .rounded(unit(20.))
            .overflow_hidden()
            .bg(self.rgb(PANEL))
            .border(unit(1.))
            .border_color(self.rgba(0xffffff0e));
        if let Some(image) = self.backdrop(backdrop) {
            hero = hero.child(
                self.artwork_layer(image, 20.)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            );
        } else if self.page.use_poster(backdrop)
            && let Some(image) = self.image(art(item)) {
            hero = hero.child(
                self.artwork_layer(image, 14.)
                    .absolute()
                    .top(unit(24.))
                    .right(unit(28.))
                    .h(unit(height - 48.))
                    .w(unit((height - 48.) / 1.5)),
            );
        }
        let plot = [text(item, "plot"), text(item, "overview")]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        hero.child(div().absolute().top_0().left_0().size_full().bg(self.shade(90., 0x0b0d10f7, 0x0b0d1033)))
            .child(div().absolute().top_0().left_0().size_full().bg(self.shade(180., 0x0b0d1000, 0x0b0d10b3)))
            .child(
                column()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .p_8()
                    .gap_2()
                    .w(relative(0.6))
                    .min_w(unit(320.))
                    .child(self.eyebrow(eyebrow_text).text_color(self.rgb(0xff8494)))
                    .child(
                        div()
                            .text_size(unit(42.))
                            .line_height(unit(44.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .line_clamp(2)
                            .child(text(item, "title").to_owned()),
                    )
                    .when(!meta(item).is_empty(), |d| d.child(self.label(meta(item)).text_color(self.rgb(0xbcc2c9))))
                    .when(!plot.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(unit(14.))
                                .line_height(unit(21.))
                                .text_color(self.rgb(0xd2d5da))
                                .line_clamp(2)
                                .child(plot.to_owned()),
                        )
                    })
                    .child(buttons.mt_2()),
            )
    }

    fn library(&self) -> Div {
        let loc = &self.d.location;
        let data = list(&self.page.data["items"]);
        let items = library_items(data, &loc.query, loc.unwatched);
        let body = column().gap_5();
        if items.is_empty() && !self.page.loading {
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
                    .child(self.label(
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
            let mut strip = row().gap(unit(14.)).w(unit(active.len().min(10) as f32 * (card + 18.) - 14.));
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
            rail = Some(loc.rail.pane("continue", true, strip.pb_1(), self.window, self.cx, self.projected).flex_none());
        }
        let start = loc.offset.min(items.len().saturating_sub(1) / PAGE * PAGE);
        let end = (start + PAGE).min(items.len());
        let grid = self.grid(&items[start..end], false);
        let pager = (items.len() > PAGE).then(|| {
            row()
                .when(start > 0, |r| {
                    r.child(self.button("‹  Previous", Action::Offset(start.saturating_sub(PAGE))))
                })
                .child(self.label(format!("{}–{} of {}", start + 1, end, items.len())).px_2())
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
            return row().child(self.label("Offline · Reconnect the drive and scan the library."));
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
        let item = &self.page.data;
        let plot = text(item, if section.library() { "plot" } else { "overview" });
        let mut summary = column()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(self.eyebrow(
                if item["type"] == "movies" || section == Films {
                    "Movie"
                } else {
                    "TV show"
                },
            ))
            .child(
                div()
                    .text_size(unit(if self.width > 700. { 46. } else { 32. }))
                    .line_height(unit(if self.width > 700. { 48. } else { 34. }))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .child(text(item, "title").to_owned()),
            );
        if !meta(item).is_empty() {
            summary = summary.child(self.label(meta(item)).text_size(unit(14.)).text_color(self.rgb(0xbcc2c9)));
        }
        if !plot.is_empty() {
            summary = summary.child(
                div()
                    .max_w(unit(680.))
                    .text_color(self.rgb(0xd2d5da))
                    .line_height(unit(23.))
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
        if section == Series || (section == Films && item["inLibrary"] != true) {
            actions = actions.child(self.monitor_button(item, None));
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
            .rounded(unit(20.))
            .overflow_hidden()
            .bg(self.rgb(PANEL));
        if let Some(image) = self.backdrop(backdrop) {
            hero = hero
                .child(
                    self.artwork_layer(image, 20.)
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                )
                .child(div().absolute().top_0().left_0().size_full().bg(self.shade(90., 0x0b0d10f5, 0x0b0d1066)))
                .child(div().absolute().top_0().left_0().size_full().bg(self.shade(180., 0x0b0d1000, 0x0b0d10e6)));
        }
        let poster = if self.width > 560. { 210. } else { 0. };
        let mut body = column().gap_4().child(
            hero.child(
                row()
                    .relative()
                    .items_end()
                    .gap_8()
                    .p_8()
                    .pt(unit(80.))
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
                self.line()
                    .gap_4()
                    .child(
                        div()
                            .w(unit(44.))
                            .text_color(self.rgb(DIM))
                            .font_weight(FontWeight::BOLD)
                            .child(format!("E{}", episode["episode"])),
                    )
                    .child(
                        column()
                            .gap_1()
                            .flex_1()
                            .min_w(unit(140.))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(text(episode, "title").to_owned()),
                            )
                            .when(progress(episode) > 0., |c| {
                                c.child(
                                    div()
                                        .w(unit(140.))
                                        .h(unit(3.))
                                        .rounded_full()
                                        .bg(self.rgba(0xffffff1a))
                                        .child(div().h_full().rounded_full().bg(self.rgb(ACCENT)).w(relative(progress(episode) as f32))),
                                )
                            }),
                    )
                    .when(episode["watched"] == true, |r| r.child(self.tinted("M4 12l5 5L20 6", GOOD)))
                    .child(self.library_buttons(episode)),
            );
        }
        for season in list(&item["seasons"]) {
            let number = season["number"].as_u64().unwrap_or_default();
            body = body.child(
                self.line()
                    .child(self.button(
                        format!("Season {number}   ›"),
                        Action::Open(Page::Season(item.clone(), number)),
                    ))
                    .child(spacer())
                    .child(self.monitor_button(item, Some(number)))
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
                .when(self.page.videos.playing != text(item, "id"), |r| {
                    if self.page.videos.queued.contains(text(item, "id")) {
                        r.child(self.label("✓ Queued"))
                    } else {
                        r.child(self.button("Add to queue", queue(item, false)))
                    }
                })
                .when(self.page.videos.can_play_next(text(item, "id")), |r| {
                    r.child(self.button("Play next", queue(item, true)))
                })
                .when(!text(item, "channelId").is_empty(), |r| {
                    r.child(self.button(
                        text(item, "channelName"),
                        Action::Open(Page::Channel(text(item, "channelId").into())),
                    ))
                }),
        );
        let related: Vec<_> = list(&self.page.data["recommendations"]).iter().take(12).collect();
        if !related.is_empty() {
            body = body.child(title("Up next")).child(self.grid(&related, true));
        }
        for comment in list(&self.page.data["comments"]) {
            body = body.child(
                column()
                    .gap_1()
                    .child(self.label(text(comment, "author")))
                    .child(text(comment, "text").to_owned()),
            );
        }
        body
    }

    fn queue(&self) -> Div {
        let mut body = column();
        let items = list(&self.page.data["queue"]);
        if items.is_empty() {
            return body.child(self.label("Add a video from YouTube to play it next."));
        }
        for (i, item) in items.iter().enumerate() {
            let path = format!("/api/queue/{}", encode(text(item, "queueId")));
            body = body.child(
                self.line()
                    .child(self.label(format!("{:02}", i + 1)))
                    .child(
                        self.click(youtube(item))
                            .flex_1()
                            .min_w(unit(110.))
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
    fn monitor_button(&self, item: &Value, season: Option<u64>) -> Div {
        let path = "/api/media/v1/requests/monitors";
        if let Some(m) = list(&item["monitors"]).iter().find(|m| m["season"].as_u64() == season) {
            return row().child(self.button("Stop monitoring", remove(format!("{path}/{}", encode(text(m, "id"))))));
        }
        let label = if season.is_some() {
            "Monitor missing"
        } else if item["media"]["type"] == "movie" {
            "Monitor release"
        } else {
            "Follow new episodes"
        };
        let body = json!({"media":item["media"],"season":season,"qualityProfile":self.d.quality});
        let action = post(path, body);
        let verb = if item["releasePicker"] == "manual" { "List matches for approval" } else { "Download matches automatically" };
        let scope = if season.is_some() { "all missing episodes in this season" }
            else if item["media"]["type"] == "movie" { "this movie" } else { "episodes airing from today onward" };
        row().child(self.button(label, confirm(&format!("{verb} for {scope} · {}?", self.d.quality), action)))
    }

    fn request(&self, item: &Value, target: &Value, scope: Value) -> Div {
        if target["inLibrary"] == true {
            return self.label("In library");
        }
        if !text(target, "requestId").is_empty() {
            return self.label("Requested");
        }
        let body = json!({"media":item["media"],"title":item["title"],"scope":scope,"qualityProfile":self.d.quality,"requestedBy":"user:local"});
        row().child(self.primary(
            format!("Request · {}", self.d.quality),
            Action::Send("POST", "/api/media/v1/requests".into(), body, After::Activity),
        ))
    }
    fn content(&self) -> Div {
        let loc = &self.d.location;
        let data = &self.page.data;
        if data.is_null() && !matches!(loc.page, Page::Video(_)) {
            return column();
        }
        match &loc.page {
            Page::Main(Library | Movies | Shows) => self.library(),
            Page::Main(Queue) => self.queue(),
            Page::Match(_, _) => {
                let mut body = column()
                    .child(self.label(
                        "Search the online catalog by title. The original files stay untouched.",
                    ))
                    .child(row().child(self.button("Use original tags", Action::Match(None))));
                for item in list(&data["items"]) {
                    let media = &item["media"];
                    let tag = format!("{}={}", text(media, "source"), text(media, "id"));
                    body = body.child(
                        self.line()
                            .child(
                                div()
                                    .flex_1()
                                    .child(format!("{}   ·   {}", text(item, "title"), item["year"])),
                            )
                            .child(self.button("Use this title", Action::Match(Some(tag)))),
                    );
                }
                body.when(!loc.query.is_empty() && list(&data["items"]).is_empty(), |r| {
                    r.child(self.label("No matches found."))
                })
            }
            Page::Devices => {
                let mut body = column().child(title("Kodi devices"));
                for device in list(&data["devices"]) {
                    body = body.child(
                        self.line()
                            .child(
                                column()
                                    .gap_1()
                                    .flex_1()
                                    .min_w(unit(200.))
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(text(device, "name").to_owned()))
                                    .child(self.label(text(device, "address"))),
                            )
                            .child(self.button("Use…", Action::Form(Form::new("kodi", device)))),
                    );
                }
                body.when(list(&data["devices"]).is_empty(), |d| {
                    d.child(self.label("No devices found. Turn on control via HTTP in Kodi’s settings."))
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
                        self.line()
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
                    body = body.child(self.line().child(div().flex_1().min_w(unit(240.)).child(text(item, "title").to_owned())).child(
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
                    b.child(self.label(if cfg!(target_os = "macos") {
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
                    return body.child(self.label("No results."));
                }
                body = body.child(self.grid(&items, loc.page.section() == Youtube));
                // More results load on their own near the end. The button only
                // returns when the last attempt failed.
                if self.d.paging {
                    body = body.child(row().justify_center().py_4().child(self.label("Loading more…")));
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
                    .bg(self.rgba(0xffffff0b)),
            );
        }
        if !hero_page {
            header = header.child(
                div()
                    .text_size(unit(34.))
                    .line_height(unit(38.))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .child(heading),
            );
        }
        header = header.child(spacer());
        // A saved setting must not shift the page under the pointer.
        if section == Settings && self.page.busy {
            header = header.child(self.label("Working…"));
        }
        let settings = matches!(loc.page, Page::Main(Settings));
        if settings && d.welcome {
            header = header
                .child(self.button("Open file…", Action::File))
                .child(self.primary(if d.setup.is_none() { "Skip setup" } else { "Done" }, Action::Finish));
        }
        let mut main = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            // Settings read better as a narrow page than spread over a wide window.
            .max_w(unit(if section == Settings { 1100. } else { 1680. }))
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
                .min_w(unit(160.))
                .max_w(unit(560.))
                .h(unit(42.))
                .flex()
                .gap_2()
                .items_center()
                .px_3()
                .rounded(unit(12.))
                .bg(self.rgb(FIELD))
                .border_color(self.rgba(if d.editing { 0xff6074ff } else { LINE }))
                .when(d.draft.is_empty() && !d.editing, |s| s.text_color(self.rgb(DIM)));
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
                            .when(loc.unwatched, |s| s.bg(self.rgba(0xffffff1a))),
                    )
                    .child(self.button("Scan", post("/api/kodi/scan", Value::Null)));
            }
            main = main.child(search);
        }
        if matches!(section, Films | Series) {
            let mut nav = row()
                .gap(unit(2.))
                .p(unit(3.))
                .rounded(unit(13.))
                .border(unit(1.))
                .border_color(self.rgba(LINE))
                .bg(self.rgba(0xffffff08));
            for q in ["1080p", "4k", "any"] {
                nav = nav.child(
                    self.click(Action::Quality(q))
                        .h(unit(34.))
                        .px_4()
                        .flex()
                        .items_center()
                        .rounded(unit(10.))
                        .text_size(unit(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(self.rgb(if d.quality == q { TEXT } else { DIM }))
                        .when(d.quality == q, |s| s.bg(self.rgba(0xffffff1a)))
                        .child(q),
                );
            }
            main = main.child(row().child(self.eyebrow("Quality").mr_2()).child(nav));
        }
        let notice = || row().gap_3().px_4().py_3().rounded(unit(12.)).border(unit(1.));
        if let Some((question, action)) = &d.confirm {
            main = main.child(
                notice()
                    .border_color(self.rgba(LINE))
                    .bg(self.rgb(PANEL))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(question.clone()))
                    .child(self.button("Cancel", Action::Dismiss))
                    .child(self.primary("Confirm", action.clone())),
            );
        } else if (self.page.busy && section != Settings) || (self.page.loading && self.page.data.is_null()) {
            main = main.child(self.label(if self.page.busy { "Working…" } else { "Loading…" }));
        } else if !self.page.message.is_empty() {
            main = main.child(
                notice()
                    .border_color(self.rgba(0xffc65c30))
                    .bg(self.rgba(0xffc65c0c))
                    .child(div().flex_1().text_size(unit(14.)).text_color(self.rgb(0xd5bd8e)).child(self.page.message.clone()))
                    .child(self.button("Dismiss", Action::Dismiss)),
            );
        }
        // An empty loading frame would clamp a restored Back position to zero.
        if self.page.loading && self.page.data.is_null() && d.form.is_none() && !matches!(loc.page, Page::Video(_)) {
            return main;
        }
        // The categories come first, so their focus ids don't depend on the page.
        let wide = self.width > 820.;
        let tabs = settings.then(|| {
            self.zone.set(Zone::Side);
            self.settings_tabs(wide)
        });
        self.zone.set(Zone::Content);
        let pane = if let Some(form) = &d.form {
            d.form_scroll
                .pane("form-scroll", false, self.form(form), self.window, self.cx, self.projected)
        } else {
            loc.scroll
                .pane("desktop-scroll", false, self.content().pb_6(), self.window, self.cx, self.projected)
        };
        self.zone.set(Zone::Chrome);
        match tabs {
            Some(tabs) => main.child(
                div()
                    .flex()
                    .when(!wide, |d| d.flex_col())
                    .flex_1()
                    .min_h_0()
                    .gap(unit(if wide { 32. } else { 16. }))
                    .child(tabs)
                    .child(pane.flex_1().min_w_0().min_h_0()),
            ),
            None => main.child(pane.flex_1().min_h_0()),
        }
    }

    /// The keys that work here, always on screen like a console's button guide.
    fn hints(&self) -> Div {
        let d = self.d;
        let key = |k: &str, what: &str| {
            row()
                .gap_2()
                .child(
                    div()
                        .px(unit(7.))
                        .h(unit(22.))
                        .flex()
                        .items_center()
                        .rounded(unit(6.))
                        .bg(self.rgb(SURFACE))
                        .border(unit(1.))
                        .border_color(self.rgba(LINE))
                        .text_size(unit(11.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(self.rgb(TEXT))
                        .child(k.to_owned()),
                )
                .child(div().text_size(unit(12.)).text_color(self.rgb(DIM)).child(what.to_owned()))
        };
        let mut bar = row().gap_5().px_6().h(unit(46.)).flex_none().border_t(unit(1.)).border_color(self.rgba(0xffffff0e));
        if d.editing && d.form.is_some() {
            bar = bar
                .child(key("⏎", "Next field"))
                .child(key(if cfg!(target_os = "macos") { "⌘S" } else { "Ctrl S" }, "Save"))
                .child(key("esc", "Cancel"));
        } else if d.editing {
            bar = bar
                .child(key("⏎", "Search"))
                .child(key("esc", "Stop typing"));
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

impl PageFrame {
    fn use_poster(&self, backdrop: &str) -> bool {
        // A slow backdrop is still the selected source. Only a missing or
        // failed backdrop gets the narrow poster composition.
        backdrop.is_empty() || self.unavailable.contains(backdrop)
    }
}

fn artwork_requests(mut wanted: Vec<String>) -> Vec<String> {
    let mut unique = HashSet::new();
    wanted.retain(|url| unique.insert(url.clone()));
    wanted.truncate(48);
    wanted
}

impl Desktop {
    // Limit both concurrent downloads and texture lifetime to the visible page.
    fn artwork(&mut self, wanted: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let mut wanted = artwork_requests(wanted);
        let set: HashSet<_> = wanted.iter().cloned().collect();
        if self.attempted == set {
            return;
        }
        self.attempted = set;
        self.live.unavailable.retain(|url| self.attempted.contains(url));
        // Pictures that are still wanted keep loading while the page scrolls.
        self.art_jobs.retain(|url, (_, task)| {
            let keep = self.attempted.contains(url);
            if !keep {
                task.abort();
            }
            keep
        });
        self.live.images.retain(|url, image| {
            if self.attempted.contains(url) {
                return true;
            }
            cx.drop_image(image.clone(), Some(window));
            false
        });
        let Some(http) = self.http.clone() else { return };
        wanted.retain(|s| !self.live.images.contains_key(s) && !self.live.unavailable.contains(s) && !self.art_jobs.contains_key(s));
        for url in wanted {
            self.art_revision += 1;
            let revision = self.art_revision;
            let (http, player, slots, source) = (http.clone(), self.services.player.clone(), self.art_slots.clone(), url.clone());
            let task = self.services.runtime.spawn(async move {
                let _slot = slots.acquire_owned().await.ok()?;
                tokio::time::timeout(Duration::from_secs(8), crate::browse::fetch(&source, &http, player.as_ref())).await.ok().flatten()
            });
            self.art_jobs.insert(url.clone(), (revision, task.abort_handle()));
            cx.spawn(async move |view, cx| {
                let image = task.await.ok().flatten();
                let _ = view.update(cx, |v, cx| {
                    // Dropped, and perhaps asked for again since.
                    if v.art_jobs.get(&url).is_none_or(|(current, _)| *current != revision) {
                        return;
                    }
                    v.art_jobs.remove(&url);
                    if let Some(image) = image {
                        v.live.images.insert(url, image);
                    } else {
                        v.live.unavailable.insert(url);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.panel(window, cx, 0., None)
    }
}

impl Desktop {
    pub fn frame(&self) -> PageFrame {
        self.live.clone()
    }

    pub fn prepare_projection(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.live.loading || (self.preparing_art && !self.art_jobs.is_empty()) {
            return false;
        }
        self.preparing_art = true;
        // Discover the actual page's artwork while the projector still covers it.
        // No prepaint, input handlers, or scroll offsets are installed here.
        self.nav.begin();
        let ui = self.ui(window, cx, 0., None);
        // Preserve the focus IDs used to pick the library spotlight.
        let _ = ui.topbar();
        let _ = ui.main();
        self.artwork(ui.artwork.into_inner(), window, cx);
        self.art_jobs.is_empty()
    }

    pub fn projection(view: gpui::Entity<Self>, page: std::rc::Rc<PageFrame>, scale: f32, mono: f32) -> Div {
        use gpui::{AvailableSpace, canvas, px};
        let rem = px(16. * scale);
        // Keep the full window width for breakpoints and column counts. Give
        // the scaled layout its own origin, clipping and text metrics.
        div().relative().size_full().child(canvas(
            move |bounds, window, cx| {
                window.with_rem_size(Some(rem), |window| {
                    let mut panel = div().child(view.update(cx, |d, cx| d.panel(window, cx, mono, Some(&page))))
                        .w(bounds.size.width).h(bounds.size.height).into_any_element();
                    panel.prepaint_as_root(bounds.origin, bounds.size.map(AvailableSpace::Definite), window, cx);
                    panel
                })
            },
            move |_, mut panel, window, cx| {
                window.with_rem_size(Some(rem), |window| panel.paint(window, cx));
            },
        ).size_full())
        .child(div().absolute().inset_0().occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation()))
    }

    fn ui<'a, 'b>(&'a self, window: &'a Window, cx: &'a Context<'b, Self>, mono: f32, page: Option<&'a PageFrame>) -> Ui<'a, 'b> {
        let w = f32::from(window.viewport_size().width);
        Ui {
            d: self,
            page: page.unwrap_or(&self.live),
            projected: page.is_some(),
            mono,
            window,
            cx,
            width: (w.min(1680.) - 48. - 4.).max(110.),
            id: Cell::new(0),
            zone: Cell::new(Zone::Chrome),
            artwork: RefCell::new(vec![]),
        }
    }

    fn panel(&mut self, window: &mut Window, cx: &mut Context<Self>, mono: f32, page: Option<&PageFrame>) -> gpui::AnyElement {
        if page.is_none() { self.poll(cx); }
        self.nav.begin();
        let overlay = self.overlay();
        let ui = self.ui(window, cx, mono, page);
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
                .text_size(unit(14.))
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
                        .rounded(unit(20.))
                        .bg(rgba(0x0b0d10d9))
                        .border(unit(1.))
                        .border_color(rgba(0xffffff14))
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .mb_3()
                                .child(div().text_size(unit(20.)).font_weight(FontWeight::BOLD).child("Playback"))
                                .child(done),
                        )
                        .child(body),
                )
                .into_any_element();
        }
        let topbar = ui.topbar();
        let main = ui.main();
        let hints = ui.hints();
        let root = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(ui.rgb(BG))
            .text_color(ui.rgb(TEXT))
            .text_size(unit(14.))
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
                    .h(unit(520.))
                    .bg(ui.shade(180., 0x1c2834d9, 0x0b0d1000)),
            )
            .child(topbar.relative())
            .child(main.relative())
            .child(hints.relative())
            .children(self.menu.as_ref().map(|menu| ui.menu(menu)));
        // The live page may already contain new results. Defer pagination,
        // image eviction and focus restoration until the camera lands.
        if page.is_some() { return root.into_any_element(); }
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
        if !self.live.loading
            && !self.live.data.is_null()
            && let Some(id) = self.nav.restore.take()
            && let Some(handle) = self.nav.get(id)
        {
            cx.defer_in(window, move |_, window, cx| window.focus(&handle, cx));
        }
        root.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_backdrop_does_not_replace_a_poster_mid_zoom() {
        let mut live = PageFrame {
            data: json!({"items":[{"id":7,"title":"Arcane"}]}),
            ..Default::default()
        };
        let entering = live.clone();
        assert!(entering.use_poster(""));
        assert!(!entering.use_poster("wide.jpg"));
        live.unavailable.insert("wide.jpg".into());
        live.data["items"][0]["title"] = json!("Another show");
        live.videos.queued.insert("new".into());
        assert!(live.use_poster("wide.jpg"));
        assert!(!entering.use_poster("wide.jpg"));
        assert_eq!(entering.data["items"][0]["title"], "Arcane");
        assert!(entering.videos.queued.is_empty());
    }

    #[test]
    fn repeated_shelf_artwork_only_uses_one_decode_slot() {
        let mut requests = vec!["wide.jpg".to_owned(); 50];
        requests.extend((0..60).map(|i| format!("poster-{i}")));
        let selected = artwork_requests(requests);
        assert_eq!(selected.len(), 48);
        assert_eq!(selected[0], "wide.jpg");
        assert_eq!(selected[47], "poster-46");
    }

    #[test]
    fn rows_use_desktop_columns_even_when_rounded_widths_would_wrap() {
        for (width, video, columns) in [(1098., false, 6), (1182., true, 4), (1628., false, 8)] {
            let (count, card) = grid_metrics(width, video);
            assert_eq!(count, columns);
            let mut would_wrap = false;
            for step in 40..=100 {
                let scale = step as f32 / 100.;
                let occupied = (card * scale).round() * count as f32
                    + (18. * scale).round() * (count - 1) as f32;
                would_wrap |= occupied > (width * scale).round();
            }
            assert!(would_wrap);
        }
    }
}
