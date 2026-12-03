//! The `${…}` expressions inside a `formatString` template, read into the
//! same calls, bindings and literals a component writes as JSON, by the
//! grammar of A2UI's reference renderer.
//!
//! An expression is a quoted string, a number, `true`, `false` or `null`, a
//! data path such as `/count` or `name`, a call with named arguments such
//! as `formatNumber(value:${/volume}, decimals:1)`, or another `${…}`. Each
//! argument is an expression in turn, and the comma after it may be left
//! out. A backslash in a quoted string escapes the character after it.
//! Every `${` opens an expression, and `\${` is a literal `${`.

use std::collections::BTreeSet;

use serde_json::{json, Map, Number, Value};

use super::{bound_or_called, expression_arguments, Refusal};

/// What a template is made of, in order.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Piece {
    /// Text drawn as it is.
    Text(String),
    /// A binding, a call or a literal, as the JSON a component would write
    /// for it.
    Expression(Value),
}

/// The longest template A2UI reads, in UTF-16 code units.
const LONGEST_TEMPLATE: usize = 10_000;

/// The most pieces A2UI reads in one template, counting each run of text,
/// each `\${` and each expression.
const MOST_PIECES: usize = 1_000;

/// The template `written`, as its text and its expressions, or why it does
/// not read: an expression that does not read makes it malformed, and a
/// template longer than `LONGEST_TEMPLATE`, of more than `MOST_PIECES`, or
/// nesting expressions deeper than `MOST_NESTED` too large. An expression
/// that comes to an empty string adds nothing.
pub(super) fn pieces(written: &str) -> Result<Vec<Piece>, Refusal> {
    if written.encode_utf16().count() > LONGEST_TEMPLATE {
        return Err(Refusal::TooLarge);
    }
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut read = 0;
    let mut in_text = false;
    let mut rest = written;
    while !rest.is_empty() {
        let opening = rest.strip_prefix("${");
        let escaped = rest.strip_prefix("\\${");
        if opening.is_some() || escaped.is_some() || !in_text {
            if read == MOST_PIECES {
                return Err(Refusal::TooLarge);
            }
            read += 1;
        }
        in_text = false;
        if let Some(after) = escaped {
            text.push_str("${");
            rest = after;
        } else if let Some(after) = opening {
            let (inside, after) = interpolated(after)?;
            let expression = Reader::whole(inside, 1)?;
            if expression != json!("") {
                if !text.is_empty() {
                    pieces.push(Piece::Text(std::mem::take(&mut text)));
                }
                pieces.push(Piece::Expression(expression));
            }
            rest = after;
        } else {
            in_text = true;
            let mut chars = rest.chars();
            text.extend(chars.next());
            rest = chars.as_str();
        }
    }
    if !text.is_empty() {
        pieces.push(Piece::Text(text));
    }
    Ok(pieces)
}

/// What lies inside the `${` that `after` follows, up to the `}` that
/// closes it, and the text after that. Braces nest, and a brace inside a
/// quoted string counts for nothing. Malformed where nothing closes it.
fn interpolated(after: &str) -> Result<(&str, &str), Refusal> {
    let mut open = 1;
    let mut chars = after.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '{' => open += 1,
            '}' => {
                open -= 1;
                if open == 0 {
                    return Ok((&after[..at], &after[at + 1..]));
                }
            }
            '\'' | '"' => {
                while let Some((_, inside)) = chars.next() {
                    if inside == '\\' {
                        chars.next();
                    } else if inside == c {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    Err(Refusal::Malformed)
}

/// Adds to `calls` the name of every function `value` calls, directly, in
/// its arguments, or inside a `formatString` template it holds as text. A
/// literal argument calls nothing, whatever it holds.
///
/// Answers why not where a template inside `value` does not read, or reads
/// a binding or a call not written as the catalog defines it, which an
/// expression written as JSON has already been checked for.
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
                            if expression.is_object() && !bound_or_called(&expression) {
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

/// The deepest one expression may be nested in another, counting each
/// `${` and each argument.
const MOST_NESTED: usize = 16;

/// A cursor over the text of one expression.
struct Reader<'a> {
    rest: &'a str,
    /// How many expressions this one is nested in.
    depth: usize,
}

impl<'a> Reader<'a> {
    /// The expression that is all of `written`, `depth` deep, where nothing
    /// is an empty string.
    fn whole(written: &'a str, depth: usize) -> Result<Value, Refusal> {
        let mut reader = Reader {
            rest: written.trim(),
            depth,
        };
        if reader.rest.is_empty() {
            return Ok(json!(""));
        }
        let value = reader.expression()?;
        if reader.rest.is_empty() {
            Ok(value)
        } else {
            Err(Refusal::Malformed)
        }
    }

    /// One expression at the cursor, as JSON, where nothing is an empty
    /// string.
    fn expression(&mut self) -> Result<Value, Refusal> {
        if self.depth > MOST_NESTED {
            return Err(Refusal::TooLarge);
        }
        self.blanks();
        if self.rest.is_empty() {
            return Ok(json!(""));
        }
        if let Some(after) = self.rest.strip_prefix("${") {
            let (inside, after) = interpolated(after)?;
            self.rest = after;
            return Reader::whole(inside, self.depth + 1);
        }
        if let Some(quote) = self.rest.chars().next().filter(|c| *c == '\'' || *c == '"') {
            return self.quoted(quote).map(Value::String);
        }
        if self.at_a_number() {
            return self.number();
        }
        for (keyword, value) in [
            ("true", json!(true)),
            ("false", json!(false)),
            ("null", json!("")),
        ] {
            if self.keyword(keyword) {
                return Ok(value);
            }
        }
        let token = self.path_or_name()?;
        self.blanks();
        if self.rest.starts_with('(') {
            if !is_name(token) {
                return Err(Refusal::Malformed);
            }
            return self.call(token);
        }
        if token.starts_with('@') {
            return Err(Refusal::Malformed);
        }
        if token.is_empty() {
            return Ok(json!(""));
        }
        Ok(json!({ "@path": token }))
    }

    /// The arguments of a call to `name`, from its opening bracket.
    fn call(&mut self, name: &str) -> Result<Value, Refusal> {
        self.rest = &self.rest[1..];
        self.blanks();
        let mut args = Map::new();
        while !self.rest.is_empty() && !self.rest.starts_with(')') {
            let arg = self.name();
            self.blanks();
            self.rest = self.rest.strip_prefix(':').ok_or(Refusal::Malformed)?;
            self.blanks();
            let mut inner = Reader {
                rest: self.rest,
                depth: self.depth + 1,
            };
            let value = inner.expression()?;
            self.rest = inner.rest;
            args.insert(arg.to_string(), value);
            self.blanks();
            if let Some(after) = self.rest.strip_prefix(',') {
                self.rest = after;
                self.blanks();
            }
        }
        self.rest = self.rest.strip_prefix(')').ok_or(Refusal::Malformed)?;
        Ok(json!({ "@call": name, "args": args }))
    }

    /// The string quoted by `quote` at the cursor, read past its closing
    /// quote. A backslash escapes the character after it, and `\\n`, `\\t`
    /// and `\\r` are a newline, a tab and a carriage return. Malformed
    /// where nothing closes it.
    fn quoted(&mut self, quote: char) -> Result<String, Refusal> {
        let mut said = String::new();
        let mut chars = self.rest.char_indices().skip(1);
        while let Some((at, c)) = chars.next() {
            match c {
                '\\' => said.push(match chars.next().ok_or(Refusal::Malformed)?.1 {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    escaped => escaped,
                }),
                _ if c == quote => {
                    self.rest = &self.rest[at + c.len_utf8()..];
                    return Ok(said);
                }
                _ => said.push(c),
            }
        }
        Err(Refusal::Malformed)
    }

    /// Whether a number starts at the cursor: a digit, or a `.` before one,
    /// with or without a sign in front.
    fn at_a_number(&self) -> bool {
        let unsigned = self.rest.strip_prefix(['+', '-']).unwrap_or(self.rest);
        let mut chars = unsigned.chars();
        match chars.next() {
            Some(c) if c.is_ascii_digit() => true,
            Some('.') => chars.next().is_some_and(|c| c.is_ascii_digit()),
            _ => false,
        }
    }

    /// The number at the cursor, a whole one where it is whole. Malformed
    /// where it is not written as A2UI writes a number, or is too large to
    /// be one.
    fn number(&mut self) -> Result<Value, Refusal> {
        let unsigned = self.rest.strip_prefix(['+', '-']).unwrap_or(self.rest);
        let mut end = self.rest.len() - unsigned.len();
        end += unsigned
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(unsigned.len());
        let mantissa = &self.rest[..end];
        if let Some(exponent) = self.rest[end..].strip_prefix(['e', 'E']) {
            let unsigned = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
            let digits = unsigned
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(unsigned.len());
            end += 1 + (exponent.len() - unsigned.len()) + digits;
            if digits == 0 {
                return Err(Refusal::Malformed);
            }
        }
        let written = &self.rest[..end];
        self.rest = &self.rest[end..];
        let digits = mantissa.trim_start_matches(['+', '-']);
        if digits.matches('.').count() > 1 {
            return Err(Refusal::Malformed);
        }
        let number = written
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .ok_or(Refusal::Malformed)?;
        let negative_zero = number == 0.0 && number.is_sign_negative();
        Ok(match written.parse::<i64>() {
            Ok(whole) if !negative_zero => Value::from(whole),
            Err(_) if number == 0.0 && !negative_zero => Value::from(0),
            _ => Value::Number(Number::from_f64(number).ok_or(Refusal::Malformed)?),
        })
    }

    /// Whether `keyword` is at the cursor as a word of its own, read past it
    /// where it is.
    fn keyword(&mut self, keyword: &str) -> bool {
        let Some(after) = self.rest.strip_prefix(keyword) else {
            return false;
        };
        if after.chars().next().is_some_and(continues_a_name) {
            return false;
        }
        self.rest = after;
        true
    }

    /// The path or function name at the cursor. A function name of the
    /// renderer's own starts `@` and a letter or `_`, and a path runs on
    /// through `/`, `.` and `-`.
    fn path_or_name(&mut self) -> Result<&'a str, Refusal> {
        let end = if let Some(after) = self.rest.strip_prefix('@') {
            if !after
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            {
                return Err(Refusal::Malformed);
            }
            1 + after
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(after.len())
        } else {
            self.rest
                .find(|c: char| !(continues_a_name(c) || "/.-".contains(c)))
                .unwrap_or(self.rest.len())
        };
        let (token, rest) = self.rest.split_at(end);
        self.rest = rest;
        Ok(token)
    }

    /// The argument name at the cursor.
    fn name(&mut self) -> &'a str {
        let end = self
            .rest
            .find(|c: char| !continues_a_name(c))
            .unwrap_or(self.rest.len());
        let (name, rest) = self.rest.split_at(end);
        self.rest = rest;
        name
    }

    fn blanks(&mut self) {
        self.rest = self.rest.trim_start();
    }
}

/// Whether `c` can carry on a name, as Unicode's identifiers allow.
fn continues_a_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `word` can name a function.
fn is_name(word: &str) -> bool {
    let mut chars = word.chars();
    chars
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '@')
        && chars.all(continues_a_name)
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

    /// A path runs on through letters, digits, `_`, `/`, `.` and `-`, and
    /// an expression with anything after its path is malformed.
    #[test]
    fn a_path_ends_where_a_path_cannot_go() {
        assert_eq!(
            read("${ /berths/0/name-1.2 }"),
            [Piece::Expression(json!({"@path": "/berths/0/name-1.2"}))]
        );
        for written in [
            "${/delivery date}",
            "${/a~1b}",
            "${formatNumber(value: /cut off)}",
        ] {
            assert_eq!(pieces(written), Err(Refusal::Malformed), "{written}");
        }
    }

    /// An expression can be a literal as well as a binding or a call.
    #[test]
    fn an_expression_can_be_a_literal() {
        assert_eq!(
            read("Status: ${'ready'}, ${42} of ${-.5e1}, ${true}"),
            [
                Piece::Text("Status: ".to_string()),
                Piece::Expression(json!("ready")),
                Piece::Text(", ".to_string()),
                Piece::Expression(json!(42)),
                Piece::Text(" of ".to_string()),
                Piece::Expression(json!(-5.0)),
                Piece::Text(", ".to_string()),
                Piece::Expression(json!(true)),
            ]
        );
        for written in ["${1e}", "${1.2.3}", "${1e999}", "${5 berths}"] {
            assert_eq!(pieces(written), Err(Refusal::Malformed), "{written}");
        }
    }

    /// An expression that comes to an empty string adds nothing, and an
    /// argument left empty is an empty string.
    #[test]
    fn an_expression_that_comes_to_nothing_adds_nothing() {
        assert_eq!(
            read("a${}b${ null }c${''}d"),
            [Piece::Text("abcd".to_string())]
        );
        assert_eq!(
            read("${formatNumber(value: )}"),
            [Piece::Expression(
                json!({"@call": "formatNumber", "args": {"value": ""}})
            )]
        );
    }

    /// A brace inside a quoted string neither opens nor closes an
    /// expression.
    #[test]
    fn a_brace_inside_quotes_counts_for_nothing() {
        assert_eq!(
            read("${formatString(value:'}')}!"),
            [
                Piece::Expression(json!({"@call": "formatString", "args": {"value": "}"}})),
                Piece::Text("!".to_string()),
            ]
        );
    }

    /// A template longer than A2UI reads, or of more pieces, is too large.
    #[test]
    fn a_template_longer_than_a2ui_reads_is_too_large() {
        assert_eq!(read(&"a".repeat(LONGEST_TEMPLATE)).len(), 1);
        assert_eq!(
            pieces(&"a".repeat(LONGEST_TEMPLATE + 1)),
            Err(Refusal::TooLarge)
        );
        assert_eq!(read(&"${x}".repeat(MOST_PIECES)).len(), MOST_PIECES);
        assert_eq!(
            pieces(&"${x}".repeat(MOST_PIECES + 1)),
            Err(Refusal::TooLarge)
        );
        assert_eq!(
            pieces(&"${x}-".repeat(MOST_PIECES / 2 + 1)),
            Err(Refusal::TooLarge)
        );
    }

    /// A function name of the renderer's own is a call, and starts with a
    /// letter or `_`.
    #[test]
    fn a_name_starting_at_is_only_ever_a_call() {
        assert_eq!(
            read("${@index()}"),
            [Piece::Expression(json!({"@call": "@index", "args": {}}))]
        );
        for written in ["${@index}", "${@1()}"] {
            assert_eq!(pieces(written), Err(Refusal::Malformed), "{written}");
        }
    }

    /// An opening that never closes is malformed, however many there are.
    #[test]
    fn a_template_of_openings_that_never_close_is_malformed() {
        let written = "${tide ".repeat(LONGEST_TEMPLATE / 7);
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
            "${formatNumber(value 1)}",
            "${formatNumber(:1)",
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
    /// counting each `${` and each argument a level.
    #[test]
    fn an_expression_nested_deeper_than_the_terminal_reads_is_too_large() {
        let braced =
            |depth: usize| format!("{}${{/x}}{}", "${f(v:".repeat(depth), ")}".repeat(depth));
        let bare = |depth: usize| format!("${{{}/x{}}}", "f(v:".repeat(depth), ")".repeat(depth));
        for deepest in [braced(MOST_NESTED / 2 - 1), bare(MOST_NESTED - 1)] {
            assert!(
                matches!(read(&deepest)[..], [Piece::Expression(_)]),
                "{deepest}"
            );
        }
        for deeper in [braced(MOST_NESTED / 2), bare(MOST_NESTED)] {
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
