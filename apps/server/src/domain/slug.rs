//! Port of `slugify` and `projectSlug` from `apps/plugin-host/src/domain/slug.ts`: project slugs and branch fragments.

/// Lowercase ASCII words joined by `-`, at most 40 characters, `work` when nothing is left.
pub fn slugify(input: &str) -> String {
    let mut slug = String::new();
    let mut gap = false;
    for ch in input.to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            if gap && !slug.is_empty() {
                slug.push('-');
            }
            gap = false;
            slug.push(ch);
        } else {
            gap = true;
        }
    }
    slug.truncate(40);
    if slug.is_empty() {
        "work".into()
    } else {
        slug
    }
}

/// `projectSlug`: an imported repository's slug, with its owner when the name alone is taken.
pub fn project_slug(name: &str, organization: Option<&str>) -> String {
    match organization {
        Some(organization) if !organization.is_empty() => slugify(&format!("{name}-{organization}")),
        _ => slugify(name),
    }
}

#[cfg(test)]
mod tests {
    use super::slugify;

    #[test]
    fn slugs_are_bounded_lowercase_words() {
        assert_eq!(slugify("  Fix the Login Page!  "), "fix-the-login-page");
        assert_eq!(slugify("Ünïcode & co"), "n-code-co");
        assert_eq!(slugify("!!!"), "work");
        assert_eq!(slugify(&"a".repeat(50)), "a".repeat(40));
        // A cut can leave a trailing dash, as `slice(0, 40)` does.
        assert_eq!(slugify(&format!("{} b", "a".repeat(39))), format!("{}-", "a".repeat(39)));
    }
}
