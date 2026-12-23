use super::*;
use gpui::{ClickEvent, MouseButton, MouseDownEvent, Pixels, Point, anchored};

const ADD: &str = "M12 5v14 M5 12h14";
const DONE: &str = "M4 12l5 5L20 6";
const PLAY: &str = "M7 4l12 8-12 8z";
const MORE: &str = "M12 5v.1 M12 12v.1 M12 19v.1";

struct Hint(&'static str);
impl Render for Hint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(RAISED))
            .text_color(rgb(TEXT))
            .text_sm()
            .child(self.0)
    }
}

impl Desktop {
    pub(in crate::desktop) fn open_menu(
        &mut self,
        item: &Value,
        position: Point<Pixels>,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.blur();
        window.focus(&self.focus, cx);
        let id = text(item, "id");
        let mut items = vec![];
        if self.live.videos.playing != id && !self.live.videos.queued.contains(id) {
            items.push(Choice::new("Add to queue", false, queue(item, false)));
        }
        if self.live.videos.can_play_next(id) {
            items.push(Choice::new("Play next", false, queue(item, true)));
        }
        items.push(Choice::new("Details", false, Action::Open(Page::Video(item.clone()))));
        items.push(Choice::new("Copy link", false, Action::CopyLink(id.into())));
        self.menu = Some(Menu {
            target: gpui::Bounds::new(position, Default::default()),
            items,
            selected: keyboard.then_some(0),
            opener: None,
            scroll: Default::default(),
        });
        cx.stop_propagation();
        cx.notify();
    }

    /// The choices of a setting, below the control that shows the current one.
    pub(super) fn open_picker(
        &mut self,
        opener: usize,
        items: Vec<Choice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let bounds = self.nav.stops.borrow().get(opener).cloned().flatten().and_then(|stop| stop.bounds);
        let Some(bounds) = bounds.filter(|_| !items.is_empty()) else { return };
        self.blur();
        window.focus(&self.focus, cx);
        let current = items.iter().position(|item| item.checked).unwrap_or(0);
        let mut menu = Menu {
            // A control records the area inside its focus ring.
            target: bounds.dilate(window.rem_size() * (RING / 16.)),
            items,
            selected: None,
            opener: Some(opener),
            scroll: Default::default(),
        };
        // Arrows continue from the current value.
        menu.select(current);
        self.menu = Some(menu);
        cx.notify();
    }
}

impl Ui<'_, '_> {
    pub(super) fn video_card(&self, item: &Value, width: f32, height: f32) -> Div {
        let id = text(item, "id");
        let status = &self.page.videos;
        let (glyph, help) = if status.playing == id {
            (PLAY, "Now playing")
        } else if status.queued.contains(id) {
            (DONE, "Already in queue")
        } else {
            (ADD, "Add to queue")
        };
        // A separate hit target keeps a click on the badge from also starting playback.
        let badge = if glyph == ADD {
            self.quiet_click(queue(item, false)).hover(|s| s.bg(self.rgb(RAISED)))
        } else {
            // Reserve the same control id when a queue update arrives mid-click.
            self.quiet()
        }
        .absolute()
        .top_2()
        .left_2()
        .size(unit(32.))
        .rounded_full()
        .bg(self.rgba(0x0b0c10d9))
        .border(unit(1.))
        .border_color(self.rgba(0xffffff38))
        .flex()
        .justify_center()
        .items_center()
        .block_mouse_except_scroll()
        .tooltip(move |_, cx| cx.new(|_| Hint(help)).into())
        .child(self.icon(glyph));

        let video = item.clone();
        let more = self
            .quiet()
            .cursor_pointer()
            .flex_none()
            .size(unit(30.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .hover(|s| s.bg(self.rgb(RAISED)))
            .active(|s| s.opacity(0.65))
            .tooltip(|_, cx| cx.new(|_| Hint("More actions")).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(self.cx.listener(move |v, e: &ClickEvent, window, cx| {
                v.open_menu(&video, e.position(), e.mouse_position().is_none(), window, cx);
            }))
            .child(self.icon(MORE));
        let channel = text(item, "channelName");
        let channel_id = text(item, "channelId");
        let byline = if channel_id.is_empty() || channel.is_empty() {
            self.label(channel).truncate().into_any_element()
        } else {
            self.quiet_click(Action::Open(Page::Channel(channel_id.into())))
                .text_size(unit(13.))
                .text_color(self.rgb(DIM))
                .truncate()
                .hover(|s| s.text_color(self.rgb(TEXT)).underline())
                .child(channel.to_owned())
                .into_any_element()
        };
        let video = item.clone();
        column()
            .w(unit(width))
            .gap_1()
            .mb_2()
            .on_mouse_down(
                MouseButton::Right,
                self.cx.listener(move |v, e: &MouseDownEvent, window, cx| {
                    v.open_menu(&video, e.position, false, window, cx);
                }),
            )
            .child(
                div()
                    .relative()
                    .w(unit(width))
                    .h(unit(height))
                    .child(
                        self.card(item, youtube(item))
                            .rounded(unit(17.))
                            .hover(|s| s.opacity(0.85))
                            .child(self.picture(item, width - 4., height - 4.)),
                    )
                    .child(badge),
            )
            .child(
                row()
                    .items_start()
                    .gap_1()
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .mt_1()
                            .child(
                                self.quiet_click(Action::Open(Page::Video(item.clone())))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .hover(|s| s.underline())
                                    .child(text(item, "title").to_owned()),
                            )
                            .child(byline),
                    )
                    .child(more),
            )
    }

    pub(super) fn menu(&self, menu: &Menu) -> Div {
        // Open below, or above where there is more room, and scroll rather
        // than cover the control: it shows the current choice.
        let gap = self.window.rem_size() * 0.25;
        let below = self.window.viewport_size().height - menu.target.bottom();
        let room = below.max(menu.target.top()) - gap * 2.;
        let mut list = column()
            .id("menu")
            .gap(unit(2.))
            .w(unit(MENU))
            .max_h(room.min(self.window.rem_size() * (340. / 16.)))
            .overflow_y_scroll()
            .track_scroll(&menu.scroll)
            .p_1()
            .rounded_lg()
            .shadow_lg()
            .border(unit(1.))
            .border_color(self.rgba(LINE))
            .bg(self.rgb(SURFACE))
            .occlude();
        for (i, item) in menu.items.iter().enumerate() {
            list = list.child(
                self.click(item.action.clone())
                    .flex()
                    .flex_none()
                    .items_center()
                    .text_size(unit(13.))
                    .rounded_md()
                    .px_3()
                    .py_2()
                    .when(menu.selected == Some(i), |s| s.bg(self.rgb(RAISED)))
                    .hover(|s| s.bg(self.rgb(RAISED)))
                    .child(div().flex_1().min_w_0().truncate().child(item.name.clone()))
                    .when(item.checked, |s| s.child(self.icon(DONE).size(unit(15.)))),
            );
        }
        // Catch outside presses before they can also start a video underneath.
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_any_mouse_down(self.cx.listener(|v, _, _, cx| {
                v.menu = None;
                cx.stop_propagation();
                cx.notify();
            }))
            .on_scroll(self.cx.listener(|v, _, _, cx| {
                v.menu = None;
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                anchored()
                    .attach(menu.target, gpui::Anchor::BottomLeft)
                    .offset(gpui::point(gpui::px(0.), gap))
                    .snap_to_window()
                    .child(list),
            )
    }
}
