use gpui::{App, ClickEvent, Window};
use std::rc::Rc;

pub type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

pub type SelectHandler = Rc<dyn Fn(&usize, &mut Window, &mut App) + 'static>;

/// `true` when opened.
pub type ToggleHandler = Rc<dyn Fn(&bool, &mut Window, &mut App) + 'static>;
