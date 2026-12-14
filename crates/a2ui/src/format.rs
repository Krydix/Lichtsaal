//! The basic catalog's functions that make sense on a display, and the
//! `${...}` language of formatString.
use crate::dynamic::{MAX_CALLS, Scope, boolean, text};
use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use serde_json::{Map, Value, json};

type Signature = &'static [(&'static str, bool)];

pub(crate) fn signature(name: &str) -> Result<Signature, String> {
    Ok(match name {
        "formatString" => &[("value", true)],
        "formatNumber" => &[("value", true), ("decimals", false), ("grouping", false)],
        "formatCurrency" => &[("value", true), ("currency", true), ("decimals", false), ("grouping", false)],
        "formatDate" => &[("value", true), ("format", true)],
        "pluralize" => &[("value", true), ("zero", false), ("one", false), ("two", false), ("few", false), ("many", false), ("other", true)],
        "and" | "or" => &[("values", true)],
        "not" => &[("value", true)],
        "@index" => &[("offset", false)],
        "required" | "regex" | "length" | "numeric" | "email" => return Err(format!("{name} checks input, and the TV shows display components only.")),
        "openUrl" => return Err("openUrl needs someone to tap, and the TV runs no actions.".into()),
        _ => {
            return Err(format!(
                "Unknown function {name:?}. Available: formatString, formatNumber, formatCurrency, formatDate, pluralize, and, or, not, @index."
            ));
        }
    })
}

#[derive(Debug)]
enum Expr {
    Literal(Value),
    Path(String),
    Call(String, Vec<(String, Expr)>),
}

#[derive(Debug)]
enum Part {
    Text(String),
    Expr(Expr),
}

struct Parser<'a> {
    rest: &'a str,
    depth: usize,
}

impl Parser<'_> {
    fn space(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn eat(&mut self, token: &str) -> bool {
        match self.rest.strip_prefix(token) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn expect(&mut self, token: &str) -> Result<(), String> {
        self.space();
        if self.eat(token) { Ok(()) } else { Err(format!("Expected {token:?} in formatString near {:?}.", clip(self.rest))) }
    }

    fn template(&mut self) -> Result<Vec<Part>, String> {
        let mut parts = Vec::new();
        let mut literal = String::new();
        while !self.rest.is_empty() {
            if self.eat("\\${") {
                literal.push_str("${");
            } else if self.eat("${") {
                if !literal.is_empty() {
                    parts.push(Part::Text(std::mem::take(&mut literal)));
                }
                let expr = self.expr()?;
                self.expect("}")?;
                parts.push(Part::Expr(expr));
            } else {
                let c = self.rest.chars().next().unwrap();
                literal.push(c);
                self.rest = &self.rest[c.len_utf8()..];
            }
        }
        if !literal.is_empty() {
            parts.push(Part::Text(literal));
        }
        Ok(parts)
    }

    fn expr(&mut self) -> Result<Expr, String> {
        self.depth += 1;
        if self.depth > MAX_CALLS {
            return Err(format!("Expressions in formatString nest at most {MAX_CALLS} deep."));
        }
        self.space();
        let expr = if self.eat("${") {
            let inner = self.expr()?;
            self.expect("}")?;
            inner
        } else if let Some(quote) = self.rest.chars().next().filter(|c| matches!(c, '\'' | '"')) {
            self.rest = &self.rest[1..];
            let mut out = String::new();
            let mut chars = self.rest.char_indices();
            loop {
                match chars.next() {
                    Some((i, c)) if c == quote => {
                        self.rest = &self.rest[i + 1..];
                        break;
                    }
                    Some((_, '\\')) => match chars.next() {
                        Some((_, c)) => out.push(c),
                        None => return Err("Unclosed string in formatString.".into()),
                    },
                    Some((_, c)) => out.push(c),
                    None => return Err("Unclosed string in formatString.".into()),
                }
            }
            Expr::Literal(Value::String(out))
        } else {
            let end = self.rest.find(|c: char| c.is_whitespace() || "(){},:'\"$".contains(c)).unwrap_or(self.rest.len());
            let word = &self.rest[..end];
            self.rest = &self.rest[end..];
            if word.is_empty() {
                return Err(format!("Expected a path, literal or function call in formatString near {:?}.", clip(self.rest)));
            }
            self.space();
            if self.eat("(") {
                signature(word)?;
                let mut args = Vec::new();
                self.space();
                if !self.eat(")") {
                    loop {
                        self.space();
                        let end = self.rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(self.rest.len());
                        let name = self.rest[..end].to_string();
                        self.rest = &self.rest[end..];
                        if name.is_empty() {
                            return Err(format!("Function arguments in formatString are named, as in {word}(value: ...)."));
                        }
                        self.expect(":")?;
                        args.push((name, self.expr()?));
                        self.space();
                        if self.eat(")") {
                            break;
                        }
                        self.expect(",")?;
                    }
                }
                Expr::Call(word.into(), args)
            } else {
                match word {
                    "true" => Expr::Literal(Value::Bool(true)),
                    "false" => Expr::Literal(Value::Bool(false)),
                    "null" => Expr::Literal(Value::Null),
                    _ if word.starts_with(|c: char| c.is_ascii_digit() || c == '-') && word.parse::<f64>().is_ok() => {
                        Expr::Literal(json!(word.parse::<f64>().unwrap()))
                    }
                    _ => Expr::Path(word.into()),
                }
            }
        };
        self.depth -= 1;
        Ok(expr)
    }
}

fn clip(text: &str) -> String {
    text.chars().take(24).collect()
}

fn parse(template: &str) -> Result<Vec<Part>, String> {
    Parser { rest: template, depth: 0 }.template()
}

/// Validates a literal formatString template when it arrives.
pub(crate) fn check(template: &str) -> Result<(), String> {
    parse(template).map(drop)
}

fn eval(expr: &Expr, scope: &Scope, depth: usize) -> Result<Value, String> {
    match expr {
        Expr::Literal(value) => Ok(value.clone()),
        Expr::Path(path) => Ok(scope.get(path)),
        Expr::Call(name, args) => {
            if depth >= MAX_CALLS {
                return Err(format!("Function calls nest at most {MAX_CALLS} deep."));
            }
            let mut values = Map::new();
            for (key, arg) in args {
                values.insert(key.clone(), eval(arg, scope, depth + 1)?);
            }
            call(name, &values, scope, depth + 1)
        }
    }
}

fn number(args: &Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => Ok(n.as_f64()),
        Some(Value::String(s)) if s.trim().parse::<f64>().is_ok_and(f64::is_finite) => Ok(s.trim().parse().ok()),
        Some(other) => Err(format!("{key} must be a number, not {other}.")),
    }
}

pub(crate) fn call(name: &str, args: &Map<String, Value>, scope: &Scope, depth: usize) -> Result<Value, String> {
    let string = |key: &str| args.get(key).map(text).unwrap_or_default();
    let decimals = || number(args, "decimals").map(|d| d.map(|d| d.clamp(0., 10.) as usize));
    let grouping = args.get("grouping").is_none_or(boolean);
    Ok(match name {
        "formatString" => {
            let mut out = String::new();
            for part in parse(&string("value"))? {
                match part {
                    Part::Text(literal) => out.push_str(&literal),
                    Part::Expr(expr) => out.push_str(&text(&eval(&expr, scope, depth)?)),
                }
                if out.len() > 4 * crate::MAX_TEXT {
                    break;
                }
            }
            Value::String(out)
        }
        "formatNumber" => match number(args, "value")? {
            Some(x) => Value::String(format_number(x, decimals()?, grouping)),
            None => Value::String(String::new()),
        },
        "formatCurrency" => match number(args, "value")? {
            Some(x) => Value::String(currency(x, &string("currency"), decimals()?, grouping)),
            None => Value::String(String::new()),
        },
        "formatDate" => match args.get("value") {
            None | Some(Value::Null) => Value::String(String::new()),
            Some(value) => Value::String(format_date(&moment(value)?, &string("format"))?),
        },
        "pluralize" => {
            let count = number(args, "value")?.unwrap_or(0.);
            // English has only one and other; an explicit zero wins, as in ICU's =0.
            let category = if count == 0. && args.contains_key("zero") {
                "zero"
            } else if count == 1. && args.contains_key("one") {
                "one"
            } else {
                "other"
            };
            Value::String(string(category))
        }
        "and" => Value::Bool(values(args)?.iter().all(boolean)),
        "or" => Value::Bool(values(args)?.iter().any(boolean)),
        "not" => Value::Bool(!boolean(args.get("value").unwrap_or(&Value::Null))),
        "@index" => {
            let index = scope.index.ok_or("@index is only available inside a template's children.")?;
            json!(index as f64 + number(args, "offset")?.unwrap_or(0.))
        }
        _ => return Err(signature(name).err().unwrap_or_else(|| format!("{name} is not available here."))),
    })
}

fn values(args: &Map<String, Value>) -> Result<&Vec<Value>, String> {
    args.get("values").and_then(Value::as_array).ok_or_else(|| "values must be an array of booleans.".into())
}

pub(crate) fn format_number(x: f64, decimals: Option<usize>, grouping: bool) -> String {
    // Like Intl.NumberFormat: halves round away from zero, and without
    // decimals at most three fraction digits show, without trailing zeros.
    let places = decimals.unwrap_or(3);
    let scale = 10f64.powi(places as i32);
    let fixed = format!("{:.*}", places, (x.abs() * scale).round() / scale);
    let fixed = match decimals {
        Some(_) => fixed,
        None if fixed.contains('.') => fixed.trim_end_matches('0').trim_end_matches('.').to_string(),
        None => fixed,
    };
    let (whole, fraction) = fixed.split_once('.').map_or((fixed.as_str(), None), |(w, f)| (w, Some(f)));
    let mut out = String::new();
    for (i, digit) in whole.chars().enumerate() {
        if grouping && i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    if let Some(fraction) = fraction {
        out.push('.');
        out.push_str(fraction);
    }
    if x < 0. && out.chars().any(|c| c.is_ascii_digit() && c != '0') {
        out.insert(0, '-');
    }
    out
}

fn currency(x: f64, code: &str, decimals: Option<usize>, grouping: bool) -> String {
    let code = code.trim().to_ascii_uppercase();
    let (symbol, places) = match code.as_str() {
        "USD" => ("$", 2),
        "EUR" => ("€", 2),
        "GBP" => ("£", 2),
        "JPY" => ("¥", 0),
        "CNY" => ("CN¥", 2),
        "INR" => ("₹", 2),
        "KRW" => ("₩", 0),
        "CAD" => ("CA$", 2),
        "AUD" => ("A$", 2),
        _ => ("", 2),
    };
    let amount = format_number(x.abs(), Some(decimals.unwrap_or(places)), grouping);
    let sign = if x < 0. && amount.chars().any(|c| c.is_ascii_digit() && c != '0') { "-" } else { "" };
    match symbol {
        "" => format!("{sign}{code}\u{a0}{amount}"),
        _ => format!("{sign}{symbol}{amount}"),
    }
}

/// A local wall-clock time. Offsets convert to the TV's time zone, as a
/// browser would; times without one are already local.
fn moment(value: &Value) -> Result<NaiveDateTime, String> {
    let fail = || format!("formatDate cannot read {value} as a date. Use ISO 8601, such as \"2026-12-14\", \"2026-12-14T23:52:00+01:00\" or \"23:52\".");
    match value {
        Value::Number(n) => {
            let millis = n.as_f64().ok_or_else(fail)? as i64;
            Local.timestamp_millis_opt(millis).single().map(|t| t.naive_local()).ok_or_else(fail)
        }
        Value::String(raw) => {
            let raw = raw.trim();
            if let Ok(time) = chrono::DateTime::parse_from_rfc3339(raw) {
                return Ok(time.with_timezone(&Local).naive_local());
            }
            for pattern in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
                if let Ok(time) = NaiveDateTime::parse_from_str(raw, pattern) {
                    return Ok(time);
                }
            }
            if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
                return Ok(date.and_time(NaiveTime::MIN));
            }
            for pattern in ["%H:%M:%S", "%H:%M"] {
                if let Ok(time) = NaiveTime::parse_from_str(raw, pattern) {
                    return Ok(Local::now().date_naive().and_time(time));
                }
            }
            Err(fail())
        }
        _ => Err(fail()),
    }
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// The common Unicode TR35 pattern letters, in English.
pub(crate) fn format_date(time: &NaiveDateTime, pattern: &str) -> Result<String, String> {
    let mut out = String::new();
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            if chars.get(i + 1) == Some(&'\'') {
                out.push('\'');
                i += 2;
                continue;
            }
            let end = chars[i + 1..].iter().position(|&q| q == '\'').map_or(chars.len(), |p| i + 1 + p);
            out.extend(&chars[i + 1..end]);
            i = end + 1;
            continue;
        }
        if !c.is_ascii_alphabetic() {
            out.push(c);
            i += 1;
            continue;
        }
        let run = chars[i..].iter().take_while(|&&next| next == c).count();
        i += run;
        let pad = |n: u32| if run >= 2 { format!("{n:02}") } else { n.to_string() };
        let month = MONTHS[time.month0() as usize];
        let day = DAYS[time.weekday().num_days_from_monday() as usize];
        let hour12 = match time.hour() % 12 {
            0 => 12,
            h => h,
        };
        out.push_str(&match (c, run) {
            ('y', 2) => format!("{:02}", time.year().rem_euclid(100)),
            ('y', _) => time.year().to_string(),
            ('M' | 'L', 1 | 2) => pad(time.month()),
            ('M' | 'L', 3) => month[..3].to_string(),
            ('M' | 'L', 4) => month.to_string(),
            ('M' | 'L', _) => month[..1].to_string(),
            ('d', _) => pad(time.day()),
            ('E', 1..=3) => day[..3].to_string(),
            ('E', 4) => day.to_string(),
            ('E', _) => day[..1].to_string(),
            ('h', _) => pad(hour12),
            ('H', _) => pad(time.hour()),
            ('m', _) => pad(time.minute()),
            ('s', _) => pad(time.second()),
            ('a', _) => (if time.hour() < 12 { "AM" } else { "PM" }).to_string(),
            _ => return Err(format!("formatDate does not know the pattern letter {c:?}. Use y, M, d, E, h, H, m, s and a, and quote literal text as 'at'.")),
        });
    }
    Ok(out)
}
