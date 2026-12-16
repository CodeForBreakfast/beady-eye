//! What a press on a surface's Button does, by the convention's section 3:
//! answer the bead through bd's `human` commands, open a link, or nothing at
//! all while the Button's checks fail.
//!
//! `answer` is the mapping from an A2UI action message, the surface's inputs
//! and the reader's words to the write that answers the bead, and `sent` is
//! what a Send answers with no Button. They are all a viewer needs where its
//! renderer builds the message and reads the inputs itself. `Surface::press`
//! builds the message the way A2UI's renderer does, from the surface and its
//! data model, for a viewer that renders the surface on its own.

use std::ops::ControlFlow;

use serde_json::{json, Map, Value};

use super::bound::{text_of, Scope};
use super::drawn::ROOT;
use super::{Budget, Check, Children, Component, Pressable, Surface, VERSION};
use crate::collect::bd::Write;

/// The event name the convention reserves for dismissing the bead.
const DISMISS: &str = "beads.dismiss";

/// What starts the answer's last line, before the action message.
const ACTION_LINE: &str = "a2ui-action: ";

/// The function a Button calls to open a link, which writes nothing.
const OPEN_URL: &str = "openUrl";

/// What a press on a Button does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pressed {
    /// Answers the bead.
    Answers(Answer),
    /// Opens the link, and writes nothing.
    Opens(String),
    /// Does nothing, because the Button's checks fail. Holds the message of
    /// each check that fails, in the Button's order.
    Disabled(Vec<String>),
    /// Does nothing, because the surface has no such Button, or the Button
    /// calls a function that does nothing when pressed.
    Nothing,
}

/// The write that answers a bead, and what it is given: the respond write
/// with its answer, or the dismiss write with its reason, which is empty where
/// it has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Answer {
    pub(crate) write: Write,
    pub(crate) given: String,
}

/// The line above an answer's inputs, which take a line each.
const LAYOUT_HEADING: &str = "The layout as it stands:";

/// The line that stands in for every input's where they are too long to send.
pub(super) const TOO_LONG: &str = "(its values are too long to send)";

/// The most bytes a dismissal's reason may take. bd takes the reason only as
/// an argument, which Linux holds to 128 KiB with the zero byte that ends it.
const LONGEST_REASON: usize = 128 * 1024 - 1;

/// The line above the reader's own words in a Button's answer.
const WORDS_HEADING: &str = "The reader's words:";

/// The write a press on a Button answers a bead with, for the A2UI v1.0
/// action message `message`, written as JSON, over a surface whose inputs
/// stand as `inputs` gives them, a line each, where the reader typed `words`
/// into the question's own field. Nothing where `message` is not such a
/// message.
///
/// An event named `beads.dismiss` dismisses the bead, and its reason has no
/// action line. Where the inputs make that reason longer than bd can be given,
/// one line stands in for them all. Any other event responds.
pub(crate) fn answer(message: &str, inputs: &[String], words: &str) -> Option<Answer> {
    let read: Value = serde_json::from_str(message).ok()?;
    let action = &read["action"];
    let name = action["name"].as_str()?;
    let said = action["userMessage"]
        .as_str()
        .filter(|said| !said.trim().is_empty());
    let dismisses = name == DISMISS;
    let opening = if dismisses {
        said
    } else {
        Some(said.unwrap_or(name))
    };
    let words = words.trim_end();
    let typed = (!words.is_empty()).then_some([WORDS_HEADING, words]);
    let composed = |inputs: &[String]| {
        let mut lines: Vec<&str> = opening.into_iter().collect();
        lines.extend(layout(inputs));
        lines.extend(typed.into_iter().flatten());
        lines.join("\n")
    };
    let mut given = composed(inputs);
    let write = if dismisses {
        if given.len() > LONGEST_REASON && !inputs.is_empty() {
            given = composed(&[TOO_LONG.to_string()]);
        }
        Write::Dismiss
    } else {
        given.push_str(&format!("\n{ACTION_LINE}{message}"));
        Write::Respond
    };
    Some(Answer { write, given })
}

/// The plain-text response a Send answers a bead with, which chooses no
/// Button: the reader's own `words`, then `inputs`, a line each. Nothing
/// where there are neither. A last line that would read as an action message
/// is quoted.
pub(crate) fn sent(words: &str, inputs: &[String]) -> Option<String> {
    let words = words.trim_end();
    let mut lines: Vec<&str> = words.split('\n').filter(|_| !words.is_empty()).collect();
    lines.extend(layout(inputs));
    let last = lines.pop()?;
    let quoted = if last.starts_with(ACTION_LINE) {
        format!("> {last}")
    } else {
        last.to_string()
    };
    lines.push(&quoted);
    Some(lines.join("\n"))
}

/// `inputs` under their heading, or nothing where there are none.
fn layout(inputs: &[String]) -> impl Iterator<Item = &str> {
    (!inputs.is_empty())
        .then_some(LAYOUT_HEADING)
        .into_iter()
        .chain(inputs.iter().map(String::as_str))
}

/// What a Button's action does when pressed, by its kind alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Acts {
    /// Sends an event, which answers the bead.
    Answers,
    /// Calls `openUrl`, which opens a link and writes nothing.
    Opens,
    /// Calls any other function, which does nothing a reader can see.
    Nothing,
}

/// What the Button action `action` does when pressed.
pub(super) fn acts(action: &Value) -> Acts {
    match action.get("functionCall") {
        None => Acts::Answers,
        Some(call) if call["@call"] == OPEN_URL => Acts::Opens,
        Some(_) => Acts::Nothing,
    }
}

/// What a press on a Button sends, resolved in the scope it is drawn in.
pub(super) enum Sends {
    /// An event, with its `userMessage` where it gives one and its context.
    Event {
        said: Option<String>,
        context: Map<String, Value>,
    },
    /// A link to open.
    Link(String),
    Nothing,
}

/// What the Button action `action` sends when pressed in `scope`, spending
/// what resolving it costs.
pub(super) fn sends(action: &Value, scope: &Scope) -> Sends {
    match acts(action) {
        Acts::Answers => {
            let event = &action["event"];
            Sends::Event {
                said: event.get("userMessage").map(|said| scope.text(said)),
                context: event["context"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(key, value)| (key.clone(), scope.resolve(value)))
                    .collect(),
            }
        }
        Acts::Opens => Sends::Link(scope.text(&action["functionCall"]["args"]["url"])),
        Acts::Nothing => Sends::Nothing,
    }
}

/// The message of each of `checks` that fails in `scope`, in their order,
/// as A2UI's renderer picks it. A check whose result is only a warning or a
/// note does not fail. A check that says nothing fails with an empty
/// message. Once the drawing has nothing left to spend, no check is read.
pub(super) fn failing(checks: &[Check], scope: &Scope) -> Vec<String> {
    checks
        .iter()
        .take_while(|_| !scope.budget.spent())
        .filter_map(|check| {
            let result = scope.resolve(&check.condition);
            let fails = !holds(&result) && !only_advises(&result) && !scope.budget.spent();
            fails.then(|| said_for(check, &result, scope.budget))
        })
        .collect()
}

/// A check's `result` as the renderer reads one: a validation result, which
/// is an object saying whether it is valid.
fn validation_result(result: &Value) -> Option<&Map<String, Value>> {
    result
        .as_object()
        .filter(|result| result.contains_key("valid"))
}

/// Whether a check whose condition gave `result` holds, as A2UI's renderer
/// reads one: by the truth JavaScript gives a value, which for a validation
/// result is the truth of its `valid`.
fn holds(result: &Value) -> bool {
    let given = validation_result(result).map_or(result, |result| &result["valid"]);
    match given {
        Value::Null => false,
        Value::Bool(truth) => *truth,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Whether a check's `result` is a warning or a note, which A2UI's renderer
/// neither disables a Button for nor says.
fn only_advises(result: &Value) -> bool {
    validation_result(result)
        .and_then(|result| result.get("severity"))
        .is_some_and(|severity| severity == "warning" || severity == "info")
}

/// What `check` says where it fails with `result`. A check that reads a
/// result from the data model says that result's message before its own,
/// since the result carries the finding. A check that calls a function says
/// its own message before the function's. The check's own message is paid
/// for from `budget`, and the result's was paid for as it was resolved.
fn said_for(check: &Check, result: &Value, budget: &Budget) -> String {
    let found = || {
        validation_result(result)
            .and_then(|result| result.get("message"))
            .filter(|message| !message.is_null())
            .map(string_of)
    };
    let own = || {
        check
            .message
            .as_deref()
            .filter(|message| budget.spend_on(message))
            .map(str::to_string)
    };
    let reads_a_result = check.condition.get("@path").is_some_and(Value::is_string)
        && check.condition.get("@call").is_none();
    if reads_a_result {
        found().or_else(own)
    } else {
        own().or_else(found)
    }
    .unwrap_or_default()
}

/// `value` as JavaScript's `String` writes it, which is what A2UI's renderer
/// makes of a result's message that is not text: a list's items joined by
/// commas, with nothing for a null.
fn string_of(value: &Value) -> String {
    match value {
        Value::Array(items) => items
            .iter()
            .map(|item| {
                if item.is_null() {
                    String::new()
                } else {
                    string_of(item)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
        Value::Null => "null".to_string(),
        _ => text_of(value),
    }
}

/// Whether a press on a Button whose action is `action` answers the bead,
/// rather than dismiss it or write nothing.
fn responds(action: &Value) -> bool {
    acts(action) == Acts::Answers && action["event"]["name"] != DISMISS
}

impl Surface {
    /// Whether the surface lays out a Button that answers the bead, so that
    /// a viewer drawing it offers no answer of its own. A Button its checks
    /// disable counts, because what it asks for first is the writer's call.
    pub(crate) fn answers_for_itself(&self) -> bool {
        let budget = Budget::new();
        let found = self.lay_out(
            ROOT,
            &Scope::root(&self.model, &budget),
            &mut |component, _| match component {
                Component::Button { action, .. } if responds(action) => ControlFlow::Break(()),
                _ => ControlFlow::Continue(()),
            },
        );
        found.is_break()
    }

    /// What pressing the Button `button` does, at the time `at`, given as an
    /// ISO 8601 timestamp, where the reader has typed `words` into the
    /// question's own field. The words go nowhere where the surface answers
    /// for itself, because the window then draws no such field.
    pub(crate) fn press(&self, button: &Pressable, at: &str, words: &str) -> Pressed {
        let budget = Budget::new();
        let root = Scope::root(&self.model, &budget);
        let (Some(Component::Button { action, checks, .. }), Some(scope)) = (
            self.components.get(&button.id),
            self.scope_of(ROOT, root, &button.id, &button.at),
        ) else {
            return Pressed::Nothing;
        };
        let failing = failing(checks, &scope);
        if !failing.is_empty() {
            return Pressed::Disabled(failing);
        }
        let sends = sends(action, &scope);
        if budget.refusal().is_some() {
            return Pressed::Nothing;
        }
        let (said, context) = match sends {
            Sends::Link(url) => return Pressed::Opens(url),
            Sends::Nothing => return Pressed::Nothing,
            Sends::Event { said, context } => (said, context),
        };
        let mut sent = Map::new();
        sent.insert("name".into(), action["event"]["name"].clone());
        sent.insert("surfaceId".into(), json!(self.id));
        sent.insert("sourceComponentId".into(), json!(button.id));
        sent.insert("timestamp".into(), json!(at));
        // A2UI's renderer leaves out a userMessage that resolves to nothing.
        if let Some(said) = said.filter(|said| !said.is_empty()) {
            sent.insert("userMessage".into(), json!(said));
        }
        sent.insert("context".into(), Value::Object(context));
        let message = json!({ "version": VERSION, "action": sent }).to_string();
        let words = if self.answers_for_itself() { "" } else { words };
        answer(&message, &self.inputs(), words).map_or(Pressed::Nothing, Pressed::Answers)
    }

    /// The scope the component `button` is drawn in at the place `at`, found
    /// by following it down from `id` drawn in `scope`.
    pub(super) fn scope_of<'a>(
        &'a self,
        id: &str,
        scope: Scope<'a>,
        button: &str,
        at: &[usize],
    ) -> Option<Scope<'a>> {
        let component = self.components.get(id)?;
        if at.is_empty() && id == button {
            return Some(scope);
        }
        match component {
            Component::Card(child) | Component::Button { child, .. } => {
                self.scope_of(child, scope, button, at)
            }
            Component::Column(children, _)
            | Component::Row(children, _)
            | Component::List { children, .. } => {
                let (&child, rest) = at.split_first()?;
                match children {
                    Children::Listed(ids) => self.scope_of(ids.get(child)?, scope, button, rest),
                    Children::Template { component, path } => {
                        let count = scope.at(path).and_then(Value::as_array).map_or(0, Vec::len);
                        if child >= count {
                            return None;
                        }
                        self.scope_of(component, scope.item(path, child), button, rest)
                    }
                }
            }
            Component::Tabs(tabs) => {
                let (&tab, rest) = at.split_first()?;
                self.scope_of(&tabs.get(tab)?.child, scope, button, rest)
            }
            Component::Modal { trigger, content } => match at.split_first()? {
                (0, rest) => self.scope_of(trigger, scope, button, rest),
                (1, rest) => self.scope_of(content, scope, button, rest),
                _ => None,
            },
            _ => None,
        }
    }
}
