//! Native, widescreen companion to the phone's media browser.
use gpui::{StyledImage, Div, FontWeight, ObjectFit, RenderImage, div, img, prelude::*, px, rgb};
use lichtsaal_server::{
    Server,
    screen::{Browse, Card, Display, Page},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::watch, task::JoinSet};

type Artwork = Arc<RenderImage>;

enum Response {
    Episode(u64, bool),
    Cue(u64, Option<f64>),
    Following(u64),
}

#[derive(Clone, Default)]
pub struct Scene {
    pub display: Display,
    pub loading_title: Option<String>,
    pub next: Option<gateway::NextEpisode>,
    pub next_started: Option<Instant>,
    /// Known while the current episode plays, for the projection beside the credits.
    pub following: Option<gateway::NextEpisode>,
    pub segments: gateway::Segments,
    answer: Option<tokio::sync::mpsc::Sender<Response>>,
    screen: Option<lichtsaal_server::screen::Screen>,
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

pub(crate) async fn fetch(source: &str, http: &reqwest::Client, player: &dyn gateway::Player) -> Option<Artwork> {
    let local = source.strip_prefix("/api/kodi/image?").and_then(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == "url")
            .map(|(_, v)| v.into_owned())
    });
    let source = local.as_deref().unwrap_or(source);
    let bytes = if local.is_some() && (source.starts_with("image://") || source.starts_with("lichtsaal-art:")) {
        player.fetch_image(source).await.ok()?.bytes.to_vec()
    } else if let Some(image) = match (local.is_some(), public_art(source)) {
        // Library artwork: the built-in player keeps an offline copy.
        (true, Some(url)) => player.fetch_image(url.as_str()).await.ok(),
        _ => None,
    } {
        image.bytes.to_vec()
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
    let mut buffer = if bitmap.width() > 1280 || bitmap.height() > 840 {
        bitmap.thumbnail(1280, 840)
    } else {
        bitmap
    }
    .into_rgba8();
    for pixel in buffer.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(buffer)])))
}

// The compact intermission still uses the original. Develop the second
// texture off the UI thread, falling back to a video frame on a blank cover.
async fn episode_art(
    original: Option<Artwork>,
    stills: &gateway::Gateway,
    token: u64,
) -> (Option<Artwork>, Option<Artwork>) {
    if let Some(still) = original.clone()
        && let Ok(Some(ghost)) = tokio::task::spawn_blocking(move || crate::pairing::develop(&still)).await
    {
        return (original, Some(ghost));
    }
    if let Some(bytes) = stills.next_still(token).await
        && let Ok(Some((still, ghost))) = tokio::task::spawn_blocking(move || {
            let still = decode(&bytes)?;
            let ghost = crate::pairing::develop(&still)?;
            Some((still, ghost))
        }).await
    {
        return (Some(still), Some(ghost));
    }
    (original, None)
}

// Publish text immediately. Limit work to three fetches and the current row,
// even when the owner scrolls faster than the artwork service can respond.
pub fn start(runtime: &tokio::runtime::Runtime, server: &Server) -> watch::Receiver<Scene> {
    let screen = server.pairing.screen.clone();
    let mut display = screen.subscribe();
    let player = server.artwork_player();
    let gateway = server.playback_gateway();
    let mut next = gateway.upcoming();
    let mut following = gateway.following();
    let mut segments = gateway.segments();
    let stills = gateway.clone();
    let mut loading_title = gateway.loading_title();
    let (answer, mut commands) = tokio::sync::mpsc::channel(2);
    runtime.spawn(async move {
        while let Some(response) = commands.recv().await {
            let result = match response {
                Response::Episode(token, play) => gateway.answer_next(token, play).await,
                Response::Cue(token, end) => gateway.respond_to_cue(token, end).await,
                Response::Following(token) => gateway.play_following(token).await,
            };
            if let Err(e) = result { eprintln!("Playback: {e}"); }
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
            loading_title: loading_title.borrow_and_update().clone(),
            next: next.borrow_and_update().clone(),
            next_started: Some(Instant::now()),
            following: following.borrow_and_update().clone(),
            segments: segments.borrow_and_update().clone(),
            answer: Some(answer),
            screen: Some(screen),
            ..Default::default()
        };
        let mut jobs = JoinSet::new();
        let mut attempted = HashSet::new();
        let mut pending = HashMap::<String, tokio::task::AbortHandle>::new();
        loop {
            let offer = next.borrow_and_update().clone();
            if offer.as_ref().map(|n| n.token) != scene.next.as_ref().map(|n| n.token) {
                scene.next_started = offer.as_ref().map(|_| Instant::now());
            }
            scene.next = offer;
            scene.loading_title = loading_title.borrow_and_update().clone();
            // Only the original is a fetch job. The small, feathered projection
            // shares its lifetime and is never fetched or rebuilt on a frame.
            let upcoming = scene.upcoming().map(|n| format!("next:{}", n.token));
            let projection = scene.upcoming().map(|n| format!("ghost:{}", n.token));
            let mut art = Vec::new();
            if scene.next.is_none() {
                match &scene.display.page {
                    Some(Page::Titles(page)) => art.extend(page.cards.iter().map(|c| c.art.clone())),
                    Some(Page::Board(board)) => pictures(&board.root, &mut art),
                    None => {}
                }
            }
            art.splice(0..0, upcoming.clone());
            let wanted = |url: &String| art.contains(url);
            pending.retain(|url, job| {
                if !wanted(url) {
                    job.abort();
                    return false;
                }
                !job.is_finished()
            });
            attempted.retain(wanted);
            scene.images.retain(|url, _| wanted(url) || projection.as_ref() == Some(url));
            if let Some(http) = &client {
                for source in &art {
                    if jobs.len() >= 3 {
                        break;
                    }
                    if source.is_empty() || !attempted.insert(source.clone()) {
                        continue;
                    }
                    let (url, http, player) = (source.clone(), http.clone(), player.clone());
                    let offer = scene.upcoming().filter(|_| upcoming.as_ref() == Some(source)).cloned();
                    let stills = stills.clone();
                    let job = jobs.spawn(async move {
                        if let Some(n) = offer {
                            let image = tokio::time::timeout(Duration::from_secs(2), fetch(&n.art, &http, player.as_ref()))
                                .await.ok().flatten();
                            let (still, ghost) = episode_art(image, &stills, n.token).await;
                            return (url, still, ghost);
                        }
                        let image = tokio::time::timeout(Duration::from_secs(7), fetch(&url, &http, player.as_ref()))
                            .await
                            .ok()
                            .flatten();
                        (url, image, None)
                    });
                    pending.insert(source.clone(), job);
                }
            }
            if tx.send(scene.clone()).is_err() {
                break;
            }
            tokio::select! {
                result = loading_title.changed() => if result.is_err() { break; },
                result = next.changed() => if result.is_err() { break; },
                result = following.changed() => {
                    if result.is_err() { break; }
                    scene.following = following.borrow_and_update().clone();
                },
                result = segments.changed() => {
                    if result.is_err() { break; }
                    scene.segments = segments.borrow_and_update().clone();
                },
                result = display.changed() => {
                    if result.is_err() {break;}
                    scene.display = display.borrow_and_update().clone();
                },
                Some(done) = jobs.join_next(), if !jobs.is_empty() => {
                    if let Ok((url, Some(image), ghost)) = done {
                        if upcoming.as_ref() == Some(&url) {
                            scene.images.extend(projection.zip(ghost));
                        }
                        scene.images.insert(url, image);
                    }
                },
                _ = tx.closed() => break,
            }
        }
    });
    rx
}

/// The pictures on a board, in reading order and at most a page's worth.
fn pictures(node: &a2ui::Node, urls: &mut Vec<String>) {
    match &node.kind {
        a2ui::Kind::Image(image) if urls.len() < 24 && !urls.contains(&image.url) => urls.push(image.url.clone()),
        a2ui::Kind::Row(flex) | a2ui::Kind::Column(flex) => flex.children.iter().for_each(|child| pictures(child, urls)),
        a2ui::Kind::List { children, .. } => children.iter().for_each(|child| pictures(child, urls)),
        a2ui::Kind::Card(child) => pictures(child, urls),
        _ => {}
    }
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

// Restore the TV palette as the camera passes through the screen.
pub(crate) fn tint(color: u32, mono: f32) -> u32 {
    if mono == 0. { return color; }
    let [_, r, g, b] = color.to_be_bytes();
    let grey = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
    let channel = |x: u8| (x as f32 + (grey - x as f32) * mono).round() as u8;
    u32::from_be_bytes([0, channel(r), channel(g), channel(b)])
}

impl Scene {
    /// Escape takes an assistant's page off the TV, as its timeout would.
    pub fn dismiss_assistant(&self) {
        if let Some(screen) = &self.screen {
            screen.dismiss();
        }
    }

    pub fn respond_to_cue(&self, token: u64, end: Option<f64>) {
        if let Some(answer) = &self.answer {
            let _ = answer.try_send(Response::Cue(token, end));
        }
    }

    /// The countdown offer, or before it the episode that will follow.
    pub fn upcoming(&self) -> Option<&gateway::NextEpisode> {
        self.next.as_ref().or(self.following.as_ref())
    }

    /// Click the projection to start the next episode without waiting.
    pub fn play_upcoming(&self) {
        if self.next.is_some() {
            self.respond(true);
        } else if let (Some(next), Some(answer)) = (&self.following, &self.answer) {
            let _ = answer.try_send(Response::Following(next.token));
        }
    }

    pub fn play_successor(&self, token: u64) {
        if let Some(answer) = &self.answer {
            let _ = answer.try_send(Response::Episode(token, true));
        }
    }

    pub fn respond(&self, play: bool) {
        if let (Some(next), Some(answer)) = (&self.next, &self.answer) {
            let _ = answer.try_send(Response::Episode(next.token, play));
        }
    }
    fn art(&self, card: &Card, w: f32, h: f32, mono: f32) -> Div {
        let mut panel = div()
            .flex_none()
            .w(px(w))
            .h(px(h))
            .relative()
            .rounded_lg()
            .overflow_hidden()
            .bg(rgb(tint(0x202530, mono)))
            .flex()
            .items_center()
            .justify_center();
        if let Some(image) = self.images.get(&card.art) {
            let layer = || img(image.clone()).size_full().object_fit(ObjectFit::Cover);
            panel = panel.child(layer().grayscale(mono == 1.)).when(mono > 0. && mono < 1., |d| {
                d.child(layer().absolute().inset_0().grayscale(true).opacity(mono))
            });
        } else {
            panel = panel.child(
                label(card.title.chars().next().unwrap_or('K').to_string(), h * 0.32, tint(0x596275, mono)).font_weight(FontWeight::BOLD),
            );
        }
        panel
    }

    pub fn render(&self, page: &Browse, w: f32, h: f32, mono: f32) -> Div {
        let u = (w / 1120.).min(h / 630.);
        let count = self.display.phones;
        let mut body = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(tint(0x0d1017, mono)))
            .px(px(52. * u))
            .py(px(36. * u))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(14. * u))
                    .child(label("Lichtsaal", 24. * u, tint(PAPER, mono)).font_weight(FontWeight::BOLD))
                    .child(
                        label(if self.display.assistant { "●  ASSISTANT" } else { "●  WATCH TOGETHER" }, 14. * u, tint(RED, mono))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(div().flex_1())
                    // An assistant can present with no phone in the room.
                    .when(count > 0 || !self.display.assistant, |d| {
                        d.child(label(
                            if count == 1 {
                                "1 remote connected".to_string()
                            } else {
                                format!("{count} remotes connected")
                            },
                            16. * u,
                            tint(SOFT, mono),
                        ))
                    }),
            );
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
                        tint(PAPER, mono),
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
                label(page.section.clone(), 18. * u, tint(RED, mono))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                label(hero.title.clone(), title_size * u, tint(PAPER, mono))
                    .font_weight(FontWeight::BOLD)
                    .line_clamp(2),
            )
            .when(!hero.meta.is_empty(), |d| {
                d.child(label(hero.meta.clone(), 18. * u, tint(SOFT, mono)).line_clamp(2))
            })
            .when(!hero.description.is_empty(), |d| {
                d.child(label(hero.description.clone(), 20. * u, tint(0xd4d8e1, mono)).line_clamp(if has_row { 4 } else { 7 }))
            });
        body = body.child(
            div()
                .w_full()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(40. * u))
                .child(self.art(hero, aw * u, ah * u, mono))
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
                        .child(self.art(c, cw, ch, mono))
                        .child(label(c.title.clone(), 15. * u, tint(PAPER, mono)).truncate())
                }));
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10. * u))
                    .child(
                        label(
                            if page.detail {
                                "Episodes"
                            } else if self.display.assistant {
                                "Also suggested"
                            } else {
                                "More to explore"
                            },
                            16. * u,
                            tint(SOFT, mono),
                        )
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(row),
            );
        }
        body
    }
}
