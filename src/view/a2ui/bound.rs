//! What a dynamic value resolves to: a literal as it stands, a data binding
//! read from the surface's data model, or a function call evaluated as the
//! basic catalog defines it.

use serde_json::Value;

use super::format;
use super::template::{self, Piece};

/// The most fraction digits a number is written with, which is the most
/// `Intl.NumberFormat` takes. A surface asking for more gets this many.
const MOST_DECIMALS: usize = 100;

/// Where a value is resolved: the surface's data model, and the item of a
/// list template it is drawn for, where it is drawn for one.
#[derive(Debug, Clone)]
pub(super) struct Scope<'a> {
    pub(super) model: &'a Value,
    /// The JSON Pointer a relative path starts from: the item's own, inside a
    /// list template, and the data model's root outside one.
    pub(super) base: String,
    /// Which item of the nearest list template this is, counted from 0.
    pub(super) index: Option<usize>,
}

impl<'a> Scope<'a> {
    pub(super) fn root(model: &'a Value) -> Self {
        Scope {
            model,
            base: String::new(),
            index: None,
        }
    }

    /// The scope of item `index` of the array at `path`.
    pub(super) fn item(&self, path: &str, index: usize) -> Self {
        Scope {
            model: self.model,
            base: format!("{}/{index}", self.pointer(path)),
            index: Some(index),
        }
    }

    /// The JSON Pointer `path` names from here.
    pub(super) fn pointer(&self, path: &str) -> String {
        if path.starts_with('/') {
            path.to_string()
        } else if path.is_empty() {
            self.base.clone()
        } else {
            format!("{}/{path}", self.base)
        }
    }

    /// What the data model holds at `path`, or null where it holds nothing.
    pub(super) fn at(&self, path: &str) -> Value {
        self.model
            .pointer(&self.pointer(path))
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// What `value` resolves to here.
    pub(super) fn resolve(&self, value: &Value) -> Value {
        let Value::Object(fields) = value else {
            return value.clone();
        };
        if let Some(path) = fields.get("@path").and_then(Value::as_str) {
            return self.at(path);
        }
        if let Some(name) = fields.get("@call").and_then(Value::as_str) {
            let args = fields.get("args").cloned().unwrap_or(Value::Null);
            return self.call(name, &args);
        }
        value.clone()
    }

    /// `value` resolved here, as the text a component shows for it.
    pub(super) fn text(&self, value: &Value) -> String {
        text_of(&self.resolve(value))
    }

    /// The function `name` called with `args`, as the basic catalog defines
    /// it. Nothing for the functions the terminal never calls: a check
    /// guards a press, and the terminal presses nothing, and `openUrl` is a
    /// press's own.
    fn call(&self, name: &str, args: &Value) -> Value {
        let arg = |key: &str| self.resolve(args.get(key).unwrap_or(&Value::Null));
        let number_arg = |key: &str| number_of(&arg(key));
        let digits = |key: &str| {
            number_arg(key)
                .filter(|n| *n >= 0.0)
                .map(|n| (n as usize).min(MOST_DECIMALS))
        };
        let grouping = || arg("grouping").as_bool().unwrap_or(true);
        match name {
            "formatString" => Value::String(self.format_string(&arg("value"))),
            "formatNumber" => number_arg("value").map_or(Value::Null, |value| {
                Value::String(format::number(value, digits("decimals"), grouping()))
            }),
            "formatCurrency" => number_arg("value").map_or(Value::Null, |value| {
                Value::String(format::currency(
                    value,
                    &text_of(&arg("currency")),
                    digits("decimals"),
                    grouping(),
                ))
            }),
            "formatDate" => {
                let value = arg("value");
                let moment = match &value {
                    Value::String(written) => format::moment(written),
                    _ => None,
                };
                match moment {
                    Some(moment) => Value::String(format::date(moment, &text_of(&arg("format")))),
                    None => Value::String(text_of(&value)),
                }
            }
            "pluralize" => {
                let category = number_arg("value").map_or("other", format::plural_category);
                match arg(category) {
                    Value::Null => arg("other"),
                    chosen => chosen,
                }
            }
            "@index" => Value::from(self.index.unwrap_or(0) as f64 + number_arg("offset").unwrap_or(0.0)),
            _ => Value::Null,
        }
    }

    /// A `formatString` template with each expression in it resolved.
    fn format_string(&self, template: &Value) -> String {
        let Value::String(written) = template else {
            return text_of(template);
        };
        template::pieces(written)
            .into_iter()
            .map(|piece| match piece {
                Piece::Text(text) => text,
                Piece::Expression(expression) => self.text(&expression),
            })
            .collect()
    }
}

/// The text a resolved value shows as, which is what JavaScript makes of it:
/// nothing for null, a whole number without a fraction, and JSON for an
/// array or an object.
pub(super) fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Bool(truth) => truth.to_string(),
        Value::Number(number) => match number.as_f64() {
            Some(value) if value.fract() == 0.0 && value.abs() < 1e21 => format!("{value:.0}"),
            Some(value) => value.to_string(),
            None => number.to_string(),
        },
        Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

/// The number a resolved value holds, where it holds one.
fn number_of(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    #[test]
    fn a_relative_path_inside_a_list_template_reads_the_item() {
        let model = json!({"tenders": [{"name": "Gull Rock"}, {"name": "Saltmarsh"}]});
        let scope = Scope::root(&model).item("/tenders", 1);
        assert_eq!(scope.text(&json!({"@path": "name"})), "Saltmarsh");
        assert_eq!(
            scope.text(&json!({"@call": "@index", "args": {"offset": 1}})),
            "2"
        );
    }

    #[test]
    fn a_path_nothing_has_written_shows_nothing() {
        let model = json!({});
        assert_eq!(Scope::root(&model).text(&json!({"@path": "/absent"})), "");
    }

    #[test]
    fn a_number_shows_as_javascript_shows_it() {
        assert_eq!(text_of(&json!(2)), "2");
        assert_eq!(text_of(&json!(2.0)), "2");
        assert_eq!(text_of(&json!(3850.5)), "3850.5");
    }

    #[test]
    fn a_count_without_its_own_category_falls_back_to_other() {
        let model = json!({"n": 0});
        let said = Scope::root(&model).text(
            &json!({"@call": "pluralize", "args": {"value": {"@path": "/n"}, "one": "one berth", "other": "berths"}}),
        );
        assert_eq!(said, "berths");
    }

    #[test]
    fn a_date_that_does_not_read_is_shown_as_written() {
        let model = json!({});
        let said = Scope::root(&model).text(
            &json!({"@call": "formatDate", "args": {"value": "next Tuesday", "format": "d MMMM"}}),
        );
        assert_eq!(said, "next Tuesday");
    }
}
