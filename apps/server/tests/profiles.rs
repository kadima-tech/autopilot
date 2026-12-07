//! Profile identity in the database (`autopilot_contracts::profiles`): a new
//! database has the default profile, every profile-owned table names its
//! owner, and an install from before profiles is backfilled to the default
//! profile on boot without a second boot changing anything.

mod support;

use autopilot_contracts::profiles::{DEFAULT_PROFILE_ID, DEFAULT_PROFILE_NAME, PROFILE_OWNED_TABLES};
use autopilot_server::db::boot_database;
use sqlx::PgPool;

use support::Database;

async fn owners(db: &PgPool, table: &str) -> Vec<String> {
    sqlx::query_scalar(&format!("select owner_profile_id from {table} order by 1")).fetch_all(db).await.unwrap()
}

async fn exec(db: &PgPool, sql: &str) {
    sqlx::raw_sql(sql).execute(db).await.unwrap_or_else(|err| panic!("{err}: {sql}"));
}

#[tokio::test]
async fn profiles_are_seeded_owned_and_backfilled() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    boot_database(&db).await.unwrap();

    // A new database: the default profile, and rows written without one belong to it.
    let profiles: Vec<(String, String, String)> = sqlx::query_as("select id, name, status from profiles").fetch_all(&db).await.unwrap();
    assert_eq!(profiles, [(DEFAULT_PROFILE_ID.into(), DEFAULT_PROFILE_NAME.into(), "active".into())]);
    exec(&db, "insert into projects (id, name, slug) values ('proj_1', 'App', 'app')").await;
    assert_eq!(owners(&db, "projects").await, [DEFAULT_PROFILE_ID]);
    let unknown = sqlx::query("insert into projects (id, name, slug, owner_profile_id) values ('proj_2', 'Other', 'other', 'profile_nobody')")
        .execute(&db)
        .await
        .unwrap_err();
    assert!(unknown.to_string().contains("foreign key"), "{unknown}");

    // Every profile-owned table names its profile, required and defaulted.
    let columns: Vec<(String, String, String)> = sqlx::query_as(
        "select table_name::text, is_nullable::text, column_default::text from information_schema.columns
          where column_name = 'owner_profile_id' and table_schema = 'public' order by table_name",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    let mut expected: Vec<&str> = PROFILE_OWNED_TABLES.to_vec();
    expected.sort();
    assert_eq!(columns.iter().map(|(table, _, _)| table.as_str()).collect::<Vec<_>>(), expected);
    for (table, nullable, default) in &columns {
        assert_eq!(nullable, "NO", "{table}");
        assert!(default.contains(&format!("'{DEFAULT_PROFILE_ID}'")), "{table}: {default}");
    }

    // The database as it was before profiles: no profiles table, no owner columns.
    for table in PROFILE_OWNED_TABLES {
        exec(&db, &format!("alter table {table} drop column owner_profile_id")).await;
    }
    exec(&db, "drop table profiles").await;
    exec(&db, "insert into project_tasks (id, project_id, title) values ('ptask_old', 'proj_1', 'Old ticket')").await;
    exec(&db, "insert into harness_profiles (id, harness_id, name) values ('acct_old', 'claude', 'Old account')").await;

    boot_database(&db).await.unwrap();
    for table in ["projects", "project_tasks", "harness_profiles"] {
        assert_eq!(owners(&db, table).await, [DEFAULT_PROFILE_ID], "{table}");
    }

    // A renamed default profile keeps its id and its name across boots.
    exec(&db, &format!("update profiles set name = 'Ada' where id = '{DEFAULT_PROFILE_ID}'")).await;
    boot_database(&db).await.unwrap();
    let profiles: Vec<(String, String)> = sqlx::query_as("select id, name from profiles").fetch_all(&db).await.unwrap();
    assert_eq!(profiles, [(DEFAULT_PROFILE_ID.into(), "Ada".into())]);
    assert_eq!(owners(&db, "projects").await, [DEFAULT_PROFILE_ID]);

    db.close().await;
    database.close().await;
}
