//! Design reviews answer as recorded: `GET /api/design/reviews`,
//! `GET /api/design/reviews/:id`, `design.count.set` and
//! `design.direction.decide` (`tests/support/parity.rs`; `docs/server.md`
//! says how a group is recorded).
//!
//! Every review is seeded already linked to a design ticket, so the legacy
//! migration the reads run first has nothing to do.

mod support;

use serde_json::{json, Value};

use support::parity::{command, rows_json, Check};
use support::{start, Database, Server};

#[tokio::test(flavor = "multi_thread")]
async fn design_reviews_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;

    let mut failures = Vec::new();
    failures.extend(reviews(&server).await);
    failures.extend(commands(&server, &db).await);

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}

/// One row from JSON, every column the object leaves out taken from `defaults`.
async fn insert(db: &sqlx::PgPool, table: &str, defaults: &Value, fields: Value) {
    let mut row = defaults.clone();
    row.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
    sqlx::query(&format!("insert into {table} select * from jsonb_populate_record(null::{table}, $1)"))
        .bind(&row)
        .execute(db)
        .await
        .unwrap_or_else(|err| panic!("{err}: {table} {row}"));
}

fn direction(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "summary": format!("{name} layout."), "tradeoffs": ["Slower"], "bestFor": "Returning shoppers" })
}

fn markdown(kind: &str, title: &str, body: &str) -> Value {
    json!({ "kind": kind, "format": "markdown", "title": title, "body": body })
}

fn html(title: &str, body: &str) -> Value {
    json!({ "kind": "spec", "format": "html", "title": title, "body": body })
}

fn directions(title: &str, list: &[(&str, &str)]) -> Value {
    json!({
        "kind": "directions", "format": "markdown", "title": title, "body": "Directions.",
        "directions": list.iter().map(|(id, name)| direction(id, name)).collect::<Vec<_>>(),
    })
}

async fn seed(db: &sqlx::PgPool) {
    for statement in [
        "insert into projects (id, name, slug) values ('proj_dr', 'Design reviews', 'design-reviews'), ('proj_dr2', 'Other', 'design-other')",
        "insert into project_tasks (id, project_id, title, kind) values
           ('ptask_feat_cart', 'proj_dr', 'Cart redesign', 'feature'),
           ('ptask_feat_search', 'proj_dr', 'Search', 'feature'),
           ('ptask_d_html', 'proj_dr', 'Design: cart', 'design'),
           ('ptask_d_static', 'proj_dr', 'Design: search', 'design'),
           ('ptask_d_broken', 'proj_dr', 'Design: broken', 'design'),
           ('ptask_d_blank', 'proj_dr', 'Design: blank', 'design'),
           ('ptask_d_md', 'proj_dr', 'Design: markdown', 'design'),
           ('ptask_d_blocked', 'proj_dr', 'Design: blocked', 'design'),
           ('ptask_d_none', 'proj_dr', 'Design: none', 'design'),
           ('ptask_d_annot', 'proj_dr', 'Design: annotated', 'design'),
           ('ptask_d_handoff', 'proj_dr', 'Design: handed off', 'design'),
           ('ptask_d_select', 'proj_dr', 'Design: select', 'design'),
           ('ptask_d_busy', 'proj_dr', 'Design: busy', 'design'),
           ('ptask_d_other', 'proj_dr2', 'Design: other', 'design')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }

    let review = json!({
        "project_id": "proj_dr", "design_for_task_id": null, "intent": "new_feature", "context": {}, "grounding": {},
        "brief": "", "mode": "html-prototype", "pack_id": null, "status": "in_progress", "stage": "brief", "design_count": 4,
        "chosen_direction_id": null, "chosen_direction_version_id": null, "pinned_spec_version_id": null,
        "handoff_version_id": null, "handoff_project_task_id": null, "last_error": null,
    });
    let grounding = json!({
        "status": "partial", "provenance": null, "requestedScreens": [{ "name": "Cart", "route": "/cart" }], "screens": [],
        "components": [{ "name": "Button", "path": "src/Button.tsx" }], "tokens": [], "conventions": [],
        "missing": [{ "kind": "runtime", "detail": "No runtime was reachable." }], "provisional": true, "notes": ["Captured from main."],
    });
    for fields in [
        json!({ "id": "dreview_html", "project_task_id": "ptask_d_html", "design_for_task_id": "ptask_feat_cart", "intent": "iteration",
                "title": "Cart", "brief": "Make the cart calmer.", "pack_id": "discovery-shotgun", "stage": "spec", "design_count": 6,
                "chosen_direction_id": "calm", "chosen_direction_version_id": "dver_html_dir2", "grounding": grounding,
                "created_at": "2026-11-01T09:00:00Z", "updated_at": "2026-11-05T09:00:00Z" }),
        json!({ "id": "dreview_static", "project_task_id": "ptask_d_static", "design_for_task_id": "ptask_feat_search", "title": "Search",
                "brief": "Find things.", "stage": "spec", "chosen_direction_id": "grid", "chosen_direction_version_id": "dver_static_dir",
                "grounding": { "status": "weird" }, "created_at": "2026-11-01T08:00:00Z", "updated_at": "2026-11-04T08:00:00Z" }),
        json!({ "id": "dreview_broken", "project_task_id": "ptask_d_broken", "title": "Broken", "brief": "b", "stage": "spec",
                "created_at": "2026-11-01T07:00:00Z", "updated_at": "2026-11-03T08:00:00Z" }),
        json!({ "id": "dreview_blank", "project_task_id": "ptask_d_blank", "title": "Blank", "brief": "b", "stage": "spec",
                "created_at": "2026-11-01T06:00:00Z", "updated_at": "2026-11-02T08:00:00Z" }),
        json!({ "id": "dreview_md", "project_task_id": "ptask_d_md", "design_for_task_id": "ptask_feat_cart", "title": "Markdown spec",
                "brief": "b", "stage": "spec", "created_at": "2026-11-01T05:00:00Z", "updated_at": "2026-11-02T07:00:00Z" }),
        json!({ "id": "dreview_blocked", "project_task_id": "ptask_d_blocked", "title": "Blocked", "brief": "b", "status": "blocked",
                "last_error": "No harness can render HTML.", "created_at": "2026-11-01T04:00:00Z", "updated_at": "2026-11-02T06:00:00Z" }),
        json!({ "id": "dreview_none", "project_task_id": "ptask_d_none", "title": "None yet", "brief": "b", "intent": "bogus",
                "design_count": 0, "created_at": "2026-11-01T03:00:00Z", "updated_at": "2026-11-02T05:00:00Z" }),
        json!({ "id": "dreview_annot", "project_task_id": "ptask_d_annot", "title": "Annotated", "brief": "Annotate it.",
                "mode": "annotated-spec", "pack_id": "custom-pack", "status": "blocked", "last_error": "x", "design_count": 9,
                "created_at": "2026-11-01T02:00:00Z", "updated_at": "2026-11-02T04:00:00Z" }),
        json!({ "id": "dreview_handoff", "project_task_id": "ptask_d_handoff", "design_for_task_id": "ptask_feat_cart", "title": "Handed off",
                "brief": "Done.", "status": "handed_off", "stage": "handoff", "chosen_direction_id": "only",
                "chosen_direction_version_id": "dver_ho_dir", "pinned_spec_version_id": "dver_ho_spec1",
                "handoff_version_id": "dver_ho_handoff", "handoff_project_task_id": "ptask_feat_cart",
                "created_at": "2026-11-01T01:00:00Z", "updated_at": "2026-11-02T03:00:00Z" }),
        json!({ "id": "dreview_select", "project_task_id": "ptask_d_select", "design_for_task_id": "ptask_feat_search", "title": "Select",
                "brief": "Pick.", "stage": "directions", "created_at": "2026-11-01T00:30:00Z", "updated_at": "2026-11-02T02:00:00Z" }),
        json!({ "id": "dreview_busy", "project_task_id": "ptask_d_busy", "title": "Busy", "brief": "b", "stage": "directions",
                "created_at": "2026-11-01T00:20:00Z", "updated_at": "2026-11-02T01:00:00Z" }),
        json!({ "id": "dreview_other", "project_id": "proj_dr2", "project_task_id": "ptask_d_other", "title": "Other", "brief": "o",
                "mode": "annotated-spec", "created_at": "2026-11-01T00:10:00Z", "updated_at": "2026-11-02T00:00:00Z" }),
    ] {
        insert(db, "design_reviews", &review, fields).await;
    }

    let version = json!({
        "version": 1, "mode": "html-prototype", "pack_id": null, "harness": "claude", "harness_reason": "Ready.",
        "generator": "builtin-v1", "prompt": "", "notes": "", "status": "draft", "approved_at": null, "approved_by": null,
    });
    let cart_options = json!([
        { "id": "calm", "name": "Calm", "summary": "Quiet." },
        { "id": "bold", "name": "Bold", "summary": "Loud." },
        { "id": "dense", "name": "Dense", "summary": "Packed." },
    ]);
    let mut cart_dir2 = directions("Cart directions", &[("calm", "Calm"), ("bold", "Bold"), ("dense", "Dense")]);
    cart_dir2["options"] = cart_options;
    let mut cart_spec = html("Cart prototype", "<div><button onclick=\"go()\">Pay</button></div>");
    cart_spec["prototype"] = json!({ "prototype": true, "label": "Prototype", "directionId": "calm", "directionName": "Calm",
                                     "sourceVersionId": "dver_html_dir2", "sourceVersion": 2, "iteration": 2 });
    let mut static_spec = html("Search mock", "<main><h1>Static</h1><p>Only text.</p></main>");
    static_spec["meta"] = json!({ "directionId": "list", "extra": 1 });
    let long = "😀".repeat(200);
    let md_spec = markdown("spec", "Markdown spec", &format!("# Spec\n\n## Layout\n{long}\n\nSecond."));
    let md_critique = markdown("critique", "Critique", "#\nEaten line\n\n___\n\nKept paragraph.\nSame paragraph.\n \n\nNext.");
    for fields in [
        json!({ "id": "dver_html_brief", "review_id": "dreview_html", "stage": "brief", "status": "approved",
                "approved_at": "2026-11-01T11:00:00Z", "approved_by": "local-user",
                "artifact": markdown("brief", "Cart brief", "# Brief\n\nShoppers abandon carts.\n\n## Open questions\n- Who checks out?\n* Mobile first?\n\n## Risks\nNone"),
                "created_at": "2026-11-01T10:00:00Z" }),
        json!({ "id": "dver_html_crit", "review_id": "dreview_html", "stage": "critique", "notes": "Focus on totals",
                "artifact": markdown("critique", "Cart critique", "## Critique\n_draft_\n\nThe totals jump around when coupons apply.\n\nSecond paragraph."),
                "created_at": "2026-11-01T12:00:00Z" }),
        json!({ "id": "dver_html_dir1", "review_id": "dreview_html", "stage": "directions", "notes": "More options please",
                "artifact": directions("Cart directions", &[("calm", "Calm"), ("bold", "Bold")]), "created_at": "2026-11-02T10:00:00Z" }),
        json!({ "id": "dver_html_dir2", "review_id": "dreview_html", "stage": "directions", "version": 2, "status": "approved",
                "artifact": cart_dir2, "created_at": "2026-11-03T10:00:00Z" }),
        json!({ "id": "dver_html_spec", "review_id": "dreview_html", "stage": "spec", "pack_id": "discovery-shotgun",
                "artifact": cart_spec, "created_at": "2026-11-04T10:00:00Z" }),
        json!({ "id": "dver_static_dir", "review_id": "dreview_static", "stage": "directions",
                "artifact": directions("Search directions", &[("grid", "Grid"), ("list", "List")]), "created_at": "2026-11-02T09:00:00Z" }),
        json!({ "id": "dver_static_spec", "review_id": "dreview_static", "stage": "spec", "artifact": static_spec, "created_at": "2026-11-03T09:00:00Z" }),
        json!({ "id": "dver_broken_spec", "review_id": "dreview_broken", "stage": "spec", "artifact": html("Broken", "<a href=\"#\">x</a>"),
                "created_at": "2026-11-02T09:00:00Z" }),
        json!({ "id": "dver_blank_spec", "review_id": "dreview_blank", "stage": "spec", "artifact": html("Blank", "   "),
                "created_at": "2026-11-02T09:00:00Z" }),
        json!({ "id": "dver_md_crit", "review_id": "dreview_md", "stage": "critique", "artifact": md_critique, "created_at": "2026-11-02T08:00:00Z" }),
        json!({ "id": "dver_md_spec", "review_id": "dreview_md", "stage": "spec", "artifact": md_spec, "created_at": "2026-11-02T09:00:00Z" }),
        json!({ "id": "dver_annot_brief", "review_id": "dreview_annot", "stage": "brief", "mode": "annotated-spec", "notes": "Please be brief",
                "artifact": markdown("brief", "Annotated brief", "Intro.\n##   questions   \n\n  - one\n-two\n## Next\nAfter."),
                "created_at": "2026-11-02T09:00:00Z" }),
        json!({ "id": "dver_ho_brief", "review_id": "dreview_handoff", "stage": "brief", "status": "approved",
                "artifact": markdown("brief", "Brief", "No questions here."), "created_at": "2026-11-01T02:00:00Z" }),
        json!({ "id": "dver_ho_crit", "review_id": "dreview_handoff", "stage": "critique", "artifact": markdown("critique", "Critique", ""),
                "created_at": "2026-11-01T03:00:00Z" }),
        json!({ "id": "dver_ho_dir", "review_id": "dreview_handoff", "stage": "directions", "status": "approved",
                "artifact": { "kind": "directions", "format": "markdown", "title": "One way", "body": "Just one.", "options": [], "directions": [direction("only", "Only")] },
                "created_at": "2026-11-01T04:00:00Z" }),
        json!({ "id": "dver_ho_spec1", "review_id": "dreview_handoff", "stage": "spec", "status": "approved",
                "artifact": html("Pinned", "<form><input name=\"q\"></form>"), "created_at": "2026-11-01T05:00:00Z" }),
        json!({ "id": "dver_ho_spec2", "review_id": "dreview_handoff", "stage": "spec", "version": 2,
                "artifact": html("Later draft", "<p>later</p>"), "created_at": "2026-11-01T06:00:00Z" }),
        json!({ "id": "dver_ho_handoff", "review_id": "dreview_handoff", "stage": "handoff", "status": "approved", "notes": "Ship it",
                "artifact": markdown("handoff", "Handoff", "Build the pinned spec."), "created_at": "2026-11-01T07:00:00Z" }),
        json!({ "id": "dver_sel_brief", "review_id": "dreview_select", "stage": "brief", "status": "approved",
                "artifact": markdown("brief", "Brief", "## Questions\n"), "created_at": "2026-11-01T01:00:00Z" }),
        json!({ "id": "dver_sel_crit", "review_id": "dreview_select", "stage": "critique", "artifact": markdown("critique", "Critique", "Fine."),
                "created_at": "2026-11-01T02:00:00Z" }),
        json!({ "id": "dver_sel_dir1", "review_id": "dreview_select", "stage": "directions",
                "artifact": directions("First set", &[("a", "Alpha"), ("b", "Beta")]), "created_at": "2026-11-01T03:00:00Z" }),
        json!({ "id": "dver_sel_dir2", "review_id": "dreview_select", "stage": "directions", "version": 2,
                "artifact": directions("Second set", &[("a", "Alpha"), ("b", "Beta"), ("c", "Gamma")]), "created_at": "2026-11-01T04:00:00Z" }),
        json!({ "id": "dver_busy_dir", "review_id": "dreview_busy", "stage": "directions",
                "artifact": directions("Busy set", &[("x", "Ex")]), "created_at": "2026-11-01T03:00:00Z" }),
    ] {
        insert(db, "design_versions", &version, fields).await;
    }

    let gate = json!({ "direction_id": null, "note": "", "actor_id": "local-user" });
    for fields in [
        json!({ "id": "dgate_html_g1", "review_id": "dreview_html", "gate": "g1", "version_id": "dver_html_brief", "decision": "approved", "created_at": "2026-11-01T11:00:00Z" }),
        json!({ "id": "dgate_html_g2r", "review_id": "dreview_html", "gate": "g2", "version_id": "dver_html_dir1", "decision": "rejected", "note": "Too similar", "created_at": "2026-11-02T11:00:00Z" }),
        json!({ "id": "dgate_html_g2", "review_id": "dreview_html", "gate": "g2", "version_id": "dver_html_dir2", "decision": "approved", "direction_id": "calm", "note": "Go calm", "created_at": "2026-11-03T12:00:00Z" }),
        json!({ "id": "dgate_annot_g1", "review_id": "dreview_annot", "gate": "g1", "version_id": "dver_annot_brief", "decision": "rejected", "note": "Shorter", "actor_id": "reviewer", "created_at": "2026-11-02T10:00:00Z" }),
        json!({ "id": "dgate_ho_g1", "review_id": "dreview_handoff", "gate": "g1", "version_id": "dver_ho_brief", "decision": "approved", "created_at": "2026-11-01T02:30:00Z" }),
        json!({ "id": "dgate_ho_g2", "review_id": "dreview_handoff", "gate": "g2", "version_id": "dver_ho_dir", "decision": "approved", "direction_id": "only", "created_at": "2026-11-01T04:30:00Z" }),
        json!({ "id": "dgate_ho_g3", "review_id": "dreview_handoff", "gate": "g3", "version_id": "dver_ho_spec1", "decision": "approved", "note": "Ship it", "created_at": "2026-11-01T06:30:00Z" }),
        json!({ "id": "dgate_sel_g1", "review_id": "dreview_select", "gate": "g1", "version_id": "dver_sel_brief", "decision": "approved", "created_at": "2026-11-01T01:30:00Z" }),
    ] {
        insert(db, "design_gate_decisions", &gate, fields).await;
    }

    let selection = json!({ "note": "", "actor_id": "local-user" });
    for fields in [
        json!({ "id": "dsel_html_1", "review_id": "dreview_html", "version_id": "dver_html_dir1", "direction_id": "calm", "decision": "keep", "created_at": "2026-11-02T10:30:00Z" }),
        json!({ "id": "dsel_html_2", "review_id": "dreview_html", "version_id": "dver_html_dir2", "direction_id": "bold", "decision": "discard", "note": "no", "created_at": "2026-11-03T11:00:00Z" }),
        json!({ "id": "dsel_html_3", "review_id": "dreview_html", "version_id": "dver_html_dir2", "direction_id": "dense", "decision": "keep", "created_at": "2026-11-03T11:10:00Z" }),
        json!({ "id": "dsel_html_4", "review_id": "dreview_html", "version_id": "dver_html_dir2", "direction_id": "ghost", "decision": "keep", "created_at": "2026-11-03T11:05:00Z" }),
    ] {
        insert(db, "design_direction_decisions", &selection, fields).await;
    }

    let turn = json!({
        "surface": "design", "adapter": "claude", "model": "", "status": "completed", "epoch": 0, "attempt": 1,
        "progress": "", "error": null, "finished_at": null,
    });
    let design_turn = |id: &str, review: &str, data: Value, fields: Value| {
        let mut row = json!({ "id": id, "chat_id": review, "review_id": review, "data": data });
        row.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        row
    };
    for fields in [
        design_turn("dturn_h1", "dreview_html", json!({ "stage": "critique", "notes": "Focus on totals", "request": { "model": "opus" } }),
                    json!({ "progress": "Done", "created_at": "2026-11-01T11:30:00Z", "finished_at": "2026-11-01T12:00:00Z" })),
        design_turn("dturn_h2", "dreview_html",
                    json!({ "stage": "directions", "request": {}, "questions": [{ "id": "q1", "prompt": "Which device?", "options": ["Phone", "Desktop"], "assumption": "Phone" }] }),
                    json!({ "progress": "Waiting for your answers", "created_at": "2026-11-02T12:00:00Z", "finished_at": "2026-11-02T12:05:00Z" })),
        design_turn("dturn_h3", "dreview_html", json!({ "stage": "spec", "notes": "Tighter spacing" }),
                    json!({ "status": "failed", "error": "Harness crashed", "created_at": "2026-11-03T13:00:00Z" })),
        design_turn("dturn_h4", "dreview_html", json!({ "stage": "spec", "request": { "model": 5 } }),
                    json!({ "status": "cancelled", "adapter": "codex", "created_at": "2026-11-03T14:00:00Z", "finished_at": "2026-11-03T14:01:00Z" })),
        design_turn("dturn_md", "dreview_md", json!({ "stage": "critique", "questions": [] }),
                    json!({ "created_at": "2026-11-02T07:30:00Z" })),
        design_turn("dturn_busy", "dreview_busy", json!({ "stage": "directions" }),
                    json!({ "status": "queued", "created_at": "2026-11-01T04:00:00Z" })),
    ] {
        insert(db, "chat_turns", &turn, fields).await;
    }
}

const REVIEW_IDS: &[&str] = &[
    "dreview_html", "dreview_static", "dreview_broken", "dreview_blank", "dreview_md", "dreview_blocked", "dreview_none",
    "dreview_annot", "dreview_handoff", "dreview_select", "dreview_busy", "dreview_other", "dreview_ghost",
];

async fn reviews(server: &Server) -> Vec<String> {
    let mut check = Check::new(server, "design-reviews");
    for query in [
        "",
        "?projectId=proj_dr",
        "?projectId=%20proj_dr2%20",
        "?projectId=",
        "?projectId=nope",
        "?projectTaskId=ptask_feat_cart",
        "?projectTaskId=ptask_d_static",
        "?designForTaskId=ptask_feat_search",
        "?projectId=proj_dr&designForTaskId=ptask_feat_cart&projectTaskId=%20",
    ] {
        check.same("GET", &format!("/api/design/reviews{query}"), None).await;
    }
    for id in REVIEW_IDS {
        check.same("GET", &format!("/api/design/reviews/{id}"), None).await;
    }
    check.finish()
}

async fn commands(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "design-commands");
    for payload in [
        json!({ "reviewId": "dreview_ghost", "count": 3 }),
        json!({ "reviewId": "dreview_handoff", "count": 3 }),
        json!({ "reviewId": "dreview_busy", "count": 3 }),
        json!({ "reviewId": "dreview_select", "count": 0 }),
        json!({ "reviewId": "dreview_select", "count": 2.5 }),
        json!({ "reviewId": "dreview_select", "count": 7 }),
    ] {
        check.same("POST", "/api/commands", Some(command("design.count.set", payload))).await;
    }
    for payload in [
        json!({ "reviewId": "dreview_ghost", "directionId": "a", "decision": "keep" }),
        json!({ "reviewId": "dreview_handoff", "directionId": "only", "decision": "keep" }),
        json!({ "reviewId": "dreview_busy", "directionId": "x", "decision": "keep" }),
        json!({ "reviewId": "dreview_html", "directionId": "calm", "decision": "keep" }),
        json!({ "reviewId": "dreview_none", "directionId": "a", "decision": "keep" }),
        json!({ "reviewId": "dreview_select", "directionId": "a", "decision": "keep", "versionId": "dver_sel_dir1" }),
        json!({ "reviewId": "dreview_select", "directionId": "zzz", "decision": "keep" }),
        json!({ "reviewId": "dreview_select", "directionId": "a", "decision": "maybe" }),
        json!({ "reviewId": "dreview_select", "directionId": "  c ", "decision": "keep", "note": "  pick  " }),
        json!({ "reviewId": "dreview_select", "directionId": "a", "decision": "discard", "versionId": "dver_sel_dir2" }),
        json!({ "reviewId": "dreview_select", "directionId": "c", "decision": "discard", "note": "changed my mind" }),
    ] {
        check.same("POST", "/api/commands", Some(command("design.direction.decide", payload))).await;
    }
    check.observe(
        "the stored decisions",
        None,
        (200, rows_json(db, "select review_id, version_id, direction_id, decision, note, actor_id from design_direction_decisions where review_id = 'dreview_select' order by direction_id").await),
    );
    check.observe(
        "the stored counts",
        None,
        (200, rows_json(db, "select id, design_count from design_reviews where id in ('dreview_select', 'dreview_busy', 'dreview_handoff') order by id").await),
    );
    check.finish()
}
