//! The `${…}` expressions inside a `formatString` template, read into the
//! same calls and bindings a component writes as JSON.
//!
//! An expression is a data path, such as `${/count}` or `${name}`, or a call
//! with named arguments, such as `${formatNumber(value:${/volume},
//! decimals:1)}`. An argument is a nested expression, a quoted string, a
//! number, `true` or `false`. A backslash in a quoted string escapes the
//! character after it. `\${` is a literal `${`.

use std::collections::BTreeSet;

use serde_json::{json, Map, Number, Value};

use super::{bound_or_called, expression_arguments};

/// What a template is made of, in order.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Piece {
    /// Text drawn as it is.
    Text(String),
    /// A binding or a call, as the JSON a component would write for it.
    Expression(Value),
}

/// The template `written`, as its text and its expressions. An expression
/// that does not read is kept as text, `${` and all, so nothing its writer
/// put in is lost.
pub(super) fn pieces(written: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut rest = written;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("\\${") {
            text.push_str("${");
            rest = after;
            continue;
        }
        if rest.starts_with("${") {
            if let Some((expression, after)) = Reader::new(rest, 0).expression() {
                if !text.is_empty() {
                    pieces.push(Piece::Text(std::mem::take(&mut text)));
                }
                pieces.push(Piece::Expression(expression));
                rest = after;
                continue;
            }
        }
        let mut chars = rest.chars();
        text.extend(chars.next());
        rest = chars.as_str();
    }
    if !text.is_empty() {
        pieces.push(Piece::Text(text));
    }
    pieces
}

/// Adds to `calls` the name of every function `value` calls, directly, in
/// its arguments, or inside a `formatString` template it holds as text. A
/// literal argument calls nothing, whatever it holds.
///
/// Answers whether every expression read from a template inside `value` is
/// a binding or a call as the catalog defines it, which an expression
/// written as JSON has already been checked for.
pub(super) fn called(value: &Value, calls: &mut BTreeSet<String>) -> bool {
    let mut as_defined = true;
    match value {
        Value::Object(fields) => {
            let Some(name) = fields.get("@call").and_then(Value::as_str) else {
                for field in fields.values() {
                    as_defined &= called(field, calls);
                }
                return as_defined;
            };
            calls.insert(name.to_string());
            if name == "formatString" {
                if let Some(template) = fields
                    .get("args")
                    .and_then(|args| args.get("value"))
                    .and_then(Value::as_str)
                {
                    for piece in pieces(template) {
                        if let Piece::Expression(expression) = piece {
                            as_defined &= bound_or_called(&expression);
                            as_defined &= called(&expression, calls);
                        }
                    }
                }
            }
            for argument in expression_arguments(fields) {
                as_defined &= called(argument, calls);
            }
        }
        Value::Array(values) => {
            for value in values {
                as_defined &= called(value, calls);
            }
        }
        _ => {}
    }
    as_defined
}

/// The deepest one expression may be nested in another. One nested deeper
/// does not read, and is kept as text.
const MOST_NESTED: usize = 16;

/// A cursor over the text of one expression.
struct Reader<'a> {
    rest: &'a str,
    /// How many expressions this one is nested in.
    depth: usize,
}

impl<'a> Reader<'a> {
    fn new(rest: &'a str, depth: usize) -> Self {
        Reader { rest, depth }
    }

    /// `${…}` at the cursor, as JSON, with the text after it.
    fn expression(mut self) -> Option<(Value, &'a str)> {
        if self.depth >= MOST_NESTED {
            return None;
        }
        self.rest = self.rest.strip_prefix("${")?;
        self.blanks();
        let start = self.rest;
        let name = self.word();
        self.blanks();
        let value = if self.rest.starts_with('(') && is_name(name) {
            self.call(name)?
        } else {
            // A JSON Pointer's keys can hold spaces, so a path runs to the
            // closing brace. It stops at an opening brace too, so an
            // expression that never closes is read no further than the next.
            let end = start
                .find(['}', '{'])
                .filter(|end| start[*end..].starts_with('}'))?;
            let path = start[..end].trim_end();
            if path.is_empty() {
                return None;
            }
            self.rest = &start[end..];
            json!({ "@path": path })
        };
        self.blanks();
        let after = self.rest.strip_prefix('}')?;
        Some((value, after))
    }

    /// The arguments of a call to `name`, from its opening bracket.
    fn call(&mut self, name: &str) -> Option<Value> {
        self.rest = self.rest.strip_prefix('(')?;
        let mut args = Map::new();
        loop {
            self.blanks();
            if let Some(after) = self.rest.strip_prefix(')') {
                self.rest = after;
                break;
            }
            let arg = self.word();
            if !is_name(arg) {
                return None;
            }
            self.blanks();
            self.rest = self.rest.strip_prefix(':')?;
            self.blanks();
            let value = self.argument()?;
            args.insert(arg.to_string(), value);
            self.blanks();
            if let Some(after) = self.rest.strip_prefix(',') {
                self.rest = after;
            } else if !self.rest.starts_with(')') {
                return None;
            }
        }
        Some(json!({ "@call": name, "args": args }))
    }

    /// One argument's value.
    fn argument(&mut self) -> Option<Value> {
        if self.rest.starts_with("${") {
            let (value, after) = Reader::new(self.rest, self.depth + 1).expression()?;
            self.rest = after;
            return Some(value);
        }
        if let Some(quote) = self.rest.chars().next().filter(|c| *c == '\'' || *c == '"') {
            return self.quoted(quote).map(Value::String);
        }
        let word = self.word();
        match word {
            "true" => Some(Value::Bool(true)),
            "false" => Some(Value::Bool(false)),
            _ => word
                .parse::<f64>()
                .ok()
                .and_then(Number::from_f64)
                .map(|number| match word.parse::<i64>() {
                    Ok(whole) => Value::from(whole),
                    Err(_) => Value::Number(number),
                }),
        }
    }

    /// The string quoted by `quote` at the cursor, read past its closing
    /// quote. A backslash escapes the character after it, and `\\n`, `\\t`
    /// and `\\r` are a newline, a tab and a carriage return.
    fn quoted(&mut self, quote: char) -> Option<String> {
        let mut said = String::new();
        let mut chars = self.rest.char_indices().skip(1);
        while let Some((at, c)) = chars.next() {
            match c {
                '\\' => said.push(match chars.next()?.1 {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    escaped => escaped,
                }),
                _ if c == quote => {
                    self.rest = &self.rest[at + c.len_utf8()..];
                    return Some(said);
                }
                _ => said.push(c),
            }
        }
        None
    }

    /// The run of characters a name, a path or a number is made of.
    fn word(&mut self) -> &'a str {
        let end = self
            .rest
            .find(|c: char| !(c.is_alphanumeric() || "/_-.~@".contains(c)))
            .unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(end);
        self.rest = rest;
        word
    }

    fn blanks(&mut self) {
        self.rest = self.rest.trim_start();
    }
}

/// Whether `word` can name a function or an argument.
fn is_name(word: &str) -> bool {
    let mut chars = word.chars();
    chars
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '@')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_template_is_its_text_and_its_bindings_in_order() {
        assert_eq!(
            pieces("${/count} tenders came back for ${name}."),
            [
                Piece::Expression(json!({"@path": "/count"})),
                Piece::Text(" tenders came back for ".to_string()),
                Piece::Expression(json!({"@path": "name"})),
                Piece::Text(".".to_string()),
            ]
        );
    }

    #[test]
    fn a_call_in_a_template_takes_named_arguments_of_every_kind() {
        assert_eq!(
            pieces(
                "${formatDate(value:${/cutoff}, format:'EEEE d MMMM', grouping:false, decimals:1)}"
            ),
            [Piece::Expression(json!({
                "@call": "formatDate",
                "args": {
                    "value": {"@path": "/cutoff"},
                    "format": "EEEE d MMMM",
                    "grouping": false,
                    "decimals": 1,
                },
            }))]
        );
    }

    /// A quoted argument holds its own quote, and a backslash, after a
    /// backslash, and `\\n`, `\\t` and `\\r` are a newline, a tab and a
    /// carriage return.
    #[test]
    fn a_quoted_argument_reads_what_a_backslash_escapes() {
        let value = |template: &str| match pieces(template).as_slice() {
            [Piece::Expression(call)] => call["args"]["value"].clone(),
            pieces => panic!("{template} read as {pieces:?}"),
        };
        assert_eq!(value(r"${formatString(value:'It\'s ready')}"), "It's ready");
        assert_eq!(
            value(r#"${formatString(value:"say \"hi\"")}"#),
            "say \"hi\""
        );
        assert_eq!(value(r"${formatString(value:'a\\b')}"), "a\\b");
        assert_eq!(value(r"${formatString(value:'a\nb\tc\rd')}"), "a\nb\tc\rd");
        assert_eq!(value(r"${formatString(value:'}{')}"), "}{");
        assert_eq!(
            pieces(r"${formatString(value:'never closed\')}"),
            [Piece::Text(
                r"${formatString(value:'never closed\')}".to_string()
            )]
        );
    }

    /// A key in a JSON Pointer can hold a space, so a path in a template
    /// runs to its closing brace, in a call's argument as anywhere else.
    #[test]
    fn a_path_whose_keys_hold_spaces_is_one_binding() {
        assert_eq!(
            pieces("Due ${/delivery date} by ${formatDate(value: ${/cut off }, format: 'd MMM')}"),
            [
                Piece::Text("Due ".to_string()),
                Piece::Expression(json!({"@path": "/delivery date"})),
                Piece::Text(" by ".to_string()),
                Piece::Expression(json!({"@call": "formatDate", "args": {
                    "value": {"@path": "/cut off"},
                    "format": "d MMM",
                }})),
            ]
        );
    }

    /// Each opening that never closes is read only as far as the next
    /// opening, so a template of them is read in one pass along it.
    #[test]
    fn a_template_of_openings_that_never_close_is_its_text() {
        let written = "${tide ".repeat(100_000);
        assert_eq!(pieces(&written), [Piece::Text(written.clone())]);
    }

    #[test]
    fn an_escaped_opening_is_text() {
        assert_eq!(
            pieces("costs \\${price}"),
            [Piece::Text("costs ${price}".to_string())]
        );
    }

    #[test]
    fn an_expression_that_does_not_read_is_kept_as_its_writer_wrote_it() {
        assert_eq!(
            pieces("a ${formatNumber(value: } b"),
            [Piece::Text("a ${formatNumber(value: } b".to_string())]
        );
    }

    #[test]
    fn an_expression_nested_deeper_than_the_terminal_reads_is_kept_as_text() {
        let nested =
            |depth: usize| format!("{}${{/x}}{}", "${f(v:".repeat(depth), ")}".repeat(depth));
        let deepest = nested(MOST_NESTED - 1);
        assert!(
            matches!(pieces(&deepest)[..], [Piece::Expression(_)]),
            "{deepest}"
        );
        let deeper = nested(MOST_NESTED);
        assert_eq!(pieces(&deeper)[0], Piece::Text("${f(v:".to_string()));
    }

    #[test]
    fn a_call_with_no_arguments_reads() {
        assert_eq!(
            pieces("${now()}"),
            [Piece::Expression(json!({"@call": "now", "args": {}}))]
        );
    }

    #[test]
    fn every_function_a_value_calls_is_found_inside_its_templates_too() {
        let mut calls = BTreeSet::new();
        called(
            &json!({"text": {"@call": "formatString", "args": {"value": "${tideHeight(at:${/at})} m"}}}),
            &mut calls,
        );
        assert_eq!(
            calls.into_iter().collect::<Vec<_>>(),
            ["formatString", "tideHeight"]
        );
    }
}
