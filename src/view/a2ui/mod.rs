//! A bead's A2UI surface, drawn as the bead window's rows under its
//! description, by the convention `docs/a2ui-surfaces.md` writes down.
//!
//! A surface is read, then drawn. Reading checks it the way the convention's
//! section 2 says a viewer does, and names the first reason it cannot be
//! drawn. Drawing turns what reading kept into rows, resolving each data
//! binding and function call against the surface's own data model. Nothing
//! here interprets what a surface says: it is drawn as the description is.

mod bound;
mod carried;
mod drawn;
mod entered;
#[cfg(test)]
pub(crate) mod fixtures;
mod flex;
mod format;
mod inputs;
mod marked;
mod opened;
mod pattern;
pub(crate) mod picture;
mod press;
mod template;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use serde_json::{Map, Value};

use flex::{Align, Justify, Placing};

pub(crate) use carried::carried;
pub(crate) use drawn::web_address;
pub(crate) use entered::{NotEntered, Operated};
pub(crate) use inputs::MOST_GIVEN;
pub use marked::{above_surface, without_surface};
pub(crate) use opened::{Opened, Touched};
pub(crate) use press::{answer, sent, Answer, Pressed};

/// Whether the bead a surface is drawn for takes an answer from a press: it
/// is open and labelled `human`, and the viewer can write to its tracker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Takes {
    Answers,
    NoAnswer,
}

/// One Button, input, tab or Modal a press reaches: its id, the place it is
/// drawn at, which tells apart every instance of it the surface draws, and
/// for a ChoicePicker or a Tabs, which of its options or its tabs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pressable {
    pub id: String,
    /// Which child each component on the way down from the surface's root
    /// draws it in, counting a list template's items as its children, a
    /// Tabs' tabs as its children, and a Modal's trigger and content as its
    /// first and second. A Card or a Button has one child, which is counted
    /// as no step.
    pub at: Vec<usize>,
    /// Which of a ChoicePicker's options or a Tabs' tabs a press chooses,
    /// counted from 0, and nothing for any other component.
    pub choice: Option<usize>,
}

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

/// Every component of A2UI v1.0's basic catalog, all of which the terminal
/// and `bdi web` draw, and the properties the catalog gives each besides the
/// ones every component may hold. A surface using any other component is not
/// drawn.
const BASIC_COMPONENTS: [(&str, &[&str]); 18] = [
    ("Column", &["children", "justify", "align"]),
    ("Row", &["children", "justify", "align"]),
    ("List", &["children", "direction", "align"]),
    ("Card", &["child"]),
    ("Divider", &["axis"]),
    ("Text", &["text", "variant"]),
    ("Icon", &["name"]),
    ("Image", &["url", "description", "fit", "variant"]),
    ("Video", &["url", "posterUrl"]),
    ("AudioPlayer", &["url", "description"]),
    ("Tabs", &["tabs"]),
    ("Modal", &["trigger", "content"]),
    ("Button", &["child", "variant", "action", "@checks"]),
    (
        "TextField",
        &["label", "value", "placeholder", "variant", "@checks"],
    ),
    ("CheckBox", &["label", "value", "@checks"]),
    (
        "ChoicePicker",
        &[
            "label",
            "variant",
            "options",
            "value",
            "displayStyle",
            "filterable",
            "@checks",
        ],
    ),
    (
        "Slider",
        &["label", "min", "max", "value", "steps", "@checks"],
    ),
    (
        "DateTimeInput",
        &[
            "value",
            "enableDate",
            "enableTime",
            "min",
            "max",
            "label",
            "@checks",
        ],
    ),
];

/// The properties every component may hold.
const EVERY_COMPONENTS_PROPERTIES: [&str; 6] = [
    "id",
    "component",
    "@catalogId",
    "@accessibility",
    "@metadata",
    "weight",
];

/// How a screen reader may announce a change to a component.
const LIVE: [&str; 3] = ["off", "polite", "assertive"];

/// The basic catalog's functions, and `@index`, which A2UI gives every
/// catalog. A call to any other is one A2UI sends to the agent, which a
/// stored surface has none of.
///
/// `@index` alone may be called with no arguments at all.
const BASIC_FUNCTIONS: [Function; 15] = {
    use Argument::{Any, Count, Dynamic, Number, Text, Truths};
    const STRING: Argument = Dynamic(Literal::Text);
    const NUMBER: Argument = Dynamic(Literal::Number);
    const BOOLEAN: Argument = Dynamic(Literal::Truth);
    [
        ("required", &["value"], &[("value", Any)]),
        (
            "regex",
            &["value", "pattern"],
            &[("value", STRING), ("pattern", Text)],
        ),
        (
            "length",
            &["value"],
            &[("value", STRING), ("min", Count), ("max", Count)],
        ),
        (
            "numeric",
            &["value"],
            &[("value", NUMBER), ("min", Number), ("max", Number)],
        ),
        ("email", &["value"], &[("value", STRING)]),
        ("formatString", &["value"], &[("value", STRING)]),
        (
            "formatNumber",
            &["value"],
            &[
                ("value", NUMBER),
                ("decimals", NUMBER),
                ("grouping", BOOLEAN),
            ],
        ),
        (
            "formatCurrency",
            &["value", "currency"],
            &[
                ("value", NUMBER),
                ("currency", STRING),
                ("decimals", NUMBER),
                ("grouping", BOOLEAN),
            ],
        ),
        (
            "formatDate",
            &["value", "format"],
            &[("value", Any), ("format", STRING)],
        ),
        (
            "pluralize",
            &["value", "other"],
            &[
                ("value", NUMBER),
                ("zero", STRING),
                ("one", STRING),
                ("two", STRING),
                ("few", STRING),
                ("many", STRING),
                ("other", STRING),
            ],
        ),
        ("openUrl", &["url"], &[("url", Dynamic(Literal::Address))]),
        ("and", &["values"], &[("values", Truths)]),
        ("or", &["values"], &[("values", Truths)]),
        ("not", &["value"], &[("value", BOOLEAN)]),
        ("@index", &[], &[("offset", NUMBER)]),
    ]
};

/// A function: its name, the arguments a call to it must give, and every
/// argument it may give with what that argument holds.
type Function = (
    &'static str,
    &'static [&'static str],
    &'static [(&'static str, Argument)],
);

/// The basic catalog's functions that check a value against a bound, which
/// a call must give at least one of.
const BOUNDED_FUNCTIONS: [&str; 2] = ["length", "numeric"];

/// What an argument to one of the basic catalog's functions holds.
#[derive(Debug, Clone, Copy)]
enum Argument {
    /// A literal of that type, or a binding or a call.
    Dynamic(Literal),
    /// A literal of any type, or a binding or a call.
    Any,
    /// Text, written as it stands.
    Text,
    /// A whole number of zero or more, written as it stands.
    Count,
    /// A number, written as it stands.
    Number,
    /// Two or more truths, each a literal, a binding or a call.
    Truths,
}

impl Argument {
    fn holds(self, value: &Value) -> bool {
        match self {
            Argument::Dynamic(literal) => well_shaped(value, literal),
            Argument::Any => an_argument(value),
            Argument::Text => value.is_string(),
            Argument::Count => value
                .as_f64()
                .is_some_and(|count| count >= 0.0 && count.fract() == 0.0),
            Argument::Number => value.is_number(),
            Argument::Truths => value.as_array().is_some_and(|truths| {
                truths.len() >= 2
                    && truths
                        .iter()
                        .all(|truth| well_shaped(truth, Literal::Truth))
            }),
        }
    }
}

/// Whether the basic catalog defines the function `name`.
pub(super) fn a_basic_function(name: &str) -> bool {
    BASIC_FUNCTIONS
        .iter()
        .any(|(function, ..)| *function == name)
}

/// Whether a call to `name` gives `args` as the basic catalog defines the
/// function. A function it does not define takes whatever the agent says.
fn given_its_arguments(name: &str, args: Option<&Value>) -> bool {
    let Some((_, must, may)) = BASIC_FUNCTIONS
        .iter()
        .find(|(function, ..)| *function == name)
    else {
        return true;
    };
    let none = Map::new();
    let args = match args {
        Some(Value::Object(args)) => args,
        None if must.is_empty() => &none,
        _ => return false,
    };
    must.iter().all(|key| args.contains_key(*key))
        && args.iter().all(|(key, value)| {
            may.iter()
                .any(|(allowed, argument)| allowed == key && argument.holds(value))
        })
        && (!BOUNDED_FUNCTIONS.contains(&name)
            || args.contains_key("min")
            || args.contains_key("max"))
}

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
    /// expanding into more than `MOST_DRAWN` components. In the bead window,
    /// also costing more than a `Budget` holds to draw. The convention sets
    /// no limit, and these are `bdi`'s own: past them a surface costs a
    /// viewer more to draw than any reader could read.
    TooLarge,
    /// Holding an input that could lengthen a list a template draws, so the
    /// reader could grow the surface past `MOST_DRAWN`.
    Grows,
}

/// The deepest components may nest, from the root down.
const MOST_NESTED: usize = 64;

/// The most components a surface may expand into, counting a template's
/// component once for each item it is drawn for. A few components that name
/// each other many times over can expand into millions, which the reader's
/// browser would draw as an element each.
const MOST_DRAWN: usize = 10_000;

/// The most work one drawing of a surface may cost, as `Budget` counts it.
const MOST_WORK: usize = 1_000_000;

/// How many bytes of text one unit of work pays for.
pub(super) const BYTES_A_UNIT: usize = 16;

/// What is left of the work one drawing of a surface may cost. Each
/// component drawn and each row drawn costs one. Each value resolved costs
/// one for each value inside it, and text costs one for every `BYTES_A_UNIT`
/// of it.
///
/// Shared by the drawing and every scope it resolves values in, so a
/// surface cannot spend it twice by spreading the cost across them. It also
/// holds why the drawing stopped, where a value resolved on the way showed
/// the surface cannot be drawn, and the patterns `regex` has compiled, so a
/// list compiles each one once however many items match it. Work the
/// drawing can go on without, such as a check's message, spends an
/// allowance of the same size kept apart, so it never leaves the rest of the
/// surface too little.
#[derive(Debug)]
pub(super) struct Budget {
    left: std::cell::Cell<usize>,
    /// Whether the drawing asked for more than was left.
    ran_out: std::cell::Cell<bool>,
    /// What was left when the drawing ran out.
    left_when_out: std::cell::Cell<usize>,
    /// What is left of the allowance for work the drawing can go on
    /// without, while that work is not running.
    left_to_try: std::cell::Cell<usize>,
    refused: std::cell::RefCell<Option<Refusal>>,
    /// Each pattern compiled so far by its text, and nothing for one that
    /// would not compile.
    patterns: std::cell::RefCell<BTreeMap<String, Option<regex_lite::Regex>>>,
}

impl Budget {
    pub(super) fn new() -> Self {
        Budget {
            left: std::cell::Cell::new(MOST_WORK),
            ran_out: std::cell::Cell::new(false),
            left_when_out: std::cell::Cell::new(0),
            left_to_try: std::cell::Cell::new(MOST_WORK),
            refused: std::cell::RefCell::new(None),
            patterns: std::cell::RefCell::new(BTreeMap::new()),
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
                self.exhaust();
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
    /// A drawing that spends exactly what there was has not.
    pub(super) fn spent(&self) -> bool {
        self.ran_out.get()
    }

    /// Stop the drawing, because a value resolved on the way showed the
    /// surface cannot be drawn for `refusal`. The first reason found stands.
    pub(super) fn refuse(&self, refusal: Refusal) {
        self.refused.borrow_mut().get_or_insert(refusal);
        self.exhaust();
    }

    /// What `work` gives, where it did not run out, for work the drawing can
    /// go on without. It spends the allowance kept for such work, leaving
    /// what the drawing has left as it was, and gives nothing where the
    /// allowance runs out. Work that finds the surface cannot be drawn still
    /// stops the drawing, and nothing is tried once the drawing has run out.
    pub(super) fn trying<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        if self.spent() {
            return None;
        }
        let drawing_left = self.left.replace(self.left_to_try.get());
        let given = work();
        if self.refused.borrow().is_some() {
            return None;
        }
        let ran_out = self.ran_out.replace(false);
        self.left_to_try.set(if ran_out {
            self.left_when_out.get()
        } else {
            self.left.get()
        });
        self.left.set(drawing_left);
        (!ran_out).then_some(given)
    }

    /// Why the drawing stopped short, if it did.
    pub(super) fn refusal(&self) -> Option<Refusal> {
        let refused = self.refused.borrow().clone();
        refused.or_else(|| self.spent().then_some(Refusal::TooLarge))
    }

    /// Spend whatever is left, for a surface found to be too large on the
    /// way.
    pub(super) fn exhaust(&self) {
        if !self.ran_out.get() {
            self.left_when_out.set(self.left.get());
        }
        self.left.set(0);
        self.ran_out.set(true);
    }
}

/// A surface that read as one the terminal can draw.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Surface {
    /// The surface's id, which is the bead's.
    id: String,
    components: BTreeMap<String, Component>,
    /// Each component's weight, where it gives one a flexbox reads.
    weights: BTreeMap<String, f64>,
    model: Value,
    /// What the reader has opened on the surface.
    opened: Opened,
}

/// How a Button stands among the Buttons beside it, as the catalog names it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum ButtonVariant {
    Default,
    /// The surface's main action.
    Primary,
    /// A Button drawn as its child alone.
    Borderless,
}

/// One component of a surface, with what drawing it reads.
#[derive(Debug, Clone, PartialEq)]
enum Component {
    Column(Children, Placing),
    Row(Children, Placing),
    List {
        children: Children,
        across: bool,
    },
    Card(String),
    /// A rule, down between children side by side where `down`, and
    /// across otherwise.
    Divider {
        down: bool,
    },
    Text {
        text: Value,
        caption: bool,
    },
    Icon(Value),
    Image {
        url: Value,
        description: Option<Value>,
    },
    Video {
        url: Value,
        poster: Option<Value>,
    },
    AudioPlayer {
        url: Value,
        description: Option<Value>,
    },
    Button {
        child: String,
        variant: ButtonVariant,
        /// What a press does, as the catalog writes an action.
        action: Value,
        checks: Vec<Check>,
    },
    TextField {
        label: Value,
        value: Value,
        placeholder: Option<Value>,
        variant: TextVariant,
        checks: Vec<Check>,
    },
    CheckBox {
        label: Value,
        value: Value,
        checks: Vec<Check>,
    },
    ChoicePicker {
        label: Option<Value>,
        options: Vec<Choice>,
        value: Value,
        several: bool,
        checks: Vec<Check>,
    },
    DateTimeInput {
        label: Option<Value>,
        value: Value,
        moment: Moment,
        checks: Vec<Check>,
    },
    Slider {
        label: Option<Value>,
        value: Value,
        range: Range,
        checks: Vec<Check>,
    },
    Tabs(Vec<Tab>),
    /// A component drawn as its `trigger`, which opens its `content`.
    Modal {
        trigger: String,
        content: String,
    },
}

/// One tab of a `Tabs`: its title, and the child it shows.
#[derive(Debug, Clone, PartialEq)]
struct Tab {
    title: Value,
    child: String,
}

/// The numbers a `Slider` moves between: from `min` to `max`, in `steps`
/// equal divisions where it gives them.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Range {
    min: f64,
    max: f64,
    steps: Option<f64>,
}

/// How a TextField takes what is typed into it, by its `variant`: as text,
/// as a number, or as text drawn as dots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextVariant {
    Text,
    Number,
    Obscured,
}

/// Which of a date and a time a `DateTimeInput` takes. It takes a date
/// unless it says otherwise, or takes only a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Moment {
    date: bool,
    time: bool,
}

/// One of a component's checks: a condition that must hold, and what to
/// say where it does not.
#[derive(Debug, Clone, PartialEq)]
struct Check {
    condition: Value,
    message: Option<String>,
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

/// Whether `value` is what A2UI allows as a surface's or a component's
/// metadata: an object holding at most an `extensions` object, each of
/// whose names is an identifier.
fn metadata_shaped(value: &Value) -> bool {
    value.as_object().is_some_and(|metadata| {
        metadata.iter().all(|(key, value)| {
            key == "extensions"
                && value
                    .as_object()
                    .is_some_and(|extensions| extensions.keys().all(|name| an_identifier(name)))
        })
    })
}

/// Whether `name` is a Unicode identifier, as A2UI names an extension. Its
/// ASCII characters are held to the rule exactly. Of the others, only
/// whitespace is refused, because `std` carries no table of the characters
/// an identifier may hold.
fn an_identifier(name: &str) -> bool {
    let fits = |c: char, first: bool| match c {
        '_' => true,
        c if c.is_ascii() => c.is_ascii_alphabetic() || (!first && c.is_ascii_digit()),
        c => !c.is_whitespace(),
    };
    let mut chars = name.chars();
    chars.next().is_some_and(|c| fits(c, true)) && chars.all(|c| fits(c, false))
}

/// Read `stored`, the value a bead's surface key holds, as a viewer of the
/// bead `bead` must: a surface to draw, or the first reason the convention
/// gives for drawing the description instead.
pub(crate) fn read(stored: &str, bead: &str) -> Result<Surface, Refusal> {
    let Checked { written, model } = checked(stored, bead)?;
    let weights = written
        .iter()
        .filter_map(|(id, written)| Some((id.clone(), weight(written)?)))
        .collect();
    let components = written
        .iter()
        .map(|(id, written)| Ok((id.clone(), component(written)?)))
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
    let mut expanding = Expanding::new(&written, &model);
    expanding.expand(drawn::ROOT, "")?;
    if grows(&expanding, &written) {
        return Err(Refusal::Grows);
    }
    Ok(Surface {
        id: bead.to_string(),
        components,
        weights,
        model,
        opened: Opened::default(),
    })
}

/// Whether `bdi web` can draw `stored`, the value a bead's surface key holds,
/// for the bead `bead`, or the first reason the convention gives for drawing
/// the description instead. The page refuses whatever the bead window
/// refuses, for the same reason, and draws the rest with A2UI's own
/// renderer, which refuses anything else it finds wrong as the page runs.
pub(crate) fn on_the_page(stored: &str, bead: &str) -> Result<(), Refusal> {
    read(stored, bead).map(drop)
}

/// Whether an input in the surface `expanding` walked, its components
/// `written` as their writer wrote them, could lengthen a list a template
/// draws.
fn grows(expanding: &Expanding, written: &BTreeMap<String, Map<String, Value>>) -> bool {
    let mut what_each_writes = BTreeMap::new();
    expanding.writes.iter().any(|(write, input)| {
        let alone = what_each_writes
            .entry(*input)
            .or_insert_with(|| what_it_writes(&written[*input]));
        let writes = match alone {
            Writes::Choices(_) if written_by_another(&expanding.writes, write, input) => {
                &Writes::AnyList
            }
            alone => alone,
        };
        let lists = write.match_indices('/').map(|(at, _)| &write[..at]);
        lists.chain([write.as_str()]).any(|list| {
            expanding
                .lists
                .get(list)
                .is_some_and(|now| lengthens(write, writes, list, *now))
        })
    })
}

/// The walk that counts the components a surface expands into.
struct Expanding<'a> {
    written: &'a BTreeMap<String, Map<String, Value>>,
    model: &'a Value,
    /// How many more components the surface may expand into.
    left: usize,
    /// The components the walk is inside, outermost first.
    on_the_way: Vec<&'a str>,
    /// Each list a template draws, where it is read and what is there now.
    lists: BTreeMap<String, Option<&'a Value>>,
    /// Where each input writes, and the input.
    writes: BTreeSet<(String, &'a str)>,
    /// The JSON Pointer of every data binding in the components counted,
    /// where the walk gathers them.
    bound: Option<BTreeSet<String>>,
}

impl<'a> Expanding<'a> {
    fn new(written: &'a BTreeMap<String, Map<String, Value>>, model: &'a Value) -> Self {
        Expanding {
            written,
            model,
            left: MOST_DRAWN,
            on_the_way: Vec::new(),
            lists: BTreeMap::new(),
            writes: BTreeSet::new(),
            bound: None,
        }
    }

    /// The walk that also gathers every data binding in the components it
    /// counts.
    fn gathering_bindings(self) -> Self {
        Expanding {
            bound: Some(BTreeSet::new()),
            ..self
        }
    }

    /// Count the component `id` and every component drawn inside it, where
    /// relative paths start from `base`. `Malformed` where `id` is missing
    /// or drawn inside itself, and `TooLarge` past `MOST_NESTED` deep or
    /// past `MOST_DRAWN` in all.
    fn expand(&mut self, id: &'a str, base: &str) -> Result<(), Refusal> {
        let written = self.written.get(id).ok_or(Refusal::Malformed)?;
        if self.on_the_way.contains(&id) {
            return Err(Refusal::Malformed);
        }
        if self.on_the_way.len() >= MOST_NESTED {
            return Err(Refusal::TooLarge);
        }
        self.left = self.left.checked_sub(1).ok_or(Refusal::TooLarge)?;
        self.on_the_way.push(id);
        let kind = written.get("component").and_then(Value::as_str);
        let bound = written
            .get("value")
            .and_then(|value| value.get("@path"))
            .and_then(Value::as_str);
        if let (Some(kind), Some(path)) = (kind, bound) {
            if INPUTS.contains(&kind) {
                let write = bound::pointer(base, path);
                self.writes.insert((write, id));
            }
        }
        if let Some(bound) = self.bound.as_mut() {
            for value in written.values() {
                bindings(value, base, bound);
            }
        }
        for child in drawn_inside(written)? {
            match child {
                Inside::One(child) => self.expand(child, base)?,
                Inside::Template { component, path } => {
                    let list = bound::pointer(base, path);
                    let now = self.model.pointer(&list);
                    self.lists.insert(list.clone(), now);
                    let items = now.and_then(Value::as_array).map_or(0, Vec::len);
                    for index in 0..items {
                        self.expand(component, &format!("{list}/{index}"))?;
                    }
                }
            }
        }
        self.on_the_way.pop();
        Ok(())
    }
}

/// The JSON Pointer of every data binding inside `value`, with relative
/// paths starting from `base`, as A2UI's renderer reads a component's
/// properties: an object naming a `@path` is a binding, and one naming a
/// `componentId` is a list template, which binds nothing.
fn bindings(value: &Value, base: &str, bound: &mut BTreeSet<String>) {
    match value {
        Value::Array(items) => {
            for item in items {
                bindings(item, base, bound);
            }
        }
        Value::Object(fields) if !fields.contains_key("componentId") => {
            match fields.get("@path").and_then(Value::as_str) {
                Some(path) => {
                    bound.insert(bound::pointer(base, path));
                }
                None => {
                    for field in fields.values() {
                        bindings(field, base, bound);
                    }
                }
            }
        }
        _ => {}
    }
}

/// The JSON Pointer of every data binding in each component that the root
/// of the surface `stored` reaches, for the bead `bead`, a list template's
/// bindings once for each item of the list it draws, as A2UI's renderer
/// reads them. The first reason the convention gives where the surface
/// cannot be read.
fn bound_by(stored: &str, bead: &str) -> Result<BTreeSet<String>, Refusal> {
    let Checked { written, model } = checked(stored, bead)?;
    let mut expanding = Expanding::new(&written, &model).gathering_bindings();
    expanding.expand(drawn::ROOT, "")?;
    Ok(expanding.bound.unwrap_or_default())
}

/// The components of the basic catalog that write what the reader enters
/// into the surface's data model, each at the path its `value` is bound to.
const INPUTS: [&str; 5] = [
    "TextField",
    "CheckBox",
    "ChoicePicker",
    "Slider",
    "DateTimeInput",
];

/// What an input writes at the path its `value` is bound to, as far as the
/// length of a list there goes.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Writes {
    /// A value that is not a list.
    NotAList,
    /// A list of the one option chosen.
    OneChoice,
    /// The options chosen so far, to which a press adds an option not yet
    /// chosen, or from which it takes one that is.
    Choices(BTreeSet<String>),
    /// A list of any length.
    AnyList,
}

/// What the input written as `written`, a component that has been read,
/// writes. A ChoicePicker writes the options chosen from those it lists.
fn what_it_writes(written: &Map<String, Value>) -> Writes {
    if written.get("component").and_then(Value::as_str) != Some("ChoicePicker") {
        return Writes::NotAList;
    }
    if written.get("variant").and_then(Value::as_str) != Some("multipleSelection") {
        return Writes::OneChoice;
    }
    Writes::Choices(
        written
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|option| option["value"].as_str().map(str::to_string))
            .collect(),
    )
}

/// Whether an input other than `input` writes at `write`, inside what is
/// there, or at a place that holds it. A picker's options bound the list it
/// writes only where nothing else changes that list, since another input
/// can take out an option the picker then puts back.
fn written_by_another(writes: &BTreeSet<(String, &str)>, write: &str, input: &str) -> bool {
    let from = |at: &str| writes.range((Bound::Included((at.to_string(), "")), Bound::Unbounded));
    let at_or_inside = from(write)
        .take_while(|(other, _)| other.starts_with(write))
        .any(|(other, by)| {
            (other == write && *by != input) || other[write.len()..].starts_with('/')
        });
    let holding = write.match_indices('/').any(|(at, _)| {
        let holder = &write[..at];
        from(holder)
            .next()
            .is_some_and(|(other, _)| other == holder)
    });
    at_or_inside || holding
}

/// Whether `writes`, written at `write`, could lengthen the list read at
/// `list`, which holds `now`. A write in the list's place can where it can
/// hold more items than the list does, and so can any write past the list's
/// last item, which the renderer makes the list reach.
fn lengthens(write: &str, writes: &Writes, list: &str, now: Option<&Value>) -> bool {
    if write == list {
        let items = now.and_then(Value::as_array);
        return match writes {
            Writes::NotAList => false,
            Writes::OneChoice => items.is_none_or(Vec::is_empty),
            Writes::Choices(options) => match items {
                None => !options.is_empty(),
                Some(items) if options.len() > items.len() => true,
                Some(items) => {
                    let held: BTreeSet<&str> = items.iter().filter_map(Value::as_str).collect();
                    options.iter().any(|option| !held.contains(option.as_str()))
                }
            },
            Writes::AnyList => true,
        };
    }
    let Some(rest) = write
        .strip_prefix(list)
        .and_then(|rest| rest.strip_prefix('/'))
    else {
        return false;
    };
    let index = rest.split('/').next().unwrap_or_default();
    let is_an_index = entered::written_as_an_index(index);
    let Some(index) = is_an_index.then(|| index.parse::<usize>().ok()).flatten() else {
        return false;
    };
    match now {
        None | Some(Value::Null) => true,
        Some(Value::Array(items)) => index >= items.len(),
        Some(_) => false,
    }
}

/// A child a component draws inside itself.
enum Inside<'a> {
    One(&'a str),
    /// The component drawn once for each item of the list at `path`.
    Template {
        component: &'a str,
        path: &'a str,
    },
}

/// The children `written` draws inside itself, as the basic catalog names
/// them: a layout's `children`, a Card's and a Button's `child`, each tab's
/// `child`, and a Modal's `trigger` and `content`.
fn drawn_inside<'a>(written: &'a Map<String, Value>) -> Result<Vec<Inside<'a>>, Refusal> {
    let one = |value: &'a Value| value.as_str().map(Inside::One).ok_or(Refusal::Malformed);
    let mut inside = Vec::new();
    for (key, value) in written {
        match (key.as_str(), value) {
            ("children", Value::Array(ids)) => {
                for id in ids {
                    inside.push(one(id)?);
                }
            }
            ("children", Value::Object(template)) => {
                let text = |key| template.get(key).and_then(Value::as_str);
                let (Some(component), Some(path)) = (text("componentId"), text("path")) else {
                    return Err(Refusal::Malformed);
                };
                inside.push(Inside::Template { component, path });
            }
            ("child" | "trigger" | "content", value) => inside.push(one(value)?),
            ("tabs", Value::Array(tabs)) => {
                for tab in tabs {
                    inside.push(one(tab.get("child").ok_or(Refusal::Malformed)?)?);
                }
            }
            _ => {}
        }
    }
    Ok(inside)
}

/// A stored surface that passes the convention's checks.
struct Checked {
    /// Each component as its writer wrote it, by its id.
    written: BTreeMap<String, Map<String, Value>>,
    model: Value,
}

/// `stored`, where it passes the convention's checks. Otherwise the first
/// reason the convention gives for drawing the description instead.
fn checked(stored: &str, bead: &str) -> Result<Checked, Refusal> {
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
        || !create.get("metadata").is_none_or(metadata_shaped)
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
    let has_a_default_catalog = match create.get("catalogId") {
        None => false,
        Some(Value::String(catalog)) if catalog == BASIC_CATALOG => true,
        Some(Value::String(catalog)) => return Err(Refusal::Catalog(catalog.to_string())),
        Some(_) => return Err(Refusal::Malformed),
    };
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
        if id.is_empty() {
            return Err(Refusal::Malformed);
        }
        let kind = text_at(written, "component")?;
        if !BASIC_COMPONENTS.iter().any(|(basic, _)| *basic == kind) {
            return Err(Refusal::Component(kind));
        }
        match written.get("@catalogId") {
            None if !has_a_default_catalog => return Err(Refusal::Malformed),
            None => {}
            Some(own) => {
                let own = own.as_str().ok_or(Refusal::Malformed)?;
                if own != BASIC_CATALOG {
                    return Err(Refusal::Catalog(own.to_string()));
                }
            }
        }
        if let Some(other) = expressions(written).into_iter().find_map(another_catalog) {
            return Err(Refusal::Catalog(other));
        }
        if !has_a_default_catalog
            && expressions(written)
                .into_iter()
                .any(a_call_naming_no_catalog)
        {
            return Err(Refusal::Malformed);
        }
        if kinds.insert(id, written).is_some() {
            return Err(Refusal::Malformed);
        }
    }

    let mut calls = BTreeSet::new();
    let mut templates = Ok(());
    for written in kinds.values() {
        for expression in expressions(written) {
            templates = templates.and(template::called(expression, &mut calls));
        }
    }
    if let Some(call) = calls.into_iter().find(|call| !a_basic_function(call)) {
        return Err(Refusal::AgentFunction(call));
    }
    templates?;
    let written = kinds
        .into_iter()
        .map(|(id, written)| (id, written.clone()))
        .collect();
    Ok(Checked { written, model })
}

/// The values of a component that can hold a binding or a call: every
/// property but its metadata, which is an extension's own, and its action,
/// whose context names its values with keys of the agent's choosing.
fn expressions(written: &Map<String, Value>) -> Vec<&Value> {
    let mut found = Vec::new();
    for (key, value) in written {
        match key.as_str() {
            "@metadata" => {}
            "action" => found.extend(action_expressions(value)),
            _ => found.push(value),
        }
    }
    found
}

/// The values of an action that can hold a binding or a call: an event's
/// message and each value of its context written as one, or the function it
/// calls.
fn action_expressions(action: &Value) -> impl Iterator<Item = &Value> {
    let event = action.get("event");
    let context = event
        .and_then(|event| event.get("context"))
        .and_then(Value::as_object);
    event
        .and_then(|event| event.get("userMessage"))
        .into_iter()
        .chain(
            context
                .into_iter()
                .flat_map(Map::values)
                .filter(|value| an_expression(value)),
        )
        .chain(action.get("functionCall"))
}

/// The arguments of the call `fields` that are bindings or calls: each one
/// written as one, and each of the values `and` and `or` are given. Any other
/// argument is a literal, which binds and calls nothing however deep.
pub(super) fn expression_arguments(fields: &Map<String, Value>) -> Vec<&Value> {
    let Some(args) = fields.get("args").and_then(Value::as_object) else {
        return Vec::new();
    };
    let given_truths = matches!(
        fields.get("@call").and_then(Value::as_str),
        Some("and" | "or")
    );
    let mut found = Vec::new();
    for (key, argument) in args {
        match argument {
            Value::Array(values) if given_truths && key == "values" => {
                found.extend(values.iter().filter(|value| an_expression(value)));
            }
            _ if an_expression(argument) => found.push(argument),
            _ => {}
        }
    }
    found
}

/// Whether a call inside `value`, written as JSON, names no catalog of its
/// own and is not one of A2UI's `@` system functions, which belong to no
/// catalog. A call inside a `formatString` template takes the catalog of the
/// call holding it.
fn a_call_naming_no_catalog(value: &Value) -> bool {
    match value {
        Value::Object(fields) if fields.contains_key("@call") => {
            let system = fields
                .get("@call")
                .and_then(Value::as_str)
                .is_some_and(|name| name.starts_with('@'));
            (!system && !fields.contains_key("catalogId"))
                || expression_arguments(fields)
                    .into_iter()
                    .any(a_call_naming_no_catalog)
        }
        Value::Object(fields) => fields.values().any(a_call_naming_no_catalog),
        Value::Array(values) => values.iter().any(a_call_naming_no_catalog),
        _ => false,
    }
}

/// Whether `value` is written as a binding or a call rather than a literal.
fn an_expression(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|fields| fields.contains_key("@path") || fields.contains_key("@call"))
}

/// The first catalog other than the basic catalog that a call inside `value`
/// names as its own.
fn another_catalog(value: &Value) -> Option<String> {
    match value {
        Value::Object(fields) if fields.contains_key("@call") => fields
            .get("catalogId")
            .and_then(Value::as_str)
            .filter(|catalog| *catalog != BASIC_CATALOG)
            .map(str::to_string)
            .or_else(|| {
                expression_arguments(fields)
                    .into_iter()
                    .find_map(another_catalog)
            }),
        Value::Object(fields) => fields.values().find_map(another_catalog),
        Value::Array(values) => values.iter().find_map(another_catalog),
        _ => None,
    }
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
#[derive(Debug, Clone, Copy)]
enum Literal {
    Text,
    Number,
    Truth,
    Texts,
    /// An icon's name, one the basic catalog lists, or the SVG path it is
    /// drawn from.
    Icon,
    /// An address to open, which A2UI's reference renderer takes as text
    /// holding no white space once trimmed.
    Address,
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
        (Value::String(_), Literal::Text)
        | (Value::Number(_), Literal::Number)
        | (Value::Bool(_), Literal::Truth) => true,
        (Value::String(name), Literal::Icon) => drawn::glyph(name).is_some(),
        (Value::Array(items), Literal::Texts) => items.iter().all(Value::is_string),
        (Value::String(address), Literal::Address) => {
            let address = address.trim_matches(bound::a_javascript_space);
            !address.is_empty() && !address.contains(bound::a_javascript_space)
        }
        (Value::Object(fields), Literal::Icon) => match fields.get("svgPath") {
            Some(path) => fields.len() == 1 && well_shaped(path, Literal::Text),
            None => bound(fields),
        },
        (Value::Object(_), _) => bound_or_called(value),
        _ => false,
    }
}

/// Whether `value` is a binding to a path, or a call whose arguments are
/// each an argument in turn. An object is only ever one of those two.
pub(super) fn bound_or_called(value: &Value) -> bool {
    let Value::Object(fields) = value else {
        return false;
    };
    bound(fields) || called(fields)
}

/// Whether `fields` are a binding to a path, and nothing more.
fn bound(fields: &Map<String, Value>) -> bool {
    fields.len() == 1 && fields.get("@path").is_some_and(Value::is_string)
}

/// Whether `fields` are a call: a function's name, perhaps the catalog it
/// is from, and perhaps its arguments. A call to one of the basic catalog's
/// functions gives the arguments it defines, and a call to any other gives
/// each an argument in turn. Each argument is checked once, so a chain of
/// calls costs no more to check than it holds.
fn called(fields: &Map<String, Value>) -> bool {
    let Some(name) = fields.get("@call").and_then(Value::as_str) else {
        return false;
    };
    let catalog = fields.get("catalogId");
    let args = fields.get("args");
    let basic = catalog.is_none_or(|catalog| catalog == BASIC_CATALOG) && a_basic_function(name);
    catalog.is_none_or(Value::is_string)
        && fields
            .keys()
            .all(|key| ["@call", "catalogId", "args"].contains(&key.as_str()))
        && if basic {
            given_its_arguments(name, args)
        } else {
            args.is_none_or(|args| {
                args.as_object()
                    .is_some_and(|args| args.values().all(an_argument))
            })
        }
}

/// Whether `value` can be passed to a function or carried in an event's
/// context: a binding or a call, or a literal of any type but null. A
/// literal object names none of its keys as a binding or a call would, with
/// one `@`.
fn an_argument(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Object(_) if an_expression(value) => bound_or_called(value),
        Value::Object(fields) => fields
            .keys()
            .all(|key| !key.starts_with('@') || key.starts_with("@@")),
        Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => true,
    }
}

/// Whether `value` is a Button's action: an event, which has a name and may
/// have a message and a context, or a call to a function.
fn an_action(value: &Value) -> bool {
    let Value::Object(action) = value else {
        return false;
    };
    if action.len() != 1 {
        return false;
    }
    match (action.get("event"), action.get("functionCall")) {
        (Some(Value::Object(event)), None) => {
            event.get("name").is_some_and(Value::is_string)
                && event
                    .keys()
                    .all(|key| ["name", "userMessage", "context"].contains(&key.as_str()))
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

/// Whether a `kind` of component holds only properties the basic catalog
/// gives it, and those that drawing does not read are of the type the
/// catalog gives them.
fn keeps_to_the_catalog(kind: &str, written: &Map<String, Value>) -> bool {
    let own = BASIC_COMPONENTS
        .iter()
        .find(|(drawn, _)| *drawn == kind)
        .map_or(&[][..], |(_, own)| *own);
    written.iter().all(|(key, value)| {
        (EVERY_COMPONENTS_PROPERTIES.contains(&key.as_str()) || own.contains(&key.as_str()))
            && match key.as_str() {
                "min" | "max" if kind == "Slider" => value.is_number(),
                "steps" => value
                    .as_f64()
                    .is_some_and(|steps| steps >= 1.0 && steps.fract() == 0.0),
                "weight" => value.is_number(),
                "@accessibility" => accessible(value),
                "@metadata" => metadata_shaped(value),
                "@checks" => value
                    .as_array()
                    .is_some_and(|checks| checks.iter().all(a_check)),
                "placeholder" | "min" | "max" => well_shaped(value, Literal::Text),
                "filterable" | "enableDate" | "enableTime" => value.is_boolean(),
                _ => true,
            }
    })
}

/// Whether `value` is what A2UI allows as a component's accessibility
/// attributes.
fn accessible(value: &Value) -> bool {
    value.as_object().is_some_and(|attributes| {
        attributes.iter().all(|(key, value)| match key.as_str() {
            "label" | "description" => well_shaped(value, Literal::Text),
            "live" => value.as_str().is_some_and(|live| LIVE.contains(&live)),
            "hidden" => well_shaped(value, Literal::Truth),
            _ => false,
        })
    })
}

/// Whether `value` is one of an input's checks: a condition that is a
/// binding or a call, and perhaps a message.
fn a_check(value: &Value) -> bool {
    value.as_object().is_some_and(|check| {
        check.contains_key("condition")
            && check.iter().all(|(key, value)| match key.as_str() {
                "condition" => bound_or_called(value),
                "message" => value.is_string(),
                _ => false,
            })
    })
}

/// The checks a component holds, which `keeps_to_the_catalog` has already
/// checked are each one.
fn checks(written: &Map<String, Value>) -> Vec<Check> {
    written
        .get("@checks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|check| Check {
            condition: check["condition"].clone(),
            message: check
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
        .collect()
}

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

/// How a Row or a Column places its children, as it writes it.
fn placing(written: &Map<String, Value>) -> Placing {
    Placing {
        justify: Justify::named(choice(written, "justify", "start")),
        align: Align::named(choice(written, "align", "stretch")),
    }
}

/// The weight a component gives, where a flexbox reads it. The page sets
/// it as the component's `flex`, which takes no negative number.
fn weight(written: &Map<String, Value>) -> Option<f64> {
    written
        .get("weight")
        .and_then(Value::as_f64)
        .filter(|weight| weight.is_finite() && *weight >= 0.0)
}

/// The children a layout component names.
fn children(written: &Map<String, Value>) -> Result<Children, Refusal> {
    match written.get("children") {
        Some(Value::Array(ids)) => ids
            .iter()
            .map(|id| id.as_str().map(str::to_string).ok_or(Refusal::Malformed))
            .collect::<Result<_, _>>()
            .map(Children::Listed),
        Some(Value::Object(template)) if template.len() == 2 => Ok(Children::Template {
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
    if !keeps_to_the_catalog(&kind, written) || !offers_its_choices(&kind, written) {
        return Err(Refusal::Malformed);
    }
    Ok(match kind.as_str() {
        "Column" => Component::Column(children(written)?, placing(written)),
        "Row" => Component::Row(children(written)?, placing(written)),
        "List" => Component::List {
            children: children(written)?,
            across: choice(written, "direction", "vertical") == "horizontal",
        },
        "Card" => Component::Card(text_at(written, "child")?),
        "Divider" => Component::Divider {
            down: choice(written, "axis", "horizontal") == "vertical",
        },
        "Text" => Component::Text {
            text: dynamic(written, "text", Literal::Text)?,
            caption: choice(written, "variant", "body") == "caption",
        },
        "Icon" => Component::Icon(dynamic(written, "name", Literal::Icon)?),
        "Image" => Component::Image {
            url: dynamic(written, "url", Literal::Text)?,
            description: optional(written, "description", Literal::Text)?,
        },
        "Video" => Component::Video {
            url: dynamic(written, "url", Literal::Text)?,
            poster: optional(written, "posterUrl", Literal::Text)?,
        },
        "AudioPlayer" => Component::AudioPlayer {
            url: dynamic(written, "url", Literal::Text)?,
            description: optional(written, "description", Literal::Text)?,
        },
        "Button" => {
            let action = written
                .get("action")
                .filter(|action| an_action(action))
                .ok_or(Refusal::Malformed)?;
            Component::Button {
                child: text_at(written, "child")?,
                variant: match choice(written, "variant", "default") {
                    "primary" => ButtonVariant::Primary,
                    "borderless" => ButtonVariant::Borderless,
                    _ => ButtonVariant::Default,
                },
                action: action.clone(),
                checks: checks(written),
            }
        }
        "TextField" => Component::TextField {
            label: dynamic(written, "label", Literal::Text)?,
            value: dynamic(written, "value", Literal::Text)?,
            placeholder: optional(written, "placeholder", Literal::Text)?,
            variant: match choice(written, "variant", "shortText") {
                "number" => TextVariant::Number,
                "obscured" => TextVariant::Obscured,
                _ => TextVariant::Text,
            },
            checks: checks(written),
        },
        "CheckBox" => Component::CheckBox {
            label: dynamic(written, "label", Literal::Text)?,
            value: dynamic(written, "value", Literal::Truth)?,
            checks: checks(written),
        },
        "ChoicePicker" => Component::ChoicePicker {
            label: optional(written, "label", Literal::Text)?,
            options: written
                .get("options")
                .and_then(Value::as_array)
                .ok_or(Refusal::Malformed)?
                .iter()
                .map(|option| {
                    let option = option
                        .as_object()
                        .filter(|option| option.len() == 2)
                        .ok_or(Refusal::Malformed)?;
                    Ok(Choice {
                        label: dynamic(option, "label", Literal::Text)?,
                        value: text_at(option, "value")?,
                    })
                })
                .collect::<Result<_, Refusal>>()?,
            value: dynamic(written, "value", Literal::Texts)?,
            several: choice(written, "variant", "mutuallyExclusive") == "multipleSelection",
            checks: checks(written),
        },
        "DateTimeInput" => {
            let enabled = |key| written.get(key).and_then(Value::as_bool);
            let time = enabled("enableTime").unwrap_or(false);
            Component::DateTimeInput {
                label: optional(written, "label", Literal::Text)?,
                value: dynamic(written, "value", Literal::Text)?,
                moment: Moment {
                    date: enabled("enableDate").unwrap_or(!time),
                    time,
                },
                checks: checks(written),
            }
        }
        "Slider" => {
            let number = |key| written.get(key).and_then(Value::as_f64);
            Component::Slider {
                label: optional(written, "label", Literal::Text)?,
                value: dynamic(written, "value", Literal::Number)?,
                range: Range {
                    min: number("min").unwrap_or(0.0),
                    max: number("max").ok_or(Refusal::Malformed)?,
                    steps: number("steps"),
                },
                checks: checks(written),
            }
        }
        "Tabs" => Component::Tabs(
            written
                .get("tabs")
                .and_then(Value::as_array)
                .filter(|tabs| !tabs.is_empty())
                .ok_or(Refusal::Malformed)?
                .iter()
                .map(|tab| {
                    let tab = tab
                        .as_object()
                        .filter(|tab| tab.len() == 2)
                        .ok_or(Refusal::Malformed)?;
                    Ok(Tab {
                        title: dynamic(tab, "title", Literal::Text)?,
                        child: text_at(tab, "child")?,
                    })
                })
                .collect::<Result<_, Refusal>>()?,
        ),
        "Modal" => Component::Modal {
            trigger: text_at(written, "trigger")?,
            content: text_at(written, "content")?,
        },
        _ => return Err(Refusal::Component(kind)),
    })
}

impl Component {
    /// The ids of the components this one draws inside itself.
    fn children(&self) -> Vec<&str> {
        match self {
            Component::Column(children, _)
            | Component::Row(children, _)
            | Component::List { children, .. } => children.ids(),
            Component::Card(child) | Component::Button { child, .. } => vec![child.as_str()],
            Component::Tabs(tabs) => tabs.iter().map(|tab| tab.child.as_str()).collect(),
            Component::Modal { trigger, content } => vec![trigger.as_str(), content.as_str()],
            Component::Divider { .. }
            | Component::Text { .. }
            | Component::Icon(_)
            | Component::Image { .. }
            | Component::Video { .. }
            | Component::AudioPlayer { .. }
            | Component::TextField { .. }
            | Component::CheckBox { .. }
            | Component::ChoicePicker { .. }
            | Component::DateTimeInput { .. }
            | Component::Slider { .. } => Vec::new(),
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
