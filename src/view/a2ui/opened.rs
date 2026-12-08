//! What the reader has opened on a surface in the bead window: the tab each
//! Tabs shows and the Modals open. Opening either writes nothing, so a
//! press opens one on any bead, as it does on the page.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::drawn::ROOT;
use super::{Children, Component, Pressable, Surface};

/// Where a component is drawn: its id, and `Pressable::at`'s place.
type Place = (String, Vec<usize>);

/// The tab each Tabs shows and the Modals open, each by the place it is
/// drawn at.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Opened {
    /// The tab each Tabs shows, counted from 0, where the reader chose one.
    tabs: BTreeMap<Place, usize>,
    /// Each Modal open, in the order the reader opened them.
    modals: Vec<Place>,
}

/// What the reader has done to a surface in the bead window: the data model
/// with the values entered into its inputs, where they entered any, the
/// place in it of each value they gave, and what they opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Touched {
    pub(crate) model: Option<Value>,
    /// The JSON Pointer of each value the reader gave, as A2UI's renderer
    /// writes it.
    pub(crate) given: BTreeSet<String>,
    /// Whether the stored surface changed under the reader and left out
    /// something they gave, since they last gave anything.
    pub(crate) dropped: bool,
    pub(crate) opened: Opened,
}

impl Opened {
    /// The tab the Tabs `id` drawn at `at` shows, of the `tabs` it has. Like
    /// A2UI's renderer, it shows its first where the one chosen is gone.
    pub(super) fn tab(&self, id: &str, at: &[usize], tabs: usize) -> usize {
        self.tabs
            .get(&(id.to_string(), at.to_vec()))
            .copied()
            .filter(|tab| *tab < tabs)
            .unwrap_or(0)
    }

    /// Whether the Modal `id` drawn at `at` is open.
    pub(super) fn open(&self, id: &str, at: &[usize]) -> bool {
        self.modals
            .iter()
            .any(|(open, place)| open == id && place == at)
    }

    /// These, with the Tabs at `place` showing its tab `tab`.
    fn choosing(mut self, place: Place, tab: usize) -> Self {
        self.tabs.insert(place, tab);
        self
    }

    /// These, with the Modal at `place` closed where it was open, and
    /// opened where it was not.
    fn toggling(mut self, place: Place) -> Self {
        match self.modals.iter().position(|open| *open == place) {
            Some(open) => {
                self.modals.remove(open);
            }
            None => self.modals.push(place),
        }
        self
    }

    /// These, with the Modal at `place` open.
    fn opening(mut self, place: Place) -> Self {
        if !self.modals.contains(&place) {
            self.modals.push(place);
        }
        self
    }

    /// These with the Modal opened last closed, where one is open.
    pub(crate) fn closing_the_last(&self) -> Option<Opened> {
        let mut closed = self.clone();
        closed.modals.pop()?;
        Some(closed)
    }

    /// The Modal opened last, as a press names it, where one is open.
    pub(crate) fn last_open(&self) -> Option<Pressable> {
        self.modals.last().map(|(id, at)| Pressable {
            id: id.clone(),
            at: at.clone(),
            choice: None,
        })
    }
}

impl Surface {
    /// The surface drawn and pressed with what the reader opened on it.
    pub(crate) fn with_opened(self, opened: Opened) -> Surface {
        Surface { opened, ..self }
    }

    /// What the reader has opened on the surface.
    pub(crate) fn opened(&self) -> &Opened {
        &self.opened
    }

    /// The surface with what the reader has done to it.
    pub(crate) fn touched_by(self, touched: &Touched) -> Surface {
        let surface = self.with_opened(touched.opened.clone());
        match &touched.model {
            Some(model) => surface.with_model(model.clone()),
            None => surface,
        }
    }

    /// What a press on `pressable` opens or closes, where it is a tab's
    /// title or a Modal's trigger.
    pub(super) fn opens(&self, component: &Component, pressable: &Pressable) -> Option<Opened> {
        let place = (pressable.id.clone(), pressable.at.clone());
        match (component, pressable.choice) {
            (Component::Tabs(tabs), Some(tab)) if tab < tabs.len() => {
                Some(self.opened.clone().choosing(place, tab))
            }
            (Component::Modal { .. }, None) => Some(self.opened.clone().toggling(place)),
            _ => None,
        }
    }

    /// `opened` with each Modal open whose trigger draws `pressable`, since
    /// a press there reaches the trigger too, as a click on the page does.
    pub(crate) fn opened_by(&self, pressable: &Pressable, opened: Opened) -> Opened {
        let mut opened = opened;
        let mut id = ROOT;
        let mut at = Vec::new();
        let mut rest = pressable.at.as_slice();
        while let (Some((&step, after)), Some(component)) =
            (rest.split_first(), self.components.get(id))
        {
            id = match component {
                Component::Card(child) | Component::Button { child, .. } => {
                    id = child;
                    continue;
                }
                Component::Column(children, _)
                | Component::Row(children, _)
                | Component::List { children, .. } => match children {
                    Children::Listed(ids) => match ids.get(step) {
                        Some(child) => child,
                        None => break,
                    },
                    Children::Template { component, .. } => component,
                },
                Component::Tabs(tabs) => match tabs.get(step) {
                    Some(tab) => &tab.child,
                    None => break,
                },
                Component::Modal { trigger, content } => {
                    if step == 0 {
                        opened = opened.opening((id.to_string(), at.clone()));
                        trigger
                    } else {
                        content
                    }
                }
                _ => break,
            };
            at.push(step);
            rest = after;
        }
        opened
    }
}
