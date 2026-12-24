//! Credential prompts for git and ssh (personal access tokens, passwords,
//! key passphrases), answered in Katana's window.
//!
//! Katana runs git without a terminal, so git and ssh cannot ask on a
//! console. Instead every git/jj child gets `GIT_ASKPASS` (and, unless the
//! user configured their own, `SSH_ASKPASS`) pointing at the Katana binary.
//! Invoked that way, Katana runs [`run_client`]: it connects to the running
//! app over a loopback socket, authenticates with a per-run random secret,
//! sends the prompt, and prints the answer for git. The app shows the prompt
//! as a dialog; cancelling makes git fail the operation as usual.
//!
//! Katana does not store answers on disk. After a successful sign-in git
//! hands the credentials to the user's credential helper (if one is
//! configured), as it does on the command line. Answers can also be kept in
//! memory for the rest of the session; they are forgotten when an operation
//! reports an authentication failure.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use serde_json::{Value, json};

const ADDR_ENV: &str = "KATANA_ASKPASS_ADDR";
const SECRET_ENV: &str = "KATANA_ASKPASS_SECRET";
/// Largest accepted request (a prompt and a path).
const MAX_REQUEST: u64 = 64 * 1024;

struct Server {
    addr: String,
    secret: String,
    exe: PathBuf,
}

static SERVER: OnceLock<Server> = OnceLock::new();
/// Prompts waiting for the user; command time limits pause meanwhile.
static PENDING: AtomicUsize = AtomicUsize::new(0);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// What the app hears from the prompt server.
pub enum AskpassEvent {
    Request(CredentialRequest),
    /// git or ssh gave up on request `id` (timed out, cancelled): close it.
    Abandoned(u64),
}

/// Whether a credential prompt is waiting for the user.
pub fn prompt_pending() -> bool {
    PENDING.load(Ordering::SeqCst) > 0
}

/// Counts a prompt as pending while alive.
struct PendingGuard;

impl PendingGuard {
    fn new() -> Self {
        PENDING.fetch_add(1, Ordering::SeqCst);
        PendingGuard
    }
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        PENDING.fetch_sub(1, Ordering::SeqCst);
    }
}

thread_local! {
    /// Commands run from this thread must not ask (background fetches).
    static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run `f` with credential prompts off: git fails instead of asking.
pub fn without_prompts<T>(f: impl FnOnce() -> T) -> T {
    QUIET.set(true);
    let result = f();
    QUIET.set(false);
    result
}
/// Answers kept for the session, by prompt (which names the user and host).
static REMEMBERED: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// A prompt from git or ssh waiting for the user.
pub struct CredentialRequest {
    /// Identifies the request in [`AskpassEvent::Abandoned`].
    pub id: u64,
    pub prompt: String,
    /// The directory git ran in (the repository).
    pub cwd: Option<PathBuf>,
    /// The configured credential helper(s), which store answers that work.
    pub helper: Option<String>,
    reply: mpsc::Sender<Option<String>>,
}

impl CredentialRequest {
    /// Answer the prompt (None cancels), optionally remembering the answer
    /// for the rest of the session.
    pub fn answer(self, answer: Option<String>, remember: bool) {
        if remember && let Some(answer) = &answer {
            remember_answer(&self.prompt, answer);
        }
        let _ = self.reply.send(answer);
    }

    /// The answer is a secret (masked), not a user name or a yes/no.
    pub fn is_secret(&self) -> bool {
        is_secret_prompt(&self.prompt)
    }

    pub fn kind(&self) -> PromptKind {
        prompt_kind(&self.prompt)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptKind {
    Username,
    Password,
    Passphrase,
    HostKey,
    Other,
}

pub fn prompt_kind(prompt: &str) -> PromptKind {
    let lower = prompt.to_lowercase();
    if lower.contains("continue connecting") || lower.contains("(yes/no") {
        PromptKind::HostKey
    } else if lower.starts_with("username") {
        PromptKind::Username
    } else if lower.contains("passphrase") {
        PromptKind::Passphrase
    } else if lower.contains("password") || lower.contains("token") {
        PromptKind::Password
    } else {
        PromptKind::Other
    }
}

pub fn is_secret_prompt(prompt: &str) -> bool {
    !matches!(
        prompt_kind(prompt),
        PromptKind::Username | PromptKind::HostKey
    )
}

/// Start answering prompts; requests arrive on the returned receiver.
/// Returns None if the socket or the executable path is unavailable (git
/// then fails without asking, as before).
pub fn start() -> Option<UnboundedReceiver<AskpassEvent>> {
    if SERVER.get().is_some() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    let addr = listener.local_addr().ok()?.to_string();
    let secret = random_secret()?;
    let (tx, rx) = unbounded();
    let thread_secret = secret.clone();
    std::thread::Builder::new()
        .name("katana-askpass".to_string())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let tx = tx.clone();
                let secret = thread_secret.clone();
                let _ = std::thread::Builder::new()
                    .name("katana-askpass-request".to_string())
                    .spawn(move || serve(stream, &secret, &tx));
            }
        })
        .ok()?;
    SERVER.set(Server { addr, secret, exe }).ok()?;
    Some(rx)
}

// Check the effective setting once on the first background command.
// Suppress askpass on the probe itself to avoid recursive initialization.
static GIT_ASKPASS_CONFIGURED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
    without_prompts(|| {
        crate::vcs::command_output(
            &std::env::temp_dir(),
            "git",
            &[
                "config".to_string(),
                "--get".to_string(),
                "core.askPass".to_string(),
            ],
        )
        .is_ok_and(|value| !value.trim().is_empty())
    })
});

/// Point git and ssh in a child process at Katana's prompt. A user's own
/// `GIT_ASKPASS`/`SSH_ASKPASS` (or git's `core.askPass` setting) is kept.
pub fn configure(cmd: &mut std::process::Command) {
    let Some(server) = SERVER.get() else {
        return;
    };
    if QUIET.get() {
        return;
    }
    cmd.env(ADDR_ENV, &server.addr)
        .env(SECRET_ENV, &server.secret);
    if std::env::var_os("GIT_ASKPASS").is_none() && !*GIT_ASKPASS_CONFIGURED {
        cmd.env("GIT_ASKPASS", &server.exe);
    }
    if std::env::var_os("SSH_ASKPASS").is_none() {
        cmd.env("SSH_ASKPASS", &server.exe)
            // There is no terminal: always ask through Katana.
            .env("SSH_ASKPASS_REQUIRE", "force");
    }
}

/// Whether this process was started by git/ssh to ask for a credential:
/// the environment names a running Katana and the only argument is the
/// prompt.
pub fn client_prompt() -> Option<String> {
    std::env::var_os(ADDR_ENV)?;
    let mut args = std::env::args_os().skip(1);
    let prompt = args.next()?.to_string_lossy().into_owned();
    if args.next().is_some() || prompt.starts_with("--") {
        return None;
    }
    Some(prompt)
}

/// Ask the running app; print the answer for git. Exit status 0 when
/// answered, 1 when cancelled or Katana is unreachable.
pub fn run_client(prompt: &str) -> i32 {
    let (Ok(addr), Ok(secret)) = (std::env::var(ADDR_ENV), std::env::var(SECRET_ENV)) else {
        return 1;
    };
    let Ok(mut stream) = TcpStream::connect(&addr) else {
        return 1;
    };
    let cwd = std::env::current_dir()
        .ok()
        .map(|d| d.display().to_string());
    let request = json!({ "secret": secret, "prompt": prompt, "cwd": cwd });
    if writeln!(stream, "{request}").is_err() {
        return 1;
    }
    let mut line = String::new();
    if BufReader::new(stream).read_line(&mut line).is_err() {
        return 1;
    }
    match serde_json::from_str::<Value>(&line)
        .ok()
        .and_then(|v| v.get("answer").and_then(Value::as_str).map(str::to_string))
    {
        Some(answer) => {
            println!("{answer}");
            0
        }
        None => 1,
    }
}

/// Forget remembered answers when an operation's error says the
/// credentials were refused.
pub fn note_failure(error: &str) {
    if refused_credentials(error)
        && let Ok(mut remembered) = REMEMBERED.lock()
    {
        *remembered = None;
    }
}

/// Whether an error says the credentials were refused. HTTP codes count
/// only as whole numbers, so a port such as 40363 in a URL does not.
fn refused_credentials(error: &str) -> bool {
    let lower = error.to_lowercase();
    let phrases = [
        "authentication failed",
        "invalid username or password",
        "invalid credentials",
        "permission denied",
        "bad credentials",
    ];
    if phrases.iter().any(|needle| lower.contains(needle)) {
        return true;
    }
    lower
        .split(|c: char| !c.is_ascii_digit())
        .any(|number| number == "401" || number == "403")
}

fn remember_answer(prompt: &str, answer: &str) {
    if let Ok(mut remembered) = REMEMBERED.lock() {
        remembered
            .get_or_insert_with(HashMap::new)
            .insert(prompt.to_string(), answer.to_string());
    }
}

fn remembered_answer(prompt: &str) -> Option<String> {
    REMEMBERED.lock().ok()?.as_ref()?.get(prompt).cloned()
}

fn serve(stream: TcpStream, secret: &str, events: &UnboundedSender<AskpassEvent>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut line = String::new();
    if BufReader::new(read_half.take(MAX_REQUEST))
        .read_line(&mut line)
        .is_err()
    {
        return;
    }
    let Some((prompt, cwd)) = parse_request(&line, secret) else {
        return;
    };
    let answer = match remembered_answer(&prompt) {
        Some(answer) => Some(answer),
        None => {
            let _pending = PendingGuard::new();
            let helper = cwd.as_deref().and_then(credential_helper);
            let (reply, answer) = mpsc::channel();
            let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
            let request = CredentialRequest {
                id,
                prompt,
                cwd,
                helper,
                reply,
            };
            if events
                .unbounded_send(AskpassEvent::Request(request))
                .is_err()
            {
                return;
            }
            loop {
                match answer.recv_timeout(Duration::from_millis(250)) {
                    Ok(answer) => break answer,
                    // Dropped unanswered (Katana closing): cancel.
                    Err(mpsc::RecvTimeoutError::Disconnected) => break None,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if client_gone(&stream) {
                            let _ = events.unbounded_send(AskpassEvent::Abandoned(id));
                            return;
                        }
                    }
                }
            }
        }
    };
    let response = match answer {
        Some(answer) => json!({ "answer": answer }),
        None => json!({ "cancel": true }),
    };
    let mut stream = stream;
    let _ = writeln!(stream, "{response}");
}

/// The asking process has exited (its end of the socket is closed).
fn client_gone(stream: &TcpStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return false;
    }
    let gone = matches!(stream.peek(&mut [0u8; 1]), Ok(0));
    let _ = stream.set_nonblocking(false);
    gone
}

/// The prompt and directory of a request carrying the right secret.
fn parse_request(line: &str, secret: &str) -> Option<(String, Option<PathBuf>)> {
    let value: Value = serde_json::from_str(line).ok()?;
    let given = value.get("secret")?.as_str()?;
    if !constant_time_eq(given.as_bytes(), secret.as_bytes()) {
        return None;
    }
    let prompt = value.get("prompt")?.as_str()?.to_string();
    let cwd = value.get("cwd").and_then(Value::as_str).map(PathBuf::from);
    Some((prompt, cwd))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The credential helper(s) git would use in `cwd`, for the dialog's note.
fn credential_helper(cwd: &Path) -> Option<String> {
    let out = crate::vcs::command_output(
        cwd,
        "git",
        &[
            "config".to_string(),
            "--get-all".to_string(),
            "credential.helper".to_string(),
        ],
    )
    .ok()?;
    let helpers: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .collect();
    // An empty entry resets the list; the last group is what git uses.
    (!helpers.is_empty()).then(|| helpers.join(", "))
}

/// 32 random bytes, hex encoded, from the operating system.
fn random_secret() -> Option<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    #[test]
    fn spots_refused_credentials() {
        use super::refused_credentials;
        assert!(refused_credentials("fatal: Authentication failed for 'x'"));
        assert!(refused_credentials("The requested URL returned error: 403"));
        assert!(refused_credentials("HTTP 401 Unauthorized"));
        // A port is not a status code.
        assert!(!refused_credentials(
            "fatal: repository 'http://127.0.0.1:40363/repo.git/' not found"
        ));
        assert!(!refused_credentials("http://127.0.0.1:14013/x: not found"));
    }

    use super::{PromptKind, constant_time_eq, is_secret_prompt, parse_request, prompt_kind};

    #[test]
    fn classifies_prompts() {
        assert_eq!(
            prompt_kind("Username for 'https://github.com': "),
            PromptKind::Username
        );
        assert_eq!(
            prompt_kind("Password for 'https://me@github.com': "),
            PromptKind::Password
        );
        assert_eq!(
            prompt_kind("Enter passphrase for key '/home/me/.ssh/id_ed25519': "),
            PromptKind::Passphrase
        );
        assert_eq!(
            prompt_kind(
                "The authenticity of host 'h' can't be established.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? "
            ),
            PromptKind::HostKey
        );
        assert!(is_secret_prompt("Password for 'https://x': "));
        assert!(is_secret_prompt("Enter PIN for key: "));
        assert!(!is_secret_prompt("Username for 'https://x': "));
    }

    #[test]
    fn requests_need_the_secret() {
        let line = r#"{"secret":"abc","prompt":"Password: ","cwd":"/repo"}"#;
        let (prompt, cwd) = parse_request(line, "abc").unwrap();
        assert_eq!(prompt, "Password: ");
        assert_eq!(cwd.unwrap().to_str(), Some("/repo"));
        assert!(parse_request(line, "abd").is_none());
        assert!(parse_request(line, "abcd").is_none());
        assert!(parse_request("not json", "abc").is_none());
        assert!(constant_time_eq(b"same", b"same"));
        assert!(!constant_time_eq(b"same", b"diff"));
    }
}
