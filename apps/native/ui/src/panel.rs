//! Flat surfaces: the sidebar, bars and wells that hold other content.
//!
//! Depth comes from fill and hairline borders, never shadows (`DESIGN.md`).
//! A panel is a flex column; it is `Styled` and a `ParentElement`, so callers
//! size it and pick which edges carry a border (`.border_r_1()`), and the
//! panel supplies the colours.

use crate::theme::{color, theme};
use gpui::{div, prelude::*, AnyElement, App, Refineable, StyleRefinement, Window};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Surface {
    /// `--panel`: sidebar, top bar, status bar, composer bar.
    #[default]
    Panel,
    /// `--panel-2`: raised controls and cards.
    Raised,
    /// `--bg`: code wells and the app background.
    Well,
}

#[derive(IntoElement)]
pub struct Panel {
    surface: Surface,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl Panel {
    pub fn new() -> Self {
        Self {
            surface: Surface::Panel,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    pub fn surface(mut self, surface: Surface) -> Self {
        self.surface = surface;
        self
    }
}

impl Default for Panel {
    fn default() -> Self {
        Self::new()
    }
}

impl Styled for Panel {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for Panel {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements)
    }
}

impl RenderOnce for Panel {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let fill = match self.surface {
            Surface::Panel => base.panel,
            Surface::Raised => base.panel_2,
            Surface::Well => base.bg,
        };
        let line = match self.surface {
            Surface::Well => base.line_soft,
            _ => base.line,
        };
        // The caller's styles are applied after these defaults.
        let mut el = div()
            .flex()
            .flex_col()
            .bg(color(fill))
            .border_color(color(line));
        el.style().refine(&self.style);
        el.children(self.children)
    }
}
