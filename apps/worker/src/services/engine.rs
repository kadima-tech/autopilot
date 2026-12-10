//! What a database engine needs from the worker: the names of what Autopilot
//! creates, the admin login it sets on a container it starts, and the SQL that
//! gives one workstream a database and a login of its own (an assignment) or
//! takes them away. Pure, so it is tested without Docker.

use autopilot_contracts::project_services::{ComposeService, Engine};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The label every container and volume Autopilot starts for a project service carries.
pub const LABEL: &str = "autopilot.services";

/// One workstream's part of a shared database: a database and a login only it uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assignment {
    pub user: String,
    pub password: String,
    pub database: String,
}

/// A name for Docker: lower case letters, digits and `-`, never empty.
pub fn docker_part(text: &str) -> String {
    let part: String = text.to_ascii_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let part = part.trim_matches('-').to_owned();
    if part.is_empty() { "x".to_owned() } else { part }
}

fn short_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().take(5).map(|byte| format!("{byte:02x}")).collect()
}

/// The network a project's services share on this computer, apart from every other project's.
pub fn network_name(project_id: &str) -> String {
    format!("autopilot-svc-{}", docker_part(project_id))
}

/// A service's container: one per project when shared, else one per workstream.
pub fn container_name(project_id: &str, service: &str, workstream: Option<&str>) -> String {
    let base = format!("autopilot-svc-{}-{}", docker_part(project_id), docker_part(service));
    match workstream {
        Some(workstream) => format!("{base}-{}", docker_part(workstream)),
        None => base,
    }
}

/// A named volume of the compose file, as Autopilot names it for this container.
pub fn volume_name(container: &str, volume: &str) -> String {
    let source = if volume.is_empty() { "anon".to_owned() } else { docker_part(volume) };
    format!("{container}-{source}")
}

/// The database and login name of a workstream's assignment: `[a-z0-9_]`, at most 32 characters (MySQL's limit on user names).
pub fn assignment_name(workstream_id: &str) -> String {
    let clean: String = workstream_id.to_ascii_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let name = format!("ap_{clean}");
    if name.len() <= 32 { name } else { format!("ap_{}_{}", &clean[..clean.len().min(16)], short_hash(workstream_id)) }
}

/// A password from `[a-z0-9]`, so a URL needs no escaping and SQL no quoting beyond `'…'`.
pub fn password() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut bytes = [0u8; 28];
    if getrandom::getrandom(&mut bytes).is_err() {
        // Never a fixed password: fall back to the clock and the process, hashed.
        let seed = format!("{:?}{}", std::time::SystemTime::now(), std::process::id());
        bytes.copy_from_slice(&Sha256::digest(seed.as_bytes())[..28]);
    }
    bytes.iter().map(|byte| ALPHABET[(*byte as usize) % ALPHABET.len()] as char).collect()
}

/// The admin login of a database container Autopilot starts, and the
/// environment that sets it. The file's own admin password is replaced by
/// one Autopilot generated, so no run can log in as the admin.
pub fn admin_environment(engine: Engine, environment: &IndexMap<String, String>, admin_password: &str) -> (String, IndexMap<String, String>) {
    let mut env = environment.clone();
    match engine {
        Engine::Postgres => {
            let user = env.get("POSTGRES_USER").filter(|user| !user.is_empty()).cloned().unwrap_or_else(|| "postgres".to_owned());
            env.insert("POSTGRES_PASSWORD".into(), admin_password.to_owned());
            env.shift_remove("POSTGRES_HOST_AUTH_METHOD");
            (user, env)
        }
        Engine::Mysql => {
            for name in ["MYSQL_ALLOW_EMPTY_PASSWORD", "MYSQL_RANDOM_ROOT_PASSWORD", "MARIADB_ALLOW_EMPTY_ROOT_PASSWORD", "MARIADB_RANDOM_ROOT_PASSWORD"] {
                env.shift_remove(name);
            }
            env.insert("MYSQL_ROOT_PASSWORD".into(), admin_password.to_owned());
            env.insert("MARIADB_ROOT_PASSWORD".into(), admin_password.to_owned());
            ("root".to_owned(), env)
        }
    }
}

/// The variable a run finds a service's connection URL in, and the variables naming where it listens.
pub fn run_env(service: &ComposeService, url: Option<String>, host: &str, port: u16) -> Vec<(String, String)> {
    let prefix = service.env_prefix();
    let mut env = vec![(format!("{prefix}_HOST"), host.to_owned()), (format!("{prefix}_PORT"), port.to_string())];
    if let (Some(url), Some(settings)) = (url, service.settings.as_ref()) {
        env.push((settings.env.clone(), url));
    }
    env
}

/// A shell command run in the container that is true once the engine answers on its TCP port.
pub fn ready_command(engine: Engine, admin: &str) -> Vec<String> {
    match engine {
        Engine::Postgres => vec!["pg_isready".into(), "-q".into(), "-h".into(), "127.0.0.1".into(), "-U".into(), admin.into()],
        Engine::Mysql => vec![
            "sh".into(),
            "-c".into(),
            "if command -v mariadb-admin >/dev/null; then exec mariadb-admin ping -h 127.0.0.1 -uroot --silent; else exec mysqladmin ping -h 127.0.0.1 -uroot --silent; fi".into(),
        ],
    }
}

/// The client that runs SQL from stdin as the admin, in the container.
pub fn sql_command(engine: Engine, admin: &str) -> Vec<String> {
    match engine {
        Engine::Postgres => {
            vec!["psql".into(), "-v".into(), "ON_ERROR_STOP=1".into(), "-q".into(), "-X".into(), "-U".into(), admin.into(), "-d".into(), "postgres".into()]
        }
        Engine::Mysql => vec![
            "sh".into(),
            "-c".into(),
            "if command -v mariadb >/dev/null; then exec mariadb -h 127.0.0.1 -uroot; else exec mysql -h 127.0.0.1 -uroot; fi".into(),
        ],
    }
}

/// The variable the SQL client reads the admin password from.
pub fn password_env(engine: Engine) -> &'static str {
    match engine {
        Engine::Postgres => "PGPASSWORD",
        Engine::Mysql => "MYSQL_PWD",
    }
}

/// Give a workstream its database and login; running it again changes nothing but the password.
/// Its database is closed to every other login, so another workstream cannot read or write it.
pub fn create_sql(engine: Engine, assignment: &Assignment) -> String {
    let Assignment { user, password, database } = assignment;
    match engine {
        Engine::Postgres => format!(
            "DO $$ BEGIN\n  IF EXISTS (SELECT FROM pg_roles WHERE rolname = '{user}') THEN ALTER ROLE {user} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE PASSWORD '{password}';\n  ELSE CREATE ROLE {user} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE PASSWORD '{password}';\n  END IF;\nEND $$;\n\
             SELECT 'CREATE DATABASE {database} OWNER {user}' WHERE NOT EXISTS (SELECT FROM pg_database WHERE datname = '{database}')\\gexec\n\
             REVOKE ALL ON DATABASE {database} FROM PUBLIC;\nGRANT ALL ON DATABASE {database} TO {user};\n"
        ),
        Engine::Mysql => format!(
            "CREATE DATABASE IF NOT EXISTS `{database}`;\nCREATE USER IF NOT EXISTS '{user}'@'%' IDENTIFIED BY '{password}';\nALTER USER '{user}'@'%' IDENTIFIED BY '{password}';\n\
             GRANT ALL PRIVILEGES ON `{database}`.* TO '{user}'@'%';\nFLUSH PRIVILEGES;\n"
        ),
    }
}

/// Take a workstream's database and login away, ending its open sessions first.
pub fn drop_sql(engine: Engine, assignment: &Assignment) -> String {
    let Assignment { user, database, .. } = assignment;
    match engine {
        Engine::Postgres => format!(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '{database}' OR usename = '{user}';\nDROP DATABASE IF EXISTS {database};\nDROP ROLE IF EXISTS {user};\n"
        ),
        Engine::Mysql => format!("DROP DATABASE IF EXISTS `{database}`;\nDROP USER IF EXISTS '{user}'@'%';\nFLUSH PRIVILEGES;\n"),
    }
}

/// Replace every secret in a text that may leave the worker (an error from the container, a log line).
pub fn scrub(text: &str, secrets: &[&str]) -> String {
    secrets.iter().filter(|secret| secret.len() >= 6).fold(text.to_owned(), |text, secret| text.replace(secret, "[redacted]"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::project_services::parse_compose;

    #[test]
    fn names_are_valid_for_docker_and_the_database() {
        assert_eq!(network_name("proj_ABC"), "autopilot-svc-proj-abc");
        assert_eq!(container_name("proj_a", "db", None), "autopilot-svc-proj-a-db");
        assert_eq!(container_name("proj_a", "my_db", Some("ws_1")), "autopilot-svc-proj-a-my-db-ws-1");
        assert_eq!(volume_name("autopilot-svc-proj-a-db", "pg_data"), "autopilot-svc-proj-a-db-pg-data");
        assert_eq!(assignment_name("ws_f4abeb32e1"), "ap_ws_f4abeb32e1");
        let long = assignment_name("ws_0123456789abcdef0123456789abcdef");
        assert!(long.len() <= 32 && long.starts_with("ap_ws_0123456789abc"), "{long}");
        assert_ne!(long, assignment_name("ws_0123456789abcdef0123456789abcdeX"));
    }

    #[test]
    fn passwords_are_long_random_and_url_safe() {
        let (a, b) = (password(), password());
        assert_eq!(a.len(), 28);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
    }

    #[test]
    fn the_admin_password_is_always_autopilots_own() {
        let mut env = IndexMap::new();
        env.insert("POSTGRES_PASSWORD".to_owned(), "dev".to_owned());
        env.insert("POSTGRES_USER".to_owned(), "app".to_owned());
        env.insert("POSTGRES_HOST_AUTH_METHOD".to_owned(), "trust".to_owned());
        let (user, out) = admin_environment(Engine::Postgres, &env, "generated");
        assert_eq!(user, "app");
        assert_eq!(out.get("POSTGRES_PASSWORD").map(String::as_str), Some("generated"));
        assert!(!out.contains_key("POSTGRES_HOST_AUTH_METHOD"), "trust would let any login in");
        let mut env = IndexMap::new();
        env.insert("MYSQL_ALLOW_EMPTY_PASSWORD".to_owned(), "yes".to_owned());
        let (user, out) = admin_environment(Engine::Mysql, &env, "generated");
        assert_eq!(user, "root");
        assert!(!out.contains_key("MYSQL_ALLOW_EMPTY_PASSWORD"));
        assert_eq!(out.get("MARIADB_ROOT_PASSWORD").map(String::as_str), Some("generated"));
    }

    #[test]
    fn an_assignment_is_closed_to_every_other_login() {
        let assignment = Assignment { user: "ap_ws_1".into(), password: "secretpw".into(), database: "ap_ws_1".into() };
        let pg = create_sql(Engine::Postgres, &assignment);
        assert!(pg.contains("REVOKE ALL ON DATABASE ap_ws_1 FROM PUBLIC"));
        assert!(pg.contains("NOSUPERUSER") && pg.contains("\\gexec"));
        assert!(drop_sql(Engine::Postgres, &assignment).contains("DROP ROLE IF EXISTS ap_ws_1"));
        let my = create_sql(Engine::Mysql, &assignment);
        assert!(my.contains("GRANT ALL PRIVILEGES ON `ap_ws_1`.* TO 'ap_ws_1'@'%'"));
        assert!(!my.contains("*.*"), "never a grant on every database");
    }

    #[test]
    fn a_run_gets_the_url_and_where_the_service_listens() {
        let services = parse_compose("services:\n  db:\n    image: postgres\n    x-autopilot: { env: APP_DB }\n  search:\n    image: getmeili/meilisearch\n    ports: ['7700']\n    x-autopilot: { share: false }\n", &IndexMap::new()).unwrap();
        let env = run_env(&services[0], Some("postgres://u:p@127.0.0.1:5000/d".into()), "127.0.0.1", 5000);
        assert_eq!(env, [("DB_HOST".to_owned(), "127.0.0.1".to_owned()), ("DB_PORT".into(), "5000".into()), ("APP_DB".into(), "postgres://u:p@127.0.0.1:5000/d".into())]);
        let env = run_env(&services[1], None, "127.0.0.1", 6000);
        assert_eq!(env.len(), 2, "no URL for a service that is not a database");
    }

    #[test]
    fn secrets_never_survive_a_scrub() {
        assert_eq!(scrub("ERROR: role x PASSWORD 'abcdefgh1234'", &["abcdefgh1234"]), "ERROR: role x PASSWORD '[redacted]'");
    }
}
