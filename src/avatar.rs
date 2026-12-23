//! Author avatars, as SourceTree shows them: Gravatar images (GitHub's for
//! its no-reply addresses), cached on disk, with colored initials while an
//! image loads or when there is none.
//!
//! Fetching sends a SHA-256 hash of each author's email to Gravatar (or the
//! GitHub user name/id to GitHub); `load_avatars: false` in the settings
//! turns it off. Answers are cached under the cache directory for a week,
//! including "no avatar", so an author is asked about at most once a week.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui::{
    App, Global, GlobalContext as _, IntoElement, ParentElement, Pixels, Styled, div, img, px, rgb,
};
use sha2::{Digest, Sha256};

use crate::settings::Settings;
use crate::theme;

/// How long a cached answer (image or "none") is trusted.
const CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Requested image size: enough for the largest avatar on a 2x display.
const IMAGE_SIZE: u32 = 80;
/// Concurrent downloads.
const MAX_IN_FLIGHT: usize = 4;
/// Largest accepted image.
const MAX_BYTES: u64 = 1024 * 1024;

enum Entry {
    /// Queued or downloading.
    Pending,
    Ready(Arc<Path>),
    /// No avatar, or the download failed (retried next session).
    Missing,
}

/// Avatar state shared by all windows.
pub struct Avatars {
    /// Whether downloading is allowed at all (off in script mode).
    network: bool,
    dir: Option<PathBuf>,
    entries: HashMap<String, Entry>,
    queue: VecDeque<String>,
    in_flight: usize,
}

impl Global for Avatars {}

impl Avatars {
    pub fn new(network: bool) -> Self {
        let network = network && std::env::var("KATANA_AVATARS").map_or(true, |v| v != "0");
        Self {
            network,
            dir: cache_dir(),
            entries: HashMap::new(),
            queue: VecDeque::new(),
            in_flight: 0,
        }
    }

    /// The cached image for `email`, queueing a download if there is none
    /// yet. None means "show initials" (for now, or for good).
    fn lookup(&mut self, email: &str, cx: &mut App) -> Option<Arc<Path>> {
        let email = normalize(email);
        if !self.network || !cx.global::<Settings>().load_avatars || !email.contains('@') {
            return None;
        }
        if let Some(entry) = self.entries.get(&email) {
            return match entry {
                Entry::Ready(path) => Some(path.clone()),
                Entry::Pending | Entry::Missing => None,
            };
        }
        let dir = self.dir.clone()?;
        let key = hash(&email);
        match cached(&dir, &key) {
            Cached::Image(path, fresh) => {
                let path: Arc<Path> = path.into();
                self.entries
                    .insert(email.clone(), Entry::Ready(path.clone()));
                if !fresh {
                    // Shown while it is refreshed in the background.
                    self.enqueue(email, cx);
                }
                Some(path)
            }
            Cached::None => {
                self.entries.insert(email, Entry::Missing);
                None
            }
            Cached::Unknown => {
                self.entries.insert(email.clone(), Entry::Pending);
                self.enqueue(email, cx);
                None
            }
        }
    }

    fn enqueue(&mut self, email: String, cx: &mut App) {
        self.queue.push_back(email);
        self.pump(cx);
    }

    fn pump(&mut self, cx: &mut App) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        while self.in_flight < MAX_IN_FLIGHT {
            let Some(email) = self.queue.pop_front() else {
                break;
            };
            self.in_flight += 1;
            let dir = dir.clone();
            cx.spawn(async move |cx| {
                let job_email = email.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move { fetch(&job_email, &dir) })
                    .await;
                let _ = cx.try_update(|cx| {
                    cx.update_global::<Avatars, _>(|avatars, cx| {
                        avatars.in_flight -= 1;
                        let entry = match result {
                            Ok(Some(path)) => Entry::Ready(path.into()),
                            // Keep a stale image rather than losing it.
                            _ => match avatars.entries.remove(&email) {
                                Some(Entry::Ready(path)) => Entry::Ready(path),
                                _ => Entry::Missing,
                            },
                        };
                        let changed = matches!(entry, Entry::Ready(_));
                        avatars.entries.insert(email, entry);
                        avatars.pump(cx);
                        if changed {
                            cx.refresh_windows();
                        }
                    });
                });
            })
            .detach();
        }
    }
}

/// A round avatar of `size` for an author: their image when one is cached,
/// else colored initials.
pub fn avatar(name: &str, email: &str, size: Pixels, cx: &mut App) -> impl IntoElement {
    let image = if cx.has_global::<Avatars>() {
        cx.update_global::<Avatars, _>(|avatars, cx| avatars.lookup(email, cx))
    } else {
        None
    };
    let color = initials_color(name, email);
    div()
        .flex_none()
        .size(size)
        .rounded_full()
        .overflow_hidden()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(color).opacity(0.22))
        .text_color(rgb(color))
        .text_size(size * 0.42)
        .font_weight(gpui::FontWeight::BOLD)
        .line_height(size)
        .child(initials(name, email))
        .children(image.map(|path| {
            // Drawn over the initials, which show until it has loaded.
            img(path)
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .size(size)
                .rounded_full()
        }))
}

/// Lowercased, trimmed email (the form Gravatar hashes).
fn normalize(email: &str) -> String {
    email.trim().trim_matches(['<', '>']).trim().to_lowercase()
}

/// Lowercase hex SHA-256 of `text`.
fn hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Up to two initials from the name (first and last word), else the email.
pub fn initials(name: &str, email: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || c == '.' || c == '_' || c == '-')
        .filter(|w| w.chars().next().is_some_and(char::is_alphanumeric))
        .collect();
    let first = |w: &str| {
        w.chars()
            .next()
            .map(|c| c.to_uppercase().collect::<String>())
    };
    let mut out = String::new();
    if let Some(w) = words.first() {
        out.extend(first(w));
    }
    if words.len() > 1
        && let Some(w) = words.last()
    {
        out.extend(first(w));
    }
    if out.is_empty() {
        out.extend(
            normalize(email)
                .chars()
                .find(|c| c.is_alphanumeric())
                .map(|c| c.to_uppercase().collect::<String>()),
        );
    }
    if out.is_empty() {
        out.push('?');
    }
    out
}

/// A stable color per author.
fn initials_color(name: &str, email: &str) -> u32 {
    const COLORS: [u32; 6] = [
        theme::ACCENT,
        theme::PURPLE,
        theme::GREEN,
        theme::YELLOW,
        theme::ORANGE,
        theme::RED,
    ];
    let key = if email.trim().is_empty() {
        name.to_lowercase()
    } else {
        normalize(email)
    };
    let digest = Sha256::digest(key.as_bytes());
    COLORS[digest[0] as usize % COLORS.len()]
}

/// The image URL for an email: GitHub's avatar for its no-reply addresses
/// (`123+user@users.noreply.github.com` or `user@...`), else Gravatar's,
/// which answers 404 when the address has none.
fn avatar_url(email: &str) -> String {
    if let Some(local) = email.strip_suffix("@users.noreply.github.com") {
        if let Some((id, _)) = local.split_once('+')
            && !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_digit())
        {
            return format!("https://avatars.githubusercontent.com/u/{id}?s={IMAGE_SIZE}");
        }
        if !local.is_empty()
            && local
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return format!("https://github.com/{local}.png?size={IMAGE_SIZE}");
        }
    }
    format!(
        "https://gravatar.com/avatar/{}?s={IMAGE_SIZE}&d=404",
        hash(email)
    )
}

enum Cached {
    /// The image and whether it is still fresh.
    Image(PathBuf, bool),
    /// Recently found to have no avatar.
    None,
    Unknown,
}

fn cached(dir: &Path, key: &str) -> Cached {
    let fresh = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age < CACHE_TTL)
    };
    let image = dir.join(format!("{key}.img"));
    if image.is_file() {
        let is_fresh = fresh(&image);
        return Cached::Image(image, is_fresh);
    }
    if fresh(&dir.join(format!("{key}.none"))) {
        return Cached::None;
    }
    Cached::Unknown
}

/// Download the avatar for a normalized `email` into the cache. Ok(None):
/// it has none (remembered); Err: try again another time.
fn fetch(email: &str, dir: &Path) -> anyhow::Result<Option<PathBuf>> {
    let key = hash(email);
    let builder = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .user_agent(format!("Katana/{}", crate::version::VERSION));
    // Honor managed roots in the Windows certificate store.
    #[cfg(windows)]
    let builder = builder.tls_config(
        ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build(),
    );
    let agent: ureq::Agent = builder.build().into();
    std::fs::create_dir_all(dir)?;
    let none_marker = dir.join(format!("{key}.none"));
    let mut response = match agent.get(&avatar_url(email)).call() {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(404)) => {
            std::fs::write(&none_marker, b"")?;
            let _ = std::fs::remove_file(dir.join(format!("{key}.img")));
            return Ok(None);
        }
        Err(err) => return Err(err.into()),
    };
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec()?;
    anyhow::ensure!(is_image(&bytes), "not an image");
    let path = dir.join(format!("{key}.img"));
    let tmp = dir.join(format!("{key}.tmp"));
    std::fs::write(&tmp, &bytes)?;
    std::fs::rename(&tmp, &path)?;
    let _ = std::fs::remove_file(&none_marker);
    Ok(Some(path))
}

/// PNG, JPEG, GIF or WebP, by signature.
fn is_image(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG")
        || bytes.starts_with(&[0xff, 0xd8, 0xff])
        || bytes.starts_with(b"GIF8")
        || (bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

/// `<cache>/katana/avatars` (beside the config with `KATANA_CONFIG_DIR`).
fn cache_dir() -> Option<PathBuf> {
    if std::env::var_os("KATANA_CONFIG_DIR").is_some_and(|d| !d.is_empty()) {
        return crate::settings::config_dir().map(|d| d.join("cache").join("avatars"));
    }
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Katana").join("cache"))
    } else {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if cfg!(target_os = "macos") {
            home.map(|h| h.join("Library/Caches/Katana"))
        } else {
            std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| home.map(|h| h.join(".cache")))
                .map(|d| d.join("katana"))
        }
    };
    base.map(|d| d.join("avatars"))
}

#[cfg(test)]
mod tests {
    use super::{avatar_url, hash, initials, is_image, normalize};

    #[test]
    fn hashes_normalized_emails_like_gravatar() {
        assert_eq!(normalize("  <Alice@Example.COM> "), "alice@example.com");
        // Gravatar's documented example (SHA-256 of the trimmed, lowercased
        // address).
        assert_eq!(
            hash("myemailaddress@example.com"),
            "84059b07d4be67b806386c0aad8070a23f18836bbaae342275dc0a83414c32ee"
        );
    }

    #[test]
    fn picks_github_or_gravatar_urls() {
        assert_eq!(
            avatar_url("12345+octo@users.noreply.github.com"),
            "https://avatars.githubusercontent.com/u/12345?s=80"
        );
        assert_eq!(
            avatar_url("octo-cat@users.noreply.github.com"),
            "https://github.com/octo-cat.png?size=80"
        );
        assert!(avatar_url("a@b.c").starts_with("https://gravatar.com/avatar/"));
        assert!(avatar_url("a@b.c").ends_with("?s=80&d=404"));
        // Not a plausible GitHub login: falls back to Gravatar.
        assert!(avatar_url("../x@users.noreply.github.com").contains("gravatar"));
    }

    #[test]
    fn initials_from_names_or_emails() {
        assert_eq!(initials("Ada Lovelace", "ada@x"), "AL");
        assert_eq!(initials("Grace Brewster Hopper", ""), "GH");
        assert_eq!(initials("linus", ""), "L");
        assert_eq!(initials("john.smith", ""), "JS");
        assert_eq!(initials("", "zed@example.com"), "Z");
        assert_eq!(initials("", ""), "?");
    }

    #[test]
    fn recognizes_image_signatures() {
        assert!(is_image(b"\x89PNG\r\n\x1a\n...."));
        assert!(is_image(&[0xff, 0xd8, 0xff, 0xe0]));
        assert!(!is_image(b"<html>404</html>"));
    }
}
