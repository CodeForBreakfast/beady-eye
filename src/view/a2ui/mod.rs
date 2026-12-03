//! A bead's A2UI surface, drawn as the bead window's rows in place of its
//! description, under the convention `docs/a2ui-surfaces.md` writes down.
//!
//! A surface is read, then drawn. Reading checks it the way the convention's
//! section 2 says a viewer does, and names the first reason it cannot be
//! drawn. Drawing turns what reading kept into rows, resolving each data
//! binding and function call against the surface's own data model. Nothing
//! here interprets what a surface says: it is drawn as the description is.

mod bound;
mod drawn;
mod format;
mod template;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

/// The A2UI version this renderer speaks.
const VERSION: &str = "1.0";

/// A2UI v1.0's basic catalog, the one catalog this renderer knows.
const BASIC_CATALOG: &str = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";

/// The keys A2UI v1.0 defines on a `createSurface` message.
const CREATE_SURFACE_KEYS: [&str; 6] = [
    "surfaceId",
    "catalogId",
    "sendDataModel",
    "components",
    "dataModel",
    "metadata",
];

/// The basic catalog's components that the terminal draws, which
/// `docs/design.md` names. A surface using any other is not drawn.
pub(crate) const DRAWN_COMPONENTS: [&str; 13] = [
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

/// The basic catalog's functions, and `@index`, which A2UI gives every
/// catalog. A call to any other is one A2UI sends to the agent, which a
/// stored surface has none of.
pub(super) const BASIC_FUNCTIONS: [&str; 15] = [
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

/// Why a stored surface is not drawn, in the order the convention's section
/// 2 gives the reasons and the order a surface is checked in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Not one whole A2UI v1.0 `createSurface` message, or not JSON at all.
    Malformed,
    /// In a version this renderer does not speak, which it names.
    Version(String),
    /// Written for another bead, whose id its `surfaceId` names.
    SurfaceId(String),
    /// Naming a catalog other than the basic catalog, which it names.
    Catalog(String),
    /// Using a component the terminal does not draw, which it names.
    Component(String),
    /// Calling a function the basic catalog does not define, which A2UI would
    /// send to the agent.
    AgentFunction(String),
    /// Nesting its components deeper than `MOST_NESTED`, nesting templates
    /// read from its data model deeper than `bound::MOST_EXPANDED`, or
    /// costing more than a `Budget` holds to draw. The convention sets no
    /// limit, and these are the terminal's own: past them a surface costs the
    /// window more to draw than any reader could read.
    TooLarge,
}

/// The deepest components may nest, from the root down.
const MOST_NESTED: usize = 64;

/// The most work one drawing of a surface may cost, as `Budget` counts it.
const MOST_WORK: usize = 1_000_000;

/// How many bytes of text one unit of work pays for.
const BYTES_A_UNIT: usize = 16;

/// What is left of the work one drawing of a surface may cost. Each
/// component drawn and each row drawn costs one. Each value resolved costs
/// one for each value inside it, and text costs one for every `BYTES_A_UNIT`
/// of it.
///
/// Shared by the drawing and every scope it resolves values in, so a
/// surface cannot spend it twice by spreading the cost across them. It also
/// holds why the drawing stopped, where a value resolved on the way showed
/// the surface cannot be drawn.
#[derive(Debug)]
pub(super) struct Budget {
    left: std::cell::Cell<usize>,
    refused: std::cell::RefCell<Option<Refusal>>,
}

impl Budget {
    pub(super) fn new() -> Self {
        Budget {
            left: std::cell::Cell::new(MOST_WORK),
            refused: std::cell::RefCell::new(None),
        }
    }

    /// Spend `work`, answering whether there was that much left. Once there
    /// is not, nothing is left at all.
    pub(super) fn spend(&self, work: usize) -> bool {
        match self.left.get().checked_sub(work) {
            Some(left) => {
                self.left.set(left);
                true
            }
            None => {
                self.left.set(0);
                false
            }
        }
    }

    /// Whether `work` is left, without spending it, for work that is paid
    /// for once it is done but cannot be undone once started. Where it is
    /// not, nothing is left at all.
    pub(super) fn affords(&self, work: usize) -> bool {
        if work > self.left.get() {
            self.exhaust();
        }
        !self.spent()
    }

    /// Spend what `text` costs, answering whether there was that much left.
    pub(super) fn spend_on(&self, text: &str) -> bool {
        self.spend(1 + text.len() / BYTES_A_UNIT)
    }

    /// Spend what `value` costs: one for each value in it, and its text as
    /// `spend_on` costs it. It stops weighing the moment nothing is left, so
    /// weighing costs no more than the budget.
    pub(super) fn spend_on_value(&self, value: &Value) -> bool {
        match value {
            Value::String(text) => self.spend_on(text),
            Value::Array(items) => {
                self.spend(1) && items.iter().all(|item| self.spend_on_value(item))
            }
            Value::Object(fields) => {
                self.spend(1)
                    && fields
                        .iter()
                        .all(|(key, field)| self.spend_on(key) && self.spend_on_value(field))
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => self.spend(1),
        }
    }

    /// Whether the drawing has run out, so the surface is too large to draw.
    pub(super) fn spent(&self) -> bool {
        self.left.get() == 0
    }

    /// Stop the drawing, because a value resolved on the way showed the
    /// surface cannot be drawn for `refusal`. The first reason found stands.
    pub(super) fn refuse(&self, refusal: Refusal) {
        self.refused.borrow_mut().get_or_insert(refusal);
        self.exhaust();
    }

    /// Why the drawing stopped short, if it did.
    pub(super) fn refusal(&self) -> Option<Refusal> {
        let refused = self.refused.borrow().clone();
        refused.or_else(|| self.spent().then_some(Refusal::TooLarge))
    }

    /// Spend whatever is left, for a surface found to be too large on the
    /// way.
    pub(super) fn exhaust(&self) {
        self.left.set(0);
    }
}

/// A surface that read as one the terminal can draw.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Surface {
    components: BTreeMap<String, Component>,
    model: Value,
}

/// One component of a surface, with what drawing it reads.
#[derive(Debug, Clone, PartialEq)]
enum Component {
    Column(Children),
    Row(Children),
    List {
        children: Children,
        across: bool,
    },
    Card(String),
    Divider,
    Text {
        text: Value,
        caption: bool,
    },
    Icon(Value),
    Image {
        url: Value,
        description: Option<Value>,
    },
    Button {
        child: String,
        borderless: bool,
    },
    TextField {
        label: Value,
        value: Value,
        obscured: bool,
    },
    CheckBox {
        label: Value,
        value: Value,
    },
    ChoicePicker {
        label: Option<Value>,
        options: Vec<Choice>,
        value: Value,
        several: bool,
    },
    DateTimeInput {
        label: Option<Value>,
        value: Value,
    },
}

/// One option a `ChoicePicker` offers.
#[derive(Debug, Clone, PartialEq)]
struct Choice {
    label: Value,
    value: String,
}

/// The children of a layout component: named one by one, or drawn once for
/// each item of an array in the data model.
#[derive(Debug, Clone, PartialEq)]
enum Children {
    Listed(Vec<String>),
    Template { component: String, path: String },
}

impl Children {
    fn ids(&self) -> Vec<&str> {
        match self {
            Children::Listed(ids) => ids.iter().map(String::as_str).collect(),
            Children::Template { component, .. } => vec![component.as_str()],
        }
    }
}

/// Whether `value` is what A2UI allows as a surface's `metadata`: an object
/// holding at most an `extensions` object.
fn surface_metadata(value: &Value) -> bool {
    value.as_object().is_some_and(|metadata| {
        metadata
            .iter()
            .all(|(key, value)| key == "extensions" && value.is_object())
    })
}

/// Read `stored`, the value a bead's surface key holds, as a viewer of the
/// bead `bead` must: a surface to draw, or the first reason the convention
/// gives for drawing the description instead.
pub(crate) fn read(stored: &str, bead: &str) -> Result<Surface, Refusal> {
    let message: Value = serde_json::from_str(stored).map_err(|_| Refusal::Malformed)?;
    let envelope = message.as_object().ok_or(Refusal::Malformed)?;
    let version = envelope.get("version").and_then(Value::as_str);
    let create = envelope.get("createSurface").and_then(Value::as_object);
    let (Some(version), Some(create)) = (version, create) else {
        return Err(Refusal::Malformed);
    };
    if envelope.len() != 2 {
        return Err(Refusal::Malformed);
    }
    if version != VERSION {
        return Err(Refusal::Version(version.to_string()));
    }
    if create
        .keys()
        .any(|key| !CREATE_SURFACE_KEYS.contains(&key.as_str()))
        || !create.get("sendDataModel").is_none_or(Value::is_boolean)
        || !create.get("metadata").is_none_or(surface_metadata)
    {
        return Err(Refusal::Malformed);
    }
    let surface_id = create
        .get("surfaceId")
        .and_then(Value::as_str)
        .ok_or(Refusal::Malformed)?;
    if surface_id != bead {
        return Err(Refusal::SurfaceId(surface_id.to_string()));
    }
    let catalog = create
        .get("catalogId")
        .and_then(Value::as_str)
        .ok_or(Refusal::Malformed)?;
    if catalog != BASIC_CATALOG {
        return Err(Refusal::Catalog(catalog.to_string()));
    }
    let model = match create.get("dataModel") {
        None => Value::Object(Map::new()),
        Some(model @ Value::Object(_)) => model.clone(),
        Some(_) => return Err(Refusal::Malformed),
    };
    let listed = create
        .get("components")
        .and_then(Value::as_array)
        .ok_or(Refusal::Malformed)?;

    let mut kinds = BTreeMap::new();
    for written in listed {
        let written = written.as_object().ok_or(Refusal::Malformed)?;
        let id = text_at(written, "id")?;
        let kind = text_at(written, "component")?;
        if !DRAWN_COMPONENTS.contains(&kind.as_str()) {
            return Err(Refusal::Component(kind));
        }
        if let Some(own) = written.get("@catalogId") {
            let own = own.as_str().ok_or(Refusal::Malformed)?;
            if own != BASIC_CATALOG {
                return Err(Refusal::Catalog(own.to_string()));
            }
        }
        if kinds.insert(id, written).is_some() {
            return Err(Refusal::Malformed);
        }
    }

    let mut calls = BTreeSet::new();
    for written in kinds.values() {
        template::called(&Value::Object((*written).clone()), &mut calls);
    }
    if let Some(call) = calls
        .into_iter()
        .find(|call| !BASIC_FUNCTIONS.contains(&call.as_str()))
    {
        return Err(Refusal::AgentFunction(call));
    }

    let components = kinds
        .into_iter()
        .map(|(id, written)| Ok((id, component(written)?)))
        .collect::<Result<BTreeMap<_, _>, Refusal>>()?;
    if !components.contains_key(drawn::ROOT) {
        return Err(Refusal::Malformed);
    }
    let every_child_is_there = components
        .values()
        .flat_map(Component::children)
        .all(|child| components.contains_key(child));
    if !every_child_is_there {
        return Err(Refusal::Malformed);
    }
    nested_well(&components)?;
    Ok(Surface { components, model })
}

/// The text `key` holds, where the component holds one there.
fn text_at(written: &Map<String, Value>, key: &str) -> Result<String, Refusal> {
    written
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or(Refusal::Malformed)
}

/// The literal the basic catalog types a dynamic property as, where it is
/// not a binding or a call.
#[derive(Clone, Copy)]
enum Literal {
    Text,
    Truth,
    Texts,
}

/// A dynamic value `key` holds, which drawing resolves.
fn dynamic(written: &Map<String, Value>, key: &str, literal: Literal) -> Result<Value, Refusal> {
    optional(written, key, literal)?.ok_or(Refusal::Malformed)
}

/// A dynamic value `key` holds where it may be left out.
fn optional(
    written: &Map<String, Value>,
    key: &str,
    literal: Literal,
) -> Result<Option<Value>, Refusal> {
    match written.get(key) {
        Some(value) if !well_shaped(value, literal) => Err(Refusal::Malformed),
        value => Ok(value.cloned()),
    }
}

/// Whether `value` is a dynamic value typed as `literal`: that literal, a
/// binding to a path, or a call.
fn well_shaped(value: &Value, literal: Literal) -> bool {
    match (value, literal) {
        (Value::String(_), Literal::Text) | (Value::Bool(_), Literal::Truth) => true,
        (Value::Array(items), Literal::Texts) => items.iter().all(Value::is_string),
        (Value::Object(_), _) => bound_or_called(value),
        _ => false,
    }
}

/// Whether `value` is a binding to a path, or a call whose arguments are
/// each an argument in turn. An object is only ever one of those two.
fn bound_or_called(value: &Value) -> bool {
    let Value::Object(fields) = value else {
        return false;
    };
    if fields.get("@path").is_some_and(Value::is_string) {
        return true;
    }
    fields.get("@call").is_some_and(Value::is_string)
        && match fields.get("args") {
            None => true,
            Some(Value::Object(args)) => args.values().all(an_argument),
            Some(_) => false,
        }
}

/// Whether `value` can be passed to a function or carried in an event's
/// context: a literal of any type, or a binding or a call.
fn an_argument(value: &Value) -> bool {
    !value.is_object() || bound_or_called(value)
}

/// Whether `value` is a Button's action: an event, which has a name and may
/// have a message and a context, or a call to a function. The window
/// presses no Button, but a surface whose Button could not be pressed is
/// not one the catalog allows.
fn an_action(value: &Value) -> bool {
    let Value::Object(action) = value else {
        return false;
    };
    match (action.get("event"), action.get("functionCall")) {
        (Some(Value::Object(event)), None) => {
            event.get("name").is_some_and(Value::is_string)
                && event
                    .get("userMessage")
                    .is_none_or(|said| well_shaped(said, Literal::Text))
                && match event.get("context") {
                    None => true,
                    Some(Value::Object(context)) => context.values().all(an_argument),
                    Some(_) => false,
                }
        }
        (None, Some(call)) => call.get("@call").is_some() && bound_or_called(call),
        _ => false,
    }
}

/// The properties of the drawn components that the basic catalog gives a
/// fixed set of choices, and the choices it gives each.
const CHOICES: [(&str, &str, &[&str]); 14] = [
    ("Text", "variant", &["caption", "body"]),
    (
        "Image",
        "fit",
        &["contain", "cover", "fill", "none", "scaleDown"],
    ),
    (
        "Image",
        "variant",
        &[
            "icon",
            "avatar",
            "smallFeature",
            "mediumFeature",
            "largeFeature",
            "header",
        ],
    ),
    ("Row", "justify", &JUSTIFIED),
    ("Row", "align", &ALIGNED),
    ("Column", "justify", &JUSTIFIED),
    ("Column", "align", &ALIGNED),
    ("List", "direction", &["vertical", "horizontal"]),
    ("List", "align", &ALIGNED),
    ("Divider", "axis", &["horizontal", "vertical"]),
    ("Button", "variant", &["default", "primary", "borderless"]),
    (
        "TextField",
        "variant",
        &["longText", "number", "shortText", "obscured"],
    ),
    (
        "ChoicePicker",
        "variant",
        &["multipleSelection", "mutuallyExclusive"],
    ),
    ("ChoicePicker", "displayStyle", &["checkbox", "chips"]),
];

/// How a Row or a Column may lay its children along itself.
const JUSTIFIED: [&str; 7] = [
    "start",
    "center",
    "end",
    "spaceBetween",
    "spaceAround",
    "spaceEvenly",
    "stretch",
];

/// How a Row, a Column or a List may lay its children across itself.
const ALIGNED: [&str; 4] = ["start", "center", "end", "stretch"];

/// Whether every fixed choice a `kind` of component makes is one the
/// catalog offers.
fn offers_its_choices(kind: &str, written: &Map<String, Value>) -> bool {
    CHOICES
        .iter()
        .filter(|(component, _, _)| *component == kind)
        .all(|(_, key, offered)| {
            written.get(*key).is_none_or(|chosen| {
                chosen
                    .as_str()
                    .is_some_and(|chosen| offered.contains(&chosen))
            })
        })
}

/// What one of `key`'s fixed choices is, or `default` where it is left out.
/// `offers_its_choices` has already checked it.
fn choice<'a>(written: &'a Map<String, Value>, key: &str, default: &'a str) -> &'a str {
    written.get(key).and_then(Value::as_str).unwrap_or(default)
}

/// The children a layout component names.
fn children(written: &Map<String, Value>) -> Result<Children, Refusal> {
    match written.get("children") {
        Some(Value::Array(ids)) => ids
            .iter()
            .map(|id| id.as_str().map(str::to_string).ok_or(Refusal::Malformed))
            .collect::<Result<_, _>>()
            .map(Children::Listed),
        Some(Value::Object(template)) => Ok(Children::Template {
            component: text_at(template, "componentId")?,
            path: text_at(template, "path")?,
        }),
        _ => Err(Refusal::Malformed),
    }
}

/// One component as drawing reads it, or `Malformed` where it lacks what the
/// basic catalog requires of it.
fn component(written: &Map<String, Value>) -> Result<Component, Refusal> {
    let kind = text_at(written, "component")?;
    if !offers_its_choices(&kind, written) {
        return Err(Refusal::Malformed);
    }
    Ok(match kind.as_str() {
        "Column" => Component::Column(children(written)?),
        "Row" => Component::Row(children(written)?),
        "List" => Component::List {
            children: children(written)?,
            across: choice(written, "direction", "vertical") == "horizontal",
        },
        "Card" => Component::Card(text_at(written, "child")?),
        "Divider" => Component::Divider,
        "Text" => Component::Text {
            text: dynamic(written, "text", Literal::Text)?,
            caption: choice(written, "variant", "body") == "caption",
        },
        "Icon" => Component::Icon(dynamic(written, "name", Literal::Text)?),
        "Image" => Component::Image {
            url: dynamic(written, "url", Literal::Text)?,
            description: optional(written, "description", Literal::Text)?,
        },
        "Button" => {
            if !written.get("action").is_some_and(an_action) {
                return Err(Refusal::Malformed);
            }
            Component::Button {
                child: text_at(written, "child")?,
                borderless: choice(written, "variant", "default") == "borderless",
            }
        }
        "TextField" => Component::TextField {
            label: dynamic(written, "label", Literal::Text)?,
            value: dynamic(written, "value", Literal::Text)?,
            obscured: choice(written, "variant", "shortText") == "obscured",
        },
        "CheckBox" => Component::CheckBox {
            label: dynamic(written, "label", Literal::Text)?,
            value: dynamic(written, "value", Literal::Truth)?,
        },
        "ChoicePicker" => Component::ChoicePicker {
            label: optional(written, "label", Literal::Text)?,
            options: written
                .get("options")
                .and_then(Value::as_array)
                .ok_or(Refusal::Malformed)?
                .iter()
                .map(|option| {
                    let option = option.as_object().ok_or(Refusal::Malformed)?;
                    Ok(Choice {
                        label: dynamic(option, "label", Literal::Text)?,
                        value: text_at(option, "value")?,
                    })
                })
                .collect::<Result<_, Refusal>>()?,
            value: dynamic(written, "value", Literal::Texts)?,
            several: choice(written, "variant", "mutuallyExclusive") == "multipleSelection",
        },
        "DateTimeInput" => Component::DateTimeInput {
            label: optional(written, "label", Literal::Text)?,
            value: dynamic(written, "value", Literal::Text)?,
        },
        _ => return Err(Refusal::Component(kind)),
    })
}

impl Component {
    /// The ids of the components this one draws inside itself.
    fn children(&self) -> Vec<&str> {
        match self {
            Component::Column(children)
            | Component::Row(children)
            | Component::List { children, .. } => children.ids(),
            Component::Card(child) | Component::Button { child, .. } => vec![child.as_str()],
            Component::Divider
            | Component::Text { .. }
            | Component::Icon(_)
            | Component::Image { .. }
            | Component::TextField { .. }
            | Component::CheckBox { .. }
            | Component::ChoicePicker { .. }
            | Component::DateTimeInput { .. } => Vec::new(),
        }
    }
}

/// Whether the components reached from the root nest as a tree no deeper
/// than `MOST_NESTED`: `Malformed` where one draws itself inside itself,
/// which would draw for ever, and `TooLarge` where they nest deeper.
///
/// A component another has already been found to nest well under is not
/// walked again, so a surface whose components share children costs one
/// walk of each component.
fn nested_well(components: &BTreeMap<String, Component>) -> Result<(), Refusal> {
    fn below(
        components: &BTreeMap<String, Component>,
        id: &str,
        on_the_way: &mut Vec<String>,
        depths: &mut BTreeMap<String, usize>,
    ) -> Result<usize, Refusal> {
        if let Some(depth) = depths.get(id) {
            return Ok(*depth);
        }
        if on_the_way.iter().any(|seen| seen == id) {
            return Err(Refusal::Malformed);
        }
        if on_the_way.len() >= MOST_NESTED {
            return Err(Refusal::TooLarge);
        }
        on_the_way.push(id.to_string());
        let mut deepest = 0;
        for child in components
            .get(id)
            .map(Component::children)
            .unwrap_or_default()
        {
            deepest = deepest.max(below(components, child, on_the_way, depths)?);
        }
        on_the_way.pop();
        let depth = deepest + 1;
        if on_the_way.len() + depth > MOST_NESTED {
            return Err(Refusal::TooLarge);
        }
        depths.insert(id.to_string(), depth);
        Ok(depth)
    }
    below(
        components,
        drawn::ROOT,
        &mut Vec::new(),
        &mut BTreeMap::new(),
    )
    .map(|_| ())
}
