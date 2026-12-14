//! The resolved, render-ready tree.
use crate::{
    ICONS, MAX_DEPTH, MAX_NODES, MAX_TEXT, Problem, Surface,
    component::{Children, Component, IconSource, Spec, unknown_icon},
    dynamic::{Dyn, Scope, eval, get, text},
    markdown::{self, Block},
    problem,
};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Justify {
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit {
    Contain,
    Cover,
    Fill,
    None,
    ScaleDown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ImageVariant {
    Icon,
    Avatar,
    SmallFeature,
    MediumFeature,
    LargeFeature,
    Header,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub caption: bool,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub url: String,
    pub description: String,
    pub fit: Fit,
    pub variant: ImageVariant,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Icon {
    /// One of [`crate::ICONS`].
    Named(&'static str),
    /// Path data on a 24 × 24 grid.
    Path(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Flex {
    pub children: Vec<Node>,
    pub justify: Justify,
    pub align: Align,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Text(Text),
    Image(Image),
    Icon(Icon),
    Row(Flex),
    Column(Flex),
    List { children: Vec<Node>, horizontal: bool, align: Align },
    Card(Box<Node>),
    Divider { vertical: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// flex-grow inside a Row or Column.
    pub weight: Option<f32>,
    pub kind: Kind,
}

impl Node {
    /// This node and everything inside it.
    pub fn count(&self) -> usize {
        1 + match &self.kind {
            Kind::Row(flex) | Kind::Column(flex) => flex.children.iter().map(Node::count).sum(),
            Kind::List { children, .. } => children.iter().map(Node::count).sum(),
            Kind::Card(child) => child.count(),
            _ => 0,
        }
    }
}

struct Walk<'a> {
    surface: &'a Surface,
    stack: Vec<&'a str>,
    nodes: usize,
    problems: Vec<Problem>,
}

fn clipped(mut text: String) -> String {
    if let Some((cut, _)) = text.char_indices().nth(MAX_TEXT) {
        text.truncate(cut);
        text.push('…');
    }
    text
}

impl<'a> Walk<'a> {
    fn fail(&mut self, path: String, message: impl Into<String>) {
        self.problems.push(problem(&self.surface.id, path, message));
    }

    fn value(&mut self, value: &Dyn, scope: &Scope, at: String) -> Option<Value> {
        match eval(value, scope, 0) {
            Ok(value) => Some(value),
            Err(message) => {
                self.fail(at, message);
                None
            }
        }
    }

    fn string(&mut self, value: &Dyn, scope: &Scope, at: String) -> Option<String> {
        self.value(value, scope, at).map(|value| clipped(text(&value)))
    }

    fn children(&mut self, children: &'a Children, scope: &Scope, owner: &Component) -> Vec<Node> {
        match children {
            Children::Ids(ids) => ids.iter().filter_map(|id| self.node(id, scope, &format!("{}/children", owner.origin))).collect(),
            Children::Template { path, component } => {
                let pointer = scope.pointer(path);
                let items = match get(scope.data, &pointer) {
                    Some(Value::Array(items)) => items.len(),
                    None | Some(Value::Null) => 0,
                    Some(_) => {
                        self.fail(format!("{}/children/path", owner.origin), format!("The template path {path:?} must point to a list in the data model."));
                        0
                    }
                };
                (0..items)
                    .filter_map(|i| {
                        let item = Scope { data: scope.data, base: format!("{pointer}/{i}"), index: Some(i) };
                        self.node(component, &item, &format!("{}/children/componentId", owner.origin))
                    })
                    .collect()
            }
        }
    }

    fn node(&mut self, id: &'a str, scope: &Scope, from: &str) -> Option<Node> {
        let Some((id, component)) = self.surface.components.get_key_value(id) else {
            self.fail(from.into(), format!("No component has the id {id:?}."));
            return None;
        };
        if self.stack.contains(&id.as_str()) {
            self.fail(component.origin.clone(), format!("{id:?} contains itself: {} → {id}.", self.stack.join(" → ")));
            return None;
        }
        if self.stack.len() >= MAX_DEPTH {
            self.fail(component.origin.clone(), format!("Components nest at most {MAX_DEPTH} deep."));
            return None;
        }
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            if self.nodes == MAX_NODES + 1 {
                self.fail(component.origin.clone(), format!("The surface expands to more than {MAX_NODES} components; shorten the lists."));
            }
            return None;
        }
        self.stack.push(id);
        let kind = self.kind(component, scope);
        self.stack.pop();
        kind.map(|kind| Node { weight: component.weight, kind })
    }

    fn kind(&mut self, component: &'a Component, scope: &Scope) -> Option<Kind> {
        let at = |key: &str| format!("{}/{key}", component.origin);
        match &component.spec {
            Spec::Text { text, caption } => {
                let text = self.string(text, scope, at("text"))?;
                Some(Kind::Text(Text { caption: *caption, blocks: markdown::parse(&text) }))
            }
            Spec::Image { url, description, fit, variant } => {
                let url = self.string(url, scope, at("url"))?;
                let description = match description {
                    Some(description) => self.string(description, scope, at("description"))?,
                    None => String::new(),
                };
                let url = if url.len() > 2048 { String::new() } else { url.trim().to_string() };
                Some(Kind::Image(Image { url, description, fit: *fit, variant: *variant }))
            }
            Spec::Icon(IconSource::Name(name)) => {
                let name = self.string(name, scope, at("name"))?;
                match ICONS.iter().find(|known| **known == name) {
                    Some(known) => Some(Kind::Icon(Icon::Named(known))),
                    None => {
                        self.fail(at("name"), unknown_icon(&name));
                        None
                    }
                }
            }
            Spec::Icon(IconSource::Path(path)) => {
                let path = self.value(path, scope, at("name/svgPath")).map(|value| text(&value))?;
                if path.len() > 8192 || !path.chars().all(|c| c.is_ascii_digit() || c.is_ascii_whitespace() || "MmLlHhVvCcSsQqTtAaZz.,-+eE".contains(c)) {
                    self.fail(at("name/svgPath"), "svgPath is SVG path data (M, L, C, A, Z and numbers) of at most 8 KB.");
                    None
                } else {
                    Some(Kind::Icon(Icon::Path(path)))
                }
            }
            Spec::Row { children, justify, align } => Some(Kind::Row(Flex { children: self.children(children, scope, component), justify: *justify, align: *align })),
            Spec::Column { children, justify, align } => {
                Some(Kind::Column(Flex { children: self.children(children, scope, component), justify: *justify, align: *align }))
            }
            Spec::List { children, horizontal, align } => Some(Kind::List { children: self.children(children, scope, component), horizontal: *horizontal, align: *align }),
            Spec::Card { child } => self.node(child, scope, &at("child")).map(|child| Kind::Card(Box::new(child))),
            Spec::Divider { vertical } => Some(Kind::Divider { vertical: *vertical }),
        }
    }
}

pub(crate) fn render(surface: &Surface) -> Result<Node, Vec<Problem>> {
    let mut walk = Walk { surface, stack: Vec::new(), nodes: 0, problems: Vec::new() };
    if !surface.components.contains_key("root") {
        return Err(vec![problem(&surface.id, "/messages", "No component has the id \"root\"; the tree starts there.")]);
    }
    let scope = Scope { data: &surface.data, base: String::new(), index: None };
    let root = walk.node("root", &scope, "/messages");
    match root {
        Some(root) if walk.problems.is_empty() => Ok(root),
        _ => {
            walk.problems.truncate(24);
            Err(walk.problems)
        }
    }
}
