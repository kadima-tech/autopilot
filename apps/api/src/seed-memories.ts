import "./env-bootstrap";
import { openDb } from "./db";

/**
 * Seed a deterministic large memory store for manual verification.
 *
 * Usage (stop the API first; PGlite allows one process per data directory):
 *   pnpm --filter @autopilot/api db:seed-memories [project-slug-or-id] [count]
 *
 * Then open Planning → Memory in the native app: search is bounded to the
 * normal page size, and starting a worker shows only the selected snapshot.
 */
async function main() {
  const db = await openDb();
  try {
    const wanted = (process.argv[2] ?? "autopilot").trim();
    const count = Math.max(1, Math.min(20_000, Number(process.argv[3] ?? 3000)));
    const project = await db.one<{ id: string; name: string }>(
      `select id, name from projects where id=$1 or slug=$1 order by created_at limit 1`,
      [wanted],
    );
    if (!project) {
      const available = await db.rows<{ slug: string }>(`select slug from projects order by slug limit 20`);
      console.error(`No project matches "${wanted}". Projects: ${available.map((row) => row.slug).join(", ") || "(none)"}`);
      process.exitCode = 1;
      return;
    }
    await db.rows(
      `insert into memories(id,project_id,title,statement,tags,importance,author_id,assessed_by,assessed_at,search_vector,source_session_surface,source_session_id)
       select 'mem_seed_' || i, $1,
              'Seeded lesson ' || i,
              'Retry transient failure number ' || i || ' with exponential backoff and jitter for service ' || i || '.',
              jsonb_build_array('seeded', 'service-' || (i % 40)),
              1 + (i % 5), 'pm', 'seed', now() - (i || ' minutes')::interval,
              to_tsvector('english', 'Seeded lesson ' || i || ' Retry transient failure number ' || i || ' with exponential backoff and jitter for service ' || i || ' seeded service-' || (i % 40)),
              'pm', 'seed-session'
         from generate_series(1, $2) i
        on conflict (id) do nothing`,
      [project.id, count],
    );
    await db.rows(
      `insert into memory_index_state(project_id,status,indexed_at) values($1,'ready',now())
       on conflict (project_id) do update set status='ready', indexed_at=now(), error=null, updated_at=now()`,
      [project.id],
    );
    const total = await db.one<{ n: number }>(`select count(*)::int as n from memories where project_id=$1`, [project.id]);
    console.log(`Seeded ${count} memories for ${project.name} (${project.id}); ${total?.n ?? 0} total.`);
    console.log("Open Planning → Memory, search for \"retry backoff\", and start a worker to see a bounded starting-context note.");
  } finally {
    await db.close();
  }
}

void main().catch((error) => {
  console.error(error instanceof Error ? error.stack : error);
  process.exitCode = 1;
});
