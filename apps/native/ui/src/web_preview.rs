//! [`WebPreview`]: a live HTML document in the layout, for previews the web
//! former workbench rendered in a sandboxed `<iframe srcdoc>`.
//!
//! GPUI cannot render HTML, so on macOS the element hosts the system WebKit
//! (`WKWebView`) as a child NSView of the window, above GPUI's own view, and
//! moves it each frame to the element's painted bounds clipped to its content
//! mask. A preview shows only while its element is painted: its NSView lives
//! in the element's state, which GPUI drops the first frame the element is
//! not drawn (another tab or screen, the window closing).
//!
//! A native view always draws above GPUI's layer, so anything GPUI paints
//! over a preview has to say so: [`cover`] marks an overlay (the dialog, a
//! select's menu, the full-screen viewer), and a preview painted before a
//! cover hides until the cover goes. Previews painted after it (inside the
//! viewer) still show.
//!
//! A page drawn at a size that changes every frame (the canvas zooming)
//! should be a [`still`] instead: an image of the page rendered once, which
//! GPUI paints and scales in the same frame as everything around it.
//!
//! Off macOS, [`SUPPORTED`] is false and the element paints nothing; callers
//! report the preview as unavailable.

use gpui::{
    App, BackgroundExecutor, Bounds, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Refineable, SharedString, Style, StyleRefinement, Styled,
    Window,
};
use std::time::Duration;

mod still;

pub use still::{still, stills, Stills};

pub const SUPPORTED: bool = cfg!(target_os = "macos");

/// A preview the last frame showed, for a window capture: a native view is
/// not in the frame GPUI renders, so the capture asks WebKit for the
/// preview's own image and draws it over [`ShownPreview::bounds`], cut to
/// [`ShownPreview::clip`] (both window points from the top left).
pub struct ShownPreview {
    pub bounds: Bounds<Pixels>,
    pub clip: Bounds<Pixels>,
    view: std::rc::Rc<native::View>,
}

/// WebKit's answer to [`ShownPreview::snapshot`], once it comes: a PNG, or
/// why there is none.
pub type Snapshot = std::rc::Rc<std::cell::RefCell<Option<Result<Vec<u8>, String>>>>;

impl ShownPreview {
    /// WebKit's PNG of the preview once its document has loaded.
    pub async fn png(&self, executor: &BackgroundExecutor) -> Result<Vec<u8>, String> {
        rendered_png(&self.view, executor, Duration::ZERO).await
    }
}

/// How long a preview gets to finish loading, and then to answer.
const RENDER_WAIT: Duration = Duration::from_secs(4);

/// WebKit's PNG of `view`: once its document has loaded and `settle` more
/// has passed (for late fonts and scripts), or why there is none.
async fn rendered_png(
    view: &native::View,
    executor: &BackgroundExecutor,
    settle: Duration,
) -> Result<Vec<u8>, String> {
    let tick = Duration::from_millis(100);
    let mut waited = Duration::ZERO;
    while view.loading() && waited < RENDER_WAIT {
        executor.timer(tick).await;
        waited += tick;
    }
    if view.loading() {
        return Err(format!(
            "its document was still loading after {} s",
            RENDER_WAIT.as_secs()
        ));
    }
    if !settle.is_zero() {
        executor.timer(settle).await;
    }
    let snapshot = view.snapshot();
    let mut waited = Duration::ZERO;
    loop {
        if let Some(answer) = snapshot.borrow_mut().take() {
            return answer;
        }
        if waited >= RENDER_WAIT {
            return Err(format!(
                "WebKit did not answer the snapshot within {} s",
                RENDER_WAIT.as_secs()
            ));
        }
        executor.timer(tick).await;
        waited += tick;
    }
}

/// The previews showing in the last painted frame.
pub fn shown() -> Vec<ShownPreview> {
    frame::shown()
}

/// A sandboxed HTML document (`html` is loaded as is: put the content
/// policy in it) that fills its layout bounds.
pub struct WebPreview {
    id: ElementId,
    html: SharedString,
    style: StyleRefinement,
}

pub fn web_preview(id: impl Into<ElementId>, html: impl Into<SharedString>) -> WebPreview {
    WebPreview {
        id: id.into(),
        html: html.into(),
        style: StyleRefinement::default(),
    }
}

impl Styled for WebPreview {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl IntoElement for WebPreview {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for WebPreview {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.refine(&self.style);
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
        frame::prepaint();
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        let Some(id) = id else {
            return;
        };
        let clip = window.content_mask().bounds.intersect(&bounds);
        let html = self.html.clone();
        window.with_element_state::<Option<frame::Slot>, _>(id, |slot, window| {
            let slot = slot
                .flatten()
                .or_else(|| frame::Slot::new(window))
                .map(|mut slot| {
                    slot.paint(&html, bounds, clip);
                    slot
                });
            ((), slot)
        });
        frame::schedule(window);
    }
}

/// Marks an overlay GPUI paints over the window: previews painted before it
/// hide while it is painted.
pub fn cover() -> Cover {
    Cover
}

pub struct Cover;

impl IntoElement for Cover {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Cover {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            position: gpui::Position::Absolute,
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
        frame::prepaint();
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        frame::cover();
        frame::schedule(window);
    }
}

/// The paint order of one frame's previews and covers, applied to the
/// native views at the start of the next frame, once every overlay of this
/// one has painted.
mod frame {
    use super::native;
    use gpui::{Bounds, Pixels, SharedString, Window};
    use std::cell::{Cell, RefCell};
    use std::rc::{Rc, Weak};

    enum Mark {
        Cover,
        Preview {
            view: Weak<native::View>,
            bounds: Bounds<Pixels>,
            clip: Bounds<Pixels>,
        },
    }

    thread_local! {
        static LOG: RefCell<Vec<Mark>> = const { RefCell::new(Vec::new()) };
        static PAINTED: Cell<bool> = const { Cell::new(false) };
        static SCHEDULED: Cell<bool> = const { Cell::new(false) };
    }

    /// Every prepaint of a draw comes before its paints, so the first
    /// prepaint after a paint starts a new frame.
    pub fn prepaint() {
        if PAINTED.replace(false) {
            LOG.with_borrow_mut(Vec::clear);
        }
    }

    pub fn cover() {
        PAINTED.set(true);
        LOG.with_borrow_mut(|log| log.push(Mark::Cover));
    }

    pub fn schedule(window: &mut Window) {
        if !SCHEDULED.replace(true) {
            window.on_next_frame(|_, _| apply());
        }
    }

    fn apply() {
        SCHEDULED.set(false);
        LOG.with_borrow(|log| {
            let covers = log.iter().filter(|m| matches!(m, Mark::Cover)).count();
            let mut seen = 0;
            for mark in log {
                match mark {
                    Mark::Cover => seen += 1,
                    Mark::Preview { view, bounds, clip } => {
                        if let Some(view) = view.upgrade() {
                            view.place(*bounds, *clip, seen == covers);
                        }
                    }
                }
            }
        });
    }

    pub fn shown() -> Vec<super::ShownPreview> {
        LOG.with_borrow(|log| {
            let covers = log.iter().filter(|m| matches!(m, Mark::Cover)).count();
            let mut seen = 0;
            let mut shown = Vec::new();
            for mark in log {
                match mark {
                    Mark::Cover => seen += 1,
                    Mark::Preview { view, bounds, clip } => {
                        if let Some(view) = view.upgrade() {
                            if seen == covers && !clip.is_empty() {
                                shown.push(super::ShownPreview {
                                    bounds: *bounds,
                                    clip: *clip,
                                    view,
                                });
                            }
                        }
                    }
                }
            }
            shown
        })
    }

    /// The element state: one native view for as long as the element paints.
    pub struct Slot {
        view: Rc<native::View>,
        html: SharedString,
    }

    impl Slot {
        pub fn new(window: &Window) -> Option<Self> {
            native::View::new(window).map(|view| Self {
                view: Rc::new(view),
                html: SharedString::default(),
            })
        }

        pub fn paint(&mut self, html: &SharedString, bounds: Bounds<Pixels>, clip: Bounds<Pixels>) {
            if *html != self.html {
                self.html = html.clone();
                self.view.load(html);
            }
            PAINTED.set(true);
            LOG.with_borrow_mut(|log| {
                log.push(Mark::Preview {
                    view: Rc::downgrade(&self.view),
                    bounds,
                    clip,
                })
            });
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod native {
    use gpui::{Bounds, Pixels, Window};

    pub struct View;

    impl View {
        pub fn new(_: &Window) -> Option<Self> {
            None
        }

        pub fn load(&self, _: &str) {}

        pub fn place(&self, _: Bounds<Pixels>, _: Bounds<Pixels>, _: bool) {}

        pub fn stage(&self, _: f64, _: f64) {}

        pub fn loading(&self) -> bool {
            false
        }

        pub fn snapshot(&self) -> super::Snapshot {
            Default::default()
        }
    }
}

#[cfg(target_os = "macos")]
mod native {
    use autopilot_shared::design::preview::{preview_navigation, PreviewNavigation};
    use block2::{DynBlock, RcBlock};
    use gpui::{Bounds, Pixels, Window};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{class, define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSEvent, NSResponder, NSView, NSWindowOrderingMode, NSWorkspace};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, NSURL};
    use objc2_web_kit::{
        WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationType,
        WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
    };
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::cell::Cell;

    const ESCAPE_KEY_CODE: u16 = 53;

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "AutopilotPreviewNavigation"]
        struct Navigation;

        unsafe impl NSObjectProtocol for Navigation {}

        unsafe impl WKNavigationDelegate for Navigation {
            #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
            fn decide(
                &self,
                _web_view: &WKWebView,
                action: &WKNavigationAction,
                handler: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
            ) {
                let url = unsafe { action.request() }
                    .URL()
                    .and_then(|url| url.absoluteString())
                    .map(|url| url.to_string())
                    .unwrap_or_default();
                let link = unsafe { action.navigationType() } == WKNavigationType::LinkActivated
                    || unsafe { action.targetFrame() }.is_none();
                let policy = match preview_navigation(&url, link) {
                    PreviewNavigation::Allow => WKNavigationActionPolicy::Allow,
                    PreviewNavigation::OpenExternally(url) => {
                        if let Some(url) = NSURL::URLWithString(&NSString::from_str(&url)) {
                            NSWorkspace::sharedWorkspace().openURL(&url);
                        }
                        WKNavigationActionPolicy::Cancel
                    }
                    PreviewNavigation::Cancel => WKNavigationActionPolicy::Cancel,
                };
                handler.call((policy,));
            }
        }
    );

    impl Navigation {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(());
            unsafe { msg_send![super(this), init] }
        }
    }

    define_class!(
        /// A preview that gives Escape back to GPUI, so the viewer closes
        /// even with focus inside the prototype (the web relays it with a
        /// `postMessage`).
        #[unsafe(super(WKWebView, NSView, NSResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "AutopilotPreviewWebView"]
        #[ivars = Cell<usize>]
        struct PreviewWebView;

        impl PreviewWebView {
            #[unsafe(method(keyDown:))]
            fn key_down(&self, event: &NSEvent) {
                if event.keyCode() == ESCAPE_KEY_CODE {
                    let host = self.ivars().get() as *mut NSView;
                    if let (Some(window), Some(host)) = (self.window(), unsafe { host.as_ref() }) {
                        window.makeFirstResponder(Some(host));
                        let _: () = unsafe { msg_send![host, keyDown: event] };
                        return;
                    }
                }
                let _: () = unsafe { msg_send![super(self), keyDown: event] };
            }
        }
    );

    /// A clipping container over GPUI's view, holding the web view at the
    /// element's full bounds so a scrolled-off part is cut, not squeezed.
    pub struct View {
        container: Retained<NSView>,
        web: Retained<PreviewWebView>,
        host: Retained<NSView>,
        _navigation: Retained<Navigation>,
        shown: Cell<bool>,
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    }

    impl View {
        pub fn new(window: &Window) -> Option<Self> {
            let mtm = MainThreadMarker::new()?;
            let handle = HasWindowHandle::window_handle(window).ok()?;
            let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
                return None;
            };
            // SAFETY: GPUI's AppKit handle is its live NSView, retained here.
            let host: Retained<NSView> =
                unsafe { Retained::retain(appkit.ns_view.as_ptr().cast::<NSView>()) }?;
            let parent = unsafe { host.superview() }?;

            let zero = rect(0., 0., 0., 0.);
            let container = NSView::initWithFrame(NSView::alloc(mtm), zero);
            container.setClipsToBounds(true);
            container.setHidden(true);

            let configuration = unsafe { WKWebViewConfiguration::new(mtm) };
            unsafe {
                configuration.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
                configuration
                    .preferences()
                    .setJavaScriptCanOpenWindowsAutomatically(false);
            }
            let web =
                PreviewWebView::alloc(mtm).set_ivars(Cell::new(Retained::as_ptr(&host) as usize));
            let web: Retained<PreviewWebView> = unsafe {
                msg_send![super(web), initWithFrame: zero, configuration: &*configuration]
            };
            let navigation = Navigation::new(mtm);
            unsafe {
                web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*navigation)));
            }
            container.addSubview(&web);
            parent.addSubview_positioned_relativeTo(
                &container,
                NSWindowOrderingMode::Above,
                Some(&host),
            );
            Some(Self {
                container,
                web,
                host,
                _navigation: navigation,
                shown: Cell::new(false),
            })
        }

        pub fn load(&self, html: &str) {
            unsafe {
                self.web
                    .loadHTMLString_baseURL(&NSString::from_str(html), None);
            }
        }

        /// `bounds` and `clip` are in window points from the top left.
        pub fn place(&self, bounds: Bounds<Pixels>, clip: Bounds<Pixels>, visible: bool) {
            let visible = visible && !clip.is_empty();
            if !visible {
                self.hide();
                return;
            }
            let Some(parent) = (unsafe { self.container.superview() }) else {
                return;
            };
            let height = parent.frame().size.height;
            let f = |p: Pixels| f64::from(f32::from(p));
            let (cx, cy, cw, ch) = (
                f(clip.origin.x),
                f(clip.origin.y),
                f(clip.size.width),
                f(clip.size.height),
            );
            let flipped = parent.isFlipped();
            let container_y = if flipped { cy } else { height - cy - ch };
            self.container.setFrame(rect(cx, container_y, cw, ch));
            let (bx, by, bw, bh) = (
                f(bounds.origin.x),
                f(bounds.origin.y),
                f(bounds.size.width),
                f(bounds.size.height),
            );
            let web_y = if self.container.isFlipped() {
                by - cy
            } else {
                (cy + ch) - (by + bh)
            };
            self.web.setFrame(rect(bx - cx, web_y, bw, bh));
            if !self.shown.replace(true) {
                self.container.setHidden(false);
            }
        }

        /// Lay the page out at `width` × `height` points outside the
        /// window's visible area, shown to WebKit (so it renders) but to
        /// no one else, for a [`super::still`].
        pub fn stage(&self, width: f64, height: f64) {
            self.container
                .setFrame(rect(-(width + 64.), 0., width, height));
            self.web.setFrame(rect(0., 0., width, height));
            if !self.shown.replace(true) {
                self.container.setHidden(false);
            }
        }

        pub fn loading(&self) -> bool {
            unsafe { self.web.isLoading() }
        }

        pub fn snapshot(&self) -> super::Snapshot {
            let snapshot = super::Snapshot::default();
            let sink = snapshot.clone();
            let answer = RcBlock::new(move |image: *mut AnyObject, error: *mut AnyObject| {
                *sink.borrow_mut() = Some(unsafe { png_of(image, error) });
            });
            let _: () = unsafe {
                msg_send![
                    &*self.web,
                    takeSnapshotWithConfiguration: std::ptr::null::<AnyObject>(),
                    completionHandler: &*answer
                ]
            };
            snapshot
        }

        fn hide(&self) {
            if self.shown.replace(false) {
                self.release_focus();
                self.container.setHidden(true);
            }
        }

        /// Hand the keyboard back to GPUI if it was inside this preview.
        fn release_focus(&self) {
            let Some(window) = self.container.window() else {
                return;
            };
            let focused = window.firstResponder();
            let inside = focused.is_some_and(|responder| {
                let responder: &NSResponder = &responder;
                let web: &NSResponder = &self.web;
                std::ptr::eq(responder, web)
                    || responder
                        .downcast_ref::<NSView>()
                        .is_some_and(|view| view.isDescendantOf(&self.web))
            });
            if inside {
                window.makeFirstResponder(Some(&self.host));
            }
        }
    }

    /// The PNG of the `NSImage` WebKit answered a snapshot with.
    unsafe fn png_of(image: *mut AnyObject, error: *mut AnyObject) -> Result<Vec<u8>, String> {
        const PNG_FILE_TYPE: usize = 4;
        if image.is_null() {
            let Some(error) = error.as_ref() else {
                return Err("WebKit returned no snapshot".to_owned());
            };
            let description: Option<Retained<NSString>> = msg_send![error, localizedDescription];
            return Err(description
                .map(|text| text.to_string())
                .unwrap_or_else(|| "WebKit returned no snapshot".to_owned()));
        }
        let unreadable = || "WebKit's snapshot could not be read".to_owned();
        let tiff: *mut AnyObject = msg_send![image, TIFFRepresentation];
        if tiff.is_null() {
            return Err(unreadable());
        }
        let bitmap: *mut AnyObject = msg_send![class!(NSBitmapImageRep), imageRepWithData: tiff];
        if bitmap.is_null() {
            return Err(unreadable());
        }
        let properties: *mut AnyObject = msg_send![class!(NSDictionary), dictionary];
        let png: *mut AnyObject =
            msg_send![bitmap, representationUsingType: PNG_FILE_TYPE, properties: properties];
        if png.is_null() {
            return Err(unreadable());
        }
        let bytes: *const std::ffi::c_void = msg_send![png, bytes];
        let length: usize = msg_send![png, length];
        if bytes.is_null() || length == 0 {
            return Err(unreadable());
        }
        Ok(std::slice::from_raw_parts(bytes.cast::<u8>(), length).to_vec())
    }

    impl Drop for View {
        fn drop(&mut self) {
            self.release_focus();
            unsafe {
                self.web.stopLoading();
                self.web.setNavigationDelegate(None);
            }
            self.container.removeFromSuperview();
        }
    }
}
