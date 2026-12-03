//! The `${…}` expressions inside a `formatString` template, read into the
//! same calls and bindings a component writes as JSON.
//!
//! An expression is a data path, such as `${/count}` or `${name}`, or a call
//! with named arguments, such as `${formatNumber(value:${/volume},
//! decimals:1)}`. An argument is a nested expression, a quoted string, a
//! number, `true`, `false` or `null`, or a call or a path written without
//! `${`. A backslash in a quoted string escapes the character after it.
//! Every `${` opens an expression, and `\${` is a literal `${`.

use std::collections::BTreeSet;

use serde_json::{json, Map, Number, Value};

use super::{bound_or_called, expression_arguments, Refusal};

/// What a template is made of, in order.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Piece {
    /// Text drawn as it is.
    Text(String),
    /// A binding or a call, as the JSON a component would write for it.
    Expression(Value),
}

/// The template `written`, as its text and its expressions, or why it does
/// not read: an expression that does not read makes it malformed, and one
/// nested deeper than `MOST_NESTED` too large.
pub(super) fn pieces(written: &str) -> Result<Vec<Piece>, Refusal> {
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
            let (expression, after) = Reader::new(rest, 0).expression()?;
            if !text.is_empty() {
                pieces.push(Piece::Text(std::mem::take(&mut text)));
            }
            pieces.push(Piece::Expression(expression));
            rest = after;
            continue;
        }
        let mut chars = rest.chars();
        text.extend(chars.next());
        rest = chars.as_str();
    }
    if !text.is_empty() {
        pieces.push(Piece::Text(text));
    }
    Ok(pieces)
}

/// Adds to `calls` the name of every function `value` calls, directly, in
/// its arguments, or inside a `formatString` template it holds as text. A
/// literal argument calls nothing, whatever it holds.
///
/// Answers why not where a template inside `value` does not read, or reads
/// an expression that is not a binding or a call as the catalog defines it,
/// which an expression written as JSON has already been checked for.
pub(super) fn called(value: &Value, calls: &mut BTreeSet<String>) -> Result<(), Refusal> {
    let mut read = Ok(());
    match value {
        Value::Object(fields) => {
            let Some(name) = fields.get("@call").and_then(Value::as_str) else {
                for field in fields.values() {
                    read = read.and(called(field, calls));
                }
                return read;
            };
            calls.insert(name.to_string());
            if name == "formatString" {
                if let Some(template) = fields
                    .get("args")
                    .and_then(|args| args.get("value"))
                    .and_then(Value::as_str)
                {
                    for piece in pieces(template)? {
                        if let Piece::Expression(expression) = piece {
                            if !bound_or_called(&expression) {
                                read = read.and(Err(Refusal::Malformed));
                            }
                            read = read.and(called(&expression, calls));
                        }
                    }
                }
            }
            for argument in expression_arguments(fields) {
                read = read.and(called(argument, calls));
            }
        }
        Value::Array(values) => {
            for value in values {
                read = read.and(called(value, calls));
            }
        }
        _ => {}
    }
    read
}

/// The deepest one expression may be nested in another, with `${` or
/// without.
const MOST_NESTED: usize = 16;

/// What was read, or a malformed template where nothing was.
fn or_malformed<T>(read: Option<T>) -> Result<T, Refusal> {
    read.ok_or(Refusal::Malformed)
}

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
    fn expression(mut self) -> Result<(Value, &'a str), Refusal> {
        if self.depth >= MOST_NESTED {
            return Err(Refusal::TooLarge);
        }
        self.rest = or_malformed(self.rest.strip_prefix("${"))?;
        self.blanks();
        let start = self.rest;
        let name = self.word();
        self.blanks();
        let value = if self.rest.starts_with('(') && is_name(name) {
            self.call(name)?
        } else {
            // A JSON Pointer's keys can hold spaces, so a path runs to the
            // closing brace.
            let end = or_malformed(
                start
                    .find(['}', '{'])
                    .filter(|end| start[*end..].starts_with('}')),
            )?;
            let path = start[..end].trim_end();
            if path.is_empty() {
                return Err(Refusal::Malformed);
            }
            self.rest = &start[end..];
            json!({ "@path": path })
        };
        self.blanks();
        let after = or_malformed(self.rest.strip_prefix('}'))?;
        Ok((value, after))
    }

    /// The arguments of a call to `name`, from its opening bracket.
    fn call(&mut self, name: &str) -> Result<Value, Refusal> {
        self.rest = or_malformed(self.rest.strip_prefix('('))?;
        let mut args = Map::new();
        loop {
            self.blanks();
            if let Some(after) = self.rest.strip_prefix(')') {
                self.rest = after;
                break;
            }
            let arg = self.word();
            if !is_name(arg) {
                return Err(Refusal::Malformed);
            }
            self.blanks();
            self.rest = or_malformed(self.rest.strip_prefix(':'))?;
            self.blanks();
            let value = self.argument()?;
            args.insert(arg.to_string(), value);
            self.blanks();
            if let Some(after) = self.rest.strip_prefix(',') {
                self.rest = after;
            }
        }
        Ok(json!({ "@call": name, "args": args }))
    }

    /// One argument's value.
    fn argument(&mut self) -> Result<Value, Refusal> {
        if self.rest.starts_with("${") {
            let (value, after) = Reader::new(self.rest, self.depth + 1).expression()?;
            self.rest = after;
            return Ok(value);
        }
        if let Some(quote) = self.rest.chars().next().filter(|c| *c == '\'' || *c == '"') {
            return or_malformed(self.quoted(quote)).map(Value::String);
        }
        let word = self.word();
        self.blanks();
        if self.rest.starts_with('(') && is_name(word) {
            let mut inner = Reader::new(self.rest, self.depth + 1);
            if inner.depth >= MOST_NESTED {
                return Err(Refusal::TooLarge);
            }
            let value = inner.call(word)?;
            self.rest = inner.rest;
            return Ok(value);
        }
        Ok(match word {
            "" => return Err(Refusal::Malformed),
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            "null" => Value::String(String::new()),
            _ => number(word).unwrap_or_else(|| json!({ "@path": word })),
        })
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

/// The number `word` writes, a whole one where it is whole.
fn number(word: &str) -> Option<Value> {
    let number = Number::from_f64(word.parse::<f64>().ok()?)?;
    Some(match word.parse::<i64>() {
        Ok(whole) => Value::from(whole),
        Err(_) => Value::Number(number),
    })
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

    /// The pieces of a template that reads.
    fn read(written: &str) -> Vec<Piece> {
        pieces(written).expect("the template reads")
    }

    #[test]
    fn a_template_is_its_text_and_its_bindings_in_order() {
        assert_eq!(
            read("${/count} tenders came back for ${name}."),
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
            read(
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
        let value = |template: &str| match read(template).as_slice() {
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
            Err(Refusal::Malformed)
        );
    }

    /// A key in a JSON Pointer can hold a space, so a path in a template
    /// runs to its closing brace, in a call's argument as anywhere else.
    #[test]
    fn a_path_whose_keys_hold_spaces_is_one_binding() {
        assert_eq!(
            read("Due ${/delivery date} by ${formatDate(value: ${/cut off }, format: 'd MMM')}"),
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

    /// An opening that never closes is malformed, and a template of them
    /// is found so in one pass along it.
    #[test]
    fn a_template_of_openings_that_never_close_is_malformed() {
        let written = "${tide ".repeat(100_000);
        assert_eq!(pieces(&written), Err(Refusal::Malformed));
    }

    #[test]
    fn an_escaped_opening_is_text() {
        assert_eq!(
            read("costs \\${price}"),
            [Piece::Text("costs ${price}".to_string())]
        );
    }

    /// Every `${` that is not escaped opens an expression, so one that
    /// does not read is malformed.
    #[test]
    fn an_expression_that_does_not_read_is_malformed() {
        for written in [
            "a ${formatNumber(value: } b",
            "${formatNumber(value: )}",
            "${formatNumber(value 1)}",
            "${}",
            "${a{b}",
        ] {
            assert_eq!(pieces(written), Err(Refusal::Malformed), "{written}");
        }
    }

    /// A comma between arguments may be left out, and an argument named
    /// twice holds its last value, as A2UI's reference renderer reads them.
    #[test]
    fn arguments_need_no_comma_between_them_and_the_last_of_a_name_holds() {
        assert_eq!(
            read("${formatNumber(value:1 decimals:2)}"),
            [Piece::Expression(json!({"@call": "formatNumber", "args": {
                "value": 1,
                "decimals": 2,
            }}))]
        );
        assert_eq!(
            read("${formatNumber(value:1, value:2,)}"),
            [Piece::Expression(
                json!({"@call": "formatNumber", "args": {"value": 2}})
            )]
        );
    }

    /// An argument can be a call or a path written without `${`, and `null`,
    /// as A2UI's reference renderer reads them.
    #[test]
    fn an_argument_can_be_a_bare_call_a_bare_path_or_null() {
        assert_eq!(
            read("${not(value: required(value: /berth/name))}"),
            [Piece::Expression(json!({"@call": "not", "args": {
                "value": {"@call": "required", "args": {"value": {"@path": "/berth/name"}}},
            }}))]
        );
        assert_eq!(
            read("${formatNumber(value:depth, decimals:-1)}"),
            [Piece::Expression(json!({"@call": "formatNumber", "args": {
                "value": {"@path": "depth"},
                "decimals": -1,
            }}))]
        );
        assert_eq!(
            read("${pluralize(value:1, one:null, other:'berths')}"),
            [Piece::Expression(json!({"@call": "pluralize", "args": {
                "value": 1,
                "one": "",
                "other": "berths",
            }}))]
        );
    }

    /// Expressions nested deeper than the terminal reads are too large,
    /// written with `${` or without.
    #[test]
    fn an_expression_nested_deeper_than_the_terminal_reads_is_too_large() {
        let braced =
            |depth: usize| format!("{}${{/x}}{}", "${f(v:".repeat(depth), ")}".repeat(depth));
        let bare = |depth: usize| format!("${{{}/x{}}}", "f(v:".repeat(depth), ")".repeat(depth));
        for deepest in [braced(MOST_NESTED - 1), bare(MOST_NESTED)] {
            assert!(
                matches!(read(&deepest)[..], [Piece::Expression(_)]),
                "{deepest}"
            );
        }
        for deeper in [braced(MOST_NESTED), bare(MOST_NESTED + 1)] {
            assert_eq!(pieces(&deeper), Err(Refusal::TooLarge), "{deeper}");
        }
    }

    #[test]
    fn a_call_with_no_arguments_reads() {
        assert_eq!(
            read("${now()}"),
            [Piece::Expression(json!({"@call": "now", "args": {}}))]
        );
    }

    #[test]
    fn every_function_a_value_calls_is_found_inside_its_templates_too() {
        let mut calls = BTreeSet::new();
        assert_eq!(
            called(
                &json!({"text": {"@call": "formatString", "args": {"value": "${tideHeight(at:${/at})} m"}}}),
                &mut calls,
            ),
            Ok(())
        );
        assert_eq!(
            calls.into_iter().collect::<Vec<_>>(),
            ["formatString", "tideHeight"]
        );
    }
}
