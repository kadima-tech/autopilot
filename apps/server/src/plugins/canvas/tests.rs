use super::*;
use crate::plugins::canvas_store::tests::{app, MemoryBackend};
use crate::plugins::canvas_store::LinkChange;
use autopilot_contracts::canvas::empty_canvas;
use std::sync::atomic::{AtomicUsize, Ordering};

fn project() -> CanvasTarget {
    CanvasTarget { key: "p1".into(), ticket: None }
}

fn ticket(hints: &[&str]) -> CanvasTarget {
    CanvasTarget { key: ticket_canvas_key("p1", "task_d"), ticket: Some(TargetTicket { id: "task_d".into(), title: "Redesign ticket detail".into(), hints: hints.iter().map(|hint| hint.to_string()).collect() }) }
}

#[test]
fn the_canvas_tools_and_instructions_belong_to_the_canvas_agent_alone() {
    let plugin = CanvasPlugin;
    assert_eq!(plugin.tools().iter().map(|tool| tool.id).collect::<Vec<_>>(), ["read", "apply", "capture"]);
    assert!(plugin.tools().iter().all(|tool| tool.roles == ["canvas"]));
    assert_eq!(plugin.agents().iter().map(|(role, _)| role.as_str()).collect::<Vec<_>>(), ["canvas"]);
}

#[test]
fn the_instructions_finish_the_whole_job_rebuild_from_elements_and_fit_the_hosts_limit() {
    let instructions = agent_instructions();
    for wanted in ["Finish what was asked: map every screen", "never stop after the first screen", "never put a screenshot or HTML page in it", "Gap:", "next to the frame it opens"] {
        assert!(instructions.contains(wanted), "{wanted}");
    }
    assert!(instructions.encode_utf16().count() <= 4000, "the host refuses instructions over 4000 characters");
    assert!(APPLY_USAGE.contains("a 1280×960 screen is 206 tall") && APPLY_USAGE.contains("for example 280 apart"));
    assert!(ticket_rounds().contains("Round N"));
}

#[test]
fn the_read_tool_tells_the_agent_the_design_tokens() {
    let shown = readable(&empty_canvas("p1", "t"), None, None);
    assert!(shown["tokens"]["colors"]["primary"].as_str().unwrap().starts_with('#'));
    assert_eq!(shown["tokens"]["grid"], 4);
    assert!(shown.get("ticket").is_none());
}

#[tokio::test]
async fn the_tools_read_and_change_the_same_document_answering_with_a_state_the_agent_can_act_on() {
    let backend = MemoryBackend::default();
    let store = CanvasStore { backend: &backend };
    let ops = json!([{ "op": "room.add", "id": "a", "title": "A", "feature": "F" }, { "op": "frame.add", "id": "a1", "room": "a", "name": "One", "html": "<p>x</p>".repeat(400) }]);
    assert_eq!(apply_as_agent(&store, &project(), &ops, Some("Directions")).await.unwrap(), json!({ "state": "applied", "revision": 1 }));
    let shown = readable(&store.read("p1").await.unwrap(), None, None);
    assert_eq!(shown["frames"][0]["kind"], "html");
    assert!(shown["frames"][0]["html"].as_str().unwrap().contains("characters; send the whole page"));
    assert_eq!(apply_as_agent(&store, &project(), &json!([{ "op": "room.current", "room": "a" }]), None).await.unwrap()["state"], "pending");
    assert!(apply_as_agent(&store, &project(), &json!([{ "op": "nope" }]), None).await.unwrap()["error"].as_str().unwrap().contains("not valid"));
    assert!(apply_as_agent(&store, &project(), &json!([{ "op": "frame.remove", "frame": "zz" }]), None).await.unwrap()["error"].as_str().unwrap().contains("no frame"));
}

#[tokio::test]
async fn a_design_tickets_sub_agent_works_on_its_isolated_canvas_grounded_in_the_app_screens_it_affects() {
    let backend = MemoryBackend::default();
    let store = CanvasStore { backend: &backend };
    let mut screens = app().as_array().unwrap().clone();
    screens.push(json!({ "op": "frame.add", "id": "detail", "room": "app", "name": "Inbox", "design": { "type": "box", "children": [{ "type": "text", "text": "Inbox" }] } }));
    store.apply("p1", &Value::Array(screens), "user", None, false, false).await.unwrap();
    let target = ticket(&["Sign in"]);
    store.set_link(&target.key, LinkChange { view: Some(Some("detail".into())), ..LinkChange::default() }).await.unwrap();
    let round = json!([{ "op": "room.add", "id": "round_1", "title": "Round 1" }, { "op": "frame.add", "id": "p1", "room": "round_1", "name": "Split" }]);
    assert_eq!(apply_as_agent(&store, &target, &round, None).await.unwrap(), json!({ "state": "applied", "revision": 1 }));
    assert!(apply_as_agent(&store, &target, &json!([{ "op": "room.merge", "room": "round_1" }]), None).await.unwrap()["error"].as_str().unwrap().contains("design gate"));

    let app_view = app_grounding(&store, &target, &[]).await.unwrap();
    let shown = readable(&store.read(&target.key).await.unwrap(), target.ticket.as_ref(), Some(app_view));
    assert_eq!(shown["ticket"]["id"], "task_d");
    assert!(shown["ticket"]["note"].as_str().unwrap().contains("grounding"));
    assert_eq!(shown["rounds"], json!([{ "room": "round_1", "number": 1, "proposals": [{ "proposal": "p1", "frames": ["p1"] }] }]));
    assert_eq!(shown["app"]["grounding"], json!(["detail", "signin"]), "the picked view first, then the screens its design context names");
    assert_eq!(shown["app"]["screens"][0]["design"]["children"][0]["text"], "Inbox", "grounding screens come whole, with their elements");
    assert_eq!(shown["app"]["more"], json!([{ "id": "home", "name": "Home" }]));
    assert_eq!(shown["frames"].as_array().unwrap().iter().map(|frame| frame["id"].as_str().unwrap()).collect::<Vec<_>>(), ["p1"]);

    let more = app_grounding(&store, &target, &["home".to_string(), "gone".to_string()]).await.unwrap();
    assert_eq!(more["screens"].as_array().unwrap().iter().map(|frame| frame["id"].as_str().unwrap()).collect::<Vec<_>>(), ["detail", "signin", "home"]);
    assert_eq!((more["more"].clone(), more["notFound"].clone()), (json!([]), json!(["gone"])));
    assert_eq!(store.read("p1").await.unwrap().frames.iter().map(|frame| frame.id.as_str()).collect::<Vec<_>>(), ["home", "signin", "detail"], "the project's canvas is untouched");
    assert!(read_screens(&json!({ "screens": [""] })).unwrap_err()["error"].as_str().unwrap().contains("not valid"));
}

static RENDERS_ONE: LazyLock<Renders> = LazyLock::new(Default::default);
static RENDERS_TWO: LazyLock<Renders> = LazyLock::new(Default::default);

const PNG: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

#[tokio::test]
async fn capture_renders_a_screen_as_a_reference_file_for_the_agent() {
    let result = capture_screen(&RENDERS_ONE, "p1\0\0Engineering · All Work", "Engineering · All Work", Duration::from_secs(5), || Box::pin(async { Ok(PNG.to_vec()) })).await;
    assert_eq!(result["screen"], "Engineering · All Work");
    assert_eq!(result["files"], json!([{ "name": "engineering-all-work.png", "mime": "image/png", "data": "iVBORw0KGgo=" }]));
    let failing = capture_screen(&RENDERS_ONE, "p1\0\0x", "x", Duration::from_secs(5), || Box::pin(async { Err("No screenshot command".to_string()) })).await;
    assert_eq!(failing, json!({ "error": "No screenshot command" }));
    assert!(capture_input(&json!({})).unwrap_err()["error"].as_str().unwrap().contains("not valid"));
    assert_eq!(reference_name("  "), "screen.png");
}

#[tokio::test]
async fn a_render_that_outlasts_the_call_is_collected_by_calling_again_with_the_same_screen() {
    let renders = Arc::new(AtomicUsize::new(0));
    let (finish, finished) = tokio::sync::oneshot::channel::<Vec<u8>>();
    let counted = renders.clone();
    let start = move || -> BoxFuture<'static, Result<Vec<u8>, String>> {
        counted.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { finished.await.map_err(|error| error.to_string()) })
    };
    let waiting = capture_screen(&RENDERS_TWO, "home", "home", Duration::from_millis(50), start).await;
    assert_eq!(waiting["state"], "rendering");
    assert!(waiting["note"].as_str().unwrap().contains("Call autopilot.canvas.capture again"));
    finish.send(PNG.to_vec()).unwrap();
    let never = || -> BoxFuture<'static, Result<Vec<u8>, String>> { Box::pin(async { Err("rendered twice".to_string()) }) };
    let collected = capture_screen(&RENDERS_TWO, "home", "home", Duration::from_secs(5), never).await;
    assert_eq!(collected["screen"], "home");
    assert!(collected["files"].is_array());
    let again = capture_screen(&RENDERS_TWO, "home", "home", Duration::from_secs(5), never).await;
    assert!(again["files"].is_array(), "the kept render is reused rather than captured again");
    assert_eq!(renders.load(Ordering::SeqCst), 1);
}
