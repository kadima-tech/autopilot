//! Callback types shared by the components.
//!
//! Every component reports user intent the same way: a handler with the
//! value, the window and the app, so `cx.listener(|this, value: &T, window,
//! cx| …)` plugs into any of them. Components are controlled: they render the
//! state they are given and never change it themselves.

use gpui::{App, ClickEvent, Window};
use std::rc::Rc;

pub type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// The user picked an item (a tab, a segment, a list row): its index.
pub type SelectHandler = Rc<dyn Fn(&usize, &mut Window, &mut App) + 'static>;

/// The user opened (`true`) or closed (`false`) something.
pub type ToggleHandler = Rc<dyn Fn(&bool, &mut Window, &mut App) + 'static>;
