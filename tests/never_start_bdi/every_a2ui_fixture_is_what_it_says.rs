//! Every fixture under `docs/a2ui-fixtures/` is what its expectation says it
//! is. A surface a viewer draws is a stored surface in the convention's
//! format, and each press it lists names an answer that the press could
//! produce. A surface a viewer refuses fails the format for the reason its
//! expectation names, and for no earlier one.
//!
//! This checks the fixtures, not a renderer. A drawn surface must also pass
//! A2UI v1.0's own schemas, copied into `tests/a2ui-v1_0/`. Only what a reader
//! can reach from the root counts as drawn. Each press resolves the data
//! bindings its answer sends, the messages that interpolate only data paths,
//! the value of every input, and the Button's checks. It calls no format function, so text that nests
//! one goes unchecked here.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use chrono::DateTime;
use regex_lite::Regex;
use serde_json::{json, Map, Value};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/docs/a2ui-fixtures");

const BASIC_CATALOG: &str = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";

/// Where A2UI v1.0's message schema looks for the catalog a surface uses. The
/// protocol leaves it a placeholder that a validator maps to that catalog.
const CATALOG_PLACEHOLDER: &str = "https://a2ui.org/specification/v1_0/catalog.json";

const CREATE_SURFACE_SCHEMA: &str =
    "https://a2ui.org/specification/v1_0/agent_to_renderer.json#/$defs/CreateSurfaceMessage";

const ACTION_SCHEMA: &str = "https://a2ui.org/specification/v1_0/renderer_to_agent.json";

const BASIC_COMPONENTS: [&str; 18] = [
    "Text",
    "Image",
    "Icon",
    "Video",
    "AudioPlayer",
    "Row",
    "Column",
    "List",
    "Card",
    "Tabs",
    "Modal",
    "Divider",
    "Button",
    "TextField",
    "CheckBox",
    "ChoicePicker",
    "Slider",
    "DateTimeInput",
];

/// The basic catalog's functions, and `@index`, which A2UI gives every
/// catalog.
const BASIC_FUNCTIONS: [&str; 15] = [
    "required",
    "regex",
    "length",
    "numeric",
    "email",
    "formatString",
    "formatNumber",
    "formatCurrency",
    "formatDate",
    "pluralize",
    "openUrl",
    "and",
    "or",
    "not",
    "@index",
];

/// The components and functions the fixtures promise to cover between them.
const COVERED_COMPONENTS: [&str; 13] = [
    "Column",
    "Row",
    "List",
    "Card",
    "Divider",
    "Text",
    "Icon",
    "Image",
    "Button",
    "TextField",
    "CheckBox",
    "ChoicePicker",
    "DateTimeInput",
];

const COVERED_FUNCTIONS: [&str; 12] = [
    "formatString",
    "formatNumber",
    "formatCurrency",
    "formatDate",
    "pluralize",
    "required",
    "length",
    "regex",
    "and",
    "or",
    "not",
    "openUrl",
];

/// Every reason the convention gives a viewer for drawing the description
/// instead, and the two `bdi` adds, as an expectation's `because` names it.
const REASONS: [&str; 8] = [
    "malformed",
    "surface_id",
    "version",
    "catalog",
    "component",
    "agent_function",
    "too_large",
    "grows",
];

const CREATE_SURFACE_KEYS: [&str; 6] = [
    "surfaceId",
    "catalogId",
    "sendDataModel",
    "components",
    "dataModel",
    "metadata",
];

const ACTION_KEYS: [&str; 7] = [
    "name",
    "surfaceId",
    "sourceComponentId",
    "timestamp",
    "userMessage",
    "context",
    "metadata",
];

const OUTCOMES: [&str; 4] = ["respond", "dismiss", "opens", "disabled"];

const EXPECTATION_KEYS: [&str; 10] = [
    "about",
    "bead",
    "draws",
    "because",
    "texts",
    "presses",
    "sends",
    "description",
    "above_surface",
    "without_surface",
];

const TEXT_KEYS: [&str; 3] = ["component", "item", "text"];

const PRESS_KEYS: [&str; 9] = [
    "set", "words", "press", "item", "at", "respond", "dismiss", "opens", "disabled",
];

const SEND_KEYS: [&str; 3] = ["set", "words", "respond"];

const SET_KEYS: [&str; 2] = ["component", "value"];

const DISMISS: &str = "beads.dismiss";

const OPENS_REPLACED_PART: &str = "<!-- a2ui -->";

const CLOSES_REPLACED_PART: &str = "<!-- /a2ui -->";

const ACTION_PREFIX: &str = "a2ui-action: ";

/// The line above an answer's inputs, which take a line each.
const LAYOUT_HEADING: &str = "The layout as it stands:";

/// The line that stands in for every input's where their values are too long
/// to send.
const VALUES_TOO_LONG: &str = "(its values are too long to send)";

/// Where this test takes values to be too long. The convention leaves each
/// viewer its own limit, so a fixture's values come to far less than this or
/// to far more.
const MOST_VALUES: usize = 1024 * 1024;

/// The line above what the reader typed into the question's own field, in the
/// answer a press gives.
const WORDS_HEADING: &str = "The reader's words:";

struct Fixture {
    name: String,
    stored: String,
    expect: Value,
}

/// Each fixture's stored surface and its expectation, in name order. A file
/// without its partner is a fixture nobody can use, so it fails here.
fn fixtures() -> Vec<Fixture> {
    let mut stored = BTreeMap::new();
    let mut expected = BTreeMap::new();
    for entry in fs::read_dir(FIXTURES).expect("the fixtures directory reads") {
        let path = entry.expect("a directory entry reads").path();
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        if let Some(name) = file.strip_suffix(".surface.json") {
            stored.insert(name.to_owned(), read(&path));
        } else if let Some(name) = file.strip_suffix(".expect.json") {
            let expect = serde_json::from_str(&read(&path))
                .unwrap_or_else(|e| panic!("{file} is not JSON: {e}"));
            expected.insert(name.to_owned(), expect);
        } else {
            assert_eq!(
                file, "README.md",
                "{file} is neither a surface nor an expectation"
            );
        }
    }
    let unpaired: Vec<_> = stored
        .keys()
        .filter(|name| !expected.contains_key(*name))
        .chain(expected.keys().filter(|name| !stored.contains_key(*name)))
        .collect();
    assert!(
        unpaired.is_empty(),
        "fixtures without a partner file: {unpaired:?}"
    );
    expected
        .into_iter()
        .map(|(name, expect)| Fixture {
            stored: stored.remove(&name).unwrap(),
            name,
            expect,
        })
        .collect()
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{} reads: {e}", path.display()))
}

/// A surface that passed the format, with its components by id.
struct Surface {
    /// The components a reader can reach from the root.
    components: BTreeMap<String, Map<String, Value>>,
    /// The ids a list template draws once per item, with the path the
    /// template reads.
    templated: BTreeMap<String, String>,
    model: Value,
}

impl Surface {
    fn kind(&self, id: &str) -> Option<&str> {
        self.components.get(id)?.get("component")?.as_str()
    }

    /// Whether a Button it draws answers the bead, rather than dismiss it or
    /// call a function, which leaves a viewer no field or Send to offer. The
    /// fixtures draw no Button from a template that could hold no items.
    fn answers_for_itself(&self) -> bool {
        self.components.values().any(|component| {
            let event = &component.get("action").unwrap_or(&Value::Null)["event"];
            component["component"] == "Button" && event.is_object() && event["name"] != DISMISS
        })
    }

    /// The inputs it draws over `model`, in the order it draws them.
    fn inputs(&self, model: &Value) -> Vec<Input> {
        let mut walk = Walk::over(&self.components, model);
        walk.draws_within("root", "");
        walk.inputs
    }
}

/// Reads a stored surface as a viewer on `bead` must, and names the first
/// reason the convention gives for drawing the description instead.
fn read_stored(bead: &str, stored: &str) -> Result<Surface, &'static str> {
    let message: Value = serde_json::from_str(stored).map_err(|_| "malformed")?;
    let envelope = message.as_object().ok_or("malformed")?;
    let version = envelope.get("version").and_then(Value::as_str);
    let create = envelope.get("createSurface").and_then(Value::as_object);
    let (Some(version), Some(create)) = (version, create) else {
        return Err("malformed");
    };
    if envelope.len() != 2 {
        return Err("malformed");
    }
    if version != "1.0" {
        return Err("version");
    }
    if create
        .keys()
        .any(|key| !CREATE_SURFACE_KEYS.contains(&key.as_str()))
    {
        return Err("malformed");
    }
    if create.get("surfaceId").and_then(Value::as_str) != Some(bead) {
        return Err("surface_id");
    }
    if create.get("catalogId").and_then(Value::as_str) != Some(BASIC_CATALOG) {
        return Err("catalog");
    }
    if create
        .get("dataModel")
        .is_some_and(|model| !model.is_object())
    {
        return Err("malformed");
    }
    let listed = create
        .get("components")
        .and_then(Value::as_array)
        .ok_or("malformed")?;
    let mut components = BTreeMap::new();
    for component in listed {
        let component = component.as_object().ok_or("malformed")?;
        let id = component
            .get("id")
            .and_then(Value::as_str)
            .ok_or("malformed")?;
        let kind = component
            .get("component")
            .and_then(Value::as_str)
            .ok_or("malformed")?;
        if !BASIC_COMPONENTS.contains(&kind) {
            return Err("component");
        }
        if component
            .get("@catalogId")
            .is_some_and(|catalog| catalog != BASIC_CATALOG)
        {
            return Err("catalog");
        }
        if components
            .insert(id.to_owned(), component.clone())
            .is_some()
        {
            return Err("malformed");
        }
    }
    if !components.contains_key("root") {
        return Err("malformed");
    }
    for component in components.values() {
        for child in children(component, &mut Vec::new()) {
            if !components.contains_key(&child) {
                return Err("malformed");
            }
        }
    }
    let mut calls = BTreeSet::new();
    for component in components.values() {
        called(&Value::Object(component.clone()), &mut calls);
    }
    if calls
        .iter()
        .any(|call| !BASIC_FUNCTIONS.contains(&call.as_str()))
    {
        return Err("agent_function");
    }
    against_schemas(&message, CREATE_SURFACE_SCHEMA).map_err(|_| "malformed")?;
    let model = create.get("dataModel").cloned().unwrap_or(Value::Null);
    nesting(&components, "root", &mut Vec::new(), &mut BTreeMap::new())?;
    let mut walk = Walk::over(&components, &model);
    if !walk.draws_within("root", "") {
        return Err("too_large");
    }
    if walk.grows() {
        return Err("grows");
    }
    let reachable = descendants(&components, "root".to_owned());
    components.retain(|id, _| reachable.contains(id));
    let mut templates = Vec::new();
    for component in components.values() {
        children(component, &mut templates);
    }
    let mut templated = BTreeMap::new();
    for (root, path) in templates {
        for id in descendants(&components, root) {
            templated.entry(id).or_insert_with(|| path.clone());
        }
    }
    Ok(Surface {
        components,
        templated,
        model,
    })
}

/// How deep the components drawn from `id` nest, `id` included, counting
/// a template's component whether or not its list holds anything.
/// `malformed` where one is drawn inside itself, and `too_large` where they
/// nest more than `MOST_NESTED` deep from the root. `on_the_way` holds the
/// components `id` is drawn inside, and `depths` how deep each component
/// already walked nests.
fn nesting(
    components: &BTreeMap<String, Map<String, Value>>,
    id: &str,
    on_the_way: &mut Vec<String>,
    depths: &mut BTreeMap<String, usize>,
) -> Result<usize, &'static str> {
    if let Some(depth) = depths.get(id) {
        return Ok(*depth);
    }
    if on_the_way.iter().any(|seen| seen == id) {
        return Err("malformed");
    }
    if on_the_way.len() >= MOST_NESTED {
        return Err("too_large");
    }
    on_the_way.push(id.to_owned());
    let mut deepest = 0;
    for child in children(&components[id], &mut Vec::new()) {
        deepest = deepest.max(nesting(components, &child, on_the_way, depths)?);
    }
    on_the_way.pop();
    let depth = deepest + 1;
    if on_the_way.len() + depth > MOST_NESTED {
        return Err("too_large");
    }
    depths.insert(id.to_owned(), depth);
    Ok(depth)
}

/// The most components a surface may draw, counting a component once for
/// each place it is drawn.
const MOST_DRAWN: usize = 10_000;

/// The most components a surface may nest one inside another, the root
/// included.
const MOST_NESTED: usize = 64;

/// The basic catalog's components that write their `value` as the reader
/// changes it.
const INPUTS: [&str; 5] = [
    "TextField",
    "CheckBox",
    "ChoicePicker",
    "Slider",
    "DateTimeInput",
];

/// The components a surface draws from its root, with what each input
/// writes and each list a template draws.
struct Walk<'a> {
    components: &'a BTreeMap<String, Map<String, Value>>,
    model: &'a Value,
    /// How many more components the surface may draw.
    left: usize,
    inputs: Vec<Input>,
    /// The JSON Pointer of each list a template draws, and what the data
    /// model holds there.
    lists: Vec<(String, Option<Value>)>,
}

/// One place an input is drawn.
struct Input {
    id: String,
    /// Where a relative path in the input starts from.
    base: String,
    /// The JSON Pointer its value is bound to.
    bound_to: String,
    writes: Writes,
}

/// What an input writes at the path its value is bound to.
enum Writes {
    /// A value that is not a list.
    NotAList,
    /// A list of the one option chosen.
    OneChoice,
    /// A list of the options chosen from these.
    Choices(Vec<Value>),
}

impl Writes {
    /// What the input written as `input` writes.
    fn of(input: &Map<String, Value>) -> Writes {
        if input.get("component").and_then(Value::as_str) != Some("ChoicePicker") {
            return Writes::NotAList;
        }
        if input.get("variant").and_then(Value::as_str) != Some("multipleSelection") {
            return Writes::OneChoice;
        }
        Writes::Choices(
            input["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|option| option["value"].clone())
                .collect(),
        )
    }
}

impl<'a> Walk<'a> {
    /// A walk that has drawn nothing yet.
    fn over(components: &'a BTreeMap<String, Map<String, Value>>, model: &'a Value) -> Walk<'a> {
        Walk {
            components,
            model,
            left: MOST_DRAWN,
            inputs: Vec::new(),
            lists: Vec::new(),
        }
    }

    /// Whether the component `id`, and everything drawn inside it, take no
    /// more of the components the surface may draw than are left, where
    /// relative paths start from `base`.
    fn draws_within(&mut self, id: &str, base: &str) -> bool {
        let Some(rest) = self.left.checked_sub(1) else {
            return false;
        };
        self.left = rest;
        let component = &self.components[id];
        let kind = component.get("component").and_then(Value::as_str);
        let bound = component
            .get("value")
            .and_then(|value| value.get("@path"))
            .and_then(Value::as_str);
        if let (Some(kind), Some(path)) = (kind, bound) {
            if INPUTS.contains(&kind) {
                self.inputs.push(Input {
                    id: id.to_owned(),
                    base: base.to_owned(),
                    bound_to: pointer(base, path),
                    writes: Writes::of(component),
                });
            }
        }
        let mut templates = Vec::new();
        let listed = children(component, &mut templates);
        let drawn_from_a_template = |child: &String| templates.iter().any(|(id, _)| id == child);
        listed
            .iter()
            .filter(|child| !drawn_from_a_template(child))
            .all(|child| self.draws_within(child, base))
            && templates.iter().all(|(child, path)| {
                let list = pointer(base, path);
                let now = self.model.pointer(&list).cloned();
                let items = now.as_ref().and_then(Value::as_array).map_or(0, Vec::len);
                self.lists.push((list.clone(), now));
                (0..items).all(|item| self.draws_within(child, &format!("{list}/{item}")))
            })
    }

    /// Whether an input could lengthen a list a template draws: by writing
    /// past its last item, or by writing in its place a list that can hold
    /// more than it does. A picker writing in a list's place can hold any
    /// list where another input writes there too, or inside or around it.
    fn grows(&self) -> bool {
        self.inputs.iter().any(|input| {
            let write = &input.bound_to;
            self.lists.iter().any(|(list, now)| {
                let items = now.as_ref().and_then(Value::as_array);
                if write == list {
                    return match &input.writes {
                        Writes::NotAList => false,
                        Writes::OneChoice => items.is_none_or(Vec::is_empty),
                        Writes::Choices(_) if self.written_by_another(write, &input.id) => true,
                        Writes::Choices(options) => options
                            .iter()
                            .any(|option| items.is_none_or(|items| !items.contains(option))),
                    };
                }
                let Some(rest) = write
                    .strip_prefix(list.as_str())
                    .and_then(|rest| rest.strip_prefix('/'))
                else {
                    return false;
                };
                let item = rest.split('/').next().unwrap_or_default();
                let Some(item) = an_index(item) else {
                    return false;
                };
                match now {
                    None | Some(Value::Null) => true,
                    Some(Value::Array(items)) => item >= items.len(),
                    Some(_) => false,
                }
            })
        })
    }

    /// Whether an input other than `by` writes at `write`, inside it, or at
    /// a place that holds it.
    fn written_by_another(&self, write: &str, by: &str) -> bool {
        let within = |outer: &str, inner: &str| {
            inner
                .strip_prefix(outer)
                .is_some_and(|rest| rest.starts_with('/'))
        };
        self.inputs.iter().any(|input| {
            let other = &input.bound_to;
            (other == write && input.id != by) || within(write, other) || within(other, write)
        })
    }
}

/// The index a JSON Pointer segment names in a list, where it is written as
/// one: `0`, or digits that do not start with `0`.
fn an_index(segment: &str) -> Option<usize> {
    let written_as_one = segment == "0"
        || (!segment.is_empty()
            && !segment.starts_with('0')
            && segment.bytes().all(|byte| byte.is_ascii_digit()));
    written_as_one.then(|| segment.parse().ok()).flatten()
}

/// The JSON Pointer A2UI's renderer reads `path` at from `base`: `path`
/// itself where it starts with `/`, `base` where it is empty or `.`, and
/// `path` under `base` otherwise, with every empty segment dropped.
fn pointer(base: &str, path: &str) -> String {
    let joined = match path {
        absolute if absolute.starts_with('/') => absolute.to_owned(),
        "" | "." => base.to_owned(),
        relative => format!("{base}/{relative}"),
    };
    joined
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| format!("/{segment}"))
        .collect()
}

/// Checks a message against one of A2UI v1.0's own schemas, with the basic
/// catalog in place of the placeholder.
fn against_schemas(message: &Value, schema: &str) -> Result<(), String> {
    let parse =
        |text: &str| -> Value { serde_json::from_str(text).expect("A2UI's schemas are JSON") };
    let to_renderer = parse(include_str!("../a2ui-v1_0/agent_to_renderer.json"));
    let to_agent = parse(include_str!("../a2ui-v1_0/renderer_to_agent.json"));
    let common = parse(include_str!("../a2ui-v1_0/common_types.json"));
    let mut catalog = parse(include_str!("../a2ui-v1_0/basic_catalog.json"));
    catalog["$id"] = CATALOG_PLACEHOLDER.into();
    let mut compiler = boon::Compiler::new();
    for resource in [to_renderer, to_agent, common, catalog] {
        let id = resource["$id"]
            .as_str()
            .expect("each schema names itself")
            .to_owned();
        compiler
            .add_resource(&id, resource)
            .unwrap_or_else(|e| panic!("{id} is added once: {e:#}"));
    }
    let mut schemas = boon::Schemas::new();
    let compiled = compiler
        .compile(schema, &mut schemas)
        .unwrap_or_else(|e| panic!("A2UI's schemas compile: {e:#}"));
    schemas
        .validate(message, compiled)
        .map_err(|e| format!("{e:#}"))
}

/// The ids a component names as its children, adding to `templates` the id
/// that a list template draws once per item, with the path it reads.
fn children(component: &Map<String, Value>, templates: &mut Vec<(String, String)>) -> Vec<String> {
    let mut ids = Vec::new();
    let mut take = |value: Option<&Value>| {
        if let Some(id) = value.and_then(Value::as_str) {
            ids.push(id.to_owned());
        }
    };
    take(component.get("child"));
    take(component.get("trigger"));
    take(component.get("content"));
    for tab in component
        .get("tabs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        take(tab.get("child"));
    }
    match component.get("children") {
        Some(Value::Array(listed)) => listed.iter().for_each(|id| take(Some(id))),
        Some(Value::Object(template)) => {
            if let Some(id) = template.get("componentId").and_then(Value::as_str) {
                let path = template.get("path").and_then(Value::as_str).unwrap_or("");
                templates.push((id.to_owned(), path.to_owned()));
                ids.push(id.to_owned());
            }
        }
        _ => {}
    }
    ids
}

fn descendants(
    components: &BTreeMap<String, Map<String, Value>>,
    root: String,
) -> BTreeSet<String> {
    let mut pending = vec![root];
    let mut found = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if found.insert(id.clone()) {
            pending.extend(children(&components[&id], &mut Vec::new()));
        }
    }
    found
}

/// Collects the name of every function a value calls, directly or inside a
/// `formatString` template.
fn called(value: &Value, calls: &mut BTreeSet<String>) {
    match value {
        Value::Object(object) => {
            if let Some(name) = object.get("@call").and_then(Value::as_str) {
                calls.insert(name.to_owned());
            }
            if let Some(template) = format_string(value) {
                let interpolated = Regex::new(r"\$\{\s*(@?[A-Za-z_][A-Za-z0-9_]*)\s*\(").unwrap();
                for call in interpolated.captures_iter(template) {
                    if !escaped(template, call.get(0).unwrap().start()) {
                        calls.insert(call[1].to_owned());
                    }
                }
            }
            object.values().for_each(|inner| called(inner, calls));
        }
        Value::Array(items) => items.iter().for_each(|inner| called(inner, calls)),
        _ => {}
    }
}

/// The template a `formatString` call interpolates, where `value` is one.
fn format_string(value: &Value) -> Option<&str> {
    if value.get("@call")? != "formatString" {
        return None;
    }
    value.get("args")?.get("value")?.as_str()
}

/// Whether the `${` at `start` is written `\${`, which A2UI keeps as text.
fn escaped(template: &str, start: usize) -> bool {
    template[..start].ends_with('\\')
}

/// Everything wrong with one fixture, as sentences naming it.
fn problems(fixture: &Fixture) -> Vec<String> {
    let mut found = Vec::new();
    let expect = &fixture.expect;
    let say =
        |found: &mut Vec<String>, what: String| found.push(format!("{}: {what}", fixture.name));
    if let Err(what) = only_keys(expect, &EXPECTATION_KEYS) {
        say(&mut found, what);
    }
    if !expect.get("about").is_some_and(Value::is_string) {
        say(&mut found, "says nothing about what it covers".into());
    }
    let Some(bead) = expect.get("bead").and_then(Value::as_str) else {
        say(&mut found, "names no bead".into());
        return found;
    };
    let read = read_stored(bead, &fixture.stored);
    match (expect.get("draws").and_then(Value::as_bool), &read) {
        (Some(false), Ok(_)) => say(&mut found, "is drawn, but expects to be refused".into()),
        (Some(false), Err(reason)) => {
            let because = expect.get("because").and_then(Value::as_str);
            if because != Some(*reason) {
                say(
                    &mut found,
                    format!("is refused as {reason}, but expects {because:?}"),
                );
            }
            for drawn_only in ["texts", "presses", "sends"] {
                if expect.get(drawn_only).is_some() {
                    say(&mut found, format!("is refused, so lists no {drawn_only}"));
                }
            }
        }
        (Some(true), Err(reason)) => {
            let schemas = serde_json::from_str(&fixture.stored).map_or(Ok(()), |message| {
                against_schemas(&message, CREATE_SURFACE_SCHEMA)
            });
            let why = schemas.err().map(|e| format!(": {e}")).unwrap_or_default();
            say(
                &mut found,
                format!("expects to be drawn, but is refused as {reason}{why}"),
            );
        }
        (Some(true), Ok(surface)) => {
            if expect.get("because").is_some() {
                say(
                    &mut found,
                    "is drawn, so gives no reason for refusing".into(),
                );
            }
            match list(expect, "texts") {
                Ok(texts) => {
                    for text in texts {
                        if let Err(what) = check_text(surface, text) {
                            say(&mut found, what);
                        }
                    }
                }
                Err(what) => say(&mut found, what),
            }
            match list(expect, "presses") {
                Ok(presses) => {
                    for (index, press) in presses.iter().enumerate() {
                        if let Err(what) = check_press(bead, surface, press) {
                            say(&mut found, format!("press {index}: {what}"));
                        }
                    }
                    let pressed: BTreeSet<_> = presses
                        .iter()
                        .filter_map(|press| press.get("press")?.as_str())
                        .collect();
                    for (id, _) in surface
                        .components
                        .iter()
                        .filter(|(_, component)| component["component"] == "Button")
                    {
                        if !pressed.contains(id.as_str()) {
                            say(&mut found, format!("{id} is never pressed"));
                        }
                    }
                }
                Err(what) => say(&mut found, what),
            }
            match list(expect, "sends") {
                Ok(sends) => {
                    for (index, send) in sends.iter().enumerate() {
                        if let Err(what) = check_send(surface, send) {
                            say(&mut found, format!("send {index}: {what}"));
                        }
                    }
                }
                Err(what) => say(&mut found, what),
            }
        }
        (None, _) => say(
            &mut found,
            "says neither that it draws nor that it is refused".into(),
        ),
    }
    let draws = expect.get("draws").and_then(Value::as_bool) == Some(true);
    if let Err(what) = check_description(expect, draws) {
        say(&mut found, what);
    }
    found
}

/// The lines that open and close the part of a description a surface
/// replaces, where the description marks exactly one such part.
fn replaced_part(lines: &[&str]) -> Option<(usize, usize)> {
    let marker_lines = |marker: &str| -> Vec<usize> {
        (0..lines.len())
            .filter(|&index| lines[index].trim() == marker)
            .collect()
    };
    match (
        marker_lines(OPENS_REPLACED_PART).as_slice(),
        marker_lines(CLOSES_REPLACED_PART).as_slice(),
    ) {
        (&[opens], &[closes]) if opens < closes => Some((opens, closes)),
        _ => None,
    }
}

/// What a viewer draws of a description: above the surface where it draws
/// one, and alone where it does not.
fn drawn_description(description: &str, with_surface: bool) -> String {
    let lines: Vec<&str> = description.split('\n').collect();
    let Some((opens, closes)) = replaced_part(&lines) else {
        return description.to_owned();
    };
    let hidden = |index: usize| {
        if with_surface {
            (opens..=closes).contains(&index)
        } else {
            index == opens || index == closes
        }
    };
    lines
        .iter()
        .enumerate()
        .filter(|(index, _)| !hidden(*index))
        .map(|(_, line)| *line)
        .collect::<Vec<_>>()
        .join("\n")
}

fn check_description(expect: &Value, draws: bool) -> Result<(), String> {
    let Some(description) = expect.get("description") else {
        return match ["above_surface", "without_surface"]
            .into_iter()
            .find(|key| expect.get(key).is_some())
        {
            Some(key) => Err(format!("gives no description, so draws no {key}")),
            None => Ok(()),
        };
    };
    let description = description
        .as_str()
        .ok_or("gives a description that is not a string")?;
    let mut drawn = vec![("without_surface", false)];
    if draws {
        drawn.push(("above_surface", true));
    } else if expect.get("above_surface").is_some() {
        return Err("is refused, so draws nothing above a surface".into());
    }
    for (key, with_surface) in drawn {
        let expected = drawn_description(description, with_surface);
        match expect.get(key).and_then(Value::as_str) {
            Some(given) if given == expected => {}
            Some(given) => return Err(format!("gives {key} {given:?}, not {expected:?}")),
            None => return Err(format!("gives a description, but no {key}")),
        }
    }
    Ok(())
}

/// A key the README does not define is one no renderer's test reads, so a
/// fixture carrying it says something nobody checks.
fn only_keys(object: &Value, allowed: &[&str]) -> Result<(), String> {
    let object = object
        .as_object()
        .ok_or(format!("{object} is not an object"))?;
    match object.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(format!("carries {key}, which the fixtures do not define")),
        None => Ok(()),
    }
}

/// A list the format lets an object leave out, which is empty when it does.
fn list<'a>(object: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match object.get(key) {
        None => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(other) => Err(format!("its {key} is {other}, not a list")),
    }
}

fn check_text(surface: &Surface, text: &Value) -> Result<(), String> {
    only_keys(text, &TEXT_KEYS)?;
    let id = text
        .get("component")
        .and_then(Value::as_str)
        .ok_or("a text names no component")?;
    if surface.kind(id) != Some("Text") {
        return Err(format!("{id} is not a Text"));
    }
    check_item(surface, id, text)?;
    let shown = text
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("the text of {id} is not a string"))?;
    let bound = &surface.components[id]["text"];
    if bound.get("@call").is_some() {
        return Ok(());
    }
    let resolved = evaluate(bound, &surface.model, &scope(surface, id, text))?;
    if resolved == shown {
        Ok(())
    } else {
        Err(format!("{id} shows {resolved}, not {shown:?}"))
    }
}

/// An `item` says which instance of a list template is meant, so it is
/// there exactly when the component is drawn once per item.
fn check_item(surface: &Surface, id: &str, named: &Value) -> Result<(), String> {
    match (named.get("item"), surface.templated.get(id)) {
        (None, None) => Ok(()),
        (Some(_), None) => Err(format!("{id} is drawn once, so takes no item")),
        (None, Some(_)) => Err(format!("{id} is drawn once per item, so needs an item")),
        (Some(_), Some(path)) if !path.starts_with('/') => Err(format!(
            "{id} is inside a template whose path is relative, so no item names one instance"
        )),
        (Some(item), Some(path)) => {
            let items = surface
                .model
                .pointer(path)
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            match item.as_u64() {
                Some(index) if index < items as u64 => Ok(()),
                Some(index) => Err(format!(
                    "{id} is drawn {items} times, so has no item {index}"
                )),
                None => Err(format!("the item of {id} is not an index")),
            }
        }
    }
}

/// Where a relative path starts for the instance of `id` that `named` picks:
/// its template's item, or the root of the data model.
fn scope(surface: &Surface, id: &str, named: &Value) -> String {
    match (
        surface.templated.get(id),
        named.get("item").and_then(Value::as_u64),
    ) {
        (Some(path), Some(item)) => format!("{path}/{item}"),
        _ => String::new(),
    }
}

/// What a value resolves to: a data binding read from `model`, a check
/// function's result, or the value itself where it is a literal. A path
/// nothing has written resolves to null.
fn evaluate(value: &Value, model: &Value, scope: &str) -> Result<Value, String> {
    let Some(object) = value.as_object() else {
        return Ok(value.clone());
    };
    if let Some(path) = object.get("@path").and_then(Value::as_str) {
        let at = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("{scope}/{path}")
        };
        return Ok(model.pointer(&at).cloned().unwrap_or(Value::Null));
    }
    let Some(name) = object.get("@call").and_then(Value::as_str) else {
        return Ok(value.clone());
    };
    let args = object.get("args").unwrap_or(&Value::Null);
    let arg = |key: &str| match args.get(key) {
        Some(given) => evaluate(given, model, scope),
        None => Err(format!("{name} is given no {key}")),
    };
    let truth = |given: Value| {
        given
            .as_bool()
            .ok_or(format!("{name} is given {given}, not a boolean"))
    };
    // A path nothing has written is read as empty text, as the bead window
    // and A2UI's renderer read it.
    let text = |given: Value| match given {
        Value::String(text) => Ok(text),
        Value::Null => Ok(String::new()),
        other => Err(format!("{name} is given {other}, not text")),
    };
    let result = match name {
        "required" => match arg("value")? {
            Value::Null => false,
            Value::String(given) => !given.is_empty(),
            Value::Array(given) => !given.is_empty(),
            _ => true,
        },
        "length" => {
            let length = text(arg("value")?)?.chars().count() as u64;
            let min = args.get("min").and_then(Value::as_u64).unwrap_or(0);
            let max = args.get("max").and_then(Value::as_u64).unwrap_or(u64::MAX);
            (min..=max).contains(&length)
        }
        "regex" => {
            let pattern = text(arg("pattern")?)?;
            Regex::new(&pattern)
                .map_err(|e| format!("{pattern} is not a pattern: {e}"))?
                .is_match(&text(arg("value")?)?)
        }
        "not" => !truth(arg("value")?)?,
        "and" | "or" => {
            let mut values = Vec::new();
            for given in list(args, "values")? {
                values.push(truth(evaluate(given, model, scope)?)?);
            }
            if name == "and" {
                values.iter().all(|value| *value)
            } else {
                values.iter().any(|value| *value)
            }
        }
        _ => return Err(format!("the test does not evaluate {name}")),
    };
    Ok(Value::Bool(result))
}

fn check_press(bead: &str, surface: &Surface, press: &Value) -> Result<(), String> {
    only_keys(press, &PRESS_KEYS)?;
    let model = model_after(surface, press)?;
    let id = press
        .get("press")
        .and_then(Value::as_str)
        .ok_or("names no Button")?;
    if surface.kind(id) != Some("Button") {
        return Err(format!("{id} is not a Button"));
    }
    check_item(surface, id, press)?;
    let at = press
        .get("at")
        .and_then(Value::as_str)
        .ok_or("gives no time")?;
    DateTime::parse_from_rfc3339(at).map_err(|e| format!("{at} is not a timestamp: {e}"))?;
    let outcomes: Vec<_> = OUTCOMES
        .iter()
        .filter(|key| press.get(**key).is_some())
        .collect();
    let [outcome] = outcomes.as_slice() else {
        return Err(format!("names {} outcomes, not one", outcomes.len()));
    };
    let button = &surface.components[id];
    let action = button.get("action").and_then(Value::as_object);
    let event = action
        .and_then(|action| action.get("event"))
        .and_then(Value::as_object);
    let outcome_value = &press[**outcome];
    let scope = scope(surface, id, press);
    let failing = failing_checks(button, &model, &scope)?;
    if press.get("words").is_some() && surface.answers_for_itself() {
        return Err("has words, but its surface leaves a viewer no field for them".into());
    }
    let words = words_typed(press)?;
    let given = || given(surface, &model, words);
    match **outcome {
        "disabled" => check_disabled(&failing, outcome_value),
        _ if !failing.is_empty() => Err(format!("{id} is disabled while {failing:?} fail")),
        "respond" => check_respond(
            bead,
            id,
            at,
            event,
            outcome_value,
            &given()?,
            &model,
            &scope,
        ),
        "dismiss" => check_dismiss(event, outcome_value, &given()?, &model, &scope),
        _ => check_opens(action, outcome_value, &model, &scope),
    }
}

/// A Send answers with the reader's words, then each input with its value. A
/// last line that would read as an action is quoted, since a Send chooses no
/// Button.
fn check_send(surface: &Surface, send: &Value) -> Result<(), String> {
    only_keys(send, &SEND_KEYS)?;
    if surface.answers_for_itself() {
        return Err("is made beside a Button that answers, where a viewer offers none".into());
    }
    let model = model_after(surface, send)?;
    let layout = layout(surface, &model)?;
    let mut expected = opened_by(words_typed(send)?.unwrap_or_default(), &layout);
    let last = expected.rfind('\n').map_or(0, |end| end + 1);
    if expected[last..].starts_with(ACTION_PREFIX) {
        expected.insert_str(last, "> ");
    }
    if expected.is_empty() {
        return Err("sends neither words nor an input".into());
    }
    match send.get("respond").and_then(Value::as_str) {
        Some(answer) if answer == expected => Ok(()),
        other => Err(format!("answers {other:?}, not {expected:?}")),
    }
}

/// The data model once the reader has changed the inputs `act` sets.
fn model_after(surface: &Surface, act: &Value) -> Result<Value, String> {
    let mut model = surface.model.clone();
    for set in list(act, "set")? {
        check_input(surface, set)?;
        write_input(surface, &mut model, set)?;
    }
    Ok(model)
}

/// What the reader typed into the question's own field before `act`, without
/// the spaces and line breaks that end it, where that leaves anything.
fn words_typed(act: &Value) -> Result<Option<&str>, String> {
    match act.get("words") {
        None => Ok(None),
        Some(Value::String(words)) => Ok(Some(words.trim_end()).filter(|words| !words.is_empty())),
        Some(other) => Err(format!("its words are {other}, not text")),
    }
}

/// The lines of a press's answer that hold what the reader gave: each input
/// with its value, then the reader's words.
fn given(surface: &Surface, model: &Value, words: Option<&str>) -> Result<Vec<String>, String> {
    let mut lines = layout(surface, model)?;
    if let Some(words) = words {
        lines.push(WORDS_HEADING.to_owned());
        lines.push(words.to_owned());
    }
    Ok(lines)
}

/// The lines of an answer that hold each input the surface draws, with its
/// value in `model`, or the one that stands in for them, or no lines where it
/// draws none.
fn layout(surface: &Surface, model: &Value) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    for input in surface.inputs(model) {
        let label = match surface.components[&input.id].get("label") {
            Some(label) => message(label, model, &input.base)?
                .ok_or_else(|| format!("the test does not resolve the label of {}", input.id))?,
            None => String::new(),
        };
        let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
        let at = if input.bound_to.contains(['\n', '\r']) {
            Value::from(input.bound_to.as_str()).to_string()
        } else {
            input.bound_to.clone()
        };
        let named = if label.is_empty() {
            at
        } else {
            format!("{label} ({at})")
        };
        let value = model.pointer(&input.bound_to).unwrap_or(&Value::Null);
        lines.push(format!("- {named}: {value}"));
    }
    if lines.iter().map(String::len).sum::<usize>() > MOST_VALUES {
        lines = vec![VALUES_TOO_LONG.to_owned()];
    }
    if !lines.is_empty() {
        lines.insert(0, LAYOUT_HEADING.to_owned());
    }
    Ok(lines)
}

/// Writes what a reader gives an input to the path its value is bound to,
/// making each object on the way that the data model does not hold yet.
fn write_input(surface: &Surface, model: &mut Value, set: &Value) -> Result<(), String> {
    let id = set["component"].as_str().unwrap_or_default();
    let path = surface.components[id]
        .get("value")
        .and_then(|value| value.get("@path"))
        .and_then(Value::as_str)
        .and_then(|path| path.strip_prefix('/'))
        .ok_or_else(|| format!("{id} is not bound to a path from the root of the data model"))?;
    let mut at = model;
    for step in path.split('/') {
        let step = step.replace("~1", "/").replace("~0", "~");
        if at.is_null() {
            *at = Value::Object(Map::new());
        }
        at = match at {
            Value::Object(object) => object.entry(step).or_insert(Value::Null),
            Value::Array(items) => step
                .parse::<usize>()
                .ok()
                .and_then(|index| items.get_mut(index))
                .ok_or_else(|| format!("/{path} names no item of a list"))?,
            _ => {
                return Err(format!(
                    "/{path} runs through a value that is not an object"
                ))
            }
        };
    }
    *at = set["value"].clone();
    Ok(())
}

/// The messages of the Button's checks that fail, in the Button's order.
fn failing_checks(
    button: &Map<String, Value>,
    model: &Value,
    scope: &str,
) -> Result<Vec<Value>, String> {
    let mut failing = Vec::new();
    for check in list(&Value::Object(button.clone()), "@checks")? {
        let condition = check.get("condition").unwrap_or(&Value::Null);
        match evaluate(condition, model, scope)? {
            Value::Bool(true) => {}
            Value::Bool(false) => {
                failing.push(check.get("message").cloned().unwrap_or(Value::Null))
            }
            other => {
                return Err(format!(
                    "the test reads no check result but a boolean, not {other}"
                ))
            }
        }
    }
    Ok(failing)
}

fn check_input(surface: &Surface, set: &Value) -> Result<(), String> {
    only_keys(set, &SET_KEYS)?;
    let id = set
        .get("component")
        .and_then(Value::as_str)
        .ok_or("sets no component")?;
    let value = set
        .get("value")
        .ok_or_else(|| format!("sets {id} to nothing"))?;
    let fits = match surface.kind(id) {
        Some("TextField" | "DateTimeInput") => value.is_string(),
        Some("CheckBox") => value.is_boolean(),
        Some("Slider") => value.is_number(),
        Some("ChoicePicker") => {
            let picker = &surface.components[id];
            let offered: Vec<_> = list(&Value::Object(picker.clone()), "options")?
                .iter()
                .filter_map(|option| option.get("value").cloned())
                .collect();
            let most = match picker.get("variant").and_then(Value::as_str) {
                Some("multipleSelection") => offered.len(),
                _ => 1,
            };
            value.as_array().is_some_and(|picked| {
                picked.len() <= most && picked.iter().all(|pick| offered.contains(pick))
            })
        }
        _ => return Err(format!("{id} is not an input")),
    };
    if fits {
        Ok(())
    } else {
        Err(format!("{id} cannot take {value}"))
    }
}

/// The answer is the resolved `userMessage`, or the event's name where that
/// is blank, then the lines in `given`, then one line holding the action
/// message for this press. The
/// action leaves out a `userMessage` that resolves to nothing, as A2UI's
/// renderer does.
#[allow(clippy::too_many_arguments)]
fn check_respond(
    bead: &str,
    id: &str,
    at: &str,
    event: Option<&Map<String, Value>>,
    answer: &Value,
    given: &[String],
    model: &Value,
    scope: &str,
) -> Result<(), String> {
    let event = event.ok_or_else(|| format!("{id} sends no event, so cannot respond"))?;
    let name = event
        .get("name")
        .and_then(Value::as_str)
        .ok_or("the event has no name")?;
    if name == DISMISS {
        return Err(format!("{id} sends {DISMISS}, which dismisses"));
    }
    let answer = answer.as_str().ok_or("the answer is not text")?;
    let (readable, typed) = answer.rsplit_once('\n').ok_or("the answer is one line")?;
    let typed = typed
        .strip_prefix(ACTION_PREFIX)
        .ok_or("the answer's last line is not the action")?;
    let message: Value =
        serde_json::from_str(typed).map_err(|e| format!("the action is not JSON: {e}"))?;
    against_schemas(&message, ACTION_SCHEMA)
        .map_err(|e| format!("the action fails A2UI's schema: {e}"))?;
    let envelope = message.as_object().ok_or("the action is not an object")?;
    if envelope.len() != 2 || envelope.get("version") != Some(&Value::from("1.0")) {
        return Err("the action is not a v1.0 message holding only an action".into());
    }
    let action = envelope
        .get("action")
        .and_then(Value::as_object)
        .ok_or("the message holds no action")?;
    if let Some(key) = action
        .keys()
        .find(|key| !ACTION_KEYS.contains(&key.as_str()))
    {
        return Err(format!(
            "the action carries {key}, which A2UI does not define"
        ));
    }
    let field = |key: &str| action.get(key).and_then(Value::as_str);
    let expected = [
        ("name", Some(name)),
        ("surfaceId", Some(bead)),
        ("sourceComponentId", Some(id)),
        ("timestamp", Some(at)),
    ];
    for (key, want) in expected {
        if field(key) != want {
            return Err(format!(
                "the action's {key} is {:?}, not {want:?}",
                field(key)
            ));
        }
    }
    let user_message = field("userMessage");
    let resolved = match event.get("userMessage") {
        Some(bound) => self::message(bound, model, scope)?,
        None => Some(String::new()),
    };
    match (resolved.as_deref(), user_message) {
        (Some(""), None) => {}
        (Some(""), Some(_)) | (Some(_), None) => {
            return Err("the action's userMessage does not match the event's".into())
        }
        (Some(resolved), Some(sent)) if resolved != sent => {
            return Err(format!("the surface gives {resolved:?}, not {sent:?}"))
        }
        _ => {}
    }
    let opening = user_message.filter(|said| !said.trim().is_empty());
    let expected = opened_by(opening.unwrap_or(name), given);
    if readable != expected {
        return Err(format!(
            "the answer reads {readable:?} above the action, not {expected:?}"
        ));
    }
    let sent = action
        .get("context")
        .and_then(Value::as_object)
        .ok_or("the action has no context")?;
    let mut resolved = Map::new();
    for (key, bound) in event
        .get("context")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        resolved.insert(key.clone(), evaluate(bound, model, scope)?);
    }
    if *sent != resolved {
        return Err(format!(
            "the action's context is {sent:?}, not {resolved:?}"
        ));
    }
    Ok(())
}

/// The readable lines of an answer: `opening`, where it says anything, then
/// the lines in `given`.
fn opened_by(opening: &str, given: &[String]) -> String {
    std::iter::once(opening)
        .filter(|opening| !opening.is_empty())
        .chain(given.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A dismissal's reason is the resolved `userMessage`, then the lines in
/// `given`, and is left out where there is neither.
fn check_dismiss(
    event: Option<&Map<String, Value>>,
    dismiss: &Value,
    given: &[String],
    model: &Value,
    scope: &str,
) -> Result<(), String> {
    let event = event.ok_or("the Button sends no event, so cannot dismiss")?;
    if event.get("name").and_then(Value::as_str) != Some(DISMISS) {
        return Err(format!("the event is not {DISMISS}"));
    }
    let dismiss = dismiss
        .as_object()
        .ok_or("the dismissal is not an object")?;
    if dismiss.keys().any(|key| key != "reason") {
        return Err("the dismissal holds more than a reason".into());
    }
    let opening = match event.get("userMessage") {
        Some(bound) => message(bound, model, scope)?,
        None => Some(String::new()),
    };
    let reason = match dismiss.get("reason") {
        None => "",
        Some(reason) => reason
            .as_str()
            .filter(|reason| !reason.is_empty())
            .ok_or("the reason is not text")?,
    };
    let Some(opening) = opening else {
        let given = given.join("\n");
        return if given.is_empty() || reason == given || reason.ends_with(&format!("\n{given}")) {
            Ok(())
        } else {
            Err(format!("the reason is {reason:?}, which lacks {given:?}"))
        };
    };
    let expected = opened_by(&opening, given);
    if reason == expected {
        Ok(())
    } else {
        Err(format!("the reason is {reason:?}, not {expected:?}"))
    }
}

fn check_opens(
    action: Option<&Map<String, Value>>,
    url: &Value,
    model: &Value,
    scope: &str,
) -> Result<(), String> {
    let call = action.and_then(|action| action.get("functionCall"));
    if call
        .and_then(|call| call.get("@call"))
        .and_then(Value::as_str)
        != Some("openUrl")
    {
        return Err("the Button does not call openUrl".into());
    }
    let bound = call
        .and_then(|call| call.get("args"))
        .and_then(|args| args.get("url"))
        .ok_or("openUrl is given no url")?;
    match url.as_str() {
        Some(url) if url.starts_with("https://") || url.starts_with("http://") => {
            check_message(bound, url, model, scope)
        }
        _ => Err(format!("{url} is not a URL openUrl may open")),
    }
}

/// Text from the surface must read as the fixture says, where the test can
/// resolve it.
fn check_message(bound: &Value, given: &str, model: &Value, scope: &str) -> Result<(), String> {
    match message(bound, model, scope)? {
        Some(resolved) if resolved != given => {
            Err(format!("the surface gives {resolved:?}, not {given:?}"))
        }
        _ => Ok(()),
    }
}

/// The text a literal, a data binding or a `formatString` call resolves to.
/// A format function nested inside `formatString` is left to a renderer, so a
/// message that nests one resolves to `None`.
fn message(bound: &Value, model: &Value, scope: &str) -> Result<Option<String>, String> {
    let template = match (format_string(bound), bound.get("@call")) {
        (Some(template), _) => template,
        (None, Some(_)) => return Ok(None),
        (None, None) => return Ok(Some(shown(&evaluate(bound, model, scope)?))),
    };
    let interpolated = Regex::new(r"\$\{([^}]*)\}").unwrap();
    let literal = |text: &str| text.replace("\\${", "${");
    let mut text = String::new();
    let mut last = 0;
    for found in interpolated.captures_iter(template) {
        let whole = found.get(0).unwrap();
        if escaped(template, whole.start()) {
            continue;
        }
        let path = found[1].trim();
        if path.contains('(') {
            return Ok(None);
        }
        text.push_str(&literal(&template[last..whole.start()]));
        text.push_str(&shown(&evaluate(&json!({"@path": path}), model, scope)?));
        last = whole.end();
    }
    text.push_str(&literal(&template[last..]));
    Ok(Some(text))
}

/// A value as `formatString` writes it into text.
fn shown(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A Button is disabled while any of its checks fails. The press lists the
/// messages of the checks that fail, in the order the Button gives them.
fn check_disabled(failing: &[Value], listed: &Value) -> Result<(), String> {
    let listed = listed
        .as_array()
        .ok_or("the failing checks are not a list")?;
    if failing.is_empty() {
        return Err("every check passes, so the Button is not disabled".into());
    }
    if listed == failing {
        Ok(())
    } else {
        Err(format!(
            "the checks that fail are {failing:?}, not {listed:?}"
        ))
    }
}

#[test]
fn every_fixture_is_what_its_expectation_says() {
    let found: Vec<_> = fixtures().iter().flat_map(problems).collect();
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn the_drawn_fixtures_cover_every_component_and_function_they_promise() {
    let mut components = BTreeSet::new();
    let mut calls = BTreeSet::new();
    for fixture in fixtures() {
        let bead = fixture.expect["bead"].as_str().unwrap_or_default();
        if let Ok(surface) = read_stored(bead, &fixture.stored) {
            for component in surface.components.values() {
                components.insert(component["component"].as_str().unwrap().to_owned());
                called(&Value::Object(component.clone()), &mut calls);
            }
        }
    }
    let missing: Vec<_> = COVERED_COMPONENTS
        .iter()
        .filter(|kind| !components.contains(**kind))
        .chain(
            COVERED_FUNCTIONS
                .iter()
                .filter(|call| !calls.contains(**call)),
        )
        .collect();
    assert!(missing.is_empty(), "no drawn fixture uses {missing:?}");
}

/// Between them the fixtures show what a press sends that its action message
/// leaves out, and what a Send carries with a Button beside it and without.
#[test]
fn the_fixtures_cover_what_a_press_and_a_send_carry() {
    let mut unnamed_input = false;
    let mut words_beside_a_press = false;
    let mut values_too_long = BTreeSet::new();
    let mut sends_made = BTreeSet::new();
    for fixture in fixtures() {
        let bead = fixture.expect["bead"].as_str().unwrap_or_default();
        let Ok(surface) = read_stored(bead, &fixture.stored) else {
            continue;
        };
        let presses = list(&fixture.expect, "presses").unwrap();
        for act in ["presses", "sends"] {
            let left_out = |act: &Value| {
                let respond = act["respond"].as_str().unwrap_or_default();
                respond.lines().any(|line| line == VALUES_TOO_LONG)
            };
            if list(&fixture.expect, act).unwrap().iter().any(left_out) {
                values_too_long.insert(act);
            }
        }
        words_beside_a_press |= presses
            .iter()
            .any(|press| words_typed(press).unwrap().is_some());
        for press in presses
            .iter()
            .filter(|press| press.get("respond").is_some())
        {
            let button = press["press"].as_str().unwrap_or_default();
            let base = scope(&surface, button, press);
            let context = &surface.components[button]["action"]["event"]["context"];
            let named: BTreeSet<String> = context
                .as_object()
                .into_iter()
                .flat_map(Map::values)
                .filter_map(|bound| Some(pointer(&base, bound.get("@path")?.as_str()?)))
                .collect();
            unnamed_input |= surface
                .inputs(&model_after(&surface, press).unwrap())
                .iter()
                .any(|input| !named.contains(&input.bound_to));
        }
        let has_a_button = surface
            .components
            .values()
            .any(|component| component["component"] == "Button");
        for send in list(&fixture.expect, "sends").unwrap() {
            sends_made.insert((has_a_button, "a Button"));
            let model = model_after(&surface, send).unwrap();
            sends_made.insert((!surface.inputs(&model).is_empty(), "an input"));
            sends_made.insert((words_typed(send).unwrap().is_some(), "words"));
        }
    }
    assert!(
        unnamed_input,
        "no press responds over an input its Button's context does not name"
    );
    assert!(
        words_beside_a_press,
        "no press goes with the reader's words"
    );
    assert_eq!(
        values_too_long,
        BTreeSet::from(["presses", "sends"]),
        "not every kind of answer is given with its values too long to send"
    );
    for what in ["a Button", "an input", "words"] {
        for with in [true, false] {
            assert!(
                sends_made.contains(&(with, what)),
                "no Send is made {} {what}",
                if with { "with" } else { "without" }
            );
        }
    }
}

#[test]
fn the_refused_fixtures_cover_every_reason_for_drawing_the_description() {
    let given: BTreeSet<_> = fixtures()
        .iter()
        .filter_map(|fixture| fixture.expect.get("because")?.as_str().map(str::to_owned))
        .collect();
    let missing: Vec<_> = REASONS
        .iter()
        .filter(|reason| !given.contains(**reason))
        .collect();
    assert!(missing.is_empty(), "no fixture is refused as {missing:?}");
}

/// An input grows a list a template draws only where both viewers say it
/// does: where it writes past the list's last item, or writes in the list's
/// place a list that can hold more than the list does.
#[test]
fn an_input_grows_a_templated_list_only_where_the_viewers_say_it_does() {
    let over_rows = |input: Value, rows: Value| {
        json!({
            "version": "1.0",
            "createSurface": {
                "surfaceId": "ark-7e5",
                "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
                "components": [
                    {"id": "root", "component": "Column", "children": ["list", "input"]},
                    {"id": "list", "component": "List", "children": {"componentId": "row", "path": "/rows"}},
                    {"id": "row", "component": "Text", "text": "a row"},
                    input,
                ],
                "dataModel": {"rows": rows}
            }
        })
        .to_string()
    };
    let check_box = |path: &str| json!({"id": "input", "component": "CheckBox", "label": "Taken", "value": {"@path": path}});
    let picker = |variant: &str, options: &[&str]| {
        let options: Vec<Value> = options
            .iter()
            .map(|value| json!({"label": value, "value": value}))
            .collect();
        json!({"id": "input", "component": "ChoicePicker", "variant": variant,
               "options": options, "value": {"@path": "/rows"}})
    };
    let cases = [
        (
            "a CheckBox in the list's place",
            check_box("/rows"),
            json!(["a"]),
            None,
        ),
        (
            "a CheckBox at a key",
            check_box("/rows/taken"),
            json!(["a"]),
            None,
        ),
        (
            "a CheckBox on an item",
            check_box("/rows/0"),
            json!(["a"]),
            None,
        ),
        (
            "a CheckBox past the end",
            check_box("/rows/1"),
            json!(["a"]),
            Some("grows"),
        ),
        (
            "one choice over one item",
            picker("mutuallyExclusive", &["a", "b"]),
            json!(["a"]),
            None,
        ),
        (
            "one choice over none",
            picker("mutuallyExclusive", &["a", "b"]),
            json!([]),
            Some("grows"),
        ),
        (
            "choices the list holds",
            picker("multipleSelection", &["a", "b"]),
            json!(["a", "b"]),
            None,
        ),
        (
            "a choice the list lacks",
            picker("multipleSelection", &["a", "b", "c"]),
            json!(["a", "b"]),
            Some("grows"),
        ),
    ];
    for (case, input, rows, refused) in cases {
        assert_eq!(
            read_stored("ark-7e5", &over_rows(input, rows)).err(),
            refused,
            "{case}"
        );
    }
}

/// Both viewers find a component drawn inside itself malformed, and
/// components nested more than sixty-four deep too large, whether or not a
/// template on the way draws anything.
#[test]
fn a_component_drawn_inside_itself_is_malformed_and_one_nested_too_deep_too_large() {
    let surface = |components: Vec<Value>| {
        json!({
            "version": "1.0",
            "createSurface": {
                "surfaceId": "ark-7e6",
                "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
                "components": components,
                "dataModel": {"rows": []}
            }
        })
        .to_string()
    };
    let around = |child: &str| json!({"id": "root", "component": "Column", "children": [child]});
    let itself = surface(vec![
        around("loop"),
        json!({"id": "loop", "component": "Card", "child": "loop"}),
    ]);
    let through_an_empty_list = surface(vec![
        around("list"),
        json!({"id": "list", "component": "List", "children": {"componentId": "row", "path": "/rows"}}),
        json!({"id": "row", "component": "Card", "child": "list"}),
    ]);
    let mut deep = vec![
        around("list"),
        json!({"id": "list", "component": "List", "children": {"componentId": "c1", "path": "/rows"}}),
    ];
    for at in 1..64 {
        deep.push(
            json!({"id": format!("c{at}"), "component": "Card", "child": format!("c{}", at + 1)}),
        );
    }
    deep.push(json!({"id": "c64", "component": "Text", "text": "the floor"}));
    let mut far_deeper = vec![around("c1")];
    for at in 1..20_000 {
        far_deeper.push(
            json!({"id": format!("c{at}"), "component": "Card", "child": format!("c{}", at + 1)}),
        );
    }
    far_deeper.push(json!({"id": "c20000", "component": "Text", "text": "the floor"}));
    for (case, stored, refused) in [
        ("itself", itself, "malformed"),
        ("through an empty list", through_an_empty_list, "malformed"),
        ("deep under an empty list", surface(deep), "too_large"),
        ("far deeper than that", surface(far_deeper), "too_large"),
    ] {
        assert_eq!(
            read_stored("ark-7e6", &stored).err(),
            Some(refused),
            "{case}"
        );
    }
}

#[test]
fn the_described_fixtures_mark_a_replaced_part_and_markers_that_are_not_well_formed() {
    let mut well_formed = false;
    let mut not_well_formed = false;
    for fixture in fixtures() {
        let Some(description) = fixture.expect.get("description").and_then(Value::as_str) else {
            continue;
        };
        let lines: Vec<&str> = description.split('\n').collect();
        let marked = lines
            .iter()
            .any(|line| [OPENS_REPLACED_PART, CLOSES_REPLACED_PART].contains(&line.trim()));
        match replaced_part(&lines) {
            Some(_) => well_formed = true,
            None if marked => not_well_formed = true,
            None => {}
        }
    }
    assert!(
        well_formed,
        "no fixture's description marks a replaced part"
    );
    assert!(
        not_well_formed,
        "no fixture's description has markers that are not well-formed"
    );
}
