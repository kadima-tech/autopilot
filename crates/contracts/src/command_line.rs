//! A command line from a project's playbook, run without a shell
//! (`command-line.ts`). The control plane and a runtime read the same text
//! the same way.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

/// Split a command line into arguments, honouring single and double quotes.
pub fn split_command_line(line: &str) -> Vec<String> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""([^"]*)"|'([^']*)'|(\S+)"#).unwrap());
    TOKEN
        .captures_iter(line)
        .map(|caps| caps.get(1).or(caps.get(2)).or(caps.get(3)).map(|m| m.as_str().to_owned()).unwrap_or_default())
        .collect()
}

/// Replace each `{name}` placeholder in every argument; an unnamed placeholder stays as written.
pub fn fill_command_placeholders(argv: &[String], values: &HashMap<String, String>) -> Vec<String> {
    static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{(\w+)\}").unwrap());
    argv.iter()
        .map(|arg| PLACEHOLDER.replace_all(arg, |caps: &regex::Captures| values.get(&caps[1]).cloned().unwrap_or_else(|| caps[0].to_owned())).into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_group_and_placeholders_fill() {
        assert_eq!(split_command_line(r#"pnpm run "e2e test" 'a b' --out='c d'"#), ["pnpm", "run", "e2e test", "a b", "--out='c", "d'"]);
        let values = HashMap::from([("out".to_owned(), "/tmp/s.png".to_owned())]);
        assert_eq!(fill_command_placeholders(&["--out={out}".into(), "{route}".into()], &values), ["--out=/tmp/s.png", "{route}"]);
    }
}
