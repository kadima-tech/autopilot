use super::*;
use autopilot_contracts::canvas::ticket_canvas_key;
use std::sync::Mutex as StdMutex;

/// Storage that refuses what the host refuses: a value over 256 KB.
#[derive(Default)]
pub struct MemoryBackend {
    pub values: StdMutex<HashMap<String, Value>>,
    pub changed: StdMutex<Vec<String>>,
}

impl MemoryBackend {
    pub fn keys(&self) -> Vec<String> {
        self.values.lock().unwrap().keys().cloned().collect()
    }

    pub fn raw(&self, collection: &str, key: &str) -> Value {
        self.values.lock().unwrap().get(&format!("{collection}/{key}")).cloned().unwrap_or(Value::Null)
    }
}

impl CanvasBackend for MemoryBackend {
    fn get<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move { Ok(self.raw(collection, key)) })
    }

    fn put<'a>(&'a self, collection: &'a str, key: &'a str, value: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if value.to_string().len() > 256 * 1024 {
                anyhow::bail!("A stored value can be at most 256 KB");
            }
            self.values.lock().unwrap().insert(format!("{collection}/{key}"), value);
            Ok(())
        })
    }

    fn delete<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.values.lock().unwrap().remove(&format!("{collection}/{key}"));
            Ok(())
        })
    }

    fn changed<'a>(&'a self, key: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.changed.lock().unwrap().push(key.to_string()) })
    }

    fn now(&self) -> String {
        "2026-11-21T10:00:00.000Z".into()
    }
}

pub fn app() -> Value {
    json!([
        { "op": "room.add", "id": "app", "title": "Application", "role": "app" },
        { "op": "frame.add", "id": "home", "room": "app", "name": "Home", "heading": "Welcome", "action": "Sign in", "next": "signin" },
        { "op": "frame.add", "id": "signin", "room": "app", "name": "Sign in", "action": "Continue" },
    ])
}

fn titles(history: &[Value]) -> Vec<(i64, String)> {
    history.iter().map(|entry| (entry["revision"].as_i64().unwrap(), entry["title"].as_str().unwrap().to_string())).collect()
}

fn refused_with(outcome: StoreResult<impl Sized>, wanted: &str) {
    match outcome {
        Err(error) => assert!(error.to_string().contains(wanted), "{error} does not say {wanted}"),
        Ok(_) => panic!("expected a refusal saying {wanted}"),
    }
}

/// A screen of `rows` list items, about 100 bytes each.
fn big_screen(rows: usize) -> Value {
    let lists = rows.div_ceil(400);
    let children: Vec<Value> = (0..lists)
        .map(|list| {
            let items: Vec<Value> = (list * 400..rows.min((list + 1) * 400)).map(|i| json!({ "type": "text", "text": format!("Row {i} · a workstream title — queued"), "color": "#e8eaee" })).collect();
            json!({ "type": "box", "role": "list", "children": items })
        })
        .collect();
    json!({ "type": "box", "children": children })
}

#[tokio::test]
async fn the_store_keeps_versions_restores_as_a_new_version_and_announces_each_change() {
    let backend = MemoryBackend::default();
    let store = CanvasStore { backend: &backend };
    store.apply("p1", &app(), "user", Some("Mapped the app"), false, false).await.unwrap();
    store.apply("p1", &json!([{ "op": "frame.update", "frame": "home", "heading": "Hello" }]), "user", None, false, false).await.unwrap();
    assert_eq!(titles(&store.history("p1").await.unwrap()), [(0, "Empty canvas".into()), (1, "Mapped the app".into()), (2, "Edited Home".into())]);
    let restored = store.restore("p1", 1, None).await.unwrap();
    assert_eq!(restored.revision, 3);
    assert_eq!(restored.frames.iter().find(|frame| frame.id == "home").unwrap().heading, "Welcome");
    assert_eq!(backend.changed.lock().unwrap().len(), 3);
    refused_with(store.restore("p1", 99, None).await, "no longer kept");
}

#[tokio::test]
async fn an_agent_change_outside_its_proposals_waits_goes_stale_after_an_edit_and_applies_after_a_refresh() {
    let backend = MemoryBackend::default();
    let store = CanvasStore { backend: &backend };
    store.apply("p1", &app(), "user", None, false, false).await.unwrap();
    let outcome = store.apply("p1", &json!([{ "op": "frame.update", "frame": "home", "heading": "Agent heading" }]), "agent", Some("Sharper heading"), false, false).await.unwrap();
    assert!(matches!(outcome, ApplyOutcome::Pending { .. }));
    let waiting = store.read("p1").await.unwrap();
    assert_eq!(waiting.frames[0].heading, "Welcome", "nothing changed yet");
    assert_eq!(CanvasStore::preview(&waiting).unwrap().frames[0].heading, "Agent heading");

    store.apply("p1", &json!([{ "op": "frame.update", "frame": "signin", "note": "Check copy" }]), "user", None, false, false).await.unwrap();
    assert!(matches!(store.decide("p1", Decision::Accept).await, Err(StoreError::Stale)));
    store.decide("p1", Decision::Refresh).await.unwrap();
    let accepted = store.decide("p1", Decision::Accept).await.unwrap();
    assert_eq!(accepted.frames[0].heading, "Agent heading");
    assert_eq!(accepted.pending, None);
    let history = store.history("p1").await.unwrap();
    let last = history.last().unwrap();
    assert_eq!((last["author"].as_str(), last["title"].as_str()), (Some("agent"), Some("Sharper heading · accepted")));
    refused_with(store.decide("p1", Decision::Dismiss).await, "no agent change");
}

#[tokio::test]
async fn a_users_draft_collects_direct_edits_previews_them_and_is_committed_or_discarded_as_one_change() {
    let backend = MemoryBackend::default();
    let store = CanvasStore { backend: &backend };
    store.apply("p1", &app(), "user", None, false, false).await.unwrap();
    let before = store.read("p1").await.unwrap().revision;
    let first = store.apply("p1", &json!([{ "op": "frame.update", "frame": "home", "heading": "Draft heading" }]), "user", Some("Edited heading"), true, false).await.unwrap();
    assert!(matches!(first, ApplyOutcome::Pending { .. }));
    store.apply("p1", &json!([{ "op": "frame.update", "frame": "signin", "note": "Draft note" }]), "user", Some("Added note"), true, false).await.unwrap();
    let waiting = store.read("p1").await.unwrap();
    assert_eq!(waiting.revision, before, "a draft is not a version");
    let pending = waiting.pending.as_ref().unwrap();
    assert_eq!((pending.by(), pending.ops.len(), pending.summary.as_str()), ("user", 2, "Edited heading; Added note"));
    assert_eq!(CanvasStore::preview(&waiting).unwrap().frames[0].heading, "Draft heading");
    refused_with(store.apply("p1", &json!([{ "op": "frame.update", "frame": "home", "note": "x" }]), "agent", None, false, false).await, "draft is waiting");

    let committed = store.decide("p1", Decision::Accept).await.unwrap();
    assert_eq!(committed.frames[0].heading, "Draft heading");
    let history = store.history("p1").await.unwrap();
    assert_eq!(history.last().unwrap()["title"], "Edited heading; Added note · committed");
    assert_eq!(history.last().unwrap()["author"], "user");

    store.apply("p1", &json!([{ "op": "frame.update", "frame": "home", "heading": "Thrown away" }]), "user", None, true, false).await.unwrap();
    assert_eq!(store.decide("p1", Decision::Dismiss).await.unwrap().pending, None);
    assert_eq!(store.read("p1").await.unwrap().frames[0].heading, "Draft heading");
}

#[tokio::test]
async fn an_agent_batch_that_would_not_apply_is_refused_rather_than_kept() {
    let backend = MemoryBackend::default();
    let store = CanvasStore { backend: &backend };
    refused_with(store.apply("p1", &json!([{ "op": "frame.update", "frame": "ghost", "heading": "x" }]), "agent", None, false, false).await, "no frame \"ghost\"");
    assert_eq!(store.read("p1").await.unwrap().pending, None);
}

#[tokio::test]
async fn waiting_agent_changes_on_the_same_revision_accumulate() {
    let backend = MemoryBackend::default();
    let store = CanvasStore { backend: &backend };
    store.apply("p1", &app(), "user", None, false, false).await.unwrap();
    store.apply("p1", &json!([{ "op": "frame.update", "frame": "home", "heading": "One" }]), "agent", Some("First"), false, false).await.unwrap();
    store.apply("p1", &json!([{ "op": "frame.update", "frame": "signin", "heading": "Two" }]), "agent", Some("Second"), false, false).await.unwrap();
    let waiting = store.read("p1").await.unwrap();
    assert_eq!(waiting.pending.as_ref().unwrap().ops.len(), 2);
    assert_eq!(waiting.pending.as_ref().unwrap().summary, "First; Second");
    let accepted = store.decide("p1", Decision::Accept).await.unwrap();
    assert_eq!(accepted.frames.iter().map(|frame| frame.heading.as_str()).collect::<Vec<_>>(), ["One", "Two"]);
}

#[tokio::test]
async fn a_canvas_larger_than_one_stored_value_is_kept_in_parts_with_every_version() {
    let backend = MemoryBackend::default();
    let store = CanvasStore { backend: &backend };
    store.apply("p1", &json!([{ "op": "room.add", "id": "app", "title": "App", "role": "app" }]), "user", None, false, false).await.unwrap();
    for i in 0..4 {
        let add = json!([{ "op": "frame.add", "id": format!("s{i}"), "room": "app", "name": format!("Screen {i}"), "kind": "design", "design": big_screen(1200) }]);
        store.apply("p1", &add, "user", None, false, false).await.unwrap();
    }
    let doc = store.read("p1").await.unwrap();
    assert_eq!(doc.frames.len(), 4);
    assert!(serde_json::to_string(&doc).unwrap().len() > 256 * 1024, "the canvas is larger than one stored value");
    let history = store.history("p1").await.unwrap();
    assert!(history.iter().all(|entry| entry.as_object().unwrap().keys().cloned().collect::<Vec<_>>() == ["revision", "title", "author", "at"]));
    let second = store.version("p1", history[history.len() - 2]["revision"].as_i64().unwrap()).await.unwrap().unwrap();
    assert_eq!(second.frames.len(), 3);
    let removes = json!([{ "op": "frame.remove", "frame": "s0" }, { "op": "frame.remove", "frame": "s1" }, { "op": "frame.remove", "frame": "s2" }]);
    store.apply("p1", &removes, "user", None, false, false).await.unwrap();
    assert_eq!(store.read("p1").await.unwrap().frames.len(), 1);
    assert!(!backend.keys().contains(&"canvas/p1.part3".to_string()), "parts a smaller document no longer needs are removed");
    assert_eq!(store.restore("p1", second.revision, None).await.unwrap().frames.len(), 3);
}

#[tokio::test]
async fn history_kept_as_one_list_of_whole_versions_still_reads_and_moves_to_one_value_per_version() {
    let backend = MemoryBackend::default();
    let doc = autopilot_contracts::canvas::apply_ops(&empty_canvas("p1", "t"), &parse_ops(&app()).unwrap(), "user").unwrap();
    let mut stored = serde_json::to_value(&doc).unwrap();
    stored["revision"] = json!(1);
    backend.put(DOCS, "p1", stored).await.unwrap();
    backend.put(HISTORY, "p1", json!([{ "revision": 1, "title": "Old", "author": "user", "at": "2026-01-01T00:00:00.000Z", "rooms": doc.rooms, "frames": doc.frames }])).await.unwrap();
    let store = CanvasStore { backend: &backend };
    assert_eq!(store.version("p1", 1).await.unwrap().unwrap().frames.len(), 2);
    store.apply("p1", &json!([{ "op": "frame.remove", "frame": "signin" }]), "user", None, false, false).await.unwrap();
    assert_eq!(titles(&store.history("p1").await.unwrap()).into_iter().map(|(_, title)| title).collect::<Vec<_>>(), ["Old", "Removed Sign in"]);
    assert!(!backend.raw(HISTORY, "p1").as_array().unwrap().iter().any(|entry| entry.get("frames").is_some()));
    assert_eq!(store.version("p1", 1).await.unwrap().unwrap().frames.len(), 2);
}

#[tokio::test]
async fn a_design_tickets_isolated_canvas_takes_the_agents_rounds_at_once_and_never_holds_or_merges_into_the_app() {
    let backend = MemoryBackend::default();
    let store = CanvasStore { backend: &backend };
    let key = ticket_canvas_key("p1", "task_d");
    let round = |n: u32| {
        json!([
            { "op": "room.add", "id": format!("round_{n}"), "title": format!("Round {n}"), "feature": "Ticket detail" },
            { "op": "frame.add", "id": format!("r{n}p1"), "room": format!("round_{n}"), "name": "Split" },
            { "op": "frame.add", "id": format!("r{n}p2"), "room": format!("round_{n}"), "name": "Tabs" },
        ])
    };
    assert!(matches!(store.apply(&key, &round(1), "agent", Some("Round 1"), false, true).await.unwrap(), ApplyOutcome::Applied(_)));
    let edit = json!([{ "op": "frame.update", "frame": "r1p1", "detail": "Two panes" }]);
    assert!(matches!(store.apply(&key, &edit, "agent", None, false, true).await.unwrap(), ApplyOutcome::Applied(_)), "round 1 is current, yet the agent's edits still apply");
    store.apply(&key, &round(2), "agent", Some("Round 2"), false, true).await.unwrap();
    let doc = store.read(&key).await.unwrap();
    let rounds: Vec<(usize, Vec<String>)> = autopilot_contracts::canvas::rounds_of(&doc.rooms, &doc.frames).iter().map(|round| (round.number, round.proposals.iter().map(|unit| unit.key.clone()).collect())).collect();
    assert_eq!(rounds, [(1, vec!["r1p1".to_string(), "r1p2".to_string()]), (2, vec!["r2p1".to_string(), "r2p2".to_string()])]);
    refused_with(store.apply(&key, &json!([{ "op": "room.add", "id": "app", "title": "Application", "role": "app" }]), "agent", None, false, true).await, "no app room");
    refused_with(store.apply(&key, &json!([{ "op": "room.merge", "room": "round_1" }]), "user", None, false, true).await, "design gate");
    assert_eq!(store.read("p1").await.unwrap().revision, 0, "the application canvas is unchanged");
    assert_eq!(backend.changed.lock().unwrap().first().map(String::as_str), Some(key.as_str()));
}

#[tokio::test]
async fn a_ticket_reset_empties_its_canvas_as_a_version_clears_the_choice_and_recovers_a_broken_one() {
    let backend = MemoryBackend::default();
    let store = CanvasStore { backend: &backend };
    let key = ticket_canvas_key("p1", "task_d");
    store.set_link(&key, LinkChange { view: Some(Some("home".into())), ..LinkChange::default() }).await.unwrap();
    store.apply(&key, &json!([{ "op": "room.add", "id": "round_1", "title": "Round 1" }, { "op": "frame.add", "id": "r1p1", "room": "round_1", "name": "Split" }]), "agent", Some("Round 1"), false, true).await.unwrap();
    store.set_link(&key, LinkChange { chosen: Some(Some("r1p1".into())), ..LinkChange::default() }).await.unwrap();
    let reset = store.reset_ticket(&key).await.unwrap();
    assert_eq!((reset.rooms.len(), reset.frames.len()), (0, 0));
    let link = store.link(&key).await.unwrap().unwrap();
    assert_eq!((link.view.as_deref(), link.chosen), (Some("home"), None), "the view is kept, the choice is cleared");
    assert_eq!(store.history(&key).await.unwrap().last().unwrap()["title"], RESET_TITLE);

    backend.put(DOCS, &key, json!({ "parts": 2 })).await.unwrap();
    assert!(store.read(&key).await.is_err());
    assert_eq!(store.reset_ticket(&key).await.unwrap().rooms.len(), 0);
    assert!(store.read(&key).await.is_ok());
}

#[tokio::test]
async fn operations_that_do_not_parse_are_invalid_not_refused() {
    let backend = MemoryBackend::default();
    let store = CanvasStore { backend: &backend };
    match store.apply("p1", &json!([{ "op": "nope" }]), "user", None, false, false).await {
        Err(StoreError::Invalid(issue)) => assert_eq!(issue.path, ["0", "op"]),
        other => panic!("expected invalid operations, got {:?}", other.err()),
    }
}
