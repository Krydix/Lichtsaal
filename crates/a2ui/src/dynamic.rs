//! Dynamic values: literals, `@path` bindings and `@call` functions, and the
//! JSON Pointers they resolve against.
use crate::{Problem, format, problem};
use serde_json::{Map, Value};

#[derive(Clone, Debug)]
pub(crate) enum Dyn {
    Value(Value),
    Path(String),
    Call(Box<Call>),
    Array(Vec<Dyn>),
}

#[derive(Clone, Debug)]
pub(crate) struct Call {
    pub name: String,
    pub args: Vec<(String, Dyn)>,
}

/// A leading `@` that is not doubled is reserved for protocol directives.
fn reserved(key: &str) -> bool {
    key.starts_with('@') && !key.starts_with("@@")
}

pub(crate) fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

pub(crate) fn parse(value: &Value, at: &str, surface: &str) -> Result<Dyn, Problem> {
    match value {
        Value::Object(object) if object.contains_key("@path") => match (&object["@path"], object.len()) {
            (Value::String(path), 1) => Ok(Dyn::Path(path.clone())),
            (Value::String(_), _) => Err(problem(surface, at, "A binding is {\"@path\": \"/pointer\"} and nothing else.")),
            _ => Err(problem(surface, format!("{at}/@path"), "@path is a JSON Pointer string such as \"/weather/temp\" or, in a template, \"name\".")),
        },
        Value::Object(object) if object.contains_key("@call") => call(object, at, surface).map(|call| Dyn::Call(Box::new(call))),
        Value::Object(_) => literal(value, at, surface).map(Dyn::Value),
        Value::Array(items) => items.iter().enumerate().map(|(i, item)| parse(item, &format!("{at}/{i}"), surface)).collect::<Result<_, _>>().map(Dyn::Array),
        _ => Ok(Dyn::Value(value.clone())),
    }
}

/// A plain object, with `@@` keys unescaped to `@`.
fn literal(value: &Value, at: &str, surface: &str) -> Result<Value, Problem> {
    match value {
        Value::Object(object) => {
            let mut out = Map::new();
            for (key, item) in object {
                let at = format!("{at}/{}", escape(key));
                if reserved(key) {
                    return Err(problem(surface, at, format!("{key:?} is not an A2UI directive. Use @path or @call, or write @@ for a literal @.")));
                }
                let key = key.strip_prefix('@').filter(|_| key.starts_with("@@")).unwrap_or(key);
                out.insert(key.to_string(), literal(item, &at, surface)?);
            }
            Ok(Value::Object(out))
        }
        Value::Array(items) => items.iter().enumerate().map(|(i, item)| literal(item, &format!("{at}/{i}"), surface)).collect::<Result<_, _>>().map(Value::Array),
        _ => Ok(value.clone()),
    }
}

fn call(object: &Map<String, Value>, at: &str, surface: &str) -> Result<Call, Problem> {
    let name = object["@call"].as_str().ok_or_else(|| problem(surface, format!("{at}/@call"), "@call names a function, such as \"formatString\"."))?;
    if let Some(key) = object.keys().find(|key| !matches!(key.as_str(), "@call" | "args" | "catalogId")) {
        return Err(problem(surface, format!("{at}/{}", escape(key)), format!("A function call has @call and args only, not {key:?}.")));
    }
    if object.get("catalogId").is_some_and(|catalog| catalog.as_str() != Some(crate::BASIC_CATALOG)) {
        return Err(problem(surface, format!("{at}/catalogId"), "Only the basic catalog's functions are available."));
    }
    let signature = format::signature(name).map_err(|message| problem(surface, format!("{at}/@call"), message))?;
    let empty = Map::new();
    let given = match object.get("args") {
        None => &empty,
        Some(Value::Object(args)) => args,
        Some(_) => return Err(problem(surface, format!("{at}/args"), "args is an object of named arguments.")),
    };
    let mut args = Vec::new();
    for (key, value) in given {
        let at = format!("{at}/args/{}", escape(key));
        if !signature.iter().any(|(arg, _)| arg == key) {
            let names: Vec<&str> = signature.iter().map(|(arg, _)| *arg).collect();
            return Err(problem(surface, at, format!("{name} has no argument {key:?}; it takes {}.", names.join(", "))));
        }
        let parsed = parse(value, &at, surface)?;
        match (name, key.as_str(), &parsed) {
            ("and" | "or", "values", Dyn::Array(items)) if items.len() >= 2 => {}
            ("and" | "or", "values", _) => return Err(problem(surface, at, format!("{name} takes values: an array of at least two booleans."))),
            ("formatString", "value", Dyn::Value(Value::String(text))) => {
                format::check(text).map_err(|message| problem(surface, &at, message))?;
            }
            _ => {}
        }
        args.push((key.clone(), parsed));
    }
    if let Some((missing, _)) = signature.iter().find(|(arg, required)| *required && !given.contains_key(*arg)) {
        return Err(problem(surface, format!("{at}/args"), format!("{name} needs the argument {missing}.")));
    }
    Ok(Call { name: name.into(), args })
}

/// Where relative paths resolve, and the innermost template index.
#[derive(Clone)]
pub(crate) struct Scope<'a> {
    pub data: &'a Value,
    pub base: String,
    pub index: Option<usize>,
}

impl Scope<'_> {
    /// The absolute pointer for a path written in this scope.
    pub fn pointer(&self, path: &str) -> String {
        match path {
            "/" => String::new(),
            _ if path.starts_with('/') => path.into(),
            "" | "." => self.base.clone(),
            _ => format!("{}/{}", self.base, path.strip_prefix("./").unwrap_or(path)),
        }
    }

    pub fn get(&self, path: &str) -> Value {
        get(self.data, &self.pointer(path)).cloned().unwrap_or(Value::Null)
    }
}

fn token(raw: &str) -> String {
    raw.replace("~1", "/").replace("~0", "~")
}

pub(crate) fn get<'a>(root: &'a Value, pointer: &str) -> Option<&'a Value> {
    if pointer.is_empty() || pointer == "/" {
        return Some(root);
    }
    pointer.strip_prefix('/')?.split('/').try_fold(root, |node, raw| match node {
        Value::Object(object) => object.get(&token(raw)),
        Value::Array(items) => items.get(raw.parse::<usize>().ok()?),
        _ => None,
    })
}

/// Upsert at `pointer`, creating objects on the way; `null` removes.
/// `false` when a parent on the way is neither an object nor a list.
pub(crate) fn set(root: &mut Value, pointer: &str, value: Value) -> bool {
    if pointer.is_empty() || pointer == "/" {
        *root = if value.is_null() { Value::Object(Map::new()) } else { value };
        return true;
    }
    let tokens: Vec<String> = pointer[1..].split('/').map(token).collect();
    let (last, parents) = tokens.split_last().unwrap();
    if value.is_null() && get(root, &pointer[..pointer.len() - pointer.rsplit('/').next().unwrap().len() - 1]).is_none() {
        return true;
    }
    let mut node = root;
    for key in parents {
        if node.is_null() {
            *node = Value::Object(Map::new());
        }
        node = match node {
            Value::Object(object) => object.entry(key.clone()).or_insert(Value::Null),
            Value::Array(items) => match key.parse::<usize>().ok().and_then(|i| items.get_mut(i)) {
                Some(item) => item,
                None => return false,
            },
            _ => return false,
        };
    }
    if node.is_null() {
        if value.is_null() {
            return true;
        }
        *node = Value::Object(Map::new());
    }
    match node {
        Value::Object(object) if value.is_null() => drop(object.remove(last)),
        Value::Object(object) => drop(object.insert(last.clone(), value)),
        Value::Array(items) => {
            let index = if last == "-" { Some(items.len()) } else { last.parse::<usize>().ok() };
            match index {
                Some(i) if i < items.len() && value.is_null() => drop(items.remove(i)),
                Some(i) if i < items.len() => items[i] = value,
                Some(i) if i == items.len() && !value.is_null() => items.push(value),
                Some(_) if value.is_null() => {}
                _ => return false,
            }
        }
        _ => return false,
    }
    true
}

/// Nesting of function calls, including those inside formatString.
pub(crate) const MAX_CALLS: usize = 24;

pub(crate) fn eval(value: &Dyn, scope: &Scope, depth: usize) -> Result<Value, String> {
    match value {
        Dyn::Value(value) => Ok(value.clone()),
        Dyn::Path(path) => Ok(scope.get(path)),
        Dyn::Array(items) => items.iter().map(|item| eval(item, scope, depth)).collect::<Result<_, _>>().map(Value::Array),
        Dyn::Call(call) => {
            if depth >= MAX_CALLS {
                return Err(format!("Function calls nest at most {MAX_CALLS} deep."));
            }
            let mut args = Map::new();
            for (key, arg) in &call.args {
                args.insert(key.clone(), eval(arg, scope, depth + 1)?);
            }
            format::call(&call.name, &args, scope, depth + 1)
        }
    }
}

/// The spec's conversion of any value to text.
pub(crate) fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => match number.as_f64() {
            Some(x) if number.is_f64() => js_number(x),
            _ => number.to_string(),
        },
        _ => value.to_string(),
    }
}

/// Numbers print as JavaScript would: `4` rather than `4.0`.
fn js_number(x: f64) -> String {
    if x.fract() == 0. && x.abs() < 1e21 { format!("{}", x as i128) } else { format!("{x}") }
}

pub(crate) fn boolean(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Object(object) => object.get("valid").and_then(Value::as_bool).unwrap_or(false),
        Value::String(text) => text.eq_ignore_ascii_case("true"),
        Value::Number(number) => number.as_f64().is_some_and(|x| x != 0.),
        _ => false,
    }
}
