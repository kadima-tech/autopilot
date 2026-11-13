//! The app's presence outside its window: the Dock badge, the menu-bar item
//! listing what needs attention, and a notification when something new needs
//! attention while Autopilot is in the background. Clicking a menu-bar row or
//! a notification comes back as a [`DesktopEvent`].
//!
//! Notifications need the process to run from an app bundle (`pnpm native`
//! builds one); a bare binary still gets the badge and the menu-bar item.

use autopilot_shared::attention::Change;
#[cfg(not(target_os = "macos"))]
use {autopilot_shared::attention::AttentionRecord, futures::channel::mpsc::UnboundedSender};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopEvent {
    Reveal(String),
    /// The menu-bar item's "Capture a Note…": the quick capture, from anywhere.
    Capture,
    Show,
    Quit,
}

pub const NO_NOTIFICATIONS_ENV: &str = "AUTOPILOT_NO_NOTIFICATIONS";

#[cfg(target_os = "macos")]
pub use macos::{init, is_active};

/// Badge, menu-bar item, and (when the app is in the background) one
/// notification for what was added.
pub fn apply(change: &Change) {
    if change.changed {
        show_active(&change.active);
    }
    if change.added.is_empty() || is_active() {
        return;
    }
    if std::env::var(NO_NOTIFICATIONS_ENV).as_deref() == Ok("1") {
        return;
    }
    if let Some(copy) = autopilot_shared::attention::notification_for(&change.added) {
        notify(&copy);
    }
}

#[cfg(target_os = "macos")]
use macos::{notify, show_active};

#[cfg(not(target_os = "macos"))]
pub fn init(_: UnboundedSender<DesktopEvent>) {}
#[cfg(not(target_os = "macos"))]
pub fn is_active() -> bool {
    true
}
#[cfg(not(target_os = "macos"))]
fn show_active(_: &[AttentionRecord]) {}
#[cfg(not(target_os = "macos"))]
fn notify(_: &autopilot_shared::attention::NotificationCopy) {}

#[cfg(target_os = "macos")]
mod macos {
    use super::DesktopEvent;
    use autopilot_shared::attention::NotificationCopy;
    use autopilot_shared::attention::{badge_text, summary, AttentionRecord, Severity};
    use autopilot_shared::present::short;
    use block2::RcBlock;
    use futures::channel::mpsc::UnboundedSender;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{define_class, msg_send, sel, AllocAnyThread, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSApplication, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
        NSVariableStatusItemLength,
    };
    use objc2_foundation::{NSBundle, NSData, NSError, NSSize, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
        UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };
    use std::cell::RefCell;
    use std::sync::OnceLock;

    static EVENTS: OnceLock<UnboundedSender<DesktopEvent>> = OnceLock::new();

    fn send(event: DesktopEvent) {
        if let Some(sender) = EVENTS.get() {
            let _ = sender.unbounded_send(event);
        }
    }

    const TRAY_ICON: &[u8] = include_bytes!("../assets/trayTemplate@2x.png");
    const MAX_ROWS: usize = 12;

    struct Tray {
        item: Retained<NSStatusItem>,
        target: Retained<MenuTarget>,
        /// The workstream behind each attention row, by the row's tag.
        rows: Vec<String>,
    }

    struct Notifications {
        center: Retained<UNUserNotificationCenter>,
        _delegate: Retained<NotificationDelegate>,
        next_id: u64,
    }

    thread_local! {
        static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
        static NOTIFICATIONS: RefCell<Option<Notifications>> = const { RefCell::new(None) };
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "AutopilotMenuTarget"]
        struct MenuTarget;

        impl MenuTarget {
            #[unsafe(method(reveal:))]
            fn reveal(&self, sender: &NSMenuItem) {
                let tag = sender.tag();
                let id = TRAY.with_borrow(|tray| {
                    tray.as_ref()
                        .and_then(|tray| usize::try_from(tag).ok().and_then(|ix| tray.rows.get(ix)))
                        .cloned()
                });
                if let Some(id) = id {
                    send(DesktopEvent::Reveal(id));
                }
            }

            #[unsafe(method(capture:))]
            fn capture(&self, _sender: &NSMenuItem) {
                send(DesktopEvent::Capture);
            }

            #[unsafe(method(show:))]
            fn show(&self, _sender: &NSMenuItem) {
                send(DesktopEvent::Show);
            }

            #[unsafe(method(quit:))]
            fn quit(&self, _sender: &NSMenuItem) {
                send(DesktopEvent::Quit);
            }
        }
    );

    impl MenuTarget {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(());
            unsafe { msg_send![super(this), init] }
        }
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "AutopilotNotificationDelegate"]
        struct NotificationDelegate;

        unsafe impl NSObjectProtocol for NotificationDelegate {}

        unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                handler: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                handler.call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: &UNUserNotificationCenter,
                response: &UNNotificationResponse,
                handler: &block2::DynBlock<dyn Fn()>,
            ) {
                let workstream = response
                    .notification()
                    .request()
                    .content()
                    .threadIdentifier()
                    .to_string();
                send(if workstream.is_empty() {
                    DesktopEvent::Show
                } else {
                    DesktopEvent::Reveal(workstream)
                });
                handler.call(());
            }
        }
    );

    impl NotificationDelegate {
        fn new() -> Retained<Self> {
            let this = Self::alloc().set_ivars(());
            unsafe { msg_send![super(this), init] }
        }
    }

    pub fn init(events: UnboundedSender<DesktopEvent>) {
        let Some(mtm) = MainThreadMarker::new() else {
            eprintln!("[native] desktop integration must start on the main thread");
            return;
        };
        let _ = EVENTS.set(events);
        install_tray(mtm);
        install_notifications();
        show_active(&[]);
    }

    pub fn is_active() -> bool {
        MainThreadMarker::new()
            .map(|mtm| NSApplication::sharedApplication(mtm).isActive())
            .unwrap_or(true)
    }

    fn install_tray(mtm: MainThreadMarker) {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = item.button(mtm) {
            let data = NSData::with_bytes(TRAY_ICON);
            if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
                image.setSize(NSSize::new(18.0, 18.0));
                image.setTemplate(true);
                button.setImage(Some(&image));
            }
        }
        TRAY.set(Some(Tray {
            item,
            target: MenuTarget::new(mtm),
            rows: Vec::new(),
        }));
    }

    /// UNUserNotificationCenter raises an Objective-C exception in a process
    /// without a bundle identifier, so a bare binary skips notifications.
    fn install_notifications() {
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            eprintln!("[native] not running from an app bundle; notifications are off");
            return;
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let delegate = NotificationDelegate::new();
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let done = RcBlock::new(|granted: Bool, error: *mut NSError| {
            if !granted.as_bool() {
                let reason = unsafe { error.as_ref() }
                    .map(|error| error.localizedDescription().to_string())
                    .unwrap_or_else(|| "turned off in System Settings".to_owned());
                eprintln!("[native] notifications are not allowed: {reason}");
            }
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &done,
        );
        NOTIFICATIONS.set(Some(Notifications {
            center,
            _delegate: delegate,
            next_id: 0,
        }));
    }

    pub(super) fn show_active(active: &[AttentionRecord]) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let badge = badge_text(active.len());
        let label = (!badge.is_empty()).then(|| NSString::from_str(&badge));
        NSApplication::sharedApplication(mtm)
            .dockTile()
            .setBadgeLabel(label.as_deref());

        TRAY.with_borrow_mut(|tray| {
            let Some(tray) = tray.as_mut() else { return };
            if let Some(button) = tray.item.button(mtm) {
                button.setTitle(&NSString::from_str(
                    if badge.is_empty() {
                        String::new()
                    } else {
                        format!(" {badge}")
                    }
                    .as_str(),
                ));
                button.setToolTip(Some(&NSString::from_str(&format!(
                    "Autopilot — {}",
                    summary(active.len())
                ))));
            }
            tray.rows = active
                .iter()
                .take(MAX_ROWS)
                .map(|item| item.workstream_id.clone())
                .collect();
            tray.item.setMenu(Some(&menu(mtm, &tray.target, active)));
        });
    }

    fn menu(
        mtm: MainThreadMarker,
        target: &MenuTarget,
        active: &[AttentionRecord],
    ) -> Retained<NSMenu> {
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let header = row(mtm, &summary(active.len()), None, target);
        header.setEnabled(false);
        menu.addItem(&header);
        for (ix, item) in active.iter().take(MAX_ROWS).enumerate() {
            let marker = if item.severity == Severity::Urgent {
                "● "
            } else {
                ""
            };
            let title = format!(
                "{marker}{} — {}",
                short(&item.workstream_title, 28),
                short(&item.title, 48)
            );
            let entry = row(mtm, &title, Some(sel!(reveal:)), target);
            entry.setTag(ix as isize);
            menu.addItem(&entry);
        }
        if active.len() > MAX_ROWS {
            let more = row(
                mtm,
                &format!("and {} more", active.len() - MAX_ROWS),
                None,
                target,
            );
            more.setEnabled(false);
            menu.addItem(&more);
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&row(mtm, "Capture a Note…", Some(sel!(capture:)), target));
        menu.addItem(&row(mtm, "Show Autopilot", Some(sel!(show:)), target));
        menu.addItem(&row(mtm, "Quit Autopilot", Some(sel!(quit:)), target));
        menu
    }

    fn row(
        mtm: MainThreadMarker,
        title: &str,
        action: Option<objc2::runtime::Sel>,
        target: &MenuTarget,
    ) -> Retained<NSMenuItem> {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                action,
                &NSString::new(),
            )
        };
        if action.is_some() {
            unsafe { item.setTarget(Some(target as &AnyObject)) };
        }
        item
    }

    pub(super) fn notify(copy: &NotificationCopy) {
        NOTIFICATIONS.with_borrow_mut(|notifications| {
            let Some(notifications) = notifications.as_mut() else {
                return;
            };
            notifications.next_id += 1;
            let content = UNMutableNotificationContent::new();
            content.setTitle(&NSString::from_str(&copy.title));
            if !copy.subtitle.is_empty() {
                content.setSubtitle(&NSString::from_str(&copy.subtitle));
            }
            content.setBody(&NSString::from_str(&copy.body));
            content.setThreadIdentifier(&NSString::from_str(&copy.workstream_id));
            content.setSound(Some(&UNNotificationSound::defaultSound()));
            let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
                &NSString::from_str(&format!("attention-{}", notifications.next_id)),
                &content,
                None,
            );
            let done = RcBlock::new(|error: *mut NSError| {
                if let Some(error) = unsafe { error.as_ref() } {
                    eprintln!(
                        "[native] could not show a notification: {}",
                        error.localizedDescription()
                    );
                }
            });
            notifications
                .center
                .addNotificationRequest_withCompletionHandler(&request, Some(&done));
            eprintln!("[native] notification: {}", copy.title);
        });
    }
}
