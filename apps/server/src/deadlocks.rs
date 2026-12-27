//! Ends deadlocks in the embedded database. Its Postgres is built without the timer behind `deadlock_timeout` (and every
//! other timeout of Postgres), so there two transactions that wait for each other would wait until the server stops.

use std::collections::HashSet;
use std::time::Duration;

use sqlx::postgres::PgRow;
use sqlx::{Connection, PgConnection, Row};
use tokio::task::JoinHandle;

/// As long as an ordinary Postgres waits before it looks.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// The statements that wait for each other in a circle, with the transaction that began last first.
const IN_A_CIRCLE: &str = "with recursive waits as materialized (
       select a.pid, blocker.pid as on_pid from pg_stat_activity a cross join lateral unnest(pg_blocking_pids(a.pid)) as blocker(pid) where a.wait_event_type = 'Lock'),
     reaches as (select pid, on_pid from waits union select r.pid, w.on_pid from reaches r join waits w on w.pid = r.on_pid)
     select a.pid, a.query_start::text as since, a.query from pg_stat_activity a join reaches r on r.pid = a.pid and r.on_pid = a.pid
      order by a.xact_start desc, a.pid";

/// Only the statement that was seen, since the same connection may have gone on to another.
const END: &str = "select pg_cancel_backend(pid) from pg_stat_activity where pid = $1 and query_start::text = $2 and wait_event_type = 'Lock'";

type Waiting = (i32, String);

pub fn watch(url: String) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if let Err(err) = look(&url).await {
                eprintln!("[server] could not look for deadlocks; trying again: {err}");
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    })
}

async fn look(url: &str) -> sqlx::Result<()> {
    // Not one of the pool's connections: a deadlock can have them all waiting.
    let mut conn = PgConnection::connect(url).await?;
    let mut before: HashSet<Waiting> = HashSet::new();
    loop {
        tokio::time::sleep(LOOK_EVERY).await;
        let circle = sqlx::query(IN_A_CIRCLE).fetch_all(&mut conn).await?;
        let waiting = circle.iter().map(|row: &PgRow| Ok((row.try_get("pid")?, row.try_get("since")?))).collect::<sqlx::Result<Vec<Waiting>>>()?;
        // Who blocks whom is read one process at a time, so a circle counts once it is seen twice.
        if let Some(at) = waiting.iter().position(|one| before.contains(one)) {
            let (pid, since) = &waiting[at];
            eprintln!("[server] {} database statements waited for each other; ended this one: {}", waiting.len(), circle[at].try_get::<String, _>("query")?);
            sqlx::query(END).bind(pid).bind(since).execute(&mut conn).await?;
        }
        before = waiting.into_iter().collect();
    }
}
