//! A still of an HTML document: WebKit lays the page out once, off screen,
//! at a fixed size, and its snapshot becomes an ordinary GPUI image.
//!
//! A live [`super::WebPreview`] is a native view that has to be moved to
//! its element after every frame, and that relays its page out whenever its
//! size changes, in another process. Where a page is drawn at a size that
//! changes every frame (the canvas while it zooms), a live view lags its
//! place and makes every web process re-render. A still is painted by GPUI
//! in the same frame as everything around it, scaled by the GPU, so it
//! stays locked to its place at any size and costs nothing to move.

use super::native;
use crate::images::{decode, Picture};
use gpui::{prelude::*, App, AsyncWindowContext, Entity, Global, SharedString, Window};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::Duration;

/// Pages laid out at once; the rest wait their turn (each is a web process).
const AT_ONCE: usize = 3;
/// Finished stills kept before the oldest is dropped.
const KEEP: usize = 96;
/// After the page loads, time for its fonts and scripts to land.
const SETTLE: Duration = Duration::from_millis(250);

/// One page to render: the document and the size it is laid out at.
#[derive(Clone, PartialEq)]
struct Page {
    html: SharedString,
    size: (u32, u32),
}

/// What a place on screen shows: the source it was given, the page built
/// from it, and the last picture it had, drawn while a changed page renders
/// so an edit does not flash.
struct Slot {
    source: String,
    page: Page,
    shown: Option<Picture>,
}

/// The stills, by page, and what each slot shows.
#[derive(Default)]
pub struct Stills {
    pictures: Vec<(Page, Picture)>,
    slots: HashMap<SharedString, Slot>,
    waiting: VecDeque<Page>,
    rendering: usize,
}

struct Store(Entity<Stills>);

impl Global for Store {}

/// The store, for a view that repaints when a still is ready.
pub fn stills(cx: &mut App) -> Entity<Stills> {
    if let Some(store) = cx.try_global::<Store>() {
        return store.0.clone();
    }
    let store = cx.new(|_| Stills::default());
    cx.set_global(Store(store.clone()));
    store
}

/// The still of the page `document` builds from `source`, laid out at
/// `size` points, for the place `slot` names: ready, or what to draw while
/// it renders (the slot's previous still, or loading), or why there is
/// none. `document` runs only when the slot's source or size changes. The
/// first ask starts the render; [`stills`] notifies when it is done.
pub fn still(
    slot: &SharedString,
    source: &str,
    document: impl FnOnce(&str) -> String,
    size: (f32, f32),
    window: &mut Window,
    cx: &mut App,
) -> Picture {
    let size = (size.0.round() as u32, size.1.round() as u32);
    let store = stills(cx);
    store.update(cx, |stills, cx| {
        let current = stills
            .slots
            .get(slot)
            .is_some_and(|known| known.source == source && known.page.size == size);
        if !current {
            let page = Page {
                html: document(source).into(),
                size,
            };
            let shown = stills.slots.remove(slot).and_then(|known| known.shown);
            stills.slots.insert(
                slot.clone(),
                Slot {
                    source: source.to_owned(),
                    page,
                    shown,
                },
            );
        }
        let Some(entry) = stills.slots.get(slot) else {
            return Picture::Loading;
        };
        let page = entry.page.clone();
        let shown = entry.shown.clone();
        match stills.picture(&page) {
            Some(picture @ Picture::Ready { .. }) => {
                if let Some(entry) = stills.slots.get_mut(slot) {
                    entry.shown = Some(picture.clone());
                }
                picture
            }
            Some(failed @ Picture::Failed(_)) => failed,
            found => {
                if found.is_none() {
                    stills.pictures.push((page.clone(), Picture::Loading));
                    stills.waiting.push_back(page);
                    stills.pump(window, cx);
                }
                shown.unwrap_or(Picture::Loading)
            }
        }
    })
}

impl Stills {
    fn picture(&self, page: &Page) -> Option<Picture> {
        self.pictures
            .iter()
            .find(|(known, _)| known == page)
            .map(|(_, picture)| picture.clone())
    }

    /// Start waiting pages while fewer than [`AT_ONCE`] render.
    fn pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while self.rendering < AT_ONCE {
            let Some(page) = self.waiting.pop_front() else {
                return;
            };
            // A page no slot shows any more is not worth a web process.
            if !self.slots.values().any(|slot| slot.page == page) {
                self.pictures.retain(|(known, _)| *known != page);
                continue;
            }
            let Some(view) = native::View::new(window) else {
                self.finish(&page, Picture::Failed("WebKit is not available.".into()));
                continue;
            };
            let view = Rc::new(view);
            view.stage(page.size.0 as f64, page.size.1 as f64);
            view.load(&page.html);
            self.rendering += 1;
            let store = cx.entity();
            window
                .spawn(cx, async move |cx: &mut AsyncWindowContext| {
                    let executor = cx.background_executor().clone();
                    let picture = match super::rendered_png(&view, &executor, SETTLE).await {
                        Ok(png) => decode(png),
                        Err(reason) => Picture::Failed(reason.into()),
                    };
                    drop(view);
                    let _ = cx.update(|window, cx| {
                        store.update(cx, |stills, cx| {
                            stills.rendering -= 1;
                            stills.finish(&page, picture);
                            stills.pump(window, cx);
                            cx.notify();
                        })
                    });
                })
                .detach();
        }
    }

    fn finish(&mut self, page: &Page, picture: Picture) {
        self.pictures.retain(|(known, _)| known != page);
        self.pictures.push((page.clone(), picture));
        // Keep the newest; a page still shown is asked for again if dropped.
        let finished = |picture: &Picture| !matches!(picture, Picture::Loading);
        if self.pictures.iter().filter(|(_, p)| finished(p)).count() > KEEP {
            if let Some(oldest) = self.pictures.iter().position(|(_, p)| finished(p)) {
                self.pictures.remove(oldest);
            }
        }
    }
}
