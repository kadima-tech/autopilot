use super::*;
use serde_json::json;

const NOW: &str = "2026-11-21T10:00:00.000Z";

fn ops(value: Value) -> Vec<Value> {
    parse_ops(&value).unwrap_or_else(|issue| panic!("{issue}"))
}

fn apply(doc: &CanvasDoc, value: Value, author: &str) -> Result<CanvasDoc, CanvasError> {
    apply_ops(doc, &ops(value), author)
}

fn app() -> Value {
    json!([
        { "op": "room.add", "id": "app", "title": "Application", "role": "app" },
        { "op": "frame.add", "id": "home", "room": "app", "name": "Home", "heading": "Welcome", "action": "Sign in", "next": "signin" },
        { "op": "frame.add", "id": "signin", "room": "app", "name": "Sign in", "action": "Continue" },
    ])
}

fn with_app(more: Value) -> Value {
    let mut list = app().as_array().unwrap().clone();
    list.extend(more.as_array().unwrap().iter().cloned());
    Value::Array(list)
}

fn mapped() -> CanvasDoc {
    apply(&empty_canvas("p1", NOW), app(), "user").unwrap()
}

fn frame<'a>(doc: &'a CanvasDoc, id: &str) -> &'a CanvasFrame {
    doc.frames.iter().find(|frame| frame.id == id).unwrap()
}

fn page(height: i64) -> Value {
    json!({ "type": "box", "width": 1320, "height": height, "children": [{ "type": "text", "text": "Hi" }] })
}

/// Whether any two frames are drawn over each other, as the Canvas view draws them.
fn overlapping(frames: &[CanvasFrame]) -> Vec<String> {
    let mut found = Vec::new();
    for (i, a) in frames.iter().enumerate() {
        for b in &frames[i + 1..] {
            let ((aw, ah), (bw, bh)) = (size_of(a), size_of(b));
            if a.x < b.x + bw && b.x < a.x + aw && a.y < b.y + bh && b.y < a.y + ah {
                found.push(format!("{}/{}", a.id, b.id));
            }
        }
    }
    found
}

fn screen() -> Value {
    json!({
        "type": "box", "layout": "column", "padding": 24, "gap": 16, "fill": "background",
        "children": [
            { "id": "title", "type": "text", "text": "Sign in", "textStyle": "title" },
            { "type": "box", "role": "button", "padding": [12, 20], "fill": "primary", "radius": 8, "children": [{ "type": "text", "text": "Continue", "color": "onPrimary" }] },
        ],
    })
}

#[test]
fn frames_link_forward_within_a_batch_and_are_placed_in_a_row_when_no_position_is_given() {
    let doc = mapped();
    assert_eq!(doc.rooms.iter().map(|room| (room.id.as_str(), room.role.as_str(), room.current)).collect::<Vec<_>>(), [("app", "app", true)]);
    let (home, signin) = (&doc.frames[0], &doc.frames[1]);
    assert_eq!(home.next.as_deref(), Some("signin"));
    assert_eq!(signin.y, home.y);
    assert!(signin.x > home.x);
    assert_eq!(home.kind, "screen");
}

#[test]
fn a_batch_naming_something_missing_is_refused_whole() {
    let doc = mapped();
    let refused = apply(&doc, json!([{ "op": "frame.update", "frame": "home", "heading": "Hi" }, { "op": "frame.remove", "frame": "nope" }]), "user").unwrap_err();
    assert!(refused.0.contains("no frame \"nope\""));
    assert!(apply(&doc, json!([{ "op": "frame.update", "frame": "home", "next": "ghost" }]), "user").unwrap_err().0.contains("not on the canvas"));
    assert_eq!(doc.frames[0].heading, "Welcome");
}

#[test]
fn directions_for_one_feature_are_lettered_the_first_is_current_and_one_can_be_made_current() {
    let doc = apply(
        &empty_canvas("p1", NOW),
        json!([{ "op": "room.add", "id": "a", "title": "Quick invite", "feature": "Team onboarding" }, { "op": "room.add", "id": "b", "title": "Roles first", "feature": "Team onboarding" }]),
        "agent",
    )
    .unwrap();
    assert_eq!(doc.rooms.iter().map(|room| room_stamp(&doc.rooms, room)).collect::<Vec<_>>(), ["A", "B"]);
    assert_eq!(doc.rooms.iter().map(|room| room.current).collect::<Vec<_>>(), [true, false]);
    let doc = apply(&doc, json!([{ "op": "room.current", "room": "b" }]), "user").unwrap();
    assert_eq!(doc.rooms.iter().map(|room| room.current).collect::<Vec<_>>(), [false, true]);
}

#[test]
fn combining_copies_frames_into_a_new_direction_and_keeps_only_the_links_between_the_copies() {
    let doc = apply(
        &empty_canvas("p1", NOW),
        with_app(json!([
            { "op": "room.add", "id": "b", "title": "Roles first", "feature": "Onboarding" },
            { "op": "frame.add", "id": "roles", "room": "b", "name": "Set access", "next": "done" },
            { "op": "frame.add", "id": "done", "room": "b", "name": "Ready" },
        ])),
        "user",
    )
    .unwrap();
    let doc = apply(&doc, json!([{ "op": "rooms.combine", "id": "mix", "title": "Best of both", "frames": ["home", "signin", "roles"] }]), "user").unwrap();
    let copies: Vec<&CanvasFrame> = doc.frames.iter().filter(|frame| frame.room == "mix").collect();
    assert_eq!(copies.len(), 3);
    let named = |name: &str| copies.iter().find(|frame| frame.name == name).unwrap();
    assert_eq!(named("Home").next.as_deref(), Some(named("Sign in").id.as_str()));
    assert_eq!(named("Set access").next, None);
    assert_eq!(doc.rooms.iter().find(|room| room.id == "mix").unwrap().feature, "Best of both");
}

#[test]
fn merging_a_direction_adds_its_frames_to_the_app_room_and_makes_it_current() {
    let doc = apply(
        &empty_canvas("p1", NOW),
        with_app(json!([
            { "op": "room.add", "id": "a", "title": "Quick invite", "feature": "Invites" },
            { "op": "room.add", "id": "b", "title": "Roles first", "feature": "Invites" },
            { "op": "frame.add", "id": "invite", "room": "b", "name": "Invite", "next": "sent" },
            { "op": "frame.add", "id": "sent", "room": "b", "name": "Sent" },
        ])),
        "user",
    )
    .unwrap();
    let doc = apply(&doc, json!([{ "op": "room.merge", "room": "b" }]), "user").unwrap();
    let added: Vec<&CanvasFrame> = doc.frames.iter().filter(|frame| frame.room == "app" && frame.name != "Home" && frame.name != "Sign in").collect();
    assert_eq!(added.iter().map(|frame| frame.name.as_str()).collect::<Vec<_>>(), ["Invite", "Sent"]);
    assert_eq!(added[0].next.as_deref(), Some(added[1].id.as_str()));
    let b = doc.rooms.iter().find(|room| room.id == "b").unwrap();
    assert!(b.merged && b.current);
    let app_top = doc.frames.iter().filter(|frame| frame.room == "app").map(|frame| frame.y).fold(f64::MIN, f64::max);
    let b_top = doc.frames.iter().filter(|frame| frame.room == "b").map(|frame| frame.y).fold(f64::MAX, f64::min);
    assert!(b_top > app_top, "rooms below the app move down to make space");
}

#[test]
fn removing_a_frame_or_a_room_unlinks_what_pointed_at_it() {
    let doc = apply(&mapped(), json!([{ "op": "frame.remove", "frame": "signin" }]), "user").unwrap();
    assert_eq!(doc.frames[0].next, None);
    let doc = apply(&doc, json!([{ "op": "room.remove", "room": "app" }]), "user").unwrap();
    assert_eq!((doc.rooms.len(), doc.frames.len()), (0, 0));
}

#[test]
fn the_agent_applies_directly_only_inside_its_own_open_proposals() {
    let base = mapped();
    let shotgun = json!([
        { "op": "room.add", "id": "a", "title": "Quick invite", "feature": "Invites" },
        { "op": "frame.add", "id": "a1", "room": "a", "name": "Invite", "next": "a2" },
        { "op": "frame.add", "id": "a2", "room": "a", "name": "Sent" },
    ]);
    assert!(agent_applies_directly(&base, &ops(shotgun.clone())));
    assert!(!agent_applies_directly(&base, &ops(json!([{ "op": "frame.update", "frame": "home", "heading": "Hi" }]))), "the app room needs review");
    assert!(!agent_applies_directly(&base, &ops(json!([{ "op": "room.add", "title": "No id" }]))));
    let mut both = shotgun.as_array().unwrap().clone();
    both.push(json!({ "op": "room.add", "id": "b", "title": "Roles first", "feature": "Invites" }));
    let proposed = apply(&base, Value::Array(both), "agent").unwrap();
    assert!(!agent_applies_directly(&proposed, &ops(json!([{ "op": "frame.update", "frame": "a1", "heading": "x" }]))));
    assert!(agent_applies_directly(&proposed, &ops(json!([{ "op": "frame.add", "id": "b1", "room": "b", "name": "Roles" }]))));
    assert!(!agent_applies_directly(&proposed, &ops(json!([{ "op": "frame.add", "id": "b1", "room": "b", "name": "Roles", "next": "home" }]))), "linking into the app needs review");
}

#[test]
fn the_frame_after_the_last_one_wraps_to_a_new_row() {
    let first = mapped().frames[0].clone();
    let frames: Vec<CanvasFrame> = (0..4).map(|i| CanvasFrame { id: format!("f{i}"), x: 60.0 + f64::from(i) * 255.0, y: 120.0, ..first.clone() }).collect();
    assert_eq!(next_slot(&frames, "app"), (60.0, 383.0));
}

#[test]
fn an_agents_proposals_sent_to_one_spot_are_set_side_by_side_not_on_top_of_each_other() {
    let mut rounds = Vec::new();
    for round in 1..=3 {
        rounds.push(json!({ "op": "room.add", "id": format!("round_{round}"), "title": format!("Round {round}"), "feature": "Widgets" }));
        for n in 1..=4 {
            rounds.push(json!({ "op": "frame.add", "id": format!("r{round}p{n}"), "room": format!("round_{round}"), "name": format!("Proposal {n}"), "x": 0, "y": 0, "design": page(860) }));
        }
    }
    let doc = apply(&empty_canvas("p", NOW), Value::Array(rounds), "agent").unwrap();
    assert_eq!(overlapping(&doc.frames), Vec::<String>::new());
    assert!(doc.frames.iter().all(|frame| frame.y == 0.0), "each stays on the row it was put on");
}

#[test]
fn the_agent_places_frames_freely_only_one_that_would_land_on_another_moves_just_clear_of_it() {
    let doc = apply(
        &empty_canvas("p", NOW),
        json!([
            { "op": "room.add", "id": "round_1", "title": "Round 1" },
            { "op": "frame.add", "id": "a", "room": "round_1", "name": "A", "x": 900, "y": 40, "design": page(860) },
            { "op": "frame.add", "id": "b", "room": "round_1", "name": "B", "x": 100, "y": 700, "design": page(860) },
            { "op": "frame.add", "id": "c", "room": "round_1", "name": "C", "x": 950, "y": 60, "design": page(860) },
        ]),
        "agent",
    )
    .unwrap();
    assert_eq!((frame(&doc, "a").x, frame(&doc, "a").y), (900.0, 40.0));
    assert_eq!((frame(&doc, "b").x, frame(&doc, "b").y), (100.0, 700.0));
    assert_eq!((frame(&doc, "c").x, frame(&doc, "c").y), (900.0 + FRAME_WIDTH + FRAME_GAP, 60.0));
    let moved = apply(&doc, json!([{ "op": "frame.update", "frame": "b", "x": 900, "y": 40 }]), "agent").unwrap();
    assert_eq!(overlapping(&moved.frames), Vec::<String>::new());
}

#[test]
fn the_users_own_drop_is_kept_where_they_put_it() {
    let doc = mapped();
    let (x, y) = (doc.frames[0].x, doc.frames[0].y);
    let dropped = apply(&doc, json!([{ "op": "frame.update", "frame": "signin", "x": x, "y": y }]), "user").unwrap();
    assert_eq!((dropped.frames[1].x, dropped.frames[1].y), (x, y));
}

#[test]
fn a_frame_is_as_tall_on_the_canvas_as_its_design_at_the_views_width() {
    let root = |height| design::design_root(&page(height)).unwrap();
    assert_eq!(frame_size("design", Some(&root(860))), (FRAME_WIDTH, FRAME_HEIGHT));
    assert_eq!(frame_size("design", Some(&root(2640))).1, 26.0 + 480.0);
    assert_eq!(frame_size("screen", None).1, FRAME_HEIGHT);
    let doc = apply(
        &empty_canvas("p", NOW),
        json!([
            { "op": "room.add", "id": "r", "title": "R" },
            { "op": "frame.add", "id": "long", "room": "r", "name": "Long", "x": 0, "y": 0, "design": page(2640) },
            { "op": "frame.add", "id": "under", "room": "r", "name": "Under", "x": 0, "y": 263, "design": page(860) },
        ]),
        "agent",
    )
    .unwrap();
    assert_eq!(overlapping(&doc.frames), Vec::<String>::new());
}

#[test]
fn a_change_is_described_in_a_line() {
    assert_eq!(describe_ops(&mapped(), &ops(json!([{ "op": "frame.update", "frame": "home", "heading": "x" }]))), "Edited Home");
}

#[test]
fn the_agent_rebuilds_app_screens_from_elements_screenshots_and_html_pages_are_refused_in_the_app_room() {
    let doc = mapped();
    let refused = |value: Value| apply(&doc, value, "agent").unwrap_err().0;
    assert!(refused(json!([{ "op": "frame.add", "id": "shot", "room": "app", "name": "Shot", "kind": "image", "image": "data:image/png;base64,AA" }])).contains("design frame"));
    assert!(refused(json!([{ "op": "frame.update", "frame": "home", "kind": "html", "html": "<p>" }])).contains("design frame"));
    assert!(apply(&doc, json!([{ "op": "frame.update", "frame": "home", "kind": "design", "design": { "type": "box" } }]), "agent").is_ok());
    let proposal = apply(&doc, json!([{ "op": "room.add", "id": "dir", "title": "Direction" }]), "agent").unwrap();
    assert!(apply(&proposal, json!([{ "op": "frame.add", "room": "dir", "name": "Mood", "kind": "image", "image": "https://example.com/a.png" }]), "agent").is_ok(), "proposals may hold images");
    assert!(apply(&doc, json!([{ "op": "frame.add", "room": "app", "name": "Mine", "kind": "image", "image": "https://example.com/a.png" }]), "user").is_ok(), "the user's own edits are theirs");
}

#[test]
fn a_design_frame_keeps_its_screen_as_elements_each_with_an_id_at_the_screen_size() {
    let doc = apply(&empty_canvas("p1", NOW), json!([app()[0], { "op": "frame.add", "id": "d", "room": "app", "name": "Sign in", "design": screen() }]), "user").unwrap();
    let frame = &doc.frames[0];
    assert_eq!(frame.kind, "design");
    let design = frame.design.as_ref().unwrap();
    assert_eq!((design["width"].as_i64(), design["height"].as_i64()), (Some(1280), Some(960)));
    assert_eq!(design["children"][1]["id"], "button_1");
    assert_eq!(design["children"][1]["children"][0]["id"], "text_1");
    assert_eq!(design["id"], "box_1");
}

#[test]
fn elements_are_added_changed_moved_and_removed_one_at_a_time() {
    let doc = apply(&empty_canvas("p1", NOW), json!([app()[0], { "op": "frame.add", "id": "d", "room": "app", "name": "Sign in", "design": screen() }]), "user").unwrap();
    let doc = apply(
        &doc,
        json!([
            { "op": "node.add", "frame": "d", "parent": "box_1", "index": 1, "node": { "type": "box", "role": "input", "stroke": "border", "children": [{ "type": "text", "text": "Email", "color": "muted" }] } },
            { "op": "node.update", "frame": "d", "node": "title", "set": { "text": "Welcome back", "textStyle": null, "fontSize": 32 } },
            { "op": "node.move", "frame": "d", "node": "button_1", "parent": "box_1", "index": 0 },
        ]),
        "user",
    )
    .unwrap();
    let root = doc.frames[0].design.as_ref().unwrap();
    let ids: Vec<&str> = root["children"].as_array().unwrap().iter().map(|node| node["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["button_1", "title", "input_1"]);
    let title = &root["children"][1];
    assert_eq!((title["text"].as_str(), title["fontSize"].as_i64()), (Some("Welcome back"), Some(32)));
    assert!(title.get("textStyle").is_none(), "null clears a property");
    assert_eq!(root["children"][2]["children"][0]["id"], "text_2", "added ids do not collide");
    let doc = apply(&doc, json!([{ "op": "node.remove", "frame": "d", "node": "input_1" }]), "user").unwrap();
    assert_eq!(doc.frames[0].design.as_ref().unwrap()["children"].as_array().unwrap().len(), 2);
    assert!(describe_ops(&doc, &ops(json!([{ "op": "node.update", "frame": "d", "node": "title", "set": { "text": "x" } }]))).contains("Edited title on Sign in"));
}

#[test]
fn element_changes_that_make_no_sense_are_refused_with_a_sentence() {
    let doc = apply(&empty_canvas("p1", NOW), json!([app()[0], { "op": "frame.add", "id": "d", "room": "app", "name": "Sign in", "design": screen() }, app()[2]]), "user").unwrap();
    let refused = |value: Value| apply(&doc, value, "user").unwrap_err().0;
    assert!(refused(json!([{ "op": "node.add", "frame": "d", "parent": "title", "node": { "type": "text", "text": "x" } }])).contains("go into a box; \"title\" is a text"));
    assert!(refused(json!([{ "op": "node.move", "frame": "d", "node": "box_1", "parent": "button_1" }])).contains("cannot be moved"));
    assert!(refused(json!([{ "op": "node.move", "frame": "d", "node": "button_1", "parent": "title" }])).contains("go into a box"));
    assert!(refused(json!([{ "op": "node.remove", "frame": "d", "node": "box_1" }])).contains("cannot be removed"));
    assert!(refused(json!([{ "op": "node.update", "frame": "d", "node": "ghost", "set": { "text": "x" } }])).contains("no element \"ghost\""));
    assert!(refused(json!([{ "op": "node.update", "frame": "signin", "node": "x", "set": {} }])).contains("not a design frame"));
    assert!(refused(json!([{ "op": "node.add", "frame": "d", "parent": "box_1", "node": { "id": "title", "type": "text" } }])).contains("used twice"));
    assert!(parse_op(&json!({ "op": "node.update", "frame": "d", "node": "title", "set": { "fill": "url(x)" } }), &[]).unwrap_err().message.contains("token name or a hex"));
    assert!(parse_op(&json!({ "op": "node.update", "frame": "d", "node": "title", "set": { "bogus": 1 } }), &[]).is_err());
}

#[test]
fn an_agent_edits_elements_of_its_own_proposals_at_once_and_waits_on_anything_else() {
    let doc = apply(
        &empty_canvas("p1", NOW),
        json!([
            app()[0],
            { "op": "frame.add", "id": "d", "room": "app", "name": "Sign in", "design": screen() },
            { "op": "room.add", "id": "a", "title": "A", "feature": "F" },
            { "op": "room.add", "id": "b", "title": "B", "feature": "F" },
            { "op": "frame.add", "id": "b1", "room": "b", "name": "One", "design": screen() },
        ]),
        "agent",
    )
    .unwrap();
    assert!(agent_applies_directly(&doc, &ops(json!([{ "op": "node.update", "frame": "b1", "node": "title", "set": { "text": "x" } }]))));
    assert!(!agent_applies_directly(&doc, &ops(json!([{ "op": "node.update", "frame": "d", "node": "title", "set": { "text": "x" } }]))));
}

#[test]
fn a_tickets_view_is_the_one_it_was_picked_up_for_else_the_app_frame_its_design_context_names() {
    let doc = apply(&empty_canvas("p1", NOW), with_app(json!([{ "op": "frame.add", "id": "detail", "room": "app", "name": "Ticket detail" }])), "user").unwrap();
    let link = |view: &str| TicketLink { view: Some(view.into()), chosen: None, approved: None, picked_at: String::new() };
    let first = |link: Option<&TicketLink>, hint: &str| ticket_views(&doc.frames, link, &[hint.to_string()]).first().map(|frame| frame.id.clone());
    assert_eq!(first(Some(&link("signin")), "Ticket detail").as_deref(), Some("signin"));
    assert_eq!(first(Some(&link("gone")), "/ticket-detail").as_deref(), Some("detail"));
    assert_eq!(first(None, "Redesign the ticket detail page").as_deref(), Some("detail"));
    assert_eq!(first(None, "Billing"), None);
}

#[test]
fn an_approved_proposal_has_somewhere_to_go_or_the_user_is_told_what_to_connect() {
    let nodes = vec![("planning".to_string(), "autopilot.planning".to_string(), "Planning".to_string()), ("canvas".to_string(), "autopilot.canvas".to_string(), "Canvas".to_string())];
    assert_eq!(handoff_blocked(&nodes, "autopilot.canvas", |_| true), None);
    let blocked = handoff_blocked(&nodes, "autopilot.canvas", |_| false).unwrap();
    assert!(blocked.contains("Canvas node in this project's workflow is not connected to Engineering"));
    assert!(blocked.contains("connect Canvas's Approved designs (design.approved) to Engineering, then approve again"));
    let missing = handoff_blocked(&nodes[..1], "autopilot.canvas", |_| true).unwrap();
    assert!(missing.contains("has no Canvas node") && missing.ends_with("then approve again."));
}

#[test]
fn a_proposal_becomes_the_spec_engineering_builds_from_its_page_or_its_elements_written_out() {
    let frame = |extra: Value| {
        let mut add = json!({ "op": "frame.add", "id": "f", "room": "r", "name": "Split", "heading": "Inbox" });
        add.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        apply(&empty_canvas("k", NOW), json!([{ "op": "room.add", "id": "r", "title": "Round 1", "role": "proposal" }, add]), "agent").unwrap().frames.remove(0)
    };
    let html = proposal_spec(&[frame(json!({ "kind": "html", "html": "<h1>Split</h1>" }))], "Design: Inbox", "P1 · r2");
    assert_eq!((html["kind"].as_str(), html["format"].as_str(), html["body"].as_str()), (Some("spec"), Some("html"), Some("<h1>Split</h1>")));
    assert_eq!(html["title"], "Design: Inbox · P1 · r2 Split");
    assert_eq!(html["annotations"], json!([{ "id": "a1", "target": "Heading", "note": "Inbox" }]));
    let design = proposal_spec(&[frame(json!({ "kind": "design", "design": { "type": "box", "children": [{ "type": "text", "text": "Rows" }] } }))], "Design: Inbox", "P2 · r1");
    let body = design["body"].as_str().unwrap();
    assert_eq!(design["format"], "markdown");
    assert!(body.starts_with("# Split"));
    assert!(body.contains("- **Heading:** Inbox"));
    assert!(body.contains("\"text\": \"Rows\""));
}

#[test]
fn frames_sharing_a_proposal_id_are_one_proposal_and_its_spec_carries_every_screen() {
    let doc = apply(
        &empty_canvas("k", NOW),
        json!([
            { "op": "room.add", "id": "r", "title": "Round 1", "role": "proposal" },
            { "op": "frame.add", "id": "a1", "room": "r", "name": "List", "proposal": "a", "next": "a2" },
            { "op": "frame.add", "id": "b", "room": "r", "name": "Solo" },
            { "op": "frame.add", "id": "a2", "room": "r", "name": "Detail", "proposal": "a" },
        ]),
        "agent",
    )
    .unwrap();
    let rounds = rounds_of(&doc.rooms, &doc.frames);
    let units: Vec<(String, Vec<String>)> = rounds[0].proposals.iter().map(|unit| (unit.key.clone(), unit.frames.iter().map(|frame| frame.id.clone()).collect())).collect();
    assert_eq!(units, [("a".to_string(), vec!["a1".to_string(), "a2".to_string()]), ("b".to_string(), vec!["b".to_string()])]);
    assert_eq!(proposal_key(&doc.frames[1]), "b");
    let spec = proposal_spec(&rounds[0].proposals[0].frames, "Inbox", "P1 · r1");
    let body = spec["body"].as_str().unwrap();
    for wanted in ["2 screens", "## Screen: List", "## Screen: Detail", "Leads to:** Detail"] {
        assert!(body.contains(wanted), "{wanted}");
    }
}

#[test]
fn a_project_can_hold_several_apps_and_a_proposal_is_merged_into_the_app_it_is_for() {
    let doc = apply(
        &empty_canvas("p", NOW),
        json!([
            { "op": "room.add", "id": "web", "title": "Web", "role": "app" },
            { "op": "room.add", "id": "mobile", "title": "Mobile", "role": "app" },
            { "op": "room.add", "id": "pm", "title": "Mobile login", "feature": "Login", "app": "mobile" },
            { "op": "room.add", "id": "pw", "title": "Plain login", "feature": "Plain" },
            { "op": "frame.add", "id": "fm", "room": "pm", "name": "Login" },
            { "op": "frame.add", "id": "fw", "room": "pw", "name": "Login" },
        ]),
        "user",
    )
    .unwrap();
    assert_eq!(doc.rooms.iter().filter(|room| room.role == "app").count(), 2);
    assert!(apply(&doc, json!([{ "op": "room.add", "id": "x", "title": "X", "app": "pm" }]), "user").is_err());
    let doc = apply(&doc, json!([{ "op": "room.merge", "room": "pm" }, { "op": "room.merge", "room": "pw" }]), "user").unwrap();
    let in_room = |room: &str| doc.frames.iter().filter(|frame| frame.room == room).count();
    assert_eq!((in_room("mobile"), in_room("web")), (1, 1), "a proposal naming no app goes to the first app");
}

#[test]
fn an_isolated_canvas_refuses_the_app_room_and_merges() {
    assert!(refuse_on_isolated(&ops(json!([{ "op": "room.add", "id": "app", "title": "Application", "role": "app" }]))).unwrap_err().0.contains("no app room"));
    assert!(refuse_on_isolated(&ops(json!([{ "op": "room.merge", "room": "round_1" }]))).unwrap_err().0.contains("design gate"));
    assert_eq!(canvas_project(&ticket_canvas_key("p1", "task_d")), "p1");
}

#[test]
fn a_stored_document_reads_leniently_and_writes_whole_numbers_as_integers() {
    let doc = mapped();
    let stored = serde_json::to_value(&doc).unwrap();
    assert!(stored["frames"][0]["x"].is_i64());
    assert_eq!(read_canvas("p1", &stored, NOW), doc);
    let broken = json!({ "revision": 3, "rooms": [{ "id": "a" }, 7], "frames": "nope" });
    let read = read_canvas("p1", &broken, NOW);
    assert_eq!((read.revision, read.rooms.len(), read.frames.len()), (3, 1, 0));
}
