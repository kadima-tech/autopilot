use super::{plugins, AppWindow, Options};
use autopilot_shared::window_capture::CaptureFlags;
use gpui::{Entity, TestAppContext, VisualTestContext};
use std::rc::Rc;

pub fn open(cx: &mut TestAppContext) -> (Entity<AppWindow>, &mut VisualTestContext) {
    let options = Options {
        api: "http://127.0.0.1:0".into(),
        token: None,
        workstream: None,
        control: false,
        capture: CaptureFlags::app(),
        open_usage: false,
        open_voice: false,
        open_new_task: false,
        open_task: None,
        open_settings: None,
        open_updates: None,
        open_bug_report: None,
        show_changes: None,
        state: None,
        screen: None,
        window_size: None,
    };
    cx.add_window_view(|window, cx| {
        let (registry, bindings) = plugins(&[]);
        AppWindow::new(options, Rc::new(registry), bindings, window, cx)
    })
}
