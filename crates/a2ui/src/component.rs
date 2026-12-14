//! Components as they arrive: checked once, kept with their origin so later
//! problems can point at the field that caused them.
use crate::{
    BASIC_CATALOG, ICONS, Problem,
    dynamic::{self, Dyn},
    problem,
    tree::{Align, Fit, ImageVariant, Justify},
};
use serde_json::{Map, Value};

#[derive(Clone, Debug)]
pub(crate) enum Children {
    Ids(Vec<String>),
    Template { path: String, component: String },
}

#[derive(Clone, Debug)]
pub(crate) enum IconSource {
    Name(Dyn),
    Path(Dyn),
}

#[derive(Clone, Debug)]
pub(crate) enum Spec {
    Text { text: Dyn, caption: bool },
    Image { url: Dyn, description: Option<Dyn>, fit: Fit, variant: ImageVariant },
    Icon(IconSource),
    Row { children: Children, justify: Justify, align: Align },
    Column { children: Children, justify: Justify, align: Align },
    List { children: Children, horizontal: bool, align: Align },
    Card { child: String },
    Divider { vertical: bool },
}

#[derive(Clone, Debug)]
pub(crate) struct Component {
    pub spec: Spec,
    pub weight: Option<f32>,
    /// JSON Pointer of the component object in the messages that defined it.
    pub origin: String,
}

const DISPLAY: &str = "Text, Image, Icon, Row, Column, List, Card and Divider";
const INTERACTIVE: &[&str] = &["Button", "TextField", "CheckBox", "ChoicePicker", "Slider", "DateTimeInput", "Tabs", "Modal", "Video", "AudioPlayer"];

struct Fields<'a> {
    object: &'a Map<String, Value>,
    at: &'a str,
    surface: &'a str,
    problems: Vec<Problem>,
}

impl Fields<'_> {
    fn fail(&mut self, key: &str, message: impl Into<String>) {
        let path = if key.is_empty() { self.at.to_string() } else { format!("{}/{}", self.at, dynamic::escape(key)) };
        self.problems.push(problem(self.surface, path, message));
    }

    fn string(&mut self, key: &str, required: bool) -> Option<Dyn> {
        let value = self.object.get(key);
        if value.is_none() {
            if required {
                self.fail(key, format!("{key} is required."));
            }
            return None;
        }
        match dynamic::parse(value.unwrap(), &format!("{}/{key}", self.at), self.surface) {
            Ok(Dyn::Value(Value::String(text))) => Some(Dyn::Value(Value::String(text))),
            Ok(Dyn::Value(_) | Dyn::Array(_)) => {
                self.fail(key, format!("{key} must be a string, a {{\"@path\": ...}} binding or a {{\"@call\": ...}}."));
                None
            }
            Ok(dynamic) => Some(dynamic),
            Err(found) => {
                self.problems.push(found);
                None
            }
        }
    }

    fn choice<T: Copy>(&mut self, key: &str, options: &[(&str, T)], default: T) -> T {
        let Some(value) = self.object.get(key) else { return default };
        match options.iter().find(|(name, _)| value.as_str() == Some(name)) {
            Some((_, choice)) => *choice,
            None => {
                let names: Vec<&str> = options.iter().map(|(name, _)| *name).collect();
                self.fail(key, format!("{key} is one of {}.", names.join(", ")));
                default
            }
        }
    }

    fn id(&mut self, key: &str) -> Option<String> {
        match self.object.get(key).and_then(Value::as_str) {
            Some(id) if valid_id(id) => Some(id.to_string()),
            _ if key == "id" => {
                self.fail(key, "id is required: a non-empty string of at most 128 characters.");
                None
            }
            _ => {
                self.fail(key, format!("{key} is the id of another component."));
                None
            }
        }
    }

    fn children(&mut self) -> Option<Children> {
        match self.object.get("children") {
            Some(Value::Array(ids)) => {
                let ids: Option<Vec<String>> = ids.iter().map(|id| id.as_str().filter(|id| valid_id(id)).map(str::to_string)).collect();
                if ids.is_none() {
                    self.fail("children", "children is an array of component ids; components cannot be defined inline.");
                }
                ids.map(Children::Ids)
            }
            Some(Value::Object(template)) => {
                let path = template.get("path").and_then(Value::as_str);
                let component = template.get("componentId").and_then(Value::as_str).filter(|id| valid_id(id));
                match (path, component, template.len()) {
                    (Some(path), Some(component), 2) => Some(Children::Template { path: path.into(), component: component.into() }),
                    _ => {
                        self.fail("children", "A template is {\"path\": \"/items\", \"componentId\": \"item_template\"} and nothing else.");
                        None
                    }
                }
            }
            None => {
                self.fail("children", "children is required: an array of ids or a template.");
                None
            }
            _ => {
                self.fail("children", "children is an array of component ids or a template {\"path\", \"componentId\"}.");
                None
            }
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128
}

const JUSTIFY: &[(&str, Justify)] = &[
    ("start", Justify::Start),
    ("center", Justify::Center),
    ("end", Justify::End),
    ("spaceBetween", Justify::SpaceBetween),
    ("spaceAround", Justify::SpaceAround),
    ("spaceEvenly", Justify::SpaceEvenly),
    ("stretch", Justify::Stretch),
];
const ALIGN: &[(&str, Align)] = &[("start", Align::Start), ("center", Align::Center), ("end", Align::End), ("stretch", Align::Stretch)];

pub(crate) fn parse(value: &Value, at: &str, surface: &str) -> Result<(String, Component), Vec<Problem>> {
    let Some(object) = value.as_object() else {
        return Err(vec![problem(surface, at, "A component is an object with id, component and its properties.")]);
    };
    let mut fields = Fields { object, at, surface, problems: Vec::new() };
    let id = fields.id("id");
    let name = object.get("component").and_then(Value::as_str).unwrap_or_default();
    let allowed: &[&str] = match name {
        "Text" => &["text", "variant"],
        "Image" => &["url", "description", "fit", "variant"],
        "Icon" => &["name"],
        "Row" | "Column" => &["children", "justify", "align"],
        "List" => &["children", "direction", "align"],
        "Card" => &["child"],
        "Divider" => &["axis"],
        _ if INTERACTIVE.contains(&name) => {
            fields.fail("component", format!("{name} is not available: the TV shows display components only ({DISPLAY}). Nobody can tap or type on it."));
            return Err(fields.problems);
        }
        "" => {
            fields.fail("component", format!("component is required: one of {DISPLAY}."));
            return Err(fields.problems);
        }
        _ => {
            fields.fail("component", format!("Unknown component {name:?}. The TV supports {DISPLAY}."));
            return Err(fields.problems);
        }
    };
    for (key, value) in object {
        match key.as_str() {
            "id" | "component" | "weight" | "@accessibility" | "@metadata" => {}
            "@catalogId" if value.as_str() == Some(BASIC_CATALOG) => {}
            "@catalogId" => fields.fail(key, format!("Only the basic catalog is available: \"{BASIC_CATALOG}\".")),
            "action" => fields.fail(key, "Actions are not available: the TV shows display components only."),
            "@checks" => fields.fail(key, "Checks belong to input components, which the TV does not show."),
            "usageHint" => fields.fail(key, "usageHint is from A2UI v0.8. For headings write Markdown in the text: \"# Title\" to \"##### Label\"."),
            "variant" if name == "Text" && matches!(value.as_str(), Some("h1" | "h2" | "h3" | "h4" | "h5")) => {
                fields.fail(key, "Text variants are body and caption. For headings write Markdown in the text: \"# Title\" to \"##### Label\".")
            }
            key if allowed.contains(&key) => {}
            _ => fields.fail(key, format!("{name} has no property {key:?}. It takes {}, plus weight inside a Row or Column.", allowed.join(", "))),
        }
    }
    let weight = match object.get("weight") {
        None => None,
        Some(weight) => match weight.as_f64() {
            Some(weight) if weight > 0. && weight <= 100. => Some(weight as f32),
            _ => {
                fields.fail("weight", "weight is a positive number, like CSS flex-grow.");
                None
            }
        },
    };
    let spec = match name {
        "Text" => {
            let text = fields.string("text", true);
            let caption = fields.choice("variant", &[("body", false), ("caption", true)], false);
            text.map(|text| Spec::Text { text, caption })
        }
        "Image" => {
            let url = fields.string("url", true);
            let description = fields.string("description", false);
            let fit = fields.choice(
                "fit",
                &[("contain", Fit::Contain), ("cover", Fit::Cover), ("fill", Fit::Fill), ("none", Fit::None), ("scaleDown", Fit::ScaleDown)],
                Fit::Fill,
            );
            let variant = fields.choice(
                "variant",
                &[
                    ("icon", ImageVariant::Icon),
                    ("avatar", ImageVariant::Avatar),
                    ("smallFeature", ImageVariant::SmallFeature),
                    ("mediumFeature", ImageVariant::MediumFeature),
                    ("largeFeature", ImageVariant::LargeFeature),
                    ("header", ImageVariant::Header),
                ],
                ImageVariant::MediumFeature,
            );
            url.map(|url| Spec::Image { url, description, fit, variant })
        }
        "Icon" => icon(&mut fields).map(Spec::Icon),
        "Row" | "Column" => {
            let children = fields.children();
            let justify = fields.choice("justify", JUSTIFY, Justify::Start);
            let align = fields.choice("align", ALIGN, Align::Stretch);
            children.map(|children| match name {
                "Row" => Spec::Row { children, justify, align },
                _ => Spec::Column { children, justify, align },
            })
        }
        "List" => {
            let children = fields.children();
            let horizontal = fields.choice("direction", &[("vertical", false), ("horizontal", true)], false);
            let align = fields.choice("align", ALIGN, Align::Stretch);
            children.map(|children| Spec::List { children, horizontal, align })
        }
        "Card" => fields.id("child").map(|child| Spec::Card { child }),
        _ => Some(Spec::Divider { vertical: fields.choice("axis", &[("horizontal", false), ("vertical", true)], false) }),
    };
    match (id, spec) {
        (Some(id), Some(spec)) if fields.problems.is_empty() => Ok((id, Component { spec, weight, origin: at.into() })),
        _ => Err(fields.problems),
    }
}

fn icon(fields: &mut Fields) -> Option<IconSource> {
    match fields.object.get("name") {
        Some(Value::String(name)) if ICONS.contains(&name.as_str()) => Some(IconSource::Name(Dyn::Value(Value::String(name.clone())))),
        Some(Value::String(name)) => {
            fields.fail("name", unknown_icon(name));
            None
        }
        Some(Value::Object(object)) if object.contains_key("svgPath") => {
            if object.len() != 1 {
                fields.fail("name", "An icon drawn from a path is {\"svgPath\": \"M...\"} and nothing else.");
                return None;
            }
            let at = format!("{}/name", fields.at);
            let mut inner = Fields { object, at: &at, surface: fields.surface, problems: Vec::new() };
            let path = inner.string("svgPath", true);
            fields.problems.append(&mut inner.problems);
            path.map(IconSource::Path)
        }
        Some(_) => fields.string("name", true).map(IconSource::Name),
        None => {
            fields.fail("name", "name is required: an icon name or {\"svgPath\": \"M...\"}.");
            None
        }
    }
}

pub(crate) fn unknown_icon(name: &str) -> String {
    format!("Unknown icon {name:?}. Use one of {}, or {{\"svgPath\": \"M...\"}} on a 24×24 grid.", ICONS.join(", "))
}
