//! How a surface's inputs stand, as the lines of an answer that give them.

use std::ops::ControlFlow;

use serde_json::Value;

use super::bound::{json_of, Scope};
use super::drawn::ROOT;
use super::entered::bound_value;
use super::press::TOO_LONG;
use super::{Budget, Children, Component, Surface};

/// The most bytes an answer may give a surface's inputs. A surface can bind
/// one long value to thousands of inputs, each of which writes it out.
/// `web/src/surface.js` holds the page to the same.
pub(crate) const MOST_GIVEN: usize = 1024 * 1024;

/// The lines given so far, and how many more bytes they may take.
struct Lines {
    given: Vec<String>,
    left: usize,
}

impl Lines {
    /// Give `line` as well, or stop where it takes more than is left.
    fn give(&mut self, line: String) -> ControlFlow<()> {
        let Some(left) = self.left.checked_sub(line.len()) else {
            return ControlFlow::Break(());
        };
        self.left = left;
        self.given.push(line);
        ControlFlow::Continue(())
    }
}

impl Surface {
    /// The line an answer gives each input the surface holds, in the order
    /// it lays them out, one for each item a list template draws. An input
    /// in a tab that is not showing or in a closed Modal has its line too,
    /// and one that binds no path has none. Where the lines
    /// take more than `MOST_GIVEN`, `TOO_LONG` stands in for them all.
    pub(crate) fn inputs(&self) -> Vec<String> {
        let budget = Budget::new();
        let mut lines = Lines {
            given: Vec::new(),
            left: MOST_GIVEN,
        };
        let given = self.lay_out(
            ROOT,
            &Scope::root(&self.model, &budget),
            &mut |component, scope| match bound_value(component)
                .get("@path")
                .and_then(Value::as_str)
            {
                Some(path) => lines.give(self.line(component, &scope.pointer(path), scope)),
                None => ControlFlow::Continue(()),
            },
        );
        match given {
            ControlFlow::Continue(()) => lines.given,
            ControlFlow::Break(()) => vec![TOO_LONG.to_string()],
        }
    }

    /// Visit the component `id`, drawn in `scope`, and every one it holds, in
    /// the order the surface lays them out, once for each item a list
    /// template draws, until `visit` breaks off. One in a tab that is not
    /// showing or in a closed Modal is visited too.
    pub(super) fn lay_out(
        &self,
        id: &str,
        scope: &Scope,
        visit: &mut dyn FnMut(&Component, &Scope) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let Some(component) = self.components.get(id) else {
            return ControlFlow::Continue(());
        };
        visit(component, scope)?;
        match component {
            Component::Column(children, _)
            | Component::Row(children, _)
            | Component::List { children, .. } => match children {
                Children::Listed(ids) => {
                    for child in ids {
                        self.lay_out(child, scope, visit)?;
                    }
                }
                Children::Template { component, path } => {
                    let list = self.model.pointer(&scope.pointer(path));
                    for item in 0..list.and_then(Value::as_array).map_or(0, Vec::len) {
                        self.lay_out(component, &scope.item(path, item), visit)?;
                    }
                }
            },
            _ => {
                for child in component.children() {
                    self.lay_out(child, scope, visit)?;
                }
            }
        }
        ControlFlow::Continue(())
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
