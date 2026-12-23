//! Repository settings: the author identity, commit signing and the
//! fetch/pull behavior stored in the repository's own configuration
//! (`git config --local`, `jj config --repo`), plus the remote connection
//! test and commit-graph maintenance used by the Repository Settings page.

use std::collections::HashMap;
use std::path::Path;

use super::{Repo, VcsKind, command_output};

/// A setting's value in the repository's own config and the value in
/// effect (which may come from the user or system config).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigValue {
    pub local: Option<String>,
    pub effective: Option<String>,
}

impl ConfigValue {
    /// The inherited value shown as a hint when the repository sets none.
    pub fn inherited(&self) -> Option<&str> {
        if self.local.is_some() {
            None
        } else {
            self.effective.as_deref()
        }
    }
}

/// The editable repository settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoConfig {
    pub name: ConfigValue,
    pub email: ConfigValue,
    /// New commits are signed.
    pub sign: bool,
    pub signing_key: ConfigValue,
    /// Git: `fetch.prune` (Katana prunes unless it is set to false).
    pub prune_on_fetch: bool,
    /// Git: `pull.rebase` (otherwise Katana's Pull only fast-forwards).
    pub rebase_on_pull: bool,
}

/// What the settings form asks to store.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoConfigEdit {
    pub name: String,
    pub email: String,
    pub sign: bool,
    pub signing_key: String,
    pub prune_on_fetch: bool,
    pub rebase_on_pull: bool,
}

impl RepoConfig {
    /// The form's starting values.
    pub fn edit(&self) -> RepoConfigEdit {
        RepoConfigEdit {
            name: self.name.local.clone().unwrap_or_default(),
            email: self.email.local.clone().unwrap_or_default(),
            sign: self.sign,
            signing_key: self.signing_key.local.clone().unwrap_or_default(),
            prune_on_fetch: self.prune_on_fetch,
            rebase_on_pull: self.rebase_on_pull,
        }
    }
}

/// A config write: set `key` to a value, or remove it from the repository's
/// config (None).
pub type ConfigChange = (&'static str, Option<String>);

const GIT_NAME: &str = "user.name";
const GIT_EMAIL: &str = "user.email";
const GIT_SIGN: &str = "commit.gpgsign";
const GIT_KEY: &str = "user.signingkey";
const GIT_FORMAT: &str = "gpg.format";
const GIT_PRUNE: &str = "fetch.prune";
const GIT_REBASE: &str = "pull.rebase";

const JJ_NAME: &str = "user.name";
const JJ_EMAIL: &str = "user.email";
const JJ_BEHAVIOR: &str = "signing.behavior";
const JJ_BACKEND: &str = "signing.backend";
const JJ_KEY: &str = "signing.key";

pub fn load(repo: &Repo) -> Result<RepoConfig, String> {
    match repo.kind {
        VcsKind::Git => {
            let out = git(&repo.path, &["config", "--list", "-z", "--show-scope"])?;
            Ok(git_repo_config(&parse_git_list(&out)))
        }
        VcsKind::Jj => {
            let all = jj(&repo.path, &["config", "list"])?;
            let local = jj(&repo.path, &["config", "list", "--repo"]).unwrap_or_default();
            Ok(jj_repo_config(&parse_jj_list(&all), &parse_jj_list(&local)))
        }
    }
}

/// Write the settings that differ between `before` and `after`.
pub fn save(repo: &Repo, before: &RepoConfig, after: &RepoConfigEdit) -> Result<usize, String> {
    let changes = changes(repo.kind, before, after)?;
    for (key, value) in &changes {
        match (repo.kind, value) {
            (VcsKind::Git, Some(value)) => {
                git(&repo.path, &["config", "--local", "--", key, value])?;
            }
            (VcsKind::Git, None) => {
                // Unsetting a key the repository does not set is a no-op.
                if git(&repo.path, &["config", "--local", "--get-all", key]).is_ok() {
                    git(&repo.path, &["config", "--local", "--unset-all", key])?;
                }
            }
            (VcsKind::Jj, Some(value)) => {
                jj(
                    &repo.path,
                    &["config", "set", "--repo", key, &toml_string(value)],
                )?;
            }
            (VcsKind::Jj, None) => {
                let _ = jj(&repo.path, &["config", "unset", "--repo", key]);
            }
        }
    }
    Ok(changes.len())
}

/// The config writes that turn `before` into `after`.
pub fn changes(
    kind: VcsKind,
    before: &RepoConfig,
    after: &RepoConfigEdit,
) -> Result<Vec<ConfigChange>, String> {
    let name = after.name.trim();
    let email = after.email.trim();
    let key = after.signing_key.trim();
    for (label, value) in [
        ("Author name", name),
        ("Author email", email),
        ("Signing key", key),
    ] {
        if value.contains(['\n', '\r', '\0']) {
            return Err(format!("{label} must be a single line"));
        }
    }
    if !email.is_empty() && !email.contains('@') {
        return Err(format!("`{email}` is not an email address"));
    }
    let start = before.edit();
    let optional = |value: &str| (!value.is_empty()).then(|| value.to_string());
    let (name_key, email_key, key_key) = match kind {
        VcsKind::Git => (GIT_NAME, GIT_EMAIL, GIT_KEY),
        VcsKind::Jj => (JJ_NAME, JJ_EMAIL, JJ_KEY),
    };
    let mut out: Vec<ConfigChange> = Vec::new();
    if name != start.name {
        out.push((name_key, optional(name)));
    }
    if email != start.email {
        out.push((email_key, optional(email)));
    }
    let key_changed = key != start.signing_key;
    if key_changed {
        out.push((key_key, optional(key)));
    }
    // The key in effect after saving decides the signing format.
    let effective_key = if key.is_empty() {
        before.signing_key.inherited().unwrap_or("").to_string()
    } else {
        key.to_string()
    };
    match kind {
        VcsKind::Git => {
            if after.sign != start.sign {
                out.push((GIT_SIGN, Some(after.sign.to_string())));
            }
            if key_changed && !key.is_empty() {
                let format = if is_ssh_key(key) { "ssh" } else { "openpgp" };
                out.push((GIT_FORMAT, Some(format.to_string())));
            } else if key_changed {
                // The format went with the key: an inherited key keeps its
                // own format.
                out.push((GIT_FORMAT, None));
            }
            if after.prune_on_fetch != start.prune_on_fetch {
                out.push((GIT_PRUNE, Some(after.prune_on_fetch.to_string())));
            }
            if after.rebase_on_pull != start.rebase_on_pull {
                out.push((GIT_REBASE, Some(after.rebase_on_pull.to_string())));
            }
        }
        VcsKind::Jj => {
            if after.sign != start.sign {
                // "keep" is jj's default: rewrites keep existing signatures.
                let behavior = if after.sign { "own" } else { "keep" };
                out.push((JJ_BEHAVIOR, Some(behavior.to_string())));
            }
            // jj signs nothing without a backend; pick it from the key.
            if after.sign && (key_changed || after.sign != start.sign) {
                let backend = if is_ssh_key(&effective_key) {
                    "ssh"
                } else {
                    "gpg"
                };
                out.push((JJ_BACKEND, Some(backend.to_string())));
            }
        }
    }
    Ok(out)
}

/// Whether a signing key names an SSH key (a public key literal, a key
/// file or a `key::` literal) rather than a GPG key id.
pub fn is_ssh_key(key: &str) -> bool {
    let key = key.trim();
    key.starts_with("ssh-")
        || key.starts_with("ecdsa-")
        || key.starts_with("sk-")
        || key.starts_with("key::")
        || key.ends_with(".pub")
        || key.contains("/.ssh/")
        || key.starts_with("~/")
}

fn git_repo_config(entries: &[(String, String, String)]) -> RepoConfig {
    let value = |key: &str| {
        let mut out = ConfigValue::default();
        for (scope, k, v) in entries {
            if k == key {
                out.effective = Some(v.clone());
                if scope == "local" || scope == "worktree" {
                    out.local = Some(v.clone());
                }
            }
        }
        out
    };
    let flag = |key: &str| value(key).effective.and_then(|v| git_bool(&v));
    RepoConfig {
        name: value(GIT_NAME),
        email: value(GIT_EMAIL),
        sign: flag(GIT_SIGN).unwrap_or(false),
        signing_key: value(GIT_KEY),
        // Unset means Katana's default: prune.
        prune_on_fetch: flag(GIT_PRUNE).unwrap_or(true),
        // `merges` and `interactive` rebase too.
        rebase_on_pull: value(GIT_REBASE)
            .effective
            .is_some_and(|v| git_bool(&v) != Some(false)),
    }
}

fn jj_repo_config(all: &HashMap<String, String>, local: &HashMap<String, String>) -> RepoConfig {
    let value = |key: &str| ConfigValue {
        local: local.get(key).cloned(),
        effective: all.get(key).cloned(),
    };
    let behavior = all.get(JJ_BEHAVIOR).map(String::as_str);
    RepoConfig {
        name: value(JJ_NAME),
        email: value(JJ_EMAIL),
        sign: matches!(behavior, Some("own" | "force")),
        signing_key: value(JJ_KEY),
        prune_on_fetch: true,
        rebase_on_pull: false,
    }
}

/// Git's boolean spellings.
pub fn git_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" | "" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

/// `git config --list -z --show-scope`: `scope NUL key LF value NUL` per
/// entry, in precedence order (later entries win).
pub fn parse_git_list(text: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut parts = text.split('\0');
    while let (Some(scope), Some(entry)) = (parts.next(), parts.next()) {
        let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
        if !key.is_empty() {
            out.push((
                scope.to_string(),
                key.to_ascii_lowercase(),
                value.to_string(),
            ));
        }
    }
    out
}

/// `jj config list`: `key = <TOML value>` lines. Strings are unquoted;
/// other values (booleans, numbers, arrays) are kept as written.
pub fn parse_jj_list(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(" = ") else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || key.starts_with('#') {
            continue;
        }
        let value = value.trim();
        let parsed = parse_toml_string(value).unwrap_or_else(|| value.to_string());
        out.insert(key.to_string(), parsed);
    }
    out
}

/// A TOML basic (`"..."`) or literal (`'...'`) string.
fn parse_toml_string(value: &str) -> Option<String> {
    if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        return Some(inner.to_string());
    }
    let inner = value.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            'u' => {
                let hex: String = chars.by_ref().take(4).collect();
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            }
            'U' => {
                let hex: String = chars.by_ref().take(8).collect();
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            }
            _ => return None,
        }
    }
    Some(out)
}

/// A TOML basic string for `jj config set` (which otherwise guesses the
/// type, turning `true` or `1` into non-strings).
fn toml_string(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Check that a remote answers (and accepts the credentials) by listing
/// its HEAD. Returns a short description of the result.
pub fn test_remote(repo: &Repo, name: &str, url: &str) -> Result<String, String> {
    let target = match repo.kind {
        // Git resolves the remote's URL, insteadOf rules and credentials.
        VcsKind::Git => name.trim(),
        // A jj repository may have no Git working directory; ask by URL.
        VcsKind::Jj => url.trim(),
    };
    if target.is_empty() || target.starts_with('-') {
        return Err(format!("Invalid remote `{target}`"));
    }
    let out = git(&repo.path, &["ls-remote", "--symref", target, "HEAD"])?;
    let head = out
        .lines()
        .find_map(|l| l.strip_prefix("ref: "))
        .and_then(|l| l.split('\t').next())
        .and_then(|r| r.strip_prefix("refs/heads/"))
        .map(str::to_string);
    Ok(match head {
        Some(branch) => format!("Connected ({branch})"),
        None => "Connected".to_string(),
    })
}

/// Write Git's commit-graph file for every reachable commit, which speeds
/// up history walks (and Katana's log).
pub fn rebuild_commit_graph(repo: &Repo) -> Result<String, String> {
    if repo.kind != VcsKind::Git {
        return Err("Only Git repositories have a commit graph".to_string());
    }
    git(
        &repo.path,
        &["commit-graph", "write", "--reachable", "--changed-paths"],
    )?;
    Ok("Commit graph rebuilt".to_string())
}

fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    command_output(cwd, "git", &owned)
}

/// jj config commands never need a working-copy snapshot.
fn jj(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let mut owned = vec![
        "--color=never".to_string(),
        "--ignore-working-copy".to_string(),
    ];
    owned.extend(args.iter().map(|s| s.to_string()));
    command_output(cwd, "jj", &owned)
}

#[cfg(test)]
mod tests {
    use super::{
        ConfigValue, RepoConfig, RepoConfigEdit, changes, git_repo_config, is_ssh_key,
        jj_repo_config, parse_git_list, parse_jj_list, parse_toml_string, toml_string,
    };
    use crate::vcs::VcsKind;

    #[test]
    fn parses_git_config_with_scopes() {
        let text = "global\0user.name\nGlobal Name\0global\0fetch.prune\nfalse\0\
                    local\0user.name\nLocal Name\0local\0core.bare\nfalse\0\
                    global\0user.signingkey\n~/.ssh/id.pub\0local\0commit.gpgSign\ntrue\0";
        let entries = parse_git_list(text);
        assert_eq!(entries.len(), 6);
        let config = git_repo_config(&entries);
        assert_eq!(config.name.local.as_deref(), Some("Local Name"));
        assert_eq!(config.name.effective.as_deref(), Some("Local Name"));
        assert_eq!(config.email, ConfigValue::default());
        assert_eq!(config.signing_key.inherited(), Some("~/.ssh/id.pub"));
        // Keys are case-insensitive.
        assert!(config.sign);
        assert!(!config.prune_on_fetch);
        assert!(!config.rebase_on_pull);
        // Unset: Katana prunes; `merges` rebases.
        let config = git_repo_config(&parse_git_list("local\0pull.rebase\nmerges\0"));
        assert!(config.prune_on_fetch);
        assert!(config.rebase_on_pull);
    }

    #[test]
    fn parses_jj_config_values() {
        let all = parse_jj_list(
            "user.name = 'A \"q\" B'\nuser.email = \"a@b.c\"\nsigning.behavior = \"own\"\n\
             ui.paginate = \"never\"\nsnapshot.max-new-file-size = 1000\n",
        );
        assert_eq!(all["user.name"], "A \"q\" B");
        assert_eq!(all["snapshot.max-new-file-size"], "1000");
        let local = parse_jj_list("user.name = 'A \"q\" B'\n");
        let config = jj_repo_config(&all, &local);
        assert_eq!(config.name.local.as_deref(), Some("A \"q\" B"));
        assert_eq!(config.email.inherited(), Some("a@b.c"));
        assert!(config.sign);
        assert_eq!(
            parse_toml_string(r#""tab\there é""#).as_deref(),
            Some("tab\there \u{e9}")
        );
        assert_eq!(toml_string("say \"hi\"\\"), r#""say \"hi\"\\""#);
        assert_eq!(
            parse_toml_string(&toml_string("x\"y\\z")).as_deref(),
            Some("x\"y\\z")
        );
    }

    #[test]
    fn computes_only_the_changed_git_settings() {
        let before = RepoConfig {
            name: ConfigValue {
                local: Some("Old".to_string()),
                effective: Some("Old".to_string()),
            },
            prune_on_fetch: true,
            ..RepoConfig::default()
        };
        let mut edit = before.edit();
        assert_eq!(changes(VcsKind::Git, &before, &edit).unwrap(), vec![]);
        edit.name = "  ".to_string();
        edit.email = "me@example.com".to_string();
        edit.sign = true;
        edit.signing_key = "~/.ssh/id_ed25519.pub".to_string();
        edit.prune_on_fetch = false;
        edit.rebase_on_pull = true;
        assert_eq!(
            changes(VcsKind::Git, &before, &edit).unwrap(),
            vec![
                ("user.name", None),
                ("user.email", Some("me@example.com".to_string())),
                ("user.signingkey", Some("~/.ssh/id_ed25519.pub".to_string())),
                ("commit.gpgsign", Some("true".to_string())),
                ("gpg.format", Some("ssh".to_string())),
                ("fetch.prune", Some("false".to_string())),
                ("pull.rebase", Some("true".to_string())),
            ]
        );
        edit.email = "not an email".to_string();
        assert!(changes(VcsKind::Git, &before, &edit).is_err());

        // Clearing the repository's key also drops the format it set.
        let keyed = RepoConfig {
            signing_key: ConfigValue {
                local: Some("~/.ssh/id.pub".to_string()),
                effective: Some("~/.ssh/id.pub".to_string()),
            },
            ..RepoConfig::default()
        };
        let mut edit = keyed.edit();
        edit.signing_key.clear();
        assert_eq!(
            changes(VcsKind::Git, &keyed, &edit).unwrap(),
            vec![("user.signingkey", None), ("gpg.format", None)]
        );
        let multi = RepoConfigEdit {
            name: "a\nb".to_string(),
            ..before.edit()
        };
        assert!(changes(VcsKind::Git, &before, &multi).is_err());
    }

    #[test]
    fn jj_signing_sets_behavior_and_backend() {
        let before = RepoConfig {
            signing_key: ConfigValue {
                local: None,
                effective: Some("ssh-ed25519 AAAA".to_string()),
            },
            ..RepoConfig::default()
        };
        let mut edit = before.edit();
        edit.sign = true;
        assert_eq!(
            changes(VcsKind::Jj, &before, &edit).unwrap(),
            vec![
                ("signing.behavior", Some("own".to_string())),
                ("signing.backend", Some("ssh".to_string())),
            ]
        );
        edit.signing_key = "ABCDEF0123".to_string();
        assert_eq!(
            changes(VcsKind::Jj, &before, &edit).unwrap(),
            vec![
                ("signing.key", Some("ABCDEF0123".to_string())),
                ("signing.behavior", Some("own".to_string())),
                ("signing.backend", Some("gpg".to_string())),
            ]
        );
        let signed = RepoConfig {
            sign: true,
            ..RepoConfig::default()
        };
        let mut edit = signed.edit();
        edit.sign = false;
        assert_eq!(
            changes(VcsKind::Jj, &signed, &edit).unwrap(),
            vec![("signing.behavior", Some("keep".to_string()))]
        );
    }

    #[test]
    fn recognizes_ssh_keys() {
        assert!(is_ssh_key("ssh-ed25519 AAAAC3Nz"));
        assert!(is_ssh_key("~/.ssh/id_ed25519.pub"));
        assert!(is_ssh_key("/home/me/.ssh/key"));
        assert!(is_ssh_key("key::ssh-rsa AAAA"));
        assert!(!is_ssh_key("3AA5C34371567BD2"));
        assert!(!is_ssh_key("me@example.com"));
    }
}
