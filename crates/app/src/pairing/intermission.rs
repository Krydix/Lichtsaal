use super::Layout;
use crate::browse::Scene;
use gpui::{Div, FontWeight, MouseButton, ObjectFit, StyledImage, div, img, prelude::*, px, rgb};

impl Layout {
    pub(super) fn program(self, scene: &Scene) -> Div {
        let u = self.0;
        let Some(next) = &scene.next else {
            return div();
        };
        let ink = rgb(0x181818);
        let text = |s: String, size: f32| {
            div()
                .w(px(656. * u))
                .text_center()
                .text_size(px(size * u))
                .line_height(px(size * 1.25 * u))
                .truncate()
                .child(s)
        };
        let rule = || div().w(px(116. * u)).h(px(1.5 * u)).bg(ink);
        let action = |play: bool| {
            let scene = scene.clone();
            div()
                .w(px(188. * u))
                .h(px(54. * u))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(23. * u))
                .cursor_pointer()
                .border_2()
                .border_color(ink)
                .when(play, |d| d.bg(ink).text_color(rgb(0xeeeeee)))
                .hover(|d| d.opacity(0.7))
                .child(if play { "Play now" } else { "Cancel" })
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    scene.respond(play);
                })
        };
        let still = scene.images.get(&format!("next:{}", next.token));
        div()
            .flex_none()
            .w(px(720. * u))
            .h(px(620. * u))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12. * u))
            .font_family(crate::board::PLACARD)
            .text_color(ink)
            .child(
                div()
                    .flex()
                    .gap(px(20. * u))
                    .items_center()
                    .child(rule())
                    .child(div().text_size(px(23. * u)).child(if next.seconds == 0 {
                        "N O W   S H O W I N G".to_owned()
                    } else {
                        format!("U P   N E X T    ·    {:02}", next.seconds)
                    }))
                    .child(rule()),
            )
            .child(
                div()
                    .w(px(512. * u))
                    .h(px(292. * u))
                    .p(px(5. * u))
                    .border_1()
                    .border_color(ink)
                    .child(
                        div()
                            .relative()
                            .size_full()
                            .overflow_hidden()
                            .bg(ink)
                            .flex()
                            .items_center()
                            .justify_center()
                            .when_some(still, |d, art| {
                                d.child(
                                    img(art.clone())
                                        .size_full()
                                        .object_fit(ObjectFit::Cover)
                                        .grayscale(true)
                                        .opacity(0.94),
                                )
                            })
                            .when(still.is_none(), |d| {
                                d.text_color(rgb(0xeeeeee))
                                    .text_size(px(35. * u))
                                    .font_family(crate::board::PROGRAMME)
                                    .child("L i c h t s a a l")
                            }),
                    ),
            )
            .child(
                text(
                    next.title.clone(),
                    if next.title.chars().count() > 26 {
                        36.
                    } else {
                        48.
                    },
                )
                .font_family(crate::board::PROGRAMME)
                .font_weight(FontWeight::BOLD),
            )
            .child(text(next.meta.clone(), 24.))
            .child(
                div()
                    .mt(px(12. * u))
                    .flex()
                    .gap(px(18. * u))
                    .h(px(54. * u))
                    .items_center()
                    .when(next.seconds > 0, |row| {
                        row.child(action(false)).child(action(true))
                    })
                    .when(next.seconds == 0, |row| {
                        row.text_size(px(23. * u)).child("◆")
                    }),
            )
    }
}
