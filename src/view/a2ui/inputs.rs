//! How a surface's inputs stand, as the lines of an answer that give them.

use serde_json::Value;

use super::bound::{json_of, Scope};
use super::drawn::ROOT;
use super::entered::bound_value;
use super::{Budget, Children, Component, Surface};

impl Surface {
    /// The line an answer gives each input the surface holds, in the order
    /// it lays them out, one for each item a list template draws. An input
    /// in a tab that is not showing or in a closed Modal has its line too,
    /// and one that binds no path has none.
    pub(crate) fn inputs(&self) -> Vec<String> {
        let budget = Budget::new();
        let mut lines = Vec::new();
        self.lay_out_inputs(ROOT, &Scope::root(&self.model, &budget), &mut lines);
        lines
    }

    /// The lines of the inputs the component `id` is or holds, drawn in
    /// `scope`, after `lines`.
    fn lay_out_inputs(&self, id: &str, scope: &Scope, lines: &mut Vec<String>) {
        let Some(component) = self.components.get(id) else {
            return;
        };
        if let Some(path) = bound_value(component).get("@path").and_then(Value::as_str) {
            lines.push(self.line(component, &scope.pointer(path), scope));
        }
        match component {
            Component::Column(children, _)
            | Component::Row(children, _)
            | Component::List { children, .. } => match children {
                Children::Listed(ids) => {
                    for child in ids {
                        self.lay_out_inputs(child, scope, lines);
                    }
                }
                Children::Template { component, path } => {
                    let list = self.model.pointer(&scope.pointer(path));
                    for item in 0..list.and_then(Value::as_array).map_or(0, Vec::len) {
                        self.lay_out_inputs(component, &scope.item(path, item), lines);
                    }
                }
            },
            _ => {
                for child in component.children() {
                    self.lay_out_inputs(child, scope, lines);
                }
            }
        }
    }

    /// The line for the input `component`, drawn in `scope` and bound to the
    /// JSON Pointer `pointer`. Its label is left out where working out the
    /// labels has cost all a drawing may, and its path still names it.
    fn line(&self, component: &Component, pointer: &str, scope: &Scope) -> String {
        let label = label(component)
            .map(|label| scope.text(label))
            .filter(|_| !scope.budget.spent())
            .unwrap_or_default();
        let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
        let path = if pointer.contains(['\n', '\r']) {
            Value::from(pointer).to_string()
        } else {
            pointer.to_string()
        };
        let value = json_of(self.model.pointer(pointer).unwrap_or(&Value::Null));
        if label.is_empty() {
            format!("- {path}: {value}")
        } else {
            format!("- {label} ({path}): {value}")
        }
    }
}

/// The label an input gives itself, as the surface writes it.
fn label(component: &Component) -> Option<&Value> {
    match component {
        Component::TextField { label, .. } | Component::CheckBox { label, .. } => Some(label),
        Component::ChoicePicker { label, .. }
        | Component::DateTimeInput { label, .. }
        | Component::Slider { label, .. } => label.as_ref(),
        _ => None,
    }
}
