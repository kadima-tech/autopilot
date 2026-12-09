//! Repository path globs, one matcher for every rule that names files: the
//! review plugin's risk rules and the formal model registry's covered paths.

/// Match a repo-relative path against a glob: `**` crosses directories,
/// including none; `*` stays inside one segment. A path that escapes its
/// directory (`..`) never matches.
pub fn path_matches(pattern: &str, file_path: &str) -> bool {
    let path = segments(file_path);
    if path.contains(&"..") {
        return false;
    }
    glob_match(&segments(pattern), &path)
}

fn segments(value: &str) -> Vec<&str> {
    let value = value.strip_prefix("./").unwrap_or(value).trim_start_matches('/');
    value.split(['/', '\\']).filter(|part| !part.is_empty()).collect()
}

fn glob_match(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => glob_match(rest, path) || (!path.is_empty() && glob_match(pattern, &path[1..])),
        Some((first, rest)) => !path.is_empty() && segment_matches(first, path[0]) && glob_match(rest, &path[1..]),
    }
}

fn segment_matches(pattern: &str, segment: &str) -> bool {
    let (pattern, segment): (Vec<char>, Vec<char>) = (pattern.chars().collect(), segment.chars().collect());
    let (mut i, mut j, mut star, mut mark) = (0, 0, None::<usize>, 0);
    while j < segment.len() {
        if i < pattern.len() && (pattern[i] == '?' || pattern[i] == segment[j]) {
            i += 1;
            j += 1;
        } else if i < pattern.len() && pattern[i] == '*' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if let Some(at) = star {
            i = at + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    while i < pattern.len() && pattern[i] == '*' {
        i += 1;
    }
    i == pattern.len()
}
