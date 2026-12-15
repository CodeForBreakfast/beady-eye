//! What a dynamic value resolves to: a literal as it stands, a data binding
//! read from the surface's data model, or a function call evaluated as the
//! basic catalog defines it.

use regex_lite::RegexBuilder;
use serde_json::{json, Map, Value};

use super::format;
use super::pattern;
use super::template::{self, Piece};
use super::{a_basic_function, bound_or_called, Budget, Refusal, BYTES_A_UNIT};

/// The most fraction digits a number is written with, which is the most
/// `Intl.NumberFormat` takes. A surface asking for more gets this many.
const MOST_DECIMALS: usize = 100;

/// The deepest a `formatString` template read from the data model may expand
/// another. A template that names itself would expand for ever, so past this
/// the surface is too large to draw.
pub(super) const MOST_EXPANDED: usize = 16;

/// The longest pattern `regex` takes, in code points, as A2UI sets it. A
/// longer one is rejected, and matches nothing.
const LONGEST_PATTERN: usize = 256;

/// The most bytes a pattern may compile to. A short pattern can repeat a
/// repetition into far more than its length, and matching costs what it
/// compiles to times the value's length, so past this it matches nothing.
const LARGEST_COMPILED_PATTERN: usize = 4 * 1024;

/// What `email` takes for an address: one `@` between a name and a domain
/// with a dot in it, and no space anywhere.
const ADDRESS: &str = r"^[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}$";

/// The most characters a value matched against a pattern may hold, as
/// A2UI allows.
const LONGEST_MATCHED_VALUE: usize = 4_096;

/// The JSON Pointer A2UI's renderer reads and writes `path` at from `base`:
/// itself where it is absolute, and under `base` where it is relative. `.`
/// names `base` itself, and an empty segment names nothing, so `/rows/` is
/// `/rows`.
pub(super) fn pointer(base: &str, path: &str) -> String {
    let joined = if path.starts_with('/') {
        path.to_string()
    } else if path.is_empty() || path == "." {
        base.to_string()
    } else {
        format!("{base}/{path}")
    };
    joined
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| format!("/{segment}"))
        .collect()
}

/// Where a value is resolved: the surface's data model, and the item of a
/// list template it is drawn for, where it is drawn for one.
#[derive(Debug, Clone)]
pub(super) struct Scope<'a> {
    pub(super) model: &'a Value,
    /// What the drawing has left to spend, which resolving a value spends.
    pub(super) budget: &'a Budget,
    /// How many `formatString` templates this value is expanded inside.
    expanded: usize,
    /// The JSON Pointer a relative path starts from: the item's own, inside a
    /// list template, and the data model's root outside one.
    pub(super) base: String,
    /// Which item of each list template around this one it is, outermost
    /// first, each counted from 0.
    pub(super) items: Vec<usize>,
}

impl<'a> Scope<'a> {
    pub(super) fn root(model: &'a Value, budget: &'a Budget) -> Self {
        Scope {
            model,
            budget,
            expanded: 0,
            base: String::new(),
            items: Vec::new(),
        }
    }

    /// Which item of the nearest list template this is, counted from 0.
    pub(super) fn index(&self) -> Option<usize> {
        self.items.last().copied()
    }

    /// The scope of item `index` of the array at `path`.
    pub(super) fn item(&self, path: &str, index: usize) -> Self {
        self.budget.spend(self.cost_of_following(path));
        let mut items = self.items.clone();
        items.push(index);
        Scope {
            base: format!("{}/{index}", self.pointer(path)),
            items,
            ..self.clone()
        }
    }

    /// The JSON Pointer `path` names from here.
    pub(super) fn pointer(&self, path: &str) -> String {
        pointer(&self.base, path)
    }

    /// What the data model holds at `path`, where it holds anything.
    pub(super) fn at(&self, path: &str) -> Option<&'a Value> {
        if !self.budget.spend(self.cost_of_following(path)) {
            return None;
        }
        self.model.pointer(&self.pointer(path))
    }

    /// What following `path` from here costs, before the pointer it names
    /// is made: its text and the item's own pointer, as text is paid for.
    fn cost_of_following(&self, path: &str) -> usize {
        1 + (self.base.len() + path.len()) / BYTES_A_UNIT
    }

    /// What `value` resolves to here. Null once the drawing has nothing left
    /// to spend.
    pub(super) fn resolve(&self, value: &Value) -> Value {
        if !self.budget.spend(1) {
            return Value::Null;
        }
        if let Value::Object(fields) = value {
            if let Some(path) = fields.get("@path").and_then(Value::as_str) {
                return self.paid_for(self.at(path));
            }
            if let Some(name) = fields.get("@call").and_then(Value::as_str) {
                return self.call(name, fields.get("args").unwrap_or(&Value::Null));
            }
        }
        self.paid_for(Some(value))
    }

    /// A copy of `value`, paid for by its size, so a surface that binds a
    /// large part of its data model in every item of a list pays for each
    /// copy. Null where there is none, or nothing left to pay with.
    fn paid_for(&self, value: Option<&Value>) -> Value {
        match value {
            Some(value) if self.budget.spend_on_value(value) => value.clone(),
            _ => Value::Null,
        }
    }

    /// `value` resolved here, as the text a component shows for it.
    pub(super) fn text(&self, value: &Value) -> String {
        text_of(&self.resolve(value))
    }

    /// The function `name` called with `args`, as the basic catalog defines
    /// it. Nothing for `openUrl`, which a press on a Button makes itself, and
    /// no value resolves.
    ///
    /// Every argument is resolved before the call, each of the values `and`
    /// and `or` are given included, as A2UI's reference renderer resolves
    /// them, so one the function does not need still stops the drawing
    /// where it cannot be resolved. Their resolving stops once the drawing
    /// has run out, since nothing it resolves after is drawn.
    fn call(&self, name: &str, args: &Value) -> Value {
        let given_truths = matches!(name, "and" | "or");
        let resolved: Map<String, Value> = args
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, value)| {
                let value = match value {
                    Value::Array(values) if given_truths && key == "values" => Value::Array(
                        values
                            .iter()
                            .map_while(|value| (!self.budget.spent()).then(|| self.resolve(value)))
                            .collect(),
                    ),
                    _ => self.resolve(value),
                };
                (key.clone(), value)
            })
            .collect();
        let arg = |key: &str| resolved.get(key).cloned().unwrap_or(Value::Null);
        let number_arg = |key: &str| number_of(&arg(key));
        let digits = |key: &str| {
            number_arg(key)
                .filter(|n| *n >= 0.0)
                .map(|n| (n as usize).min(MOST_DECIMALS))
        };
        let grouping = || resolved.get("grouping").is_none_or(truth_of);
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
            "required" => {
                validation((!present(&arg("value"))).then(|| "This field is required.".to_string()))
            }
            "length" => {
                let length = match arg("value") {
                    Value::String(text) => text.encode_utf16().count(),
                    Value::Array(items) => items.len(),
                    _ => 0,
                };
                validation(out_of_range(
                    length as f64,
                    number_arg("min"),
                    number_arg("max"),
                    "length",
                ))
            }
            "numeric" => {
                let value = javascript_number(&arg("value"));
                validation(if value.is_nan() {
                    Some("Value must be a valid number.".to_string())
                } else {
                    out_of_range(value, number_arg("min"), number_arg("max"), "value")
                })
            }
            "regex" => {
                let value = text_of(&arg("value"));
                validation(if value.chars().count() > LONGEST_MATCHED_VALUE {
                    Some("Value exceeds the maximum length for pattern matching.".to_string())
                } else if self.matches(&value, &text_of(&arg("pattern"))) {
                    None
                } else {
                    Some("Value does not match required pattern.".to_string())
                })
            }
            "email" => match arg("value") {
                Value::String(address) if self.matches(&address, ADDRESS) => validation(None),
                _ => json!({
                    "valid": false,
                    "code": "INVALID_EMAIL",
                    "severity": "error",
                    "message": "Please enter a valid email address (e.g. user@example.com).",
                }),
            },
            "not" => Value::Bool(!truth_of(&arg("value"))),
            "and" => Value::Bool(truths(&resolved).all(|truth| truth)),
            "or" => Value::Bool(truths(&resolved).any(|truth| truth)),
            "@index" => match self.index() {
                Some(index) => Value::from(index as f64 + number_arg("offset").unwrap_or(0.0)),
                None => {
                    self.budget.refuse(Refusal::Malformed);
                    Value::Null
                }
            },
            // A template from the data model can call what reading the
            // surface could not see.
            undocumented if !a_basic_function(undocumented) => {
                self.budget
                    .refuse(Refusal::AgentFunction(undocumented.to_string()));
                Value::Null
            }
            _ => Value::Null,
        }
    }

    /// Whether `value` holds a match for `pattern`, read as A2UI's regex
    /// dialect, as `pattern::written` says. A pattern longer than A2UI
    /// allows, one `regex-lite` cannot match alike, or one that does not
    /// compile within `LARGEST_COMPILED_PATTERN`, matches nothing. Each match is paid for as though the pattern compiled to the
    /// most it may, times every byte of the value, which bounds what
    /// compiling and matching cost.
    fn matches(&self, value: &str, pattern: &str) -> bool {
        let cost = 1 + LARGEST_COMPILED_PATTERN.saturating_mul(1 + value.len()) / BYTES_A_UNIT;
        if pattern.chars().count() > LONGEST_PATTERN || !self.budget.spend(cost) {
            return false;
        }
        self.budget
            .patterns
            .borrow_mut()
            .entry(pattern.to_string())
            .or_insert_with(|| {
                pattern::written(pattern).and_then(|written| {
                    RegexBuilder::new(&written)
                        .size_limit(LARGEST_COMPILED_PATTERN)
                        .build()
                        .ok()
                })
            })
            .as_ref()
            .is_some_and(|regex| regex.is_match(value))
    }

    /// A `formatString` template with each expression in it resolved.
    ///
    /// The template can come from the data model, and an expression in it
    /// can call `formatString` on another, so how deep templates expand one
    /// another is counted, and each template read and the text it makes are
    /// paid for. Reading the surface could not check a template from the
    /// data model, so each is checked here, and one that does not read, or
    /// holds an expression not written as the catalog defines, stops the
    /// drawing.
    fn format_string(&self, template: &Value) -> String {
        let Value::String(written) = template else {
            return text_of(template);
        };
        if self.expanded >= MOST_EXPANDED {
            self.budget.exhaust();
            return String::new();
        }
        if !self.budget.spend_on(written) {
            return String::new();
        }
        let inside = Scope {
            expanded: self.expanded + 1,
            ..self.clone()
        };
        let pieces = match template::pieces(written) {
            Ok(pieces) => pieces,
            Err(refusal) => {
                self.budget.refuse(refusal);
                return String::new();
            }
        };
        let mut said = String::new();
        for piece in pieces {
            let text = match piece {
                Piece::Text(text) => text,
                Piece::Expression(expression)
                    if !expression.is_object() || bound_or_called(&expression) =>
                {
                    inside.text(&expression)
                }
                Piece::Expression(_) => {
                    self.budget.refuse(Refusal::Malformed);
                    return String::new();
                }
            };
            if !self.budget.spend_on(&text) {
                return String::new();
            }
            said.push_str(&text);
        }
        said
    }
}

/// Whether `value` holds anything, which `required` asks: not null, and not
/// an empty string or list.
fn present(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        _ => true,
    }
}

/// A validation function's result: valid where nothing is `wrong`, and
/// otherwise not, with what is wrong as its message.
fn validation(wrong: Option<String>) -> Value {
    match wrong {
        None => json!({"valid": true}),
        Some(message) => json!({"valid": false, "message": message}),
    }
}

/// What is wrong with `value`'s `what` where it lies below `min` or above
/// `max`, either of which may be left open, with `min` checked first.
fn out_of_range(value: f64, min: Option<f64>, max: Option<f64>, what: &str) -> Option<String> {
    let bound = |bound: f64| text_of(&Value::from(bound));
    match (min, max) {
        (Some(min), _) if value < min => Some(format!("Minimum {what} is {}.", bound(min))),
        (_, Some(max)) if value > max => Some(format!("Maximum {what} is {}.", bound(max))),
        _ => None,
    }
}

/// The number JavaScript's `Number` makes of a resolved value, which is
/// NaN where it makes none. Null stands for a binding to nothing, which
/// JavaScript reads as `undefined`.
fn javascript_number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::Bool(truth) => f64::from(u8::from(*truth)),
        Value::String(text) => number_written(text),
        _ => f64::NAN,
    }
}

/// Whether JavaScript's `trim` and `\s` take `c` as white space: Unicode's
/// white space but the next-line control, and the byte order mark.
pub(super) fn a_javascript_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}'
}

/// The number JavaScript reads `text` as: nothing but white space is zero,
/// a `0x`, `0o` or `0b` prefix gives the base of the digits after it, and
/// `Infinity` is written out.
fn number_written(text: &str) -> f64 {
    let text = text.trim_matches(a_javascript_space);
    if text.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        let digits = text
            .strip_prefix(prefix)
            .or_else(|| text.strip_prefix(prefix.to_uppercase().as_str()));
        if let Some(digits) = digits {
            return if digits.is_empty() {
                f64::NAN
            } else {
                digits
                    .chars()
                    .try_fold(0.0, |number, c| {
                        Some(number * f64::from(radix) + f64::from(c.to_digit(radix)?))
                    })
                    .unwrap_or(f64::NAN)
            };
        }
    }
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if unsigned == "Infinity" {
        return if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    if !unsigned
        .bytes()
        .all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b))
    {
        return f64::NAN;
    }
    text.parse().unwrap_or(f64::NAN)
}

/// Whether each of the resolved `values` a logic function is given holds.
fn truths(args: &Map<String, Value>) -> impl Iterator<Item = bool> + '_ {
    args.get("values")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(truth_of)
}

/// Whether a resolved value holds, as A2UI's reference renderer reads a
/// truth: true, a check's result that is valid, the text `true` in any
/// case, or a number other than zero.
pub(super) fn truth_of(value: &Value) -> bool {
    match value {
        Value::Bool(truth) => *truth,
        Value::Object(result) => result.get("valid") == Some(&Value::Bool(true)),
        Value::String(text) => text.to_lowercase() == "true",
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        _ => false,
    }
}

/// The text a resolved value shows as, which is what JavaScript makes of it:
/// nothing for null, a number as JavaScript writes it, and JSON for an
/// array or an object.
pub(super) fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        _ => json_of(value),
    }
}

/// `value` written as JSON, as JavaScript's `JSON.stringify` writes it but
/// with an object's keys in alphabetical order.
pub(super) fn json_of(value: &Value) -> String {
    let mut written = String::new();
    write_json(value, &mut written);
    written
}

/// `value` written as `json_of` writes it, onto the end of `written`, so
/// what a nested value holds is written once rather than at every level.
fn write_json(value: &Value, written: &mut String) {
    match value {
        Value::Number(number) => written.push_str(
            &number
                .as_f64()
                .map_or_else(|| number.to_string(), javascript_number_text),
        ),
        Value::Array(items) => {
            written.push('[');
            for (n, item) in items.iter().enumerate() {
                if n > 0 {
                    written.push(',');
                }
                write_json(item, written);
            }
            written.push(']');
        }
        Value::Object(fields) => {
            written.push('{');
            for (n, (key, value)) in fields.iter().enumerate() {
                if n > 0 {
                    written.push(',');
                }
                written.push_str(&Value::from(key.as_str()).to_string());
                written.push(':');
                write_json(value, written);
            }
            written.push('}');
        }
        Value::Null | Value::Bool(_) | Value::String(_) => written.push_str(&value.to_string()),
    }
}

/// A finite `number` as JavaScript writes it: the fewest digits that read
/// back as it, in full from a millionth up to 10^21 and with an exponent
/// outside that.
fn javascript_number_text(number: f64) -> String {
    if number == 0.0 {
        return "0".to_string();
    }
    let scientific = format!("{:e}", number.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("Rust writes a finite number with an exponent");
    let digits = mantissa.replace('.', "");
    let count = digits.len() as i32;
    let point = exponent
        .parse::<i32>()
        .expect("the exponent is a whole number")
        + 1;
    let unsigned = if count <= point && point <= 21 {
        format!("{digits}{}", "0".repeat((point - count) as usize))
    } else if 0 < point && point <= 21 {
        let (whole, fraction) = digits.split_at(point as usize);
        format!("{whole}.{fraction}")
    } else if -6 < point && point <= 0 {
        format!("0.{}{digits}", "0".repeat(-point as usize))
    } else {
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let sign = if point > 0 { '+' } else { '-' };
        format!("{first}{rest}e{sign}{}", (point - 1).abs())
    };
    if number < 0.0 {
        format!("-{unsigned}")
    } else {
        unsigned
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
        let budget = Budget::new();
        let scope = Scope::root(&model, &budget).item("/tenders", 1);
        assert_eq!(scope.text(&json!({"@path": "name"})), "Saltmarsh");
        assert_eq!(
            scope.text(&json!({"@call": "@index", "args": {"offset": 1}})),
            "2"
        );
    }

    /// `@index` adds an offset given by a binding as it adds one written
    /// out.
    #[test]
    fn an_index_adds_a_bound_offset() {
        let model = json!({"start": 10, "tenders": [{}, {}]});
        let budget = Budget::new();
        let scope = Scope::root(&model, &budget).item("/tenders", 1);
        let index = json!({"@call": "@index", "args": {"offset": {"@path": "/start"}}});
        assert_eq!(scope.text(&index), "11");
    }

    /// A value holds as A2UI's reference renderer reads a truth: true, a
    /// check's result that is valid, the text `true` in any case, or a
    /// number other than zero.
    #[test]
    fn a_value_holds_as_the_reference_renderer_reads_a_truth() {
        for holds in [
            json!(true),
            json!({"valid": true}),
            json!("true"),
            json!("TRUE"),
            json!("True"),
            json!(1),
            json!(-2.5),
        ] {
            assert!(truth_of(&holds), "{holds}");
        }
        for fails in [
            json!(false),
            json!({"valid": false}),
            json!({"valid": "true"}),
            json!({}),
            json!("false"),
            json!("yes"),
            json!(" true"),
            json!(""),
            json!(0),
            json!(0.0),
            json!(null),
            json!([true]),
        ] {
            assert!(!truth_of(&fails), "{fails}");
        }
    }

    /// A number is grouped unless `grouping` is given and does not hold, as
    /// a truth reads, so a failed check or a path nothing has written turns
    /// grouping off.
    #[test]
    fn grouping_given_is_read_as_a_truth() {
        let model = json!({"on": "true"});
        let budget = Budget::new();
        let scope = Scope::root(&model, &budget);
        let failed = json!({"@call": "length", "args": {"value": "Kittiwake", "max": 1}});
        let grouped = |grouping: Option<Value>| {
            let mut args = json!({"value": 1234});
            if let Some(grouping) = grouping {
                args["grouping"] = grouping;
            }
            scope.text(&json!({"@call": "formatNumber", "args": args}))
        };
        assert_eq!(grouped(None), "1,234");
        assert_eq!(grouped(Some(json!({"@path": "/on"}))), "1,234");
        assert_eq!(grouped(Some(failed)), "1234");
        assert_eq!(grouped(Some(json!({"@path": "/absent"}))), "1234");
    }

    #[test]
    fn a_path_nothing_has_written_shows_nothing() {
        let model = json!({});
        let budget = Budget::new();
        assert_eq!(
            Scope::root(&model, &budget).text(&json!({"@path": "/absent"})),
            ""
        );
    }

    #[test]
    fn a_number_shows_as_javascript_shows_it() {
        assert_eq!(text_of(&json!(2)), "2");
        assert_eq!(text_of(&json!(2.0)), "2");
        assert_eq!(text_of(&json!(3850.5)), "3850.5");
        assert_eq!(text_of(&json!(-0.0)), "0");
        assert_eq!(text_of(&json!(0.000001)), "0.000001");
        assert_eq!(text_of(&json!(1e-7)), "1e-7");
        assert_eq!(text_of(&json!(-1.5e-7)), "-1.5e-7");
        assert_eq!(
            text_of(&json!(1.2345678901234568e20)),
            "123456789012345680000"
        );
        assert_eq!(text_of(&json!(1e21)), "1e+21");
        assert_eq!(text_of(&json!(1.5e300)), "1.5e+300");
        assert_eq!(text_of(&json!(u64::MAX)), "18446744073709552000");
    }

    /// Text reads as a number past the white space JavaScript trims, which
    /// takes in the byte order mark and leaves out the next-line control.
    #[test]
    fn text_reads_as_a_number_past_javascripts_white_space() {
        assert_eq!(number_written("\u{FEFF} 16\u{3000}\n"), 16.0);
        assert!(number_written("\u{85}16").is_nan());
    }

    /// An array or an object shows as JSON, its numbers as JavaScript
    /// writes them.
    #[test]
    fn a_number_inside_json_shows_as_javascript_shows_it() {
        assert_eq!(
            text_of(&json!({"berths": [100.0, 1e21, 1e-7], "name": "Quay \"4\"\n", "open": null})),
            r#"{"berths":[100,1e+21,1e-7],"name":"Quay \"4\"\n","open":null}"#
        );
    }

    #[test]
    fn a_count_without_its_own_category_falls_back_to_other() {
        let model = json!({"n": 0});
        let budget = Budget::new();
        let said = Scope::root(&model, &budget).text(
            &json!({"@call": "pluralize", "args": {"value": {"@path": "/n"}, "one": "one berth", "other": "berths"}}),
        );
        assert_eq!(said, "berths");
    }

    #[test]
    fn a_date_that_does_not_read_is_shown_as_written() {
        let model = json!({});
        let budget = Budget::new();
        let said = Scope::root(&model, &budget).text(
            &json!({"@call": "formatDate", "args": {"value": "next Tuesday", "format": "d MMMM"}}),
        );
        assert_eq!(said, "next Tuesday");
    }

    /// A template read from the data model can name itself, and would expand
    /// for ever. The drawing spends what it has left instead.
    #[test]
    fn a_template_that_expands_itself_spends_the_drawing() {
        let model = json!({"t": "${formatString(value:${/t})}"});
        let budget = Budget::new();
        Scope::root(&model, &budget)
            .text(&json!({"@call": "formatString", "args": {"value": {"@path": "/t"}}}));
        assert!(budget.spent());
    }

    /// Templates that double their text at every expansion are paid for by
    /// the text they make.
    #[test]
    fn a_template_that_doubles_its_text_spends_the_drawing() {
        let mut model = json!({"t0": "x".repeat(1024)});
        for level in 1..MOST_EXPANDED {
            let below = level - 1;
            let once = format!("${{formatString(value:${{/t{below}}})}}");
            model[format!("t{level}")] = json!(format!("{once}{once}"));
        }
        let budget = Budget::new();
        let top = format!("/t{}", MOST_EXPANDED - 1);
        Scope::root(&model, &budget)
            .text(&json!({"@call": "formatString", "args": {"value": {"@path": top}}}));
        assert!(budget.spent());
    }

    /// An ordinary template costs a sliver of the drawing.
    #[test]
    fn an_ordinary_template_leaves_the_drawing_most_of_its_budget() {
        let model = json!({"count": 2});
        let budget = Budget::new();
        let said = Scope::root(&model, &budget).text(
            &json!({"@call": "formatString", "args": {"value": "${/count} tenders came back"}}),
        );
        assert_eq!(said, "2 tenders came back");
        assert!(!budget.spent());
    }
}
