//! What `openpres-dev --json` prints: one JSON value per command. The bots read these.

use crate::repos::RepoId;
use serde::{Deserialize, Serialize};

/// A pull request.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrInfo {
    pub repo: RepoId,
    pub number: u64,
    pub title: String,
    pub url: String,
    /// The branch it goes into.
    pub base: String,
    /// Its own branch.
    pub head: String,
    #[serde(default)]
    pub draft: bool,
    /// "open" or "closed".
    pub state: String,
    #[serde(default)]
    pub merged: bool,
    #[serde(default)]
    pub merged_at: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    /// The first paragraph of its description (normally its "Why").
    #[serde(default)]
    pub summary: Option<String>,
    /// The pictures its description shows (their addresses), in order.
    #[serde(default)]
    pub images: Vec<String>,
}

impl PrInfo {
    /// "#97" for the server, "M#4" for the Manager.
    pub fn label(&self) -> String {
        self.repo.label(self.number)
    }

    /// The key the bots keep it under: "server#97", "M#4".
    pub fn key(&self) -> String {
        format!("{}#{}", self.repo.key(), self.number)
    }

    /// develop → main: merging it publishes a stable release.
    pub fn is_release(&self) -> bool {
        self.base == "main" && self.head == "develop"
    }

    /// Closed without being merged.
    pub fn is_closed_unmerged(&self) -> bool {
        self.state == "closed" && !self.merged
    }
}

/// `prs`: the open pull requests, and the repositories that couldn't be read.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PrList {
    pub prs: Vec<PrInfo>,
    #[serde(default)]
    pub errors: Vec<RepoError>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoError {
    pub repo: RepoId,
    pub error: String,
}

/// `merge`, `release`, `hotfix`: whether it happened, and the message to show.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Outcome {
    /// It did what was asked.
    pub ok: bool,
    /// A pull request was merged by this command.
    #[serde(default)]
    pub merged: bool,
    pub text: String,
    /// The pull request it was about, as it is now (after merging, if it was merged).
    #[serde(default)]
    pub pr: Option<PrInfo>,
}

impl Outcome {
    pub fn fail(text: impl Into<String>, pr: Option<PrInfo>) -> Self {
        Self { ok: false, merged: false, text: text.into(), pr }
    }
}

/// `merge-all`: each pull request it tried, the ones it left (into main), and one message.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MergeAll {
    pub results: Vec<Outcome>,
    #[serde(default)]
    pub left: Vec<String>,
    pub text: String,
}

/// A published release.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Release {
    pub tag: String,
    pub url: String,
    pub published_at: String,
}

/// The newest run of the "Checks" workflow on develop.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Checks {
    /// "completed", "in_progress", "queued"…
    pub status: String,
    /// "success", "failure"… once completed.
    #[serde(default)]
    pub conclusion: Option<String>,
    pub url: String,
}

impl Checks {
    pub fn running(&self) -> bool {
        self.status != "completed"
    }

    pub fn passed(&self) -> bool {
        self.status == "completed" && self.conclusion.as_deref() == Some("success")
    }
}

/// Where one repository stands.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoOverview {
    pub repo: RepoId,
    /// The repository on GitHub.
    pub url: String,
    /// Why it couldn't be read (the token may not reach it); everything else is empty then.
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub stable: Option<Release>,
    #[serde(default)]
    pub beta: Option<Release>,
    /// Commits on develop that main doesn't have yet (not released).
    #[serde(default)]
    pub ahead: Option<u64>,
    #[serde(default)]
    pub checks: Option<Checks>,
    #[serde(default)]
    pub open: Vec<PrInfo>,
    /// Pull requests merged in the last 7 days.
    #[serde(default)]
    pub merged_week: u64,
}

impl RepoOverview {
    /// The beta, if it's newer than the stable release (a beta from before the stable one
    /// isn't news).
    pub fn newer_beta(&self) -> Option<&Release> {
        let beta = self.beta.as_ref()?;
        match &self.stable {
            Some(stable) if stable.published_at >= beta.published_at => None,
            _ => Some(beta),
        }
    }
}

/// `overview`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Overview {
    pub repos: Vec<RepoOverview>,
}

/// What `--json` prints when a command couldn't run at all (no token, GitHub unreachable…).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Failure {
    pub ok: bool,
    pub error: String,
}
