//! What a press on a surface's Button does, by the convention's section 3:
//! answer the bead through bd's `human` commands, open a link, or nothing at
//! all while the Button's checks fail.
//!
//! `answer` is the mapping from an A2UI action message to the write that
//! answers the bead, and is all a viewer needs where its renderer builds the
//! message itself. `Surface::press` builds the message the way A2UI's
//! renderer does, from the surface and its data model, for a viewer that
//! renders the surface on its own.

use serde_json::{json, Map, Value};

use super::bound::{truth_of, Scope};
use super::drawn::ROOT;
use super::{Budget, Children, Component, Surface, VERSION};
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

/// The write that answers a bead for the A2UI v1.0 action message `message`.
/// An event named `beads.dismiss` dismisses the bead, with the event's
/// `userMessage` as the reason. Any other responds, with the message's
/// `userMessage`, or its name where it has none, over a last line carrying
/// the message itself.
pub(crate) fn answer(message: &Value) -> Answer {
    let action = &message["action"];
    let name = action["name"].as_str().unwrap_or_default();
    let said = action["userMessage"].as_str();
    if name == DISMISS {
        return Answer {
            write: Write::Dismiss,
            given: said.unwrap_or_default().to_string(),
        };
    }
    Answer {
        write: Write::Respond,
        given: format!("{}\n{ACTION_LINE}{message}", said.unwrap_or(name)),
    }
}

impl Surface {
    /// What pressing the Button `button` does, at the time `at`, given as an
    /// ISO 8601 timestamp. `item` picks which of its instances inside the
    /// nearest list template, counted from 0.
    pub(crate) fn press(&self, button: &str, item: Option<usize>, at: &str) -> Pressed {
        let budget = Budget::new();
        let root = Scope::root(&self.model, &budget);
        let (Some(Component::Button { action, checks, .. }), Some(scope)) = (
            self.components.get(button),
            self.scope_of(ROOT, &root, button, item),
        ) else {
            return Pressed::Nothing;
        };
        let failing: Vec<String> = checks
            .iter()
            .filter(|check| !truth_of(&scope.resolve(&check.condition)))
            .map(|check| check.message.clone().unwrap_or_default())
            .collect();
        if !failing.is_empty() {
            return Pressed::Disabled(failing);
        }
        if let Some(call) = action.get("functionCall") {
            return match call["@call"].as_str() {
                Some(OPEN_URL) => Pressed::Opens(scope.text(&call["args"]["url"])),
                _ => Pressed::Nothing,
            };
        }
        let event = &action["event"];
        let mut sent = Map::new();
        sent.insert("name".into(), event["name"].clone());
        sent.insert("surfaceId".into(), json!(self.id));
        sent.insert("sourceComponentId".into(), json!(button));
        sent.insert("timestamp".into(), json!(at));
        if let Some(said) = event.get("userMessage") {
            sent.insert("userMessage".into(), json!(scope.text(said)));
        }
        let context: Map<String, Value> = event["context"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.clone(), scope.resolve(value)))
            .collect();
        sent.insert("context".into(), Value::Object(context));
        Pressed::Answers(answer(&json!({ "version": VERSION, "action": sent })))
    }

    /// The scope the component `button` is drawn in as instance `item` of
    /// the nearest list template, found by walking down from `id` drawn in
    /// `scope`.
    fn scope_of<'a>(
        &'a self,
        id: &str,
        scope: &Scope<'a>,
        button: &str,
        item: Option<usize>,
    ) -> Option<Scope<'a>> {
        if id == button && scope.index == item {
            return Some(scope.clone());
        }
        let children = match self.components.get(id)? {
            Component::Column(children)
            | Component::Row(children)
            | Component::List { children, .. } => children,
            Component::Card(child) | Component::Button { child, .. } => {
                return self.scope_of(child, scope, button, item);
            }
            _ => return None,
        };
        match children {
            Children::Listed(ids) => ids
                .iter()
                .find_map(|child| self.scope_of(child, scope, button, item)),
            Children::Template { component, path } => {
                let count = scope.at(path).and_then(Value::as_array).map_or(0, Vec::len);
                (0..count).find_map(|index| {
                    self.scope_of(component, &scope.item(path, index), button, item)
                })
            }
        }
    }
}
