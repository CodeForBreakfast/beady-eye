//! The basic catalog's format functions, as A2UI's reference renderer writes
//! them for the `en-US` locale it uses by default.

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike};

/// The most fraction digits a number is given where its call names none,
/// which is `Intl.NumberFormat`'s own default.
const MOST_FRACTION_DIGITS: usize = 3;

/// The fraction digits a currency's amounts carry where the call names
/// none, unless the currency is one of those below.
const CURRENCY_FRACTION_DIGITS: usize = 2;

/// The currencies whose amounts `Intl` writes with no fraction digits.
const WHOLE_CURRENCIES: [&str; 46] = [
    "AFN", "ALL", "BIF", "CLP", "COP", "DJF", "GNF", "HUF", "IDR", "IQD", "IRR", "ISK", "JPY",
    "KMF", "KPW", "KRW", "LAK", "LBP", "MGA", "MMK", "PKR", "PYG", "RWF", "SLL", "SOS", "SYP",
    "UGX", "VND", "VUV", "XAF", "XOF", "XPF", "YER", "ADP", "BYR", "ESP", "ITL", "LUF", "MGF",
    "MRO", "STD", "TMM", "TRL", "UYI", "ZMK", "ZWD",
];

/// The currencies whose amounts `Intl` writes with three fraction digits.
const THOUSANDTHS_CURRENCIES: [&str; 6] = ["BHD", "JOD", "KWD", "LYD", "OMR", "TND"];

/// The currencies whose amounts `Intl` writes with four fraction digits.
const TEN_THOUSANDTHS_CURRENCIES: [&str; 2] = ["CLF", "UYW"];

/// What `en-US` writes in front of an amount in the currencies it has a
/// symbol for. Any other currency has its code and a space in front.
const CURRENCY_SYMBOLS: [(&str, &str); 23] = [
    ("AUD", "A$"),
    ("BRL", "R$"),
    ("CAD", "CA$"),
    ("CNY", "CN¥"),
    ("EUR", "€"),
    ("GBP", "£"),
    ("HKD", "HK$"),
    ("ILS", "₪"),
    ("INR", "₹"),
    ("JPY", "¥"),
    ("KRW", "₩"),
    ("MXN", "MX$"),
    ("NZD", "NZ$"),
    ("PHP", "₱"),
    ("TWD", "NT$"),
    ("USD", "$"),
    ("VND", "₫"),
    ("XAF", "FCFA\u{a0}"),
    ("XCD", "EC$"),
    ("XCG", "Cg.\u{a0}"),
    ("XOF", "F\u{202f}CFA\u{a0}"),
    ("XPF", "CFPF\u{a0}"),
    ("XXX", "¤"),
];

/// How a number's fraction is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Decimals {
    /// Exactly this many digits.
    Exactly(usize),
    /// As many as it needs, up to this many.
    AtMost(usize),
}

/// `value` written with `decimals`, and with a comma between each group of
/// three whole digits where `grouping` asks for one.
pub(super) fn number(value: f64, decimals: Option<usize>, grouping: bool) -> String {
    let decimals = decimals.map_or(Decimals::AtMost(MOST_FRACTION_DIGITS), Decimals::Exactly);
    written(value, decimals, grouping)
}

/// `value` as an amount of `currency`, an ISO 4217 code.
pub(super) fn currency(
    value: f64,
    currency: &str,
    decimals: Option<usize>,
    grouping: bool,
) -> String {
    let currency = currency.to_ascii_uppercase();
    let currency = currency.as_str();
    let digits = decimals.unwrap_or(if WHOLE_CURRENCIES.contains(&currency) {
        0
    } else if THOUSANDTHS_CURRENCIES.contains(&currency) {
        3
    } else if TEN_THOUSANDTHS_CURRENCIES.contains(&currency) {
        4
    } else {
        CURRENCY_FRACTION_DIGITS
    });
    let amount = written(value.abs(), Decimals::Exactly(digits), grouping);
    let sign = if value.is_sign_negative() { "-" } else { "" };
    match CURRENCY_SYMBOLS.iter().find(|(code, _)| *code == currency) {
        Some((_, symbol)) => format!("{sign}{symbol}{amount}"),
        None => format!("{sign}{currency}\u{a0}{amount}"),
    }
}

/// `value` rounded to `decimals`, half away from zero as `Intl` rounds, and
/// written with its whole digits grouped where `grouping` asks.
fn written(value: f64, decimals: Decimals, grouping: bool) -> String {
    if !value.is_finite() {
        return if value.is_nan() {
            "NaN".to_string()
        } else if value > 0.0 {
            "∞".to_string()
        } else {
            "-∞".to_string()
        };
    }
    let most = match decimals {
        Decimals::Exactly(digits) | Decimals::AtMost(digits) => digits,
    };
    let (whole, mut fraction) = rounded(value.abs(), most);
    if let Decimals::AtMost(_) = decimals {
        while fraction.ends_with('0') {
            fraction.pop();
        }
    }
    let whole = if grouping { grouped(&whole) } else { whole };
    let unsigned = if fraction.is_empty() {
        whole
    } else {
        format!("{whole}.{fraction}")
    };
    if value.is_sign_negative() {
        format!("-{unsigned}")
    } else {
        unsigned
    }
}

/// The whole digits and `digits` fraction digits of `value`, which is not
/// negative, rounded half away from zero.
///
/// `Intl` rounds the shortest decimal that reads back as the same number,
/// which is the one Rust writes, rather than the binary value under it. So
/// `1.005` is a tie here, although the binary value is a hair under one.
fn rounded(value: f64, digits: usize) -> (String, String) {
    let written = value.to_string();
    let (whole, fraction) = written.split_once('.').unwrap_or((&written, ""));
    let mut kept: Vec<u8> = whole
        .bytes()
        .chain(fraction.bytes().chain(std::iter::repeat(b'0')).take(digits))
        .collect();
    if fraction
        .as_bytes()
        .get(digits)
        .is_some_and(|next| *next >= b'5')
    {
        let mut at = kept.len();
        loop {
            if at == 0 {
                kept.insert(0, b'1');
                break;
            }
            at -= 1;
            if kept[at] == b'9' {
                kept[at] = b'0';
            } else {
                kept[at] += 1;
                break;
            }
        }
    }
    let split = kept.len() - digits;
    let text = String::from_utf8(kept).unwrap_or_default();
    (text[..split].to_string(), text[split..].to_string())
}

/// Whole digits with a comma between each group of three.
fn grouped(whole: &str) -> String {
    let mut grouped = String::new();
    for (at, digit) in whole.chars().enumerate() {
        if at > 0 && (whole.len() - at).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// Which of `pluralize`'s strings `count` takes in English, by CLDR's rule:
/// `one` for one or minus one, and `other` for every other count. The count
/// is first rounded to three decimal places, as `Intl.PluralRules` rounds
/// it.
pub(super) fn plural_category(count: f64) -> &'static str {
    let (whole, fraction) = rounded(count.abs(), 3);
    if whole == "1" && fraction == "000" {
        "one"
    } else {
        "other"
    }
}

/// A date and time as a timestamp writes them, and the offset from UTC it
/// writes after them, in minutes east, where it writes one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Moment {
    pub(super) at: NaiveDateTime,
    pub(super) offset: Option<i32>,
}

/// The date and time `written` names, read as written: an offset or a `Z`
/// after the time changes neither, and is kept beside them.
pub(super) fn moment(written: &str) -> Option<Moment> {
    let written = written.trim();
    let (local, offset) = match written.strip_suffix(['Z', 'z']) {
        Some(local) => (local, Some(0)),
        None => match written
            .find(':')
            .and_then(|time| Some(time + written[time..].rfind(['+', '-'])?))
        {
            Some(sign) => {
                let (local, offset) = written.split_at(sign);
                match minutes_east(offset) {
                    Some(minutes) => (local, Some(minutes)),
                    None => (written, None),
                }
            }
            _ => (written, None),
        },
    };
    local_moment(local).map(|at| Moment { at, offset })
}

/// The date and time `local` names, with nothing after them.
fn local_moment(local: &str) -> Option<NaiveDateTime> {
    if let Ok(date) = NaiveDate::parse_from_str(local, "%Y-%m-%d") {
        return date.and_hms_opt(0, 0, 0);
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%dt%H:%M:%S%.f",
        "%Y-%m-%dt%H:%M",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(moment) = NaiveDateTime::parse_from_str(local, format) {
            return Some(moment);
        }
    }
    for format in ["%H:%M:%S%.f", "%H:%M"] {
        if let Ok(time) = NaiveTime::parse_from_str(local, format) {
            return NaiveDate::from_ymd_opt(1970, 1, 1).map(|day| day.and_time(time));
        }
    }
    None
}

/// The offset `written` names, in minutes east, where it is one as ISO 8601
/// writes it: a sign, then hours, hours and minutes, or the two with a colon.
fn minutes_east(written: &str) -> Option<i32> {
    let (east, digits) = match written.split_at_checked(1)? {
        ("+", digits) => (1, digits),
        ("-", digits) => (-1, digits),
        _ => return None,
    };
    let colon_at = (digits.len() == 5).then_some(2);
    let an_offset = matches!(digits.len(), 2 | 4 | 5)
        && digits.bytes().enumerate().all(|(at, byte)| {
            if Some(at) == colon_at {
                byte == b':'
            } else {
                byte.is_ascii_digit()
            }
        });
    if !an_offset {
        return None;
    }
    let hours: i32 = digits[..2].parse().ok()?;
    let minutes: i32 = match digits.len() {
        2 => 0,
        _ => digits[digits.len() - 2..].parse().ok()?,
    };
    (hours <= 23 && minutes <= 59).then_some(east * (hours * 60 + minutes))
}

/// `moment` written by `pattern`, a Unicode TR35 date pattern. A letter
/// neither the basic catalog nor TR35's offset fields name is written as it
/// stands, and text in single quotes is written as text, with `''` for a
/// quote.
pub(super) fn date(moment: Moment, pattern: &str) -> String {
    let mut said = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            if chars.peek() == Some(&'\'') {
                chars.next();
                said.push('\'');
                continue;
            }
            while let Some(quoted) = chars.next() {
                if quoted != '\'' {
                    said.push(quoted);
                } else if chars.peek() == Some(&'\'') {
                    chars.next();
                    said.push('\'');
                } else {
                    break;
                }
            }
            continue;
        }
        if !c.is_ascii_alphabetic() {
            said.push(c);
            continue;
        }
        let mut run = 1;
        while chars.peek() == Some(&c) {
            chars.next();
            run += 1;
        }
        said.push_str(&field(moment, c, run));
    }
    said
}

/// One field of a date pattern: the letter `c` written `run` times.
fn field(written: Moment, c: char, run: usize) -> String {
    if let Some(form) = offset_form(c, run) {
        return written
            .offset
            .map_or_else(String::new, |offset| offset_in(offset, form));
    }
    let moment = written.at;
    let padded = |value: u32, width: usize| format!("{value:0width$}");
    let hour12 = match moment.hour() % 12 {
        0 => 12,
        hour => hour,
    };
    match (c, run) {
        ('y', 2) => padded(moment.year().rem_euclid(100) as u32, 2),
        ('y', _) => format!("{:0run$}", moment.year()),
        ('M', 1) => moment.month().to_string(),
        ('M', 2) => padded(moment.month(), 2),
        ('M', 3) => moment.format("%b").to_string(),
        ('M', _) => moment.format("%B").to_string(),
        ('d', 1) => moment.day().to_string(),
        ('d', _) => padded(moment.day(), 2),
        ('E', 4) => moment.format("%A").to_string(),
        ('E', _) => moment.format("%a").to_string(),
        ('h', 1) => hour12.to_string(),
        ('h', _) => padded(hour12, 2),
        ('H', 1) => moment.hour().to_string(),
        ('H', _) => padded(moment.hour(), 2),
        ('m', 1) => moment.minute().to_string(),
        ('m', _) => padded(moment.minute(), 2),
        ('s', 1) => moment.second().to_string(),
        ('s', _) => padded(moment.second(), 2),
        ('a', _) => if moment.hour() < 12 { "AM" } else { "PM" }.to_string(),
        _ => c.to_string().repeat(run),
    }
}

/// How TR35 writes an offset from UTC.
#[derive(Debug, Clone, Copy)]
enum OffsetForm {
    /// Hours, and minutes only where there are some: `+05`, `+0530`.
    Short,
    /// Hours and minutes: `+0530`.
    Basic,
    /// Hours and minutes with a colon: `+05:30`.
    Extended,
    /// As `GMT` and hours, and minutes only where there are some: `GMT+5:30`.
    ShortGmt,
    /// As `GMT` and hours and minutes: `GMT+05:30`.
    LongGmt,
}

/// The form the offset field `c` written `run` times takes, and whether it
/// writes `Z` for no offset, where `c` is one of TR35's offset fields.
fn offset_form(c: char, run: usize) -> Option<(OffsetForm, bool)> {
    let form = match (c, run) {
        ('X' | 'x', 1) => OffsetForm::Short,
        ('X' | 'x', 2 | 4) | ('Z', 1..=3) => OffsetForm::Basic,
        ('Z', 4) | ('O', 4..) => OffsetForm::LongGmt,
        ('O', _) => OffsetForm::ShortGmt,
        ('X' | 'x' | 'Z', _) => OffsetForm::Extended,
        _ => return None,
    };
    Some((form, c == 'X' || (c == 'Z' && run >= 5)))
}

/// `offset`, in minutes east, written in `form`, with `Z` for none where the
/// form says so.
fn offset_in(offset: i32, (form, zulu): (OffsetForm, bool)) -> String {
    if offset == 0 && zulu {
        return "Z".to_string();
    }
    let sign = if offset < 0 { '-' } else { '+' };
    let (hours, minutes) = (offset.abs() / 60, offset.abs() % 60);
    match form {
        OffsetForm::Short if minutes == 0 => format!("{sign}{hours:02}"),
        OffsetForm::Short | OffsetForm::Basic => format!("{sign}{hours:02}{minutes:02}"),
        OffsetForm::Extended => format!("{sign}{hours:02}:{minutes:02}"),
        _ if offset == 0 => "GMT".to_string(),
        OffsetForm::ShortGmt if minutes == 0 => format!("GMT{sign}{hours}"),
        OffsetForm::ShortGmt => format!("GMT{sign}{hours}:{minutes:02}"),
        OffsetForm::LongGmt => format!("GMT{sign}{hours:02}:{minutes:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_number_is_grouped_and_given_at_most_three_fraction_digits_by_default() {
        assert_eq!(number(12345.678, None, true), "12,345.678");
        assert_eq!(number(1234.5, None, true), "1,234.5");
        assert_eq!(number(2.0, None, true), "2");
    }

    #[test]
    fn a_number_named_decimals_carries_exactly_that_many() {
        assert_eq!(number(12345.678, Some(1), true), "12,345.7");
        assert_eq!(number(3.0, Some(2), true), "3.00");
    }

    #[test]
    fn a_number_without_grouping_is_its_raw_digits() {
        assert_eq!(number(20271.0, None, false), "20271");
    }

    #[test]
    fn an_exact_tie_rounds_away_from_zero_as_intl_rounds_it() {
        assert_eq!(number(0.125, Some(2), true), "0.13");
        assert_eq!(number(-0.125, Some(2), true), "-0.13");
        assert_eq!(number(999.95, Some(1), true), "1,000.0");
    }

    /// `1.005` is held as a binary number a hair under the tie, and `Intl`
    /// rounds the decimal the number is written as, so it rounds up.
    #[test]
    fn a_tie_as_the_number_is_written_rounds_away_from_zero_as_intl_rounds_it() {
        assert_eq!(number(1.005, Some(2), true), "1.01");
        assert_eq!(number(2.675, Some(2), true), "2.68");
        assert_eq!(number(8.345, Some(2), true), "8.35");
        assert_eq!(currency(1.005, "USD", None, true), "$1.01");
    }

    /// `Intl` keeps the sign of a negative number that rounds to zero, so a
    /// small loss never reads as nothing lost.
    #[test]
    fn a_negative_number_that_rounds_to_zero_keeps_its_sign() {
        assert_eq!(number(-0.0001, Some(2), true), "-0.00");
        assert_eq!(number(-0.1, Some(0), true), "-0");
        assert_eq!(currency(-0.001, "USD", None, true), "-$0.00");
    }

    #[test]
    fn a_currency_en_us_has_a_symbol_for_is_written_behind_it() {
        assert_eq!(currency(18250.0, "GBP", Some(0), true), "£18,250");
        assert_eq!(currency(4200.0, "GBP", None, true), "£4,200.00");
        assert_eq!(currency(-5.5, "USD", None, true), "-$5.50");
        assert_eq!(currency(1200.0, "JPY", None, true), "¥1,200");
    }

    #[test]
    fn a_currency_without_a_symbol_is_written_behind_its_code() {
        assert_eq!(currency(1234.5, "CHF", None, true), "CHF\u{a0}1,234.50");
    }

    /// A currency is written behind the symbol `en-US` gives it, or its code,
    /// and with the fraction digits `Intl` gives it where the call names none.
    #[test]
    fn a_currency_is_written_with_the_symbol_and_digits_intl_gives_it() {
        assert_eq!(currency(1.234, "KWD", None, true), "KWD\u{a0}1.234");
        assert_eq!(currency(51200.4, "KRW", None, true), "₩51,200");
        assert_eq!(currency(-1.0, "CAD", None, true), "-CA$1.00");
        assert_eq!(currency(1.0, "XOF", None, true), "F\u{202f}CFA\u{a0}1");
        assert_eq!(currency(1.234, "XYZ", None, true), "XYZ\u{a0}1.23");
        assert_eq!(currency(1.23456, "CLF", None, true), "CLF\u{a0}1.2346");
        assert_eq!(currency(1.23456, "UYW", None, true), "UYW\u{a0}1.2346");
        assert_eq!(currency(1.23456, "ITL", None, true), "ITL\u{a0}1");
        assert_eq!(currency(1.23456, "XXX", None, true), "¤1.23");
    }

    #[test]
    fn a_currency_code_is_read_in_either_case_as_intl_reads_it() {
        assert_eq!(currency(1.23456, "usd", None, true), "$1.23");
        assert_eq!(currency(1.23456, "jpy", None, true), "¥1");
        assert_eq!(currency(1.23456, "Clf", None, true), "CLF\u{a0}1.2346");
    }

    /// English says `one` for a count that is one at three decimal places,
    /// to which `Intl.PluralRules` rounds it, and `other` for every other.
    #[test]
    fn english_says_one_for_a_count_of_one_at_three_places() {
        // `Intl` rounds the decimal a count is written as, so 0.9995 and
        // 1.0005 are ties, which round away from zero.
        for one in [1.0, -1.0, 1.0001, 0.9995, 1.000_499_999_999] {
            assert_eq!(plural_category(one), "one", "{one}");
        }
        for other in [
            0.0,
            2.0,
            1.5,
            -2.0,
            1.0005,
            -1.0005,
            0.9995 - 1e-12,
            1.001,
            f64::NAN,
        ] {
            assert_eq!(plural_category(other), "other", "{other}");
        }
    }

    fn at(written: &str) -> NaiveDateTime {
        moment(written).expect("the moment reads").at
    }

    /// TR35's offset fields write the offset the moment was written with,
    /// and nothing where it was written with none.
    #[test]
    fn an_offset_field_writes_the_offset_the_moment_was_written_with() {
        let written = |moment_written: &str, pattern: &str| {
            date(moment(moment_written).expect("the moment reads"), pattern)
        };
        let ahead = "2026-12-03T09:30:00+05:30";
        assert_eq!(written(ahead, "HH:mm XXX"), "09:30 +05:30");
        for (pattern, said) in [
            ("X", "+0530"),
            ("XX", "+0530"),
            ("XXXXX", "+05:30"),
            ("x", "+0530"),
            ("xxx", "+05:30"),
            ("Z", "+0530"),
            ("ZZZZ", "GMT+05:30"),
            ("ZZZZZ", "+05:30"),
            ("O", "GMT+5:30"),
            ("OOOO", "GMT+05:30"),
        ] {
            assert_eq!(written(ahead, pattern), said, "{pattern}");
        }
        let behind = "2026-12-03T09:30:00-08";
        assert_eq!(written(behind, "X"), "-08");
        assert_eq!(written(behind, "XXX"), "-08:00");
        assert_eq!(written(behind, "O"), "GMT-8");
        let universal = "2026-12-03T09:30:00Z";
        for (pattern, said) in [
            ("X", "Z"),
            ("XXX", "Z"),
            ("x", "+00"),
            ("xxx", "+00:00"),
            ("Z", "+0000"),
            ("ZZZZ", "GMT"),
            ("ZZZZZ", "Z"),
            ("O", "GMT"),
        ] {
            assert_eq!(written(universal, pattern), said, "{pattern}");
        }
        assert_eq!(written("2026-12-03T09:30:00", "HH:mm XXX O"), "09:30  ");
    }

    #[test]
    fn a_moment_is_read_as_written_whatever_its_offset() {
        assert_eq!(at("2027-03-14T12:00:00Z"), at("2027-03-14T12:00:00"));
        assert_eq!(at("2027-03-14T12:00:00+05:00"), at("2027-03-14T12:00:00"));
        assert_eq!(at("2027-03-14T12:00:00-08:00"), at("2027-03-14T12:00"));
        assert_eq!(at("2027-03-14T12:00:00+0530"), at("2027-03-14T12:00"));
        assert_eq!(at("2027-03-14T12:00:00-03"), at("2027-03-14T12:00"));
        assert_eq!(at("2027-03-14T12:00:00+23:59"), at("2027-03-14T12:00"));
    }

    /// A timestamp may write its `T` and `Z` in lower case, as RFC 3339
    /// allows.
    #[test]
    fn a_moment_reads_with_its_separator_in_lower_case() {
        assert_eq!(
            moment("2027-03-14t12:00:00z"),
            Some(Moment {
                at: at("2027-03-14T12:00:00"),
                offset: Some(0)
            })
        );
        assert_eq!(
            moment("2027-03-14t12:00+05:30"),
            Some(Moment {
                at: at("2027-03-14T12:00"),
                offset: Some(330)
            })
        );
    }

    /// A time written with no date keeps the offset written after it, as a
    /// timestamp does.
    #[test]
    fn a_time_alone_keeps_the_offset_written_after_it() {
        assert_eq!(
            moment("14:30:00+05:30"),
            Some(Moment {
                at: at("14:30:00"),
                offset: Some(330)
            })
        );
        assert_eq!(
            moment("14:30-08"),
            Some(Moment {
                at: at("14:30"),
                offset: Some(-480)
            })
        );
        assert_eq!(moment("14:30:00-5"), None);
    }

    /// What follows the time after a sign is an offset only where it is
    /// written as one, and a moment followed by anything else does not read.
    #[test]
    fn a_moment_followed_by_no_offset_does_not_read() {
        for written in [
            "2027-03-14T12:00:00+oops",
            "2027-03-14T12:00:00+",
            "2027-03-14T12:00:00-5",
            "2027-03-14T12:00:00+05:0",
            "2027-03-14T12:00:00+00:90",
            "2027-03-14T12:00:00+24:00",
            "2027-03-14T12:00:00-0060",
            "2027-03-14 12:00-tide",
        ] {
            assert_eq!(moment(written), None, "{written}");
        }
    }

    #[test]
    fn a_date_pattern_writes_each_field_the_basic_catalog_names() {
        let moment = moment("2027-03-14T15:05:09").expect("the moment reads");
        assert_eq!(date(moment, "EEEE d MMMM yyyy"), "Sunday 14 March 2027");
        assert_eq!(date(moment, "d MMMM yyyy, HH:mm"), "14 March 2027, 15:05");
        assert_eq!(date(moment, "MMM dd, yy"), "Mar 14, 27");
        assert_eq!(date(moment, "E M/d h:mm:ss a"), "Sun 3/14 3:05:09 PM");
    }

    #[test]
    fn quoted_text_in_a_date_pattern_is_written_as_text() {
        let moment = moment("2027-03-14T06:30:00").expect("the moment reads");
        assert_eq!(date(moment, "'at' HH:mm 'o''clock'"), "at 06:30 o'clock");
    }
}
