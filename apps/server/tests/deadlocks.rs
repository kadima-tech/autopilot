mod support;

use std::path::Path;
use std::time::Duration;

use sqlx::{Connection, PgConnection};

use support::start;

/// Where the server's own database listens: its folder and port are the fourth and fifth line of Postgres' pid file.
fn embedded_url(data_dir: &Path) -> String {
    let file = std::fs::read_to_string(autopilot_server::db::native_dir(data_dir).join("postmaster.pid")).unwrap();
    let lines: Vec<&str> = file.lines().map(str::trim).collect();
    format!("postgresql://postgres@localhost:{}/postgres?host={}", lines[3], lines[4])
}

async fn holding(url: &str, table: &str) -> PgConnection {
    let mut conn = PgConnection::connect(url).await.unwrap();
    sqlx::raw_sql(&format!("begin; lock table {table}")).execute(&mut conn).await.unwrap();
    conn
}

async fn take(conn: &mut PgConnection, table: &str) -> Result<(), String> {
    let taken = sqlx::raw_sql(&format!("lock table {table}")).execute(&mut *conn).await.map(drop).map_err(|err| err.to_string());
    if taken.is_err() {
        sqlx::raw_sql("rollback").execute(conn).await.unwrap();
    }
    taken
}

#[tokio::test(flavor = "multi_thread")]
async fn the_embedded_database_ends_a_deadlock_and_leaves_a_long_wait_alone() {
    let folder = tempfile::tempdir().unwrap();
    let server = start(folder.path(), "").await;
    let url = embedded_url(folder.path());
    let mut setup = PgConnection::connect(&url).await.unwrap();
    sqlx::raw_sql("create table one (); create table two (); create table three ()").execute(&mut setup).await.unwrap();

    let mut slow = holding(&url, "three").await;
    let mut patient = PgConnection::connect(&url).await.unwrap();
    let waits = tokio::spawn(async move { sqlx::query("select from three").execute(&mut patient).await.map(drop) });

    let (mut first, mut second) = (holding(&url, "one").await, holding(&url, "two").await);
    let both = async { tokio::join!(take(&mut first, "two"), take(&mut second, "one")) };
    let (first, second) = tokio::time::timeout(Duration::from_secs(20), both).await.expect("the deadlock still stands");
    assert_eq!(first, Ok(()), "the transaction that began first goes on");
    assert!(second.unwrap_err().contains("canceling statement"));

    assert!(!waits.is_finished());
    sqlx::raw_sql("commit").execute(&mut slow).await.unwrap();
    waits.await.unwrap().expect("a wait that ends by itself is no deadlock");
    drop(server);
}
