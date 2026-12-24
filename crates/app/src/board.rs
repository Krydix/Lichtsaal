//! An assistant's A2UI surface, printed as a projected newspaper page.
//! design/boards/README.md is the specification; lengths are in units of
//! page width / 1920.
use a2ui::{Align, Block, Fit, Flex, Icon, Image, ImageVariant, Justify, Kind, Node};
use gpui::{
    App, Div, FontFeatures, FontStyle, FontWeight, ObjectFit, RenderImage, StyledText, TextRun, div, font, img, prelude::*, px, rgb, rgba, svg,
};
use lichtsaal_server::screen::Board;
use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{Arc, LazyLock},
};

const PAPER: u32 = 0xe9e7e0;
const INK: u32 = 0x0b0b0a;
const FOG: u32 = 0x55534e;
const BODY: f32 = 30.;

const BODONI: &str = "Bodoni Moda";
const JOST: &str = "Jost";
/// The theatre's programme. macOS ships the typefaces it was drawn with, other
/// systems use the closest ones that come with the app.
pub const PROGRAMME: &str = if cfg!(target_os = "macos") { "Bodoni 72" } else { BODONI };
pub const PLACARD: &str = if cfg!(target_os = "macos") { "Futura" } else { JOST };
const NEWSREADER: &str = "Newsreader";

/// Registers the page's typefaces so every platform prints the same page.
pub fn fonts(cx: &App) {
    let faces: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/BodoniModa-700-normal.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/BodoniModa-900-normal.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Jost-500-normal.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Jost-600-normal.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Newsreader-400-normal.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Newsreader-400-italic.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Newsreader-600-normal.ttf")),
    ];
    if let Err(error) = cx.text_system().add_fonts(faces) {
        eprintln!("Board fonts: {error:#}");
    }
}

fn bgra(image: image::RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(image)]))
}

/// The ground's three greys, rasterised once at twice the reference size.
static GROUND: LazyLock<Option<Arc<RenderImage>>> = LazyLock::new(|| {
    let renderer = gpui::SvgRenderer::new(Arc::new(()));
    let svg = renderer.parse_svg(include_bytes!("../assets/ground.svg")).ok()?;
    let size = gpui::size(gpui::DevicePixels(3840), gpui::DevicePixels(800));
    renderer.render_parsed(&svg, gpui::SvgSize::ExactSize(size)).ok()
});

/// Transparent to 52% of the radius, 20% black at 82%, 62% in the corners,
/// around a centre slightly above the middle.
static VIGNETTE: LazyLock<Arc<RenderImage>> = LazyLock::new(|| {
    let (w, h) = (480u32, 270u32);
    bgra(image::RgbaImage::from_fn(w, h, |x, y| {
        let dx = (x as f32 + 0.5 - 0.5 * w as f32) / (0.5 * w as f32);
        let dy = (y as f32 + 0.5 - 0.46 * h as f32) / (0.54 * h as f32);
        let r = (dx * dx + dy * dy).sqrt() / std::f32::consts::SQRT_2;
        let alpha = if r < 0.52 {
            0.
        } else if r < 0.82 {
            0.2 * (r - 0.52) / 0.3
        } else {
            0.2 + 0.42 * ((r - 0.82) / 0.18).min(1.)
        };
        image::Rgba([0, 0, 0, (alpha * 255.).round() as u8])
    }))
});

pub fn prepare() {
    std::thread::spawn(|| {
        LazyLock::force(&GROUND);
        LazyLock::force(&VIGNETTE);
    });
}

fn icon(name: &str) -> &'static [u8] {
    macro_rules! icons {
        ($($name:literal),*) => {
            match name {
                $($name => include_bytes!(concat!("../assets/icons/", $name, ".svg")),)*
                _ => include_bytes!("../assets/icons/help.svg"),
            }
        };
    }
    icons!(
        "accountCircle", "add", "arrowBack", "arrowForward", "attachFile", "calendarToday", "call", "camera", "check", "close", "delete",
        "download", "edit", "event", "error", "fastForward", "favorite", "favoriteOff", "folder", "help", "home", "info", "locationOn",
        "lock", "lockOpen", "mail", "menu", "moreVert", "moreHoriz", "notificationsOff", "notifications", "pause", "payment", "person",
        "phone", "photo", "play", "print", "refresh", "rewind", "search", "send", "settings", "share", "shoppingCart", "skipNext",
        "skipPrevious", "star", "starHalf", "starOff", "stop", "upload", "visibility", "visibilityOff", "volumeDown", "volumeMute",
        "volumeOff", "volumeUp", "warning", "sun", "cloud", "rain", "snow", "storm", "fog", "wind", "moon", "train", "bus", "tram",
        "subway", "clock"
    )
}

/// The typographic style of one kind of block.
#[derive(Clone, Copy)]
struct Face {
    family: &'static str,
    weight: FontWeight,
    italic: bool,
    size: f32,
    line: f32,
    /// Capitals with this much tracking, in em.
    tracking: Option<f32>,
    color: u32,
}

fn face(heading: u8, caption: bool) -> Face {
    let serif = |weight, size, line| Face { family: BODONI, weight, italic: false, size, line, tracking: None, color: INK };
    match heading {
        1 => serif(FontWeight::BLACK, 118., 0.95),
        2 => serif(FontWeight::BOLD, 64., 1.02),
        3 => serif(FontWeight::BOLD, 42., 1.08),
        4 => Face { family: JOST, weight: FontWeight::SEMIBOLD, italic: false, size: 22., line: 1.3, tracking: Some(0.24), color: INK },
        5 => Face { family: JOST, weight: FontWeight::MEDIUM, italic: false, size: 19., line: 1.3, tracking: Some(0.2), color: FOG },
        _ if caption => Face { family: NEWSREADER, weight: FontWeight::NORMAL, italic: true, size: 24., line: 1.3, tracking: None, color: FOG },
        _ => Face { family: NEWSREADER, weight: FontWeight::NORMAL, italic: false, size: BODY, line: 1.3, tracking: None, color: INK },
    }
}

fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

/// The size of a Text node's first block, to scale the icons beside it.
fn text_size(node: &Node) -> Option<f32> {
    match &node.kind {
        Kind::Text(text) => text.blocks.first().map(|block| face(block.heading, text.caption).size),
        _ => None,
    }
}

struct Page<'a> {
    u: f32,
    images: &'a HashMap<String, Arc<RenderImage>>,
}

impl Page<'_> {
    fn px(&self, length: f32) -> gpui::Pixels {
        px(length * self.u)
    }

    fn styled(&self, face: Face) -> Div {
        div()
            .font_family(face.family)
            .font_weight(face.weight)
            .when(face.italic, |d| d.italic())
            .font_features(tabular())
            .text_size(self.px(face.size))
            .line_height(self.px(face.size * face.line))
            .text_color(rgb(face.color))
    }

    /// GPUI has no letter spacing, so tracked capitals set each letter.
    fn tracked(&self, text: &str, face: Face) -> Div {
        let tracking = face.tracking.unwrap_or(0.) * face.size;
        let words = text.to_uppercase();
        self.styled(face).flex().flex_wrap().children(words.split_whitespace().map(|word| {
            div().flex().flex_none().mr(self.px(0.3 * face.size)).children(word.chars().map(|c| div().mr(self.px(tracking)).child(c.to_string())))
        }))
    }

    fn chip(&self, code: &str, em: f32) -> Div {
        div()
            .flex_none()
            .min_w(self.px(2.8 * em))
            .px(self.px(10.))
            .py(self.px(3.))
            .flex()
            .justify_center()
            .bg(rgb(INK))
            .font_family(JOST)
            .font_weight(FontWeight::SEMIBOLD)
            .font_features(tabular())
            .text_size(self.px(0.8 * em))
            .line_height(self.px(0.8 * em * 1.2))
            .text_color(rgb(PAPER))
            .child(code.to_string())
    }

    fn block(&self, block: &Block, caption: bool) -> Div {
        let face = face(block.heading, caption);
        if face.tracking.is_some() {
            let text: String = block.runs.iter().map(|run| run.text.as_str()).collect();
            return self.tracked(&text, face);
        }
        if let [run] = &block.runs[..]
            && run.code
        {
            return div().flex().child(self.chip(run.text.trim(), face.size.max(BODY)));
        }
        let text: String = block.runs.iter().map(|run| run.text.as_str()).collect();
        let runs = block
            .runs
            .iter()
            .filter(|run| !run.text.is_empty())
            .map(|run| {
                let mut font = font(if run.code { JOST } else { face.family });
                font.features = tabular();
                font.weight = match () {
                    _ if run.code => FontWeight::SEMIBOLD,
                    _ if run.bold && face.family == NEWSREADER => FontWeight::SEMIBOLD,
                    _ => face.weight,
                };
                font.style = if run.italic || face.italic { FontStyle::Italic } else { FontStyle::Normal };
                let (color, background) = if run.code { (PAPER, Some(rgb(INK).into())) } else { (face.color, None) };
                TextRun { len: run.text.len(), font, color: rgb(color).into(), background_color: background, underline: None, strikethrough: None }
            })
            .collect();
        self.styled(face).child(StyledText::new(text).with_runs(runs))
    }

    fn flex(&self, flex: &Flex, row: bool, gap: f32, em: f32) -> Div {
        let em = if row { flex.children.iter().filter_map(text_size).fold(None, |max: Option<f32>, size| Some(max.map_or(size, |m| m.max(size)))).unwrap_or(em) } else { em };
        let container = div().flex().min_w_0().gap(self.px(gap)).when(!row, |d| d.flex_col());
        let container = match flex.justify {
            Justify::Start | Justify::Stretch => container.justify_start(),
            Justify::Center => container.justify_center(),
            Justify::End => container.justify_end(),
            Justify::SpaceBetween => container.justify_between(),
            Justify::SpaceAround => container.justify_around(),
            Justify::SpaceEvenly => container.justify_evenly(),
        };
        let container = align(container, flex.align);
        container.children(flex.children.iter().map(|child| {
            let grow = child.weight.or((flex.justify == Justify::Stretch).then_some(1.));
            self.node(child, em).when_some(grow, |d, grow| d.flex_grow(grow).flex_basis(px(0.)))
        }))
    }

    fn rule(&self, height: f32, color: gpui::Rgba) -> Div {
        div().flex_none().h(self.px(height)).bg(color)
    }

    fn image(&self, image: &Image) -> Div {
        let frame = div().flex_none().overflow_hidden().bg(rgb(0x222222)).border(self.px(1.)).border_color(rgb(INK));
        let frame = match image.variant {
            ImageVariant::Icon => frame.size(self.px(38.)),
            ImageVariant::Avatar => frame.size(self.px(72.)).rounded_full(),
            ImageVariant::SmallFeature => frame.size(self.px(160.)),
            ImageVariant::MediumFeature => frame.w_full().h(self.px(250.)),
            ImageVariant::LargeFeature => frame.w_full().h(self.px(400.)),
            ImageVariant::Header => frame.w_full().h(self.px(220.)),
        };
        let fit = match image.fit {
            Fit::Contain => ObjectFit::Contain,
            Fit::Cover => ObjectFit::Cover,
            Fit::Fill => ObjectFit::Fill,
            Fit::None => ObjectFit::None,
            Fit::ScaleDown => ObjectFit::ScaleDown,
        };
        frame.when_some(self.images.get(&image.url), |d, picture| d.child(img(picture.clone()).size_full().object_fit(fit).grayscale(true)))
    }

    fn node(&self, node: &Node, em: f32) -> Div {
        match &node.kind {
            Kind::Text(text) => div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(self.px(0.4 * BODY))
                .children(text.blocks.iter().map(|block| self.block(block, text.caption))),
            Kind::Row(flex) => self.flex(flex, true, 40., em),
            Kind::Column(flex) => self.flex(flex, false, 14., em),
            Kind::List { children, horizontal: true, align: cross } => {
                align(div().flex().min_w_0().gap(self.px(28.)), *cross).children(children.iter().map(|child| self.node(child, em)))
            }
            Kind::List { children, align: cross, .. } => {
                let last = children.len().saturating_sub(1);
                let mut list = div().flex().flex_col().min_w_0().overflow_hidden();
                for (i, child) in children.iter().enumerate() {
                    list = list
                        .child(if i == 0 { self.rule(2., rgb(INK)) } else { self.rule(1., rgba(INK << 8 | 0x8c)) })
                        .child(align(div().flex().flex_col().py(self.px(13.)), *cross).child(self.node(child, em)));
                    if i == last {
                        list = list.child(self.rule(2., rgb(INK)));
                    }
                }
                list
            }
            Kind::Card(child) => div().flex_none().border(self.px(2.)).border_color(rgb(INK)).p(self.px(5.)).child(
                div().border(self.px(1.)).border_color(rgb(INK)).px(self.px(28.)).py(self.px(22.)).flex().flex_col().gap(self.px(12.)).child(match &child.kind {
                    Kind::Column(flex) => self.flex(flex, false, 12., em),
                    _ => self.node(child, em),
                }),
            ),
            Kind::Divider { vertical: false } => self.rule(1., rgb(INK)),
            Kind::Divider { vertical: true } => div().flex_none().w(self.px(1.)).self_stretch().bg(rgb(INK)),
            Kind::Icon(icon) => {
                let data = match icon {
                    Icon::Named(name) => Cow::Borrowed(self::icon(name)),
                    Icon::Path(path) => Cow::Owned(format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="{path}"/></svg>"#).into_bytes()),
                };
                let size = self.px(1.25 * em);
                div().flex_none().size(size).child(svg().data(&data).size(size).text_color(rgb(INK)))
            }
            Kind::Image(image) => self.image(image),
        }
    }
}

fn align(container: Div, cross: Align) -> Div {
    match cross {
        Align::Start => container.items_start(),
        Align::Center => container.items_center(),
        Align::End => container.items_end(),
        Align::Stretch => container.items_stretch(),
    }
}

/// The page fills the largest 16:9 area of `w` × `h`. It ignores the
/// camera's `mono`, being monochrome already, but trades its own grain for
/// the projector's as the camera passes through the screen.
pub fn render(board: &Board, images: &HashMap<String, Arc<RenderImage>>, w: f32, h: f32, mono: f32) -> Div {
    let u = (w / 1920.).min(h / 1080.);
    let page = Page { u, images };
    let as_of = chrono::DateTime::<chrono::Local>::from(board.as_of);
    let folio = |text: String| page.tracked(&text, face(5, false));
    let tree = match &board.root.kind {
        // A Card at the root is the page itself, so it draws no box.
        Kind::Card(child) => page.node(child, BODY),
        _ => page.node(&board.root, BODY),
    };
    let sheet = div()
        .absolute()
        .left(page.px(84.))
        .right(page.px(84.))
        .top(page.px(44.))
        .h(page.px(1080. - 118. - 44.))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_baseline()
                .child(div().flex_1().child(folio(chrono::Local::now().format("%A, %-d %B %Y").to_string())))
                .child(page.styled(face(1, false)).text_size(page.px(30.)).line_height(page.px(36.)).flex_none().child("Lichtsaal"))
                .child(div().flex_1().flex().justify_end().child(folio(as_of.format("As of %H:%M").to_string()))),
        )
        .child(div().mt(page.px(12.)).flex_none().border_t(page.px(5.)).border_b(page.px(1.)).border_color(rgb(INK)).h(page.px(10.)))
        // The tree fills the column, so vertical dividers rule down to the ground.
        .child(div().mt(page.px(26.)).flex_1().min_h_0().overflow_hidden().flex().flex_col().child(tree.flex_1()));
    let fill = |picture: Arc<RenderImage>| img(picture).absolute().inset_0().size_full().object_fit(ObjectFit::Fill);
    let sheet_area = div()
        .relative()
        .flex_none()
        .w(page.px(1920.))
        .h(page.px(1080.))
        .overflow_hidden()
        .bg(rgb(PAPER))
        .text_color(rgb(INK))
        .font_family(NEWSREADER)
        .child(sheet)
        .children(GROUND.clone().map(|ground| img(ground).absolute().left_0().bottom_0().w(page.px(1920.)).h(page.px(400.)).object_fit(ObjectFit::Fill)))
        .child(fill(crate::pairing::grain()).opacity(0.5 * (1. - mono)))
        .child(fill(VIGNETTE.clone()));
    div().size_full().flex().items_center().justify_center().bg(rgb(0x000000)).child(sheet_area)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_name_has_a_drawing_and_the_ground_rasterises() {
        let renderer = gpui::SvgRenderer::new(Arc::new(()));
        for name in a2ui::ICONS {
            assert!(*name == "help" || icon(name) != icon("help"), "{name}");
            let image = renderer.render_single_frame(icon(name), 1.0).unwrap();
            assert!(image.as_bytes(0).unwrap().as_chunks::<4>().0.iter().any(|p| p[3] > 128), "{name}");
        }
        let ground = GROUND.as_ref().unwrap();
        let pixels = ground.as_bytes(0).unwrap().as_chunks::<4>().0;
        // Opaque at the bottom edge, clear sky above the trees.
        assert_eq!(pixels[pixels.len() - 1920][3], 255);
        assert_eq!(pixels[3840 * 10 + 1920][3], 0);
    }
}
