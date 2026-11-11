/** The pre-C6 turn table, exactly as the old SCHEMA created it. */
export const LEGACY_PLANNING_TURNS = `
create table planning_turns (
 id text primary key, conversation_id text not null references planning_conversations(id) on delete cascade,
 request_key text not null, status text not null default 'queued', adapter text not null, model text not null,
 runtime_id text, lease_id text, token text, epoch integer not null default 0, expires_at timestamptz,
 error text, created_at timestamptz not null default now(), finished_at timestamptz,
 unique(conversation_id,request_key)
);
create unique index planning_one_active_turn on planning_turns(conversation_id) where status in ('queued','running');`;
