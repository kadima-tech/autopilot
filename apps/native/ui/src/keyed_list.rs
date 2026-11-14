//! A virtualized, variable-height list whose rows are identified by key.
//!
//! GPUI's [`list`] only lays out the rows in view, but its [`ListState`] has to
//! be told when rows come and go. [`KeyedList`] compares the keys it was last
//! given with the current ones and splices only the range that changed, so a
//! refresh that leaves the rows alone keeps the scroll position and the
//! measured heights.

use gpui::{list, px, AnyElement, App, List, ListAlignment, ListState, Window};
use std::ops::Range;

/// Rows rendered beyond the visible area, so a fast scroll does not show gaps.
const OVERDRAW: f32 = 300.;

pub struct KeyedList {
    state: ListState,
    keys: Vec<String>,
}

impl Default for KeyedList {
    fn default() -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            keys: Vec::new(),
        }
    }
}

impl KeyedList {
    /// Match the rows to `keys`, then build the list element.
    pub fn render<'a>(
        &mut self,
        keys: impl IntoIterator<Item = &'a str>,
        render_row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> List {
        let keys: Vec<String> = keys.into_iter().map(str::to_owned).collect();
        if let Some((old, count)) = changed_range(&self.keys, &keys) {
            self.state.splice(old, count);
            self.keys = keys;
        }
        list(self.state.clone(), render_row)
    }
}

/// The range of `old` replaced in `new` and how many rows replace it, or
/// `None` when nothing changed.
fn changed_range<T: PartialEq>(old: &[T], new: &[T]) -> Option<(Range<usize>, usize)> {
    if old == new {
        return None;
    }
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    Some((prefix..old.len() - suffix, new.len() - prefix - suffix))
}

#[cfg(test)]
mod tests {
    use super::changed_range;

    #[test]
    fn splices_only_the_rows_that_changed() {
        assert_eq!(changed_range(&[1, 2, 3], &[1, 2, 3]), None);
        assert_eq!(changed_range::<u8>(&[], &[1, 2]), Some((0..0, 2)));
        assert_eq!(changed_range(&[1, 2], &[]), Some((0..2, 0)));
        assert_eq!(changed_range(&[1, 2, 3], &[1, 9, 3]), Some((1..2, 1)));
        assert_eq!(changed_range(&[1, 2, 3], &[1, 2, 3, 4]), Some((3..3, 1)));
        assert_eq!(changed_range(&[1, 2, 3], &[0, 1, 2, 3]), Some((0..0, 1)));
        assert_eq!(changed_range(&[1, 2, 3, 4], &[1, 4]), Some((1..3, 0)));
        assert_eq!(changed_range(&[1, 1], &[1, 1, 1]), Some((2..2, 1)));
        assert_eq!(changed_range(&[1, 2, 3], &[3, 2, 1]), Some((0..3, 3)));
    }
}
