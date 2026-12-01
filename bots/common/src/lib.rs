//! openpres-botkit: everything the OpenPres bots share that isn't tied to one chat app.
//!
//! The bots are thin front ends. A message or a button becomes a [`Request`], the request
//! becomes one run of the backend program (`openpres-dev --json …`, arguments only, no shell),
//! and its answer is formatted for the chat app. The backend also works on its own in a
//! terminal, so nothing here talks to GitHub.

pub use openpres_dev::model::*;
pub use openpres_dev::repos::{RepoId, ALL as REPOS};
pub use openpres_dev::setup;
pub use openpres_dev::text::day;

use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io::Read;
use std::process::Stdio;
use std::time::Duration;

/// The label that marks a pull request as announced on Telegram.
pub const ANNOUNCED: &str = "telegram-announced";

/// Log lines go to stderr without a time: the journal adds it.
pub fn log(message: &str) {
    eprintln!("{message}");
}

/// Everything a bot can ask the backend for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// The open pull requests (of one repository, or all).
    Prs(Option<RepoId>),
    /// One pull request, as it is now.
    Pr(RepoId, u64),
    Merge(RepoId, u64),
    /// Every open pull request into develop (of one repository, or all).
    MergeAll(Option<RepoId>),
    Release(RepoId),
    Hotfix(RepoId, u64),
    /// Where the repositories stand (one, or all).
    Overview(Option<RepoId>),
    Label(RepoId, u64, String),
}

impl Request {
    /// The backend's arguments. Values come after `--`, so none can be read as an option.
    pub fn args(&self) -> Vec<String> {
        let (command, values): (&str, Vec<String>) = match self {
            Request::Prs(repo) => ("prs", repo.iter().map(|r| r.key().to_string()).collect()),
            Request::Pr(repo, n) => ("pr", vec![repo.key().into(), n.to_string()]),
            Request::Merge(repo, n) => ("merge", vec![repo.key().into(), n.to_string()]),
            Request::MergeAll(repo) => ("merge-all", repo.iter().map(|r| r.key().to_string()).collect()),
            Request::Release(repo) => ("release", vec![repo.key().into()]),
            Request::Hotfix(repo, n) => ("hotfix", vec![repo.key().into(), n.to_string()]),
            Request::Overview(repo) => ("overview", repo.iter().map(|r| r.key().to_string()).collect()),
            Request::Label(repo, n, label) => ("label", vec![repo.key().into(), n.to_string(), label.clone()]),
        };
        let mut args = vec!["--json".to_string(), command.to_string(), "--".to_string()];
        args.extend(values);
        args
    }

    /// What it's doing, for "⏳ …" messages.
    pub fn title(&self) -> String {
        match self {
            Request::Prs(_) => "Listing the open pull requests".into(),
            Request::Pr(repo, n) => format!("Looking at {}", repo.label(*n)),
            Request::Merge(repo, n) => format!("Merging {}", repo.label(*n)),
            Request::MergeAll(Some(repo)) => format!("Merging every open pull request in {}", repo.product()),
            Request::MergeAll(None) => "Merging every open pull request".into(),
            Request::Release(repo) => format!("Releasing {}", repo.product()),
            Request::Hotfix(repo, n) => format!("Merging hotfix {}", repo.label(*n)),
            Request::Overview(_) => "Looking at the repositories".into(),
            Request::Label(repo, n, _) => format!("Labelling {}", repo.label(*n)),
        }
    }

    /// Takes long enough to say "⏳ …" first.
    pub fn is_slow(&self) -> bool {
        matches!(self, Request::MergeAll(_) | Request::Release(_))
    }
}

/// The backend program.
#[derive(Clone, Debug)]
pub struct Backend {
    pub program: String,
}

impl Backend {
    pub fn new(program: impl Into<String>) -> Self {
        Self { program: program.into() }
    }

    /// Runs the backend once (no shell, no stdin, at most 10 minutes) and reads its JSON.
    /// The error is a sentence to show: the backend's own explanation if it gave one.
    pub async fn call<T: DeserializeOwned>(&self, request: &Request) -> Result<T, String> {
        let mut command = tokio::process::Command::new(&self.program);
        command.args(request.args()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let out = match tokio::time::timeout(Duration::from_secs(600), command.output()).await {
            Err(_) => return Err(format!("{} took longer than 10 minutes and was stopped", self.program)),
            Ok(Err(e)) => return Err(format!("could not run `{}`: {e}. Is it on PATH?", self.program)),
            Ok(Ok(out)) => out,
        };
        let stdout = String::from_utf8_lossy(&out.stdout);
        match serde_json::from_str::<Value>(stdout.trim()) {
            Ok(value) => {
                // A command that couldn't run at all prints {"ok": false, "error": "…"}.
                if value.get("text").is_none() {
                    if let Some(error) = value.get("error").and_then(Value::as_str) {
                        return Err(error.to_string());
                    }
                }
                serde_json::from_value(value).map_err(|e| format!("unexpected answer from {}: {e}", self.program))
            }
            Err(_) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let message = stderr.trim().trim_start_matches("error: ").trim();
                Err(if message.is_empty() { format!("{} stopped ({})", self.program, out.status) } else { message.to_string() })
            }
        }
    }

    /// Checks the backend can be run at all (at start-up, so a missing one is a clear error).
    pub async fn check(&self) -> Result<(), String> {
        let out = tokio::process::Command::new(&self.program)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|e| format!("could not run `{}`: {e}. Is it on PATH? (cargo install --path bots/openpres-dev)", self.program))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!("`{} --version` failed ({})", self.program, out.status))
        }
    }
}

/// Splits text into pieces of at most `limit` characters, at line breaks where possible.
pub fn chunk_lines(text: &str, limit: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    for line in text.split('\n') {
        let mut line = line.to_string();
        // A line longer than a whole piece is cut hard.
        while line.chars().count() > limit {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
            }
            let cut: String = line.chars().take(limit).collect();
            line = line.chars().skip(limit).collect();
            chunks.push(cut);
        }
        let extra = if current.is_empty() { 0 } else { 1 };
        if current.chars().count() + extra + line.chars().count() > limit {
            chunks.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(&line);
    }
    if !current.trim().is_empty() {
        chunks.push(current);
    }
    chunks
}

/// Escapes text for Telegram's HTML.
pub fn html(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Telegram HTML → plain text (for when Telegram rejects the HTML).
pub fn strip_html(text: &str) -> String {
    let mut plain = String::new();
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => plain.push(c),
            _ => {}
        }
    }
    plain.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&")
}

/// Escapes Discord Markdown in plain text.
pub fn escape_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '*' | '_' | '~' | '`' | '|' | '>' | '#' | '[' | ']' | '(' | ')' | '-') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `notify`: reads a message from stdin; the first line is the title, the rest the body.
pub fn read_notification() -> anyhow::Result<(String, String)> {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text)?;
    Ok(split_notification(&text))
}

pub fn split_notification(text: &str) -> (String, String) {
    let (title, body) = text.split_once('\n').unwrap_or((text, ""));
    (title.trim().to_string(), body.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_come_after_a_double_dash() {
        assert_eq!(Request::Merge(RepoId::M, 4).args(), ["--json", "merge", "--", "M", "4"]);
        assert_eq!(Request::Prs(None).args(), ["--json", "prs", "--"]);
        assert_eq!(Request::MergeAll(Some(RepoId::Server)).args(), ["--json", "merge-all", "--", "server"]);
        assert_eq!(Request::Label(RepoId::SD, 7, "x".into()).args(), ["--json", "label", "--", "SD", "7", "x"]);
    }

    #[test]
    fn chunks_stay_under_the_limit() {
        let text = "aaaa\nbbbb\ncccc\n".to_string() + &"x".repeat(25);
        let chunks = chunk_lines(&text, 10);
        assert!(chunks.iter().all(|c| c.chars().count() <= 10), "{chunks:?}");
        assert_eq!(chunks.concat().replace('\n', ""), text.replace('\n', ""));
        assert_eq!(chunk_lines("short", 10), vec!["short".to_string()]);
        assert_eq!(chunk_lines("é".repeat(12).as_str(), 5).len(), 3);
    }

    #[test]
    fn html_round_trip() {
        let text = "a < b & c > d";
        assert_eq!(strip_html(&format!("<b>{}</b>", html(text))), text);
    }

    #[test]
    fn notifications() {
        assert_eq!(split_notification("Title\nbody\nmore\n"), ("Title".into(), "body\nmore".into()));
        assert_eq!(split_notification("Only a title"), ("Only a title".into(), "".into()));
    }

    #[tokio::test]
    async fn a_missing_backend_is_explained() {
        let err = Backend::new("/nonexistent/openpres-dev").call::<PrList>(&Request::Prs(None)).await.unwrap_err();
        assert!(err.contains("Is it on PATH?"), "{err}");
    }
}
