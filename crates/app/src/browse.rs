//! Native, widescreen companion to the phone's media browser.
use gpui::{Div, FontWeight, ObjectFit, RenderImage, Window, div, img, prelude::*, px, rgb};
use kodiyt_server::{
    Server,
    screen::{Card, Display},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::watch, task::JoinSet};

type Artwork = Arc<RenderImage>;

#[derive(Clone, Default)]
pub struct Scene {
    pub display: Display,
    pub next: Option<gateway::NextEpisode>,
    answer: Option<tokio::sync::mpsc::Sender<(u64, bool)>>,
    pub images: HashMap<String, Artwork>,
}

// Phone messages can name artwork, but must never become arbitrary fetches
// from the Mac. Kodi references go only through its configured player.
fn public_art(source: &str) -> Option<url::Url> {
    let url = url::Url::parse(source).ok()?;
    let host = url.host_str()?;
    (url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && (matches!(
            host,
            "image.tmdb.org"
                | "images.metahub.space"
                | "episodes.metahub.space"
                | "live.metahub.space"
                | "i.ytimg.com"
                | "img.youtube.com"
        ) || host.ends_with(".ytimg.com")))
    .then_some(url)
}

async fn fetch(source: &str, http: &reqwest::Client, player: &dyn gateway::Player) -> Option<Artwork> {
    let local = source.strip_prefix("/api/kodi/image?").and_then(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == "url")
            .map(|(_, v)| v.into_owned())
    });
    let source = local.as_deref().unwrap_or(source);
    let bytes = if local.is_some() && source.starts_with("image://") {
        player.fetch_image(source).await.ok()?.bytes.to_vec()
    } else {
        let mut response = http.get(public_art(source)?).send().await.ok()?.error_for_status().ok()?;
        let mut bytes = Vec::new();
        while let Some(part) = response.chunk().await.ok()? {
            if bytes.len() + part.len() > 8 * 1024 * 1024 {
                return None;
            }
            bytes.extend_from_slice(&part);
        }
        bytes
    };
    tokio::task::spawn_blocking(move || decode(&bytes)).await.ok()?
}

fn decode(bytes: &[u8]) -> Option<Artwork> {
    use image::{ImageFormat, ImageReader, Limits};
    let format = image::guess_format(bytes).ok()?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP) {
        return None;
    }
    let mut reader = ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let bitmap = reader.decode().ok()?;
    let mut buffer = if bitmap.width() > 900 || bitmap.height() > 840 {
        bitmap.thumbnail(900, 840)
    } else {
        bitmap
    }
    .into_rgba8();
    for pixel in buffer.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(buffer)])))
}

// Publish text immediately. Limit work to three fetches and the current row,
// even when the owner scrolls faster than the artwork service can respond.
pub fn start(runtime: &tokio::runtime::Runtime, server: &Server) -> watch::Receiver<Scene> {
    let mut display = server.pairing.screen.subscribe();
    let player = server.artwork_player();
    let gateway = server.playback_gateway();
    let mut next = gateway.upcoming();
    let (answer, mut commands) = tokio::sync::mpsc::channel(2);
    runtime.spawn(async move {
        while let Some((token, play)) = commands.recv().await {
            if let Err(e) = gateway.answer_next(token, play).await {
                eprintln!("Next episode: {e}");
            }
        }
    });
    let (tx, rx) = watch::channel(Scene::default());
    runtime.spawn(async move {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(6))
            .build()
            .ok();
        let mut scene = Scene {
            display: display.borrow_and_update().clone(),
            next: next.borrow_and_update().clone(),
            answer: Some(answer),
            ..Default::default()
        };
        let mut jobs = JoinSet::new();
        let mut attempted = HashSet::new();
        let mut pending = HashMap::<String, tokio::task::AbortHandle>::new();
        loop {
            let upcoming = scene.next.as_ref().map(next_card);
            let cards = if let Some(card) = upcoming.as_ref() {
                std::slice::from_ref(card)
            } else {
                scene.display.browse.as_ref().map(|b| b.cards.as_slice()).unwrap_or_default()
            };
            let wanted = |url: &String| cards.iter().any(|c| c.art == *url);
            pending.retain(|url, job| {
                if !wanted(url) {
                    job.abort();
                    return false;
                }
                !job.is_finished()
            });
            attempted.retain(wanted);
            scene.images.retain(|url, _| wanted(url));
            if let Some(http) = &client {
                for card in cards {
                    if jobs.len() >= 3 {
                        break;
                    }
                    if card.art.is_empty() || !attempted.insert(card.art.clone()) {
                        continue;
                    }
                    let (url, http, player) = (card.art.clone(), http.clone(), player.clone());
                    let job = jobs.spawn(async move {
                        let image = tokio::time::timeout(Duration::from_secs(7), fetch(&url, &http, player.as_ref()))
                            .await
                            .ok()
                            .flatten();
                        (url, image)
                    });
                    pending.insert(card.art.clone(), job);
                }
            }
            if tx.send(scene.clone()).is_err() {
                break;
            }
            tokio::select! {
                result=next.changed()=>{
                    if result.is_err(){break;}
                    scene.next=next.borrow_and_update().clone();
                },
                result = display.changed() => {
                    if result.is_err() {break;}
                    scene.display = display.borrow_and_update().clone();
                },
                Some(done) = jobs.join_next(), if !jobs.is_empty() => {
                    if let Ok((url,Some(image)))=done {scene.images.insert(url,image);}
                },
                _ = tx.closed() => break,
            }
        }
    });
    rx
}

const PAPER: u32 = 0xf5f6fa;
const SOFT: u32 = 0xabb3c4;
const RED: u32 = 0xff6064;

fn label(text: impl Into<String>, size: f32, color: u32) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(size * 1.25))
        .text_color(rgb(color))
        .child(text.into())
}

fn next_card(next: &gateway::NextEpisode) -> Card {
    Card { title: next.title.clone(), meta: next.meta.clone(), art: next.art.clone(), ..Default::default() }
}

impl Scene {
    pub fn respond(&self, play: bool) {
        if let (Some(next), Some(answer)) = (&self.next, &self.answer) {
            let _ = answer.try_send((next.token, play));
        }
    }
    pub fn render_next(&self, next: &gateway::NextEpisode, window: &Window) -> Div {
        let u = (f32::from(window.viewport_size().width) / 900.)
            .min(f32::from(window.viewport_size().height) / 540.)
            .clamp(0.55, 2.);
        let button = |play: bool| {
            let tx = self.answer.clone();
            let token = next.token;
            div()
                .px_5()
                .py_3()
                .rounded_lg()
                .cursor_pointer()
                .bg(rgb(if play { 0xff334f } else { 0x303641 }))
                .child(
                    label(if play { "Play now" } else { "Cancel" }, 18. * u, PAPER).font_weight(FontWeight::SEMIBOLD),
                )
                .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    if let Some(tx) = &tx {
                        let _ = tx.try_send((token, play));
                    }
                })
        };
        div().size_full().flex().items_center().justify_center().bg(rgb(0x0b0d10)).child(
            div()
                .flex()
                .items_center()
                .p_6()
                .gap_6()
                .rounded_xl()
                .bg(rgb(0x171b20))
                .child(self.art(&next_card(next), 288. * u, 162. * u))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .w(px(380. * u))
                        .child(
                            label(format!("UP NEXT IN {}s", next.seconds), 15. * u, RED).font_weight(FontWeight::BOLD),
                        )
                        .child(label(next.title.clone(), 29. * u, PAPER).truncate().font_weight(FontWeight::BOLD))
                        .child(label(next.meta.clone(), 18. * u, SOFT).truncate())
                        .child(div().mt_3().flex().gap_3().child(button(true)).child(button(false))),
                ),
        )
    }

    fn art(&self, card: &Card, w: f32, h: f32) -> Div {
        let mut panel = div()
            .flex_none()
            .w(px(w))
            .h(px(h))
            .rounded_lg()
            .overflow_hidden()
            .bg(rgb(0x202530))
            .flex()
            .items_center()
            .justify_center();
        if let Some(image) = self.images.get(&card.art) {
            panel = panel.child(img(image.clone()).size_full().object_fit(ObjectFit::Cover));
        } else {
            panel = panel.child(
                label(card.title.chars().next().unwrap_or('K').to_string(), h * 0.32, 0x596275).font_weight(FontWeight::BOLD),
            );
        }
        panel
    }

    pub fn render(&self, window: &Window) -> Div {
        let size = window.viewport_size();
        let w = f32::from(size.width);
        let h = f32::from(size.height);
        let u = (w / 1120.).min(h / 630.);
        let count = self.display.phones;
        let mut body = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x0d1017))
            .px(px(52. * u))
            .py(px(36. * u))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(14. * u))
                    .child(label("Lichtsaal", 24. * u, PAPER).font_weight(FontWeight::BOLD))
                    .child(label("●  WATCH TOGETHER", 14. * u, RED).font_weight(FontWeight::SEMIBOLD))
                    .child(div().flex_1())
                    .child(label(
                        if count == 1 {
                            "1 remote connected".to_string()
                        } else {
                            format!("{count} remotes connected")
                        },
                        16. * u,
                        SOFT,
                    )),
            );
        let Some(page) = &self.display.browse else {
            return body.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(18. * u))
                    .child(label("What should we watch?", 54. * u, PAPER).font_weight(FontWeight::BOLD))
                    .child(label(
                        "Tap the screen icon on your phone and choose “Show on TV”.",
                        23. * u,
                        SOFT,
                    ))
                    .child(label(
                        "To invite someone, open the same menu and show the QR code.",
                        18. * u,
                        SOFT,
                    )),
            );
        };
        let Some(hero) = page.cards.first() else {
            return body.child(
                div().flex_1().flex().items_center().child(
                    label(
                        if page.section.is_empty() {
                            "Choose a title on your phone"
                        } else {
                            &page.section
                        },
                        40. * u,
                        PAPER,
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                ),
            );
        };
        let has_row = page.cards.len() > 1;
        let height: f32 = if has_row { 280. } else { 440. };
        let (aw, ah) = if page.wide {
            (height.min(286.) * 16. / 9., height.min(286.))
        } else {
            (height * 2. / 3., height)
        };
        let title_size = if hero.title.chars().count() > 36 { 31. } else { 42. };
        let copy = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10. * u))
            .child(
                label(page.section.clone(), 18. * u, RED)
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                label(hero.title.clone(), title_size * u, PAPER)
                    .font_weight(FontWeight::BOLD)
                    .line_clamp(2),
            )
            .when(!hero.meta.is_empty(), |d| {
                d.child(label(hero.meta.clone(), 18. * u, SOFT).line_clamp(2))
            })
            .when(!hero.description.is_empty(), |d| {
                d.child(label(hero.description.clone(), 20. * u, 0xd4d8e1).line_clamp(if has_row { 4 } else { 7 }))
            });
        body = body.child(
            div()
                .w_full()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(40. * u))
                .child(self.art(hero, aw * u, ah * u))
                .child(copy),
        );
        if has_row {
            let landscape = page.wide || page.detail;
            let n = if landscape { 4 } else { 7 };
            let cw = (w - 104. * u - (n - 1) as f32 * 16. * u) / n as f32;
            let ch = if landscape { cw * 9. / 16. } else { cw * 1.5 };
            let ch = ch.min(142. * u);
            let cw = if landscape { ch * 16. / 9. } else { ch * 2. / 3. };
            let row = div()
                .flex()
                .gap(px(16. * u))
                .children(page.cards.iter().skip(1).take(n).map(|c| {
                    div()
                        .flex()
                        .flex_col()
                        .w(px(cw))
                        .gap(px(6. * u))
                        .child(self.art(c, cw, ch))
                        .child(label(c.title.clone(), 15. * u, PAPER).truncate())
                }));
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10. * u))
                    .child(
                        label(if page.detail { "Episodes" } else { "More to explore" }, 16. * u, SOFT)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(row),
            );
        }
        body
    }
}
