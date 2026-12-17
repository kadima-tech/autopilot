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
        assert_eq!(slugify(&format!("{} b", "a".repeat(39))), format!("{}-", "a".repeat(39)));
    }
}
