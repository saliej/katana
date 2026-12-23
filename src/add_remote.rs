//! The Add Remote dialog's input handling: a Name and a URL field, read
//! leniently (a pasted `name url`, or a URL in the name field, still work)
//! and checked before anything runs.

/// The name to suggest: `origin`, then `upstream`, then `remote2`, ...
pub fn default_name(existing: &[&str]) -> String {
    for candidate in ["origin", "upstream"] {
        if !existing.contains(&candidate) {
            return candidate.to_string();
        }
    }
    (2..)
        .map(|n| format!("remote{n}"))
        .find(|name| !existing.contains(&name.as_str()))
        .expect("an unused name")
}

/// Whether `text` reads as a repository location rather than a name: a URL
/// (`https://...`, `ssh://...`), an scp-style address (`git@host:path`), or
/// a local path.
pub fn looks_like_url(text: &str) -> bool {
    let text = text.trim();
    text.contains("://")
        || text.starts_with(['/', '.', '~'])
        || text.ends_with(".git")
        || text
            .split_once(':')
            .is_some_and(|(host, path)| !host.is_empty() && !path.is_empty() && host.contains('@'))
}

/// The remote to add from the two fields. An empty name takes `default`.
/// `existing` remotes cannot be added again.
pub fn parse(
    name_field: &str,
    url_field: &str,
    default: &str,
    existing: &[&str],
) -> Result<(String, String), String> {
    let mut name = name_field.trim().to_string();
    let mut url = url_field.trim().to_string();
    // `name url` pasted into one field.
    for field in [url.clone(), name.clone()] {
        let mut parts = field.split_whitespace();
        if let (Some(first), Some(second), None) = (parts.next(), parts.next(), parts.next())
            && !looks_like_url(first)
            && looks_like_url(second)
        {
            name = first.to_string();
            url = second.to_string();
            break;
        }
    }
    // A URL typed (or pasted) into the name field.
    if url.is_empty() && looks_like_url(&name) {
        url = std::mem::take(&mut name);
    }
    if name.is_empty() {
        name = default.to_string();
    }
    if url.is_empty() {
        return Err("Enter the remote's URL".to_string());
    }
    if url.contains(char::is_whitespace) {
        return Err("The URL cannot contain spaces".to_string());
    }
    crate::vcs::validate_remote_name(&name)?;
    if existing.contains(&name.as_str()) {
        return Err(format!("A remote named `{name}` already exists"));
    }
    Ok((name, url))
}

#[cfg(test)]
mod tests {
    use super::{default_name, looks_like_url, parse};

    const URL: &str = "https://github.com/saliej/katana.git";

    #[test]
    fn suggests_unused_names() {
        assert_eq!(default_name(&[]), "origin");
        assert_eq!(default_name(&["origin"]), "upstream");
        assert_eq!(default_name(&["origin", "upstream"]), "remote2");
        assert_eq!(default_name(&["origin", "upstream", "remote2"]), "remote3");
    }

    #[test]
    fn recognizes_locations() {
        for url in [
            URL,
            "git@github.com:me/x.git",
            "ssh://h/x",
            "/srv/git/x",
            "../x",
            "~/x",
        ] {
            assert!(looks_like_url(url), "{url}");
        }
        for name in ["origin", "upstream", "my-fork"] {
            assert!(!looks_like_url(name), "{name}");
        }
    }

    #[test]
    fn reads_the_fields_leniently() {
        let ok = |name: &str, url: &str| parse(name, url, "origin", &[]);
        assert_eq!(ok("origin", URL), Ok(("origin".into(), URL.into())));
        // A bare URL with an empty name gets the default.
        assert_eq!(ok("", URL), Ok(("origin".into(), URL.into())));
        // The URL pasted into the name field.
        assert_eq!(ok(URL, ""), Ok(("origin".into(), URL.into())));
        // `name url` pasted into either field.
        assert_eq!(
            ok("", &format!("fork {URL}")),
            Ok(("fork".into(), URL.into()))
        );
        assert_eq!(
            ok(&format!("fork {URL}"), ""),
            Ok(("fork".into(), URL.into()))
        );
        assert!(ok("origin", "").is_err());
        assert!(ok("-x", URL).is_err());
        assert!(ok("origin", "a b").is_err());
        assert_eq!(
            parse("origin", URL, "upstream", &["origin"]),
            Err("A remote named `origin` already exists".to_string())
        );
    }
}
