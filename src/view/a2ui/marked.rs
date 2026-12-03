//! The part of a bead's description that its A2UI surface replaces, which
//! the convention's section 2 marks with two marker lines.

/// The line that opens the part a surface replaces, once trimmed.
const OPENS: &str = "<!-- a2ui -->";
/// The line that closes the part a surface replaces, once trimmed.
const CLOSES: &str = "<!-- /a2ui -->";

/// What the window draws of `description` above the bead's surface: all of
/// it but the marked part and its marker lines.
pub fn above_surface(description: &str) -> String {
    drawn(description, |line, (opens, closes)| {
        !(opens..=closes).contains(&line)
    })
}

/// What the window draws of `description` where it draws no surface: all
/// of it but the marker lines.
pub fn without_surface(description: &str) -> String {
    drawn(description, |line, (opens, closes)| {
        line != opens && line != closes
    })
}

/// `description` with only the lines `kept` keeps, given each line's index
/// and the indices of the marker lines. A description whose markers are not
/// well-formed is drawn whole.
fn drawn(description: &str, kept: impl Fn(usize, (usize, usize)) -> bool) -> String {
    let lines: Vec<&str> = description.split('\n').collect();
    let Some(markers) = well_formed(&lines) else {
        return description.to_string();
    };
    lines
        .iter()
        .enumerate()
        .filter(|&(line, _)| kept(line, markers))
        .map(|(_, text)| *text)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The indices of the opening and closing marker lines among `lines`, where
/// there is exactly one of each and the opening line comes first.
fn well_formed(lines: &[&str]) -> Option<(usize, usize)> {
    let only = |marker: &str| {
        let mut at = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.trim() == marker)
            .map(|(at, _)| at);
        let first = at.next()?;
        at.next().is_none().then_some(first)
    };
    let (opens, closes) = (only(OPENS)?, only(CLOSES)?);
    (opens < closes).then_some((opens, closes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_description_with_no_markers_is_drawn_whole() {
        let description = "The tide gauge reads high.\n\nCheck it at noon.";
        assert_eq!(above_surface(description), description);
        assert_eq!(without_surface(description), description);
    }

    #[test]
    fn a_second_opening_or_closing_line_leaves_the_markers_not_well_formed() {
        for description in [
            "Before.\n<!-- a2ui -->\nAsked.\n<!-- a2ui -->\nAgain.\n<!-- /a2ui -->\nAfter.",
            "Before.\n<!-- a2ui -->\nAsked.\n<!-- /a2ui -->\nAgain.\n<!-- /a2ui -->\nAfter.",
            "Before.\n<!-- a2ui -->\nAsked, with no close.",
            "Before.\n<!-- /a2ui -->\nClosed, with no open.",
        ] {
            assert_eq!(above_surface(description), description);
            assert_eq!(without_surface(description), description);
        }
    }

    #[test]
    fn a_marker_is_a_whole_line_whatever_whitespace_surrounds_it() {
        let description = "Before.\r\n\t<!-- a2ui -->  \r\nAsked.\r\n<!-- /a2ui -->\r\nAfter.";
        assert_eq!(above_surface(description), "Before.\r\nAfter.");
        assert_eq!(without_surface(description), "Before.\r\nAsked.\r\nAfter.");
    }

    #[test]
    fn a_line_holding_more_than_a_marker_is_no_marker() {
        for description in [
            "Before.\n<!--a2ui-->\nAsked.\n<!-- /a2ui -->\nAfter.",
            "Before.\nSee <!-- a2ui -->\nAsked.\n<!-- /a2ui -->\nAfter.",
            "Before.\n<!-- A2UI -->\nAsked.\n<!-- /a2ui -->\nAfter.",
        ] {
            assert_eq!(above_surface(description), description);
        }
    }

    #[test]
    fn a_part_marked_from_the_first_line_to_the_last_leaves_nothing_above_the_surface() {
        let description = "<!-- a2ui -->\nAll of it.\n<!-- /a2ui -->";
        assert_eq!(above_surface(description), "");
        assert_eq!(without_surface(description), "All of it.");
    }
}
