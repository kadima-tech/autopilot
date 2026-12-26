use crate::api::{ApiClient, ApiResult, Harness};
use crate::de;
use crate::harness::harness_name;
use crate::present::clock;
pub use autopilot_contracts::computers::{OpenWorkView, WorkMoveView};
use serde::Deserialize;

/// What work that is queued says while no reason is known.
pub const WAITING_FOR_ROOM: &str = "Waiting for a computer with room to run this…";

/// The runs that have no computer, oldest first.
pub fn waiting(work: &[OpenWorkView]) -> impl Iterator<Item = &OpenWorkView> {
    work.iter().filter(|work| work.waits)
}

/// The runs on one of these devices.
pub fn on<'a>(work: &'a [OpenWorkView], devices: &[&str]) -> Vec<&'a OpenWorkView> {
    let there = |work: &&OpenWorkView| !work.waits && work.placement.as_ref().and_then(|placement| placement.device_id.as_deref()).is_some_and(|id| devices.contains(&id));
    work.iter().filter(there).collect()
}

/// `Moved here from MacBook at 17:20: it needs Xcode 16.`
pub fn moved_line(moved: &WorkMoveView) -> String {
    let because = moved.why.as_deref().map(|why| format!(": {}", why.trim_end_matches('.'))).unwrap_or_default();
    format!("Moved here from {} at {}{because}.", moved.from_device_name, clock(&moved.at))
}

/// What a row says under the title: the harness, then what the run waits for or why it is where it is.
pub fn line(work: &OpenWorkView, harnesses: &[Harness]) -> String {
    let harness = harness_name(harnesses, &work.harness_id);
    let placement = work.placement.as_ref().filter(|placement| placement.device_id.is_none() == work.waits);
    let why = match (&work.moved, placement) {
        (Some(moved), _) => moved_line(moved),
        (None, Some(placement)) => placement.reason.clone(),
        (None, None) => "Not given to a computer yet.".to_owned(),
    };
    format!("{harness} · {why}")
}

impl ApiClient {
    pub fn open_work(&self) -> ApiResult<Vec<OpenWorkView>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            work: Vec<OpenWorkView>,
        }
        Ok(self.get_json::<Body>("/api/placements")?.work)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn work(title: &str, device: Option<&str>, waits: bool) -> OpenWorkView {
        serde_json::from_value(json!({
            "runId": title, "workstreamId": title, "projectId": "proj_1", "title": title, "harnessId": "codex", "waits": waits, "moved": null,
            "placement": {
                "jobId": title, "jobKind": "workstream", "deviceId": device, "deviceName": device, "epoch": null, "preferred": null,
                "reason": if device.is_some() { "It is the only computer that fits." } else { "Waiting for a computer with Xcode 16 or later." },
                "needs": [], "dropped": [], "considered": [], "createdAt": "2026-12-26T09:00:00.000Z"
            }
        }))
        .unwrap()
    }

    #[test]
    fn work_is_under_its_computer_or_waits() {
        let open = [work("cart", None, true), work("login", Some("rt_a"), false), work("lost", Some("rt_a"), true), work("search", Some("rt_b"), false)];
        assert_eq!(waiting(&open).map(|work| work.title.as_str()).collect::<Vec<_>>(), ["cart", "lost"]);
        assert_eq!(on(&open, &["rt_a", "cdev_a"]).iter().map(|work| work.title.as_str()).collect::<Vec<_>>(), ["login"]);
        assert!(on(&open, &[]).is_empty());
    }

    #[test]
    fn a_row_names_the_harness_and_what_the_run_waits_for() {
        let codex = [Harness { id: "codex".into(), name: "Codex CLI".into(), ..Default::default() }];
        assert_eq!(line(&work("cart", None, true), &codex), "Codex CLI · Waiting for a computer with Xcode 16 or later.");
        assert_eq!(line(&work("login", Some("rt_a"), false), &[]), "codex · It is the only computer that fits.");
        assert_eq!(line(&work("lost", Some("rt_a"), true), &codex), "Codex CLI · Not given to a computer yet.", "why it was where it was is no reason to wait");
        assert_eq!(line(&OpenWorkView { placement: None, ..work("new", None, true) }, &codex), "Codex CLI · Not given to a computer yet.");
    }

    #[test]
    fn moved_work_says_where_it_came_from_and_when() {
        let moved = |why: Option<&str>| WorkMoveView { from_device_id: "rt_b".into(), from_device_name: "MacBook".into(), why: why.map(str::to_owned), at: "2026-12-26T09:00:00.000Z".into() };
        let at = clock("2026-12-26T09:00:00.000Z");
        let line = line(&OpenWorkView { moved: Some(moved(Some("it needs Xcode 16."))), ..work("login", Some("rt_a"), false) }, &[]);
        assert_eq!(line, format!("codex · Moved here from MacBook at {at}: it needs Xcode 16."));
        assert_eq!(moved_line(&moved(None)), format!("Moved here from MacBook at {at}."));
    }
}
