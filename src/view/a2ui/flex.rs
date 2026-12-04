//! How a Row and a Column place their children, as the flexbox `bdi web`'s
//! renderer lays them out in: the columns each child of a Row takes along
//! it, and where the room its children leave goes.

/// Where a Row or a Column puts the room its children leave along it, as
/// A2UI's `justify` names it. `stretch` places children as `start` does,
/// as it does in a flexbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Justify {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

impl Justify {
    /// The placing A2UI names `written`, which the surface has already
    /// checked is one the catalog offers.
    pub(super) fn named(written: &str) -> Self {
        match written {
            "center" => Justify::Center,
            "end" => Justify::End,
            "spaceBetween" => Justify::SpaceBetween,
            "spaceAround" => Justify::SpaceAround,
            "spaceEvenly" => Justify::SpaceEvenly,
            _ => Justify::Start,
        }
    }

    /// The units of `spare` laid before each of `count` children.
    pub(super) fn leads(self, spare: usize, count: usize) -> Vec<usize> {
        if count == 0 {
            return Vec::new();
        }
        let spare = spare as f64;
        let n = count as f64;
        let (first, between) = match self {
            Justify::Start => (0.0, 0.0),
            Justify::Center => (spare / 2.0, 0.0),
            Justify::End => (spare, 0.0),
            Justify::SpaceBetween if count == 1 => (0.0, 0.0),
            Justify::SpaceBetween => (0.0, spare / (n - 1.0)),
            Justify::SpaceAround => (spare / n / 2.0, spare / n),
            Justify::SpaceEvenly => (spare / (n + 1.0), spare / (n + 1.0)),
        };
        let mut leads = vec![between; count];
        leads[0] = first;
        whole(&leads, f64::floor)
    }
}

/// Where a Row or a Column puts each child across itself, as A2UI's `align`
/// names it. A child stretched across is drawn to fill the room, which a
/// placing cannot do, so the drawing does it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Align {
    Start,
    Center,
    End,
    #[default]
    Stretch,
}

impl Align {
    /// The placing A2UI names `written`, which the surface has already
    /// checked is one the catalog offers.
    pub(super) fn named(written: &str) -> Self {
        match written {
            "start" => Align::Start,
            "center" => Align::Center,
            "end" => Align::End,
            _ => Align::Stretch,
        }
    }

    /// The units of `spare` laid before a child.
    pub(super) fn lead(self, spare: usize) -> usize {
        match self {
            Align::Start | Align::Stretch => 0,
            Align::Center => spare / 2,
            Align::End => spare,
        }
    }
}

/// How a Row or a Column places its children.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Placing {
    pub(super) justify: Justify,
    pub(super) align: Align,
}

/// One child of a Row, as laying the Row out weighs it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Along {
    /// The columns it takes drawn at its own width.
    pub(super) own: usize,
    /// The fewest columns it may be squeezed to.
    pub(super) least: usize,
    /// Its share of the room the unweighted children leave, where it has
    /// one. A weighted child starts from no columns at all.
    pub(super) weight: Option<f64>,
}

/// The columns each child takes along `room`, laid out as a flexbox lays
/// out a row that does not wrap, or nothing where `room` cannot give every
/// child its least.
///
/// Where the children fit, each weighted child takes its weight's share of
/// what the others leave, and an unweighted one takes its own width. Where
/// they do not, the unweighted children give up columns in proportion to
/// their own widths. A child that would end up with fewer columns than its
/// least is held at its least, and the rest are laid out again around it.
pub(super) fn widths(children: &[Along], room: usize) -> Option<Vec<usize>> {
    if children.iter().map(|child| child.least).sum::<usize>() > room {
        return None;
    }
    let start = |child: &Along| {
        if child.weight.is_some() {
            0.0
        } else {
            child.own as f64
        }
    };
    let room = room as f64;
    let at_least = |child: &Along| start(child).max(child.least as f64);
    let growing = children.iter().map(at_least).sum::<f64>() <= room;
    // Weights are shares of one another, so dividing each by the heaviest
    // keeps their sum finite without changing them where they sum past one.
    let heaviest = children
        .iter()
        .filter_map(|child| child.weight)
        .fold(1.0, f64::max);
    let factor = |child: &Along| {
        if growing {
            child.weight.unwrap_or(0.0) / heaviest
        } else {
            start(child)
        }
    };
    // A child that cannot grow or shrink keeps the width it starts at,
    // and so does one held at its least before anything shrinks.
    let mut held: Vec<Option<f64>> = children
        .iter()
        .map(|child| {
            let fixed = factor(child) == 0.0 || (!growing && start(child) < child.least as f64);
            fixed.then(|| at_least(child))
        })
        .collect();
    let mut left_at_first = None;
    loop {
        let taken: f64 = children
            .iter()
            .zip(&held)
            .map(|(child, held)| held.unwrap_or_else(|| start(child)))
            .sum();
        let left = room - taken;
        let left_at_first = *left_at_first.get_or_insert(left);
        let free = || {
            children
                .iter()
                .zip(&held)
                .filter(|(_, held)| held.is_none())
        };
        let factors: f64 = free().map(|(child, _)| factor(child)).sum();
        // A flexbox hands out only part of the room where the weights sum
        // to less than one: that part of the room left before any child
        // was held, or all that is left now where that is less.
        let shared = if growing && factors < 1.0 {
            (left_at_first * factors).min(left)
        } else {
            left
        };
        let target = |child: &Along| {
            if factors > 0.0 {
                start(child) + shared * factor(child) / factors
            } else {
                start(child)
            }
        };
        let squeezed: Vec<usize> = children
            .iter()
            .zip(&held)
            .enumerate()
            .filter(|(_, (child, held))| held.is_none() && target(child) < child.least as f64)
            .map(|(at, _)| at)
            .collect();
        if squeezed.is_empty() {
            let widths: Vec<f64> = children
                .iter()
                .zip(&held)
                .map(|(child, held)| held.unwrap_or_else(|| target(child)))
                .collect();
            return Some(whole(&widths, f64::round));
        }
        for at in squeezed {
            held[at] = Some(children[at].least as f64);
        }
    }
}

/// `parts` as whole units, each the difference between the running totals
/// before and after it once `to_whole` has made each total whole, so the
/// whole parts add up to their total made whole, and a part that is whole
/// already stays as it is.
fn whole(parts: &[f64], to_whole: fn(f64) -> f64) -> Vec<usize> {
    // A running total that should land on a whole number can fall short of
    // it by a rounding error, which flooring it would turn into a unit.
    const ERROR: f64 = 1e-9;
    let mut total = 0.0;
    let mut before = 0.0;
    parts
        .iter()
        .map(|part| {
            total += part;
            let after = to_whole(total + ERROR);
            let whole = after - before;
            before = after;
            whole.max(0.0) as usize
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own(own: usize) -> Along {
        Along {
            own,
            least: own.min(12),
            weight: None,
        }
    }

    fn weighted(weight: f64) -> Along {
        Along {
            own: 40,
            least: 12,
            weight: Some(weight),
        }
    }

    /// Children that fit take their own widths, and leave the rest.
    #[test]
    fn children_that_fit_take_their_own_widths() {
        assert_eq!(widths(&[own(10), own(20)], 78), Some(vec![10, 20]));
    }

    /// Weighted children share the whole room by their weights.
    #[test]
    fn weighted_children_share_the_room_by_their_weights() {
        assert_eq!(
            widths(&[weighted(1.0), weighted(3.0)], 80),
            Some(vec![20, 60])
        );
    }

    /// A weighted child shares what the unweighted children leave.
    #[test]
    fn a_weighted_child_takes_what_the_others_leave() {
        assert_eq!(widths(&[own(10), weighted(1.0)], 78), Some(vec![10, 68]));
    }

    /// Weights summing to less than one hand out only their part of the room.
    #[test]
    fn weights_under_one_hand_out_only_their_part() {
        assert_eq!(widths(&[weighted(0.5)], 80), Some(vec![40]));
    }

    /// Weights under one hand out their part of the room the children
    /// started with, so where one is held at its least the other takes
    /// what is left of the room, not its part of what is left.
    #[test]
    fn weights_under_one_hand_out_their_part_of_the_room_they_started_with() {
        assert_eq!(
            widths(&[weighted(0.2), weighted(0.8)], 40),
            Some(vec![12, 28])
        );
    }

    /// Children too wide give up columns in proportion to their widths, so
    /// two as wide as the room take half each.
    #[test]
    fn children_too_wide_give_up_columns_in_proportion() {
        assert_eq!(widths(&[own(78), own(78)], 78), Some(vec![39, 39]));
        assert_eq!(widths(&[own(60), own(30)], 60), Some(vec![40, 20]));
    }

    /// A child squeezed below its least is held there, and the others give
    /// up the columns it keeps.
    #[test]
    fn a_child_squeezed_below_its_least_is_held_there() {
        assert_eq!(widths(&[own(100), own(13)], 50), Some(vec![38, 12]));
        assert_eq!(widths(&[own(100), weighted(1.0)], 50), Some(vec![38, 12]));
    }

    /// A weighted child's least counts against the room before the others
    /// are sized, so a child exactly as wide as the room gives it up.
    #[test]
    fn a_weighted_childs_least_is_room_the_others_give_up() {
        assert_eq!(widths(&[own(38), weighted(1.0)], 38), Some(vec![26, 12]));
    }

    /// Children whose least widths do not fit are not laid out across.
    #[test]
    fn children_whose_least_does_not_fit_are_not_laid_out() {
        assert_eq!(widths(&[own(20), own(20)], 23), None);
    }

    /// Weights as heavy as a number can be still share the room by their
    /// ratio.
    #[test]
    fn the_heaviest_weights_still_share_the_room() {
        assert_eq!(
            widths(&[weighted(f64::MAX), weighted(f64::MAX)], 80),
            Some(vec![40, 40])
        );
    }

    /// The widths add up to the room they share, however it divides.
    #[test]
    fn the_widths_add_up_to_the_room_they_share() {
        let laid = widths(&[weighted(1.0), weighted(1.0), weighted(1.0)], 80).unwrap();
        assert_eq!(laid.iter().sum::<usize>(), 80);
    }

    /// Each placing lays the spare room where a flexbox does.
    #[test]
    fn each_justify_lays_the_spare_room_where_a_flexbox_does() {
        assert_eq!(Justify::Start.leads(12, 3), [0, 0, 0]);
        assert_eq!(Justify::Center.leads(12, 3), [6, 0, 0]);
        assert_eq!(Justify::End.leads(12, 3), [12, 0, 0]);
        assert_eq!(Justify::SpaceBetween.leads(12, 3), [0, 6, 6]);
        assert_eq!(Justify::SpaceBetween.leads(12, 1), [0]);
        assert_eq!(Justify::SpaceAround.leads(12, 3), [2, 4, 4]);
        assert_eq!(Justify::SpaceEvenly.leads(12, 3), [3, 3, 3]);
    }

    /// Spare room that does not divide evenly is laid whole, and never
    /// more of it than there is.
    #[test]
    fn spare_room_that_does_not_divide_is_laid_whole() {
        assert_eq!(Justify::SpaceBetween.leads(10, 4), [0, 3, 3, 4]);
        assert_eq!(Justify::Center.leads(5, 1), [2]);
        assert!(Justify::SpaceEvenly.leads(7, 3).iter().sum::<usize>() <= 7);
    }

    /// A child is placed across at the start, the middle or the end.
    #[test]
    fn a_child_is_placed_across_where_align_says() {
        assert_eq!(Align::Start.lead(9), 0);
        assert_eq!(Align::Stretch.lead(9), 0);
        assert_eq!(Align::Center.lead(9), 4);
        assert_eq!(Align::End.lead(9), 9);
    }
}
