//! The database schema both processes apply at boot, compiled in from the
//! files `@autopilot/contracts/database` reads
//! (`packages/contracts/src/database`).

use std::sync::LazyLock;

use regex::Regex;

pub const SCHEMA: &str = include_str!("../../../packages/contracts/src/database/schema.sql");
const MIGRATIONS_SQL: &str = include_str!("../../../packages/contracts/src/database/migrations.sql");

const BUILTIN_TOOLS_JSON: &str = include_str!("../../../packages/contracts/src/database/builtin-tools.json");

/// One tool of the catalog every install is seeded with (`BUILTIN_TOOL_SEED`).
#[derive(Debug, Clone, serde::Deserialize)]
pub struct BuiltinTool {
    pub key: String,
    pub name: String,
    pub description: String,
    pub permission: String,
    pub parameters: serde_json::Value,
    pub roles: Vec<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct BuiltinToolSeed {
    pub version: i64,
    pub tools: Vec<BuiltinTool>,
}

pub fn builtin_tool_seed() -> &'static BuiltinToolSeed {
    static SEED: LazyLock<BuiltinToolSeed> = LazyLock::new(|| serde_json::from_str(BUILTIN_TOOLS_JSON).expect("builtin-tools.json parses"));
    &SEED
}

const SEED_PROJECT_JSON: &str = include_str!("../../../packages/contracts/src/database/seed-project.json");

/// The demo project a fresh install starts with (`SEED_PROJECT`).
#[derive(Debug, Clone, serde::Deserialize)]
pub struct SeedProject {
    pub project: SeedProjectRow,
    pub repo: SeedRepo,
    pub runtime: SeedRuntime,
    /// The demo repository's files by path, in the order they are written.
    pub files: indexmap::IndexMap<String, String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SeedProjectRow {
    pub id: String,
    pub name: String,
    pub slug: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedRepo {
    pub id: String,
    pub name: String,
    pub default_branch: String,
    pub commit_message: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SeedRuntime {
    pub id: String,
    pub name: String,
    pub host: String,
    pub token: String,
    pub capabilities: serde_json::Value,
}

pub fn seed_project() -> &'static SeedProject {
    static SEED: LazyLock<SeedProject> = LazyLock::new(|| serde_json::from_str(SEED_PROJECT_JSON).expect("seed-project.json parses"));
    &SEED
}

/// `splitMigrations`: the text after each `-- migration` line, in order.
pub fn split_migrations(sql: &str) -> Vec<&str> {
    static MARKER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^-- migration$").expect("static pattern"));
    MARKER.split(sql).skip(1).map(str::trim).collect()
}

pub fn migrations() -> Vec<&'static str> {
    split_migrations(MIGRATIONS_SQL)
}

/// `splitSchema`: the schema without its index statements, and those
/// statements, which run after the migrations (an index may name a column
/// only a migration adds).
pub fn split_schema(sql: &str) -> (String, String) {
    static INDEX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)(^|\n)(create\s+(?:unique\s+)?index.*?;)").expect("static pattern"));
    let mut indexes = Vec::new();
    let tables = INDEX.replace_all(sql, |captures: &regex::Captures| {
        indexes.push(captures[2].to_string());
        captures[1].to_string()
    });
    (tables.into_owned(), indexes.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_are_hoisted_out_of_the_tables() {
        let (tables, indexes) = split_schema(
            "create table a (id text);\ncreate index if not exists a_idx on a (id);\ncreate table b (id text);\nCREATE UNIQUE INDEX b_idx\n  on b (id);\n",
        );
        assert_eq!(tables, "create table a (id text);\n\ncreate table b (id text);\n\n");
        assert_eq!(indexes, "create index if not exists a_idx on a (id);\nCREATE UNIQUE INDEX b_idx\n  on b (id);");
    }

    #[test]
    fn every_profile_owned_table_is_given_its_owner_after_the_default_profile() {
        use crate::profiles::{DEFAULT_PROFILE_ID, DEFAULT_PROFILE_NAME, PROFILE_OWNED_TABLES};
        let all = migrations();
        let seed = format!("insert into profiles (id, name) values ('{DEFAULT_PROFILE_ID}', '{DEFAULT_PROFILE_NAME}') on conflict (id) do nothing");
        let seeded_at = all.iter().position(|m| m.ends_with(&seed)).expect("a migration seeds the default profile");
        let owner = format!(" add column if not exists owner_profile_id text not null default '{DEFAULT_PROFILE_ID}' references profiles(id)");
        let owners: Vec<(usize, &str)> = all
            .iter()
            .enumerate()
            .filter_map(|(at, m)| Some((at, m.lines().last()?.strip_prefix("alter table ")?.strip_suffix(owner.as_str())?)))
            .collect();
        assert_eq!(owners.iter().map(|(_, table)| *table).collect::<Vec<_>>(), PROFILE_OWNED_TABLES);
        assert!(owners.iter().all(|(at, _)| *at > seeded_at), "the default profile exists before any owner column");
    }

    #[test]
    fn migrations_start_at_their_marker_lines() {
        assert_eq!(split_migrations("-- header\n-- migration\n-- why\nalter a;\n\n-- migration\nalter b;\n"), ["-- why\nalter a;", "alter b;"]);
        let all = migrations();
        assert!(all.len() > 200);
        assert!(all.iter().all(|migration| !migration.is_empty()));
    }

    #[test]
    fn the_schema_keeps_its_indexes_for_after_the_migrations() {
        let (tables, indexes) = split_schema(SCHEMA);
        assert!(tables.contains("create table if not exists projects"));
        assert!(!tables.to_lowercase().contains("\ncreate index"));
        assert!(indexes.starts_with("create"));
    }
}
