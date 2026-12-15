//! A2UI v1.0 for a renderer that only displays: one surface at a time,
//! the basic catalog's display components, and no actions.
//!
//! Agent payloads are untrusted. Everything is validated when it arrives and
//! resolved into a plain [`Node`] tree that a renderer draws without knowing
//! about bindings, scopes or functions.

mod component;
mod dynamic;
mod format;
mod markdown;
mod tree;

pub use markdown::{Block, Run};
pub use tree::{Align, Fit, Flex, Icon, Image, ImageVariant, Justify, Kind, Node, Text};

use component::Component;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;

pub const VERSION: &str = "1.0";
pub const BASIC_CATALOG: &str = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";

pub const MAX_COMPONENTS: usize = 400;
pub const MAX_DATA_BYTES: usize = 256 * 1024;
pub const MAX_DEPTH: usize = 16;
/// Templates multiply components; this bounds what one surface can expand to.
pub const MAX_NODES: usize = 1500;
/// Characters of one resolved string; longer text is clipped.
pub const MAX_TEXT: usize = 4000;
const MAX_PROBLEMS: usize = 24;

/// The basic catalog's icon names, then the ones Lichtsaal adds for weather and transit.
pub const ICONS: &[&str] = &[
    "accountCircle", "add", "arrowBack", "arrowForward", "attachFile", "calendarToday", "call", "camera", "check", "close", "delete",
    "download", "edit", "event", "error", "fastForward", "favorite", "favoriteOff", "folder", "help", "home", "info", "locationOn",
    "lock", "lockOpen", "mail", "menu", "moreVert", "moreHoriz", "notificationsOff", "notifications", "pause", "payment", "person",
    "phone", "photo", "play", "print", "refresh", "rewind", "search", "send", "settings", "share", "shoppingCart", "skipNext",
    "skipPrevious", "star", "starHalf", "starOff", "stop", "upload", "visibility", "visibilityOff", "volumeDown", "volumeMute",
    "volumeOff", "volumeUp", "warning",
    // Lichtsaal's own.
    "sun", "cloud", "rain", "snow", "storm", "fog", "wind", "moon", "train", "bus", "tram", "subway", "clock",
];
/// Where Lichtsaal's own names start in [`ICONS`].
pub const EXTRA_ICONS: usize = 59;

/// The standard validation error of the prompt-generate-validate loop.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    pub code: &'static str,
    pub surface_id: String,
    /// JSON Pointer into the tool's `messages`, such as `/messages/0/createSurface/components/3/text`.
    pub path: String,
    pub message: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

fn problem(surface: &str, path: impl Into<String>, message: impl Into<String>) -> Problem {
    Problem { code: "VALIDATION_FAILED", surface_id: surface.into(), path: path.into(), message: message.into() }
}

/// One surface's components and data model.
#[derive(Clone, Debug, Default)]
pub struct Surface {
    id: String,
    components: HashMap<String, Component>,
    data: Value,
}

/// What a batch of messages leaves on the screen.
#[derive(Debug)]
pub enum Outcome {
    Shown { surface: Box<Surface>, root: Node },
    /// The batch deleted the surface and created none after it.
    Deleted,
}

enum Envelope<'a> {
    Create { surface: &'a str, components: Option<&'a [Value]>, data: Option<&'a Value> },
    Components { surface: &'a str, components: &'a [Value] },
    Data { surface: &'a str, path: &'a str, value: &'a Value },
    Delete { surface: &'a str },
}

fn envelope<'a>(message: &'a Value, at: &str) -> Result<Envelope<'a>, Problem> {
    let object = message.as_object().ok_or_else(|| problem("", at, "Each message is a JSON object such as {\"version\": \"1.0\", \"createSurface\": {...}}."))?;
    let kinds = ["createSurface", "updateComponents", "updateDataModel", "deleteSurface"];
    let surface_of = |key: &str| object.get(key).and_then(|body| body["surfaceId"].as_str()).unwrap_or_default().to_string();
    for (key, _) in object {
        match key.as_str() {
            "version" => {}
            k if kinds.contains(&k) => {}
            "callRendererFunction" | "agentFunctionResponse" => {
                return Err(problem("", format!("{at}/{key}"), format!("{key} is not supported: the TV shows display components only and runs no functions for an agent.")));
            }
            "beginRendering" | "surfaceUpdate" | "dataModelUpdate" => {
                return Err(problem("", format!("{at}/{key}"), format!("{key} is from A2UI v0.8. Send v1.0 envelopes: createSurface, updateComponents, updateDataModel or deleteSurface.")));
            }
            _ => return Err(problem("", format!("{at}/{key}"), format!("Unknown message key {key:?}. Use createSurface, updateComponents, updateDataModel or deleteSurface."))),
        }
    }
    let present: Vec<&str> = kinds.into_iter().filter(|k| object.contains_key(*k)).collect();
    let [kind] = present[..] else {
        return Err(problem("", at, "A message holds exactly one of createSurface, updateComponents, updateDataModel or deleteSurface."));
    };
    if object.get("version").and_then(Value::as_str) != Some(VERSION) {
        return Err(problem(&surface_of(kind), format!("{at}/version"), "Every message needs \"version\": \"1.0\"."));
    }
    let body = &object[kind];
    let inner = format!("{at}/{kind}");
    let fields = body.as_object().ok_or_else(|| problem("", &inner, format!("{kind} must be an object.")))?;
    let surface = match body["surfaceId"].as_str() {
        Some(id) if !id.is_empty() && id.len() <= 128 => id,
        _ => return Err(problem("", format!("{inner}/surfaceId"), "surfaceId is required: a non-empty string of at most 128 characters.")),
    };
    let allowed: &[&str] = match kind {
        "createSurface" => &["surfaceId", "catalogId", "sendDataModel", "components", "dataModel", "metadata"],
        "updateComponents" => &["surfaceId", "components"],
        "updateDataModel" => &["surfaceId", "path", "value"],
        _ => &["surfaceId"],
    };
    if let Some(key) = fields.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(problem(surface, format!("{inner}/{key}"), format!("{kind} has no property {key:?}. It takes {}.", allowed.join(", "))));
    }
    let list = |key: &str| match &body[key] {
        Value::Array(items) => Ok(Some(items.as_slice())),
        Value::Null => Ok(None),
        _ => Err(problem(surface, format!("{inner}/{key}"), format!("{key} must be an array of component objects."))),
    };
    Ok(match kind {
        "createSurface" => {
            if let Some(catalog) = body.get("catalogId")
                && catalog.as_str() != Some(BASIC_CATALOG)
            {
                return Err(problem(surface, format!("{inner}/catalogId"), format!("The TV renders the basic catalog only: use \"{BASIC_CATALOG}\" or leave catalogId out.")));
            }
            let data = body.get("dataModel").filter(|data| !data.is_null());
            if data.is_some_and(|data| !data.is_object()) {
                return Err(problem(surface, format!("{inner}/dataModel"), "dataModel must be a JSON object."));
            }
            Envelope::Create { surface, components: list("components")?, data }
        }
        "updateComponents" => Envelope::Components {
            surface,
            components: list("components")?.ok_or_else(|| problem(surface, format!("{inner}/components"), "updateComponents needs components."))?,
        },
        "updateDataModel" => {
            let path = match body.get("path") {
                None => "/",
                Some(Value::String(path)) if path.is_empty() || path.starts_with('/') => path,
                Some(_) => return Err(problem(surface, format!("{inner}/path"), "path is an absolute JSON Pointer such as \"/departures\".")),
            };
            let value = body.get("value").ok_or_else(|| problem(surface, format!("{inner}/value"), "updateDataModel needs a value; null deletes the path."))?;
            Envelope::Data { surface, path, value }
        }
        _ => Envelope::Delete { surface },
    })
}

impl Surface {
    pub fn id(&self) -> &str {
        &self.id
    }

    fn update(&mut self, components: &[Value], at: &str, problems: &mut Vec<Problem>) {
        for (i, value) in components.iter().enumerate() {
            match component::parse(value, &format!("{at}/{i}"), &self.id) {
                Ok((id, component)) => {
                    self.components.insert(id, component);
                }
                Err(mut found) => problems.append(&mut found),
            }
        }
        if self.components.len() > MAX_COMPONENTS {
            problems.push(problem(&self.id, at, format!("A surface holds at most {MAX_COMPONENTS} components; use a template for long lists.")));
        }
    }

    fn set_data(&mut self, path: &str, value: &Value, at: &str) -> Result<(), Problem> {
        if !dynamic::set(&mut self.data, path, value.clone()) {
            return Err(problem(&self.id, at, format!("Cannot write {path:?}: a parent along the path is not an object or list.")));
        }
        if serde_json::to_vec(&self.data).map_or(usize::MAX, |bytes| bytes.len()) > MAX_DATA_BYTES {
            return Err(problem(&self.id, at, format!("The data model may hold at most {} KB.", MAX_DATA_BYTES / 1024)));
        }
        Ok(())
    }

    /// Resolves the tree from `root` against the data model.
    pub fn render(&self) -> Result<Node, Vec<Problem>> {
        tree::render(self)
    }
}

/// Applies `messages` in order on a renderer that shows one surface at a
/// time, starting from `current`. Nothing changes unless all of them apply
/// and the result renders.
pub fn apply(current: Option<&Surface>, messages: &[Value]) -> Result<Outcome, Vec<Problem>> {
    if messages.is_empty() {
        return Err(vec![problem("", "/messages", "messages needs at least one A2UI message.")]);
    }
    let mut surface = current.cloned();
    let mut problems = Vec::new();
    for (i, message) in messages.iter().enumerate() {
        let at = format!("/messages/{i}");
        let envelope = match envelope(message, &at) {
            Ok(envelope) => envelope,
            Err(found) => {
                problems.push(found);
                continue;
            }
        };
        let target = |surface: &mut Option<Surface>, id: &str, kind: &str| match surface {
            Some(shown) if shown.id == id => Ok(()),
            Some(shown) => Err(problem(id, format!("{at}/{kind}/surfaceId"), format!("The TV shows surface {:?}, not {id:?}. Update that one or send createSurface.", shown.id))),
            None => Err(problem(id, format!("{at}/{kind}/surfaceId"), format!("No surface {id:?} is on the TV any more. Send createSurface with the components and data again."))),
        };
        match envelope {
            Envelope::Create { surface: id, components, data } => {
                let mut created = Surface { id: id.into(), data: Value::Object(Default::default()), ..Default::default() };
                if let Some(data) = data
                    && let Err(found) = created.set_data("/", data, &format!("{at}/createSurface/dataModel"))
                {
                    problems.push(found);
                }
                if let Some(components) = components {
                    created.update(components, &format!("{at}/createSurface/components"), &mut problems);
                }
                surface = Some(created);
            }
            Envelope::Components { surface: id, components } => match target(&mut surface, id, "updateComponents") {
                Ok(()) => surface.as_mut().unwrap().update(components, &format!("{at}/updateComponents/components"), &mut problems),
                Err(found) => problems.push(found),
            },
            Envelope::Data { surface: id, path, value } => match target(&mut surface, id, "updateDataModel") {
                Ok(()) => {
                    if let Err(found) = surface.as_mut().unwrap().set_data(path, value, &format!("{at}/updateDataModel")) {
                        problems.push(found);
                    }
                }
                Err(found) => problems.push(found),
            },
            Envelope::Delete { surface: id } => match target(&mut surface, id, "deleteSurface") {
                Ok(()) => surface = None,
                Err(found) => problems.push(found),
            },
        }
        if problems.len() >= MAX_PROBLEMS {
            break;
        }
    }
    if !problems.is_empty() {
        problems.truncate(MAX_PROBLEMS);
        return Err(problems);
    }
    match surface {
        Some(surface) => {
            let root = surface.render()?;
            Ok(Outcome::Shown { surface: Box::new(surface), root })
        }
        None => Ok(Outcome::Deleted),
    }
}

#[cfg(test)]
mod tests;
