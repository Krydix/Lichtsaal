use super::*;
use serde_json::json;

fn create(components: Value, data: Value) -> Value {
    json!({"version": "1.0", "createSurface": {"surfaceId": "s", "catalogId": BASIC_CATALOG, "components": components, "dataModel": data}})
}

fn shown(messages: &[Value]) -> (Surface, Node) {
    match apply(None, messages) {
        Ok(Outcome::Shown { surface, root }) => (*surface, root),
        other => panic!("{other:#?}"),
    }
}

fn problems(current: Option<&Surface>, messages: &[Value]) -> Vec<Problem> {
    apply(current, messages).expect_err("should be rejected")
}

/// The text of a single-paragraph Text node.
fn plain(node: &Node) -> String {
    match &node.kind {
        Kind::Text(text) => text.blocks.iter().flat_map(|b| &b.runs).map(|r| r.text.as_str()).collect(),
        other => panic!("not text: {other:?}"),
    }
}

fn text_of(value: Value, data: Value) -> String {
    let (_, root) = shown(&[create(json!([{"id": "root", "component": "Text", "text": value}]), data)]);
    plain(&root)
}

fn format(template: &str, data: Value) -> String {
    text_of(json!({"@call": "formatString", "args": {"value": template}}), data)
}

fn children(node: &Node) -> &[Node] {
    match &node.kind {
        Kind::Row(flex) | Kind::Column(flex) => &flex.children,
        Kind::List { children, .. } => children,
        other => panic!("no children: {other:?}"),
    }
}

#[test]
fn templates_resolve_relative_paths_in_child_scopes() {
    let data = json!({"title": "Kottbusser Tor", "departures": [{"line": "U8", "to": "Hermannstraße", "min": 2}, {"line": "U1", "to": "Warschauer Straße", "min": 4}]});
    let components = json!([
        {"id": "root", "component": "Column", "children": ["title", "list"]},
        {"id": "title", "component": "Text", "text": {"@path": "/title"}},
        {"id": "list", "component": "List", "children": {"path": "/departures", "componentId": "row"}},
        {"id": "row", "component": "Row", "children": ["line", "to", "min"], "align": "center"},
        {"id": "line", "component": "Text", "text": {"@call": "formatString", "args": {"value": "`${line}`"}}},
        {"id": "to", "component": "Text", "text": {"@path": "to"}, "weight": 1},
        {"id": "min", "component": "Text", "text": {"@call": "formatString", "args": {"value": "**${min} min** (${@index(offset: 1)}/${/title})"}}}
    ]);
    let (surface, root) = shown(&[create(components, data)]);
    let rows = children(&children(&root)[1]);
    assert_eq!(rows.len(), 2);
    assert_eq!(plain(&children(&rows[1])[1]), "Warschauer Straße");
    assert_eq!(children(&rows[1])[1].weight, Some(1.));
    let Kind::Text(line) = &children(&rows[0])[0].kind else { panic!() };
    assert_eq!(line.blocks[0].runs, vec![Run { text: "U8".into(), code: true, ..Default::default() }]);
    assert_eq!(plain(&children(&rows[1])[2]), "4 min (2/Kottbusser Tor)");

    // A later call with only data refreshes the same surface.
    let update = json!({"version": "1.0", "updateDataModel": {"surfaceId": "s", "path": "/departures/0/min", "value": 1}});
    let Ok(Outcome::Shown { root, .. }) = apply(Some(&surface), &[update]) else { panic!() };
    assert_eq!(plain(&children(&children(&children(&root)[1])[0])[2]), "1 min (1/Kottbusser Tor)");
    let removed = json!({"version": "1.0", "updateDataModel": {"surfaceId": "s", "path": "/departures/0", "value": null}});
    let Ok(Outcome::Shown { root, .. }) = apply(Some(&surface), &[removed]) else { panic!() };
    assert_eq!(children(&children(&root)[1]).len(), 1);
}

#[test]
fn format_string_paths_calls_escapes_and_conversion() {
    let data = json!({"n": 4.0, "x": 0.5, "flag": true, "none": null, "list": [1, "a"], "date": "2026-12-14T23:25:00", "user": {"name": "Ada"}, "a/b": "slash"});
    assert_eq!(format("${/n}° ${/x} ${/flag} [${/none}] ${/list} ${/missing}", data.clone()), "4° 0.5 true [] [1,\"a\"]");
    assert_eq!(format("Price \\${/n} and ${ /user/name }", data.clone()), "Price ${/n} and Ada");
    assert_eq!(format("${/a~1b}", data.clone()), "slash");
    assert_eq!(format("${formatDate(value:${/date}, format:'EEEE, d MMMM yyyy')}", data.clone()), "Monday, 14 December 2026");
    assert_eq!(format("${formatDate(value: /date, format: 'h:mm a, E dd.MM.yy')}", data.clone()), "11:25 PM, Mon 14.12.26");
    assert_eq!(format("${formatDate(value: '2026-01-05', format: \"'Week of' MMM d\")}", data.clone()), "Week of Jan 5");
    assert_eq!(format("${formatNumber(value: 1234567.891, decimals: 2)} ${formatNumber(value: 1234.5, grouping: false)}", data.clone()), "1,234,567.89 1234.5");
    assert_eq!(format("${formatCurrency(value: -1234.5, currency: 'EUR')} ${formatCurrency(value: 99, currency: 'JPY')} ${formatCurrency(value: 3, currency: 'SEK')}", data.clone()), "-€1,234.50 ¥99 SEK\u{a0}3.00");
    assert_eq!(format("${pluralize(value: 1, one: 'train', other: 'trains')} ${pluralize(value: 3, one: 'train', other: 'trains')} ${pluralize(value: 0, zero: 'none', other: 'many')}", data.clone()), "train trains none");
    assert_eq!(format("${not(value: ${/flag})} ${formatString(value: 'Hi ${/user/name}')}", data.clone()), "false Hi Ada");
    assert_eq!(text_of(json!({"@call": "and", "args": {"values": [true, {"@path": "/flag"}, "TRUE"]}}), data.clone()), "true");
    assert_eq!(text_of(json!({"@call": "or", "args": {"values": [0, "", {"valid": false}]}}), data.clone()), "false");
    assert_eq!(text_of(json!({"@call": "formatNumber", "args": {"value": {"@path": "/x"}, "decimals": 0}}), data), "1");
}

#[test]
fn markdown_headings_emphasis_and_code() {
    let blocks = markdown::parse("# Kottbusser Tor\n##### Departures\nTake the **U8** at *2 min*, line `U8`.\nSecond line\n\n- item one\nsnake_case and 2 * 3 stay **literal");
    assert_eq!((blocks[0].heading, blocks[0].runs[0].text.as_str()), (1, "Kottbusser Tor"));
    assert_eq!(blocks[1].heading, 5);
    let runs = &blocks[2].runs;
    assert_eq!(runs.iter().map(|r| (r.text.as_str(), r.bold, r.italic, r.code)).collect::<Vec<_>>(), vec![
        ("Take the ", false, false, false),
        ("U8", true, false, false),
        (" at ", false, false, false),
        ("2 min", false, true, false),
        (", line ", false, false, false),
        ("U8", false, false, true),
        (". Second line", false, false, false),
    ]);
    assert_eq!(blocks[3].runs[0].text, "• item one");
    assert_eq!(blocks[4].runs, vec![Run { text: "snake_case and 2 * 3 stay **literal".into(), ..Default::default() }]);
}

#[test]
fn directives_and_escapes_follow_the_single_at_rule() {
    let literal = json!({"@call": "formatString", "args": {"value": {"@path": "/o"}}});
    assert_eq!(text_of(literal, json!({"o": "plain"})), "plain");
    // A plain object with path and call keys, or an escaped @@ key, is a literal.
    let ok = json!([{"id": "root", "component": "Text", "text": {"@call": "not", "args": {"value": {"path": "/x", "call": "f", "@@path": "y"}}}}]);
    assert_eq!(plain(&shown(&[create(ok, json!({}))]).1), "true");
    let bad = json!([{"id": "root", "component": "Text", "text": {"@call": "not", "args": {"value": {"@type": "x"}}}}]);
    let found = problems(None, &[create(bad, json!({}))]);
    assert_eq!(found[0].path, "/messages/0/createSurface/components/0/text/args/value/@type");
    let extra = json!([{"id": "root", "component": "Text", "text": {"@path": "/x", "note": 1}}]);
    assert!(problems(None, &[create(extra, json!({}))])[0].message.contains("nothing else"));
}

#[test]
fn interactive_components_and_actions_are_refused_with_a_reason() {
    let found = problems(None, &[create(json!([{"id": "root", "component": "Button", "child": "x", "action": {"event": {"name": "go"}}}]), json!({}))]);
    assert_eq!(found[0], Problem {
        code: "VALIDATION_FAILED",
        surface_id: "s".into(),
        path: "/messages/0/createSurface/components/0/component".into(),
        message: "Button is not available: the TV shows display components only (Text, Image, Icon, Row, Column, List, Card and Divider). Nobody can tap or type on it.".into(),
    });
    assert_eq!(serde_json::to_value(&found[0]).unwrap()["surfaceId"], "s");
    for name in ["TextField", "CheckBox", "ChoicePicker", "Slider", "DateTimeInput", "Tabs", "Modal", "Video", "AudioPlayer"] {
        let found = problems(None, &[create(json!([{"id": "root", "component": name}]), json!({}))]);
        assert!(found[0].message.starts_with(&format!("{name} is not available")), "{found:?}");
    }
    let action = json!([{"id": "root", "component": "Text", "text": "Hi", "action": {}}]);
    assert!(problems(None, &[create(action, json!({}))])[0].message.contains("Actions"));
    let open = json!([{"id": "root", "component": "Text", "text": {"@call": "openUrl", "args": {"url": "https://a"}}}]);
    assert!(problems(None, &[create(open, json!({}))])[0].message.contains("openUrl"));
    for kind in ["callRendererFunction", "agentFunctionResponse"] {
        let found = problems(None, &[json!({"version": "1.0", kind: {"surfaceId": "s"}})]);
        assert_eq!(found[0].path, format!("/messages/0/{kind}"));
    }
    let v08 = problems(None, &[json!({"beginRendering": {"surfaceId": "s", "root": "root"}})]);
    assert!(v08[0].message.contains("v0.8"));
    let hint = problems(None, &[create(json!([{"id": "root", "component": "Text", "text": "Hi", "usageHint": "h1"}]), json!({}))]);
    assert!(hint[0].message.contains("# Title"));
}

#[test]
fn envelopes_need_version_catalog_and_a_shown_surface() {
    let text = json!([{"id": "root", "component": "Text", "text": "Hi"}]);
    let mut old = create(text.clone(), json!({}));
    old["version"] = json!("0.9");
    assert_eq!(problems(None, &[old])[0].path, "/messages/0/version");
    let mut other = create(text.clone(), json!({}));
    other["createSurface"]["catalogId"] = json!("https://example.com/catalog.json");
    assert_eq!(problems(None, &[other])[0].path, "/messages/0/createSurface/catalogId");
    let mut bare = create(text.clone(), json!({}));
    bare["createSurface"].as_object_mut().unwrap().remove("catalogId");
    let (surface, _) = shown(&[bare]);
    let elsewhere = json!({"version": "1.0", "updateDataModel": {"surfaceId": "other", "value": {}}});
    assert!(problems(Some(&surface), std::slice::from_ref(&elsewhere))[0].message.contains("shows surface \"s\""));
    assert!(problems(None, &[elsewhere])[0].message.contains("createSurface"));
    assert!(matches!(apply(Some(&surface), &[json!({"version": "1.0", "deleteSurface": {"surfaceId": "s"}})]), Ok(Outcome::Deleted)));
    // Components may arrive in a later message of the same call.
    let later = [
        json!({"version": "1.0", "createSurface": {"surfaceId": "w"}}),
        json!({"version": "1.0", "updateComponents": {"surfaceId": "w", "components": text}}),
        json!({"version": "1.0", "updateDataModel": {"surfaceId": "w", "path": "/a/b", "value": 1}}),
    ];
    let (surface, _) = shown(&later);
    assert_eq!(surface.data, json!({"a": {"b": 1}}));
    assert!(problems(None, &[json!({"version": "1.0", "createSurface": {"surfaceId": "w"}})])[0].message.contains("root"));
    assert!(problems(None, &[]).len() == 1);
}

#[test]
fn references_cycles_depth_and_size_are_bounded() {
    let dangling = json!([{"id": "root", "component": "Column", "children": ["a", "ghost"]}, {"id": "a", "component": "Divider"}]);
    let found = problems(None, &[create(dangling, json!({}))]);
    assert_eq!((found[0].path.as_str(), found[0].message.as_str()), ("/messages/0/createSurface/components/0/children", "No component has the id \"ghost\"."));
    let cycle = json!([{"id": "root", "component": "Card", "child": "a"}, {"id": "a", "component": "Column", "children": ["root"]}]);
    assert!(problems(None, &[create(cycle, json!({}))])[0].message.contains("contains itself"));
    let deep: Vec<Value> = (0..20).map(|i| json!({"id": if i == 0 { "root".to_string() } else { format!("c{i}") }, "component": "Card", "child": format!("c{}", i + 1)})).chain([json!({"id": "c20", "component": "Divider"})]).collect();
    assert!(problems(None, &[create(Value::Array(deep), json!({}))])[0].message.contains("nest at most 16"));
    let many: Vec<Value> = (0..=MAX_COMPONENTS).map(|i| json!({"id": format!("t{i}"), "component": "Divider"})).collect();
    assert!(problems(None, &[create(Value::Array(many), json!({}))])[0].message.contains("at most 400"));
    let big = json!({"blob": "x".repeat(MAX_DATA_BYTES)});
    assert!(problems(None, &[create(json!([{"id": "root", "component": "Divider"}]), big)])[0].message.contains("256 KB"));
    let rows = json!([{"id": "root", "component": "List", "children": {"path": "/items", "componentId": "item"}}, {"id": "item", "component": "Divider"}]);
    assert!(problems(None, &[create(rows, json!({"items": vec![0; MAX_NODES + 1]}))])[0].message.contains("expands to more than"));
    let long = text_of(json!("y".repeat(MAX_TEXT + 50)), json!({}));
    assert_eq!(long.chars().count(), MAX_TEXT + 1);
    let unclosed = json!([{"id": "root", "component": "Text", "text": {"@call": "formatString", "args": {"value": "${/a"}}}]);
    assert!(problems(None, &[create(unclosed, json!({}))])[0].message.contains("Expected \"}\""));
    let nested = format!("{}/a{}", "${".repeat(40), "}".repeat(40));
    assert!(problems(None, &[create(json!([{"id": "root", "component": "Text", "text": {"@call": "formatString", "args": {"value": nested}}}]), json!({}))])[0].message.contains("nest at most"));
}

#[test]
fn icons_images_and_index_outside_templates() {
    let components = json!([
        {"id": "root", "component": "Row", "children": ["sun", "own", "pic", "bound"]},
        {"id": "sun", "component": "Icon", "name": "rain"},
        {"id": "own", "component": "Icon", "name": {"svgPath": "M2 2h20v20H2z"}},
        {"id": "pic", "component": "Image", "url": "https://image.tmdb.org/t/p/w500/x.jpg", "fit": "cover", "variant": "smallFeature"},
        {"id": "bound", "component": "Icon", "name": {"@path": "/icon"}}
    ]);
    let (_, root) = shown(&[create(components, json!({"icon": "train"}))]);
    let kinds: Vec<&Kind> = children(&root).iter().map(|n| &n.kind).collect();
    assert_eq!(kinds[0], &Kind::Icon(Icon::Named("rain")));
    assert_eq!(kinds[1], &Kind::Icon(Icon::Path("M2 2h20v20H2z".into())));
    assert!(matches!(kinds[2], Kind::Image(Image { fit: Fit::Cover, variant: ImageVariant::SmallFeature, .. })));
    assert_eq!(kinds[3], &Kind::Icon(Icon::Named("train")));
    assert_eq!(ICONS[EXTRA_ICONS], "sun");
    assert!(problems(None, &[create(json!([{"id": "root", "component": "Icon", "name": "umbrella"}]), json!({}))])[0].message.contains("Unknown icon"));
    let bound = json!([{"id": "root", "component": "Icon", "name": {"@path": "/i"}}]);
    assert!(problems(None, &[create(bound, json!({"i": "nope"}))])[0].message.contains("Unknown icon"));
    let script = json!([{"id": "root", "component": "Icon", "name": {"svgPath": "<script>"}}]);
    assert!(problems(None, &[create(script, json!({}))])[0].message.contains("svgPath"));
    let index = json!([{"id": "root", "component": "Text", "text": {"@call": "formatString", "args": {"value": "${@index()}"}}}]);
    assert!(problems(None, &[create(index, json!({}))])[0].message.contains("@index"));
    let date = json!([{"id": "root", "component": "Text", "text": {"@call": "formatDate", "args": {"value": "soon", "format": "HH:mm"}}}]);
    assert!(problems(None, &[create(date, json!({}))])[0].message.contains("ISO 8601"));
}

#[test]
fn data_model_pointers_upsert_and_delete() {
    let mut data = json!({});
    assert!(dynamic::set(&mut data, "/a/list", json!([1])));
    assert!(dynamic::set(&mut data, "/a/list/-", json!(2)));
    assert!(dynamic::set(&mut data, "/a/list/0", json!(0)));
    assert!(dynamic::set(&mut data, "/a~1b", json!("s")));
    assert!(!dynamic::set(&mut data, "/a/list/9", json!(1)));
    assert!(!dynamic::set(&mut data, "/a~1b/c", json!(1)));
    assert_eq!(data, json!({"a": {"list": [0, 2]}, "a/b": "s"}));
    assert!(dynamic::set(&mut data, "/a", Value::Null));
    assert!(dynamic::set(&mut data, "/gone/deeper", Value::Null));
    assert_eq!(data, json!({"a/b": "s"}));
    assert!(dynamic::set(&mut data, "/", json!({"fresh": true})));
    assert_eq!(dynamic::get(&data, "/fresh"), Some(&json!(true)));
}
