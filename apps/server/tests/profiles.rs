//! Profile migration and identity against the real embedded database/server.
mod support;

use autopilot_contracts::profiles::{DEFAULT_PROFILE_ID, DEFAULT_PROFILE_NAME};
use autopilot_server::{
    auth::{acting_profile, session_value, ActingProfile, AuthDecision, SESSION_COOKIE},
    db::apply_schema,
};
use serde_json::json;

const OWNED: &[&str] = &[
    "projects",
    "project_tasks",
    "project_notes",
    "memories",
    "workstreams",
    "tasks",
    "runs",
    "worktrees",
    "harness_profiles",
    "harness_credentials",
    "broker_accounts",
    "credential_vaults",
    "note_captures",
];

#[tokio::test]
async fn default_profile_and_upgrade_preserve_identity() {
    let db = support::Database::open()
        .await
        .expect("installed dependencies");
    let pool = db.pool().await;
    apply_schema(&pool).await.unwrap();
    let profile: (String, String, String) = sqlx::query_as("select id, name, status from profiles")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        profile,
        (
            DEFAULT_PROFILE_ID.into(),
            DEFAULT_PROFILE_NAME.into(),
            "active".into()
        )
    );
    let columns: Vec<(String, String, String)> = sqlx::query_as("select table_name, is_nullable, column_default from information_schema.columns where column_name = 'owner_profile_id' and table_schema = 'public' order by table_name").fetch_all(&pool).await.unwrap();
    let mut expected = OWNED.to_vec();
    expected.sort();
    assert_eq!(
        columns.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(),
        expected
    );
    for (table, nullable, default) in columns {
        assert_eq!(nullable, "NO", "{table}");
        assert!(default.contains(DEFAULT_PROFILE_ID), "{table}");
        // A database from before profiles has neither the column nor the
        // trigger that fills it from the parent.
        sqlx::raw_sql(&format!("drop trigger if exists autopilot_owner on {table}; alter table {table} drop column owner_profile_id"))
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::raw_sql("drop table profiles; insert into projects (id,name,slug) values ('old','Old','old'); insert into project_tasks (id,project_id,title) values ('ticket','old','Old ticket'); insert into harness_profiles (id,harness_id,name) values ('account','claude','Old account');").execute(&pool).await.unwrap();
    apply_schema(&pool).await.unwrap();
    for table in ["projects", "project_tasks", "harness_profiles"] {
        let owner: String = sqlx::query_scalar(&format!("select owner_profile_id from {table}"))
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(owner, DEFAULT_PROFILE_ID);
    }
    sqlx::raw_sql("insert into projects (id,name,slug) values ('new','New','new')")
        .execute(&pool)
        .await
        .unwrap();
    let owner: String = sqlx::query_scalar("select owner_profile_id from projects where id='new'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(owner, DEFAULT_PROFILE_ID);
    for value in ["'missing'", "null"] {
        assert!(sqlx::raw_sql(&format!("insert into projects (id,name,slug,owner_profile_id) values ('bad','Bad','bad',{value})")).execute(&pool).await.is_err());
    }
    sqlx::raw_sql("update profiles set name='Ada'; insert into profiles (id,name) values ('profile_other','Other'); update projects set owner_profile_id='profile_other' where id='new'").execute(&pool).await.unwrap();
    apply_schema(&pool).await.unwrap();
    let name: String = sqlx::query_scalar("select name from profiles where id=$1")
        .bind(DEFAULT_PROFILE_ID)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(name, "Ada");
    let owner: String = sqlx::query_scalar("select owner_profile_id from projects where id='new'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(owner, "profile_other");
    pool.close().await;
    db.close().await;
}

#[tokio::test]
async fn session_reports_identity_from_credentials() {
    let db = support::Database::open()
        .await
        .expect("installed dependencies");
    let server = support::start(&db.data_dir(), &db.url).await;
    for (header, expected) in [
        (None, None),
        (Some(("authorization", "Bearer wrong".to_owned())), None),
        (
            Some(("authorization", format!("Bearer {}", support::TOKEN))),
            Some(DEFAULT_PROFILE_ID),
        ),
        (
            Some((
                "cookie",
                format!("{SESSION_COOKIE}={}", session_value(support::TOKEN)),
            )),
            Some(DEFAULT_PROFILE_ID),
        ),
    ] {
        let mut request = server.http.get(format!("{}/api/auth/session", server.base));
        if let Some((key, value)) = header {
            request = request.header(key, value);
        }
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.json::<serde_json::Value>().await.unwrap(),
            json!({"required":true,"authenticated":expected.is_some(),"profileId":expected})
        );
    }
    drop(server);
    let server = support::start_with(
        &db.data_dir(),
        &db.url,
        &[("AUTOPILOT_API_TOKEN", ""), ("AUTOPILOT_WORKER_TOKEN", "")],
    )
    .await;
    let response = server
        .http
        .get(format!("{}/api/auth/session", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.json::<serde_json::Value>().await.unwrap(),
        json!({"required":false,"authenticated":true,"profileId":DEFAULT_PROFILE_ID})
    );
    drop(server);
    db.close().await;
}

#[test]
fn only_accepted_auth_decisions_have_an_identity() {
    for decision in [
        AuthDecision::Public,
        AuthDecision::Bearer,
        AuthDecision::Session,
    ] {
        assert_eq!(
            acting_profile(decision),
            Some(ActingProfile(DEFAULT_PROFILE_ID.into()))
        );
    }
    for decision in [AuthDecision::Denied, AuthDecision::Forbidden] {
        assert_eq!(acting_profile(decision), None);
    }
}
