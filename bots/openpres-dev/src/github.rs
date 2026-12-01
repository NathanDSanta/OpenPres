//! A small GitHub REST client: the token goes in a header, answers come back as JSON with
//! their status, and only a network failure is an error.

use crate::repos::RepoId;
use anyhow::{anyhow, Result};
use reqwest::header::{ACCEPT, USER_AGENT};
use reqwest::Method;
use serde_json::Value;
use std::time::Duration;

pub const DEFAULT_API: &str = "https://api.github.com";

pub struct GitHub {
    http: reqwest::Client,
    api: String,
    pub owner: String,
    token: String,
}

/// An answer: its HTTP status and its JSON (`null` if it had none).
pub struct Resp {
    pub status: u16,
    pub json: Value,
}

impl Resp {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// GitHub's own explanation, or the status.
    pub fn message(&self) -> String {
        self.json
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("HTTP {}", self.status))
    }
}

impl GitHub {
    pub fn new(api: &str, owner: &str, token: &str) -> Result<Self> {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?;
        Ok(Self { http, api: api.trim_end_matches('/').to_string(), owner: owner.to_string(), token: token.to_string() })
    }

    /// The repository's page on GitHub.
    pub fn repo_url(&self, repo: RepoId) -> String {
        format!("https://github.com/{}/{}", self.owner, repo.name())
    }

    pub async fn call(&self, method: Method, repo: RepoId, path: &str, body: Option<&Value>) -> Result<Resp> {
        let url = format!("{}/repos/{}/{}{}", self.api, self.owner, repo.name(), path);
        let mut request = self
            .http
            .request(method, url)
            .bearer_auth(&self.token)
            .header(ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header(USER_AGENT, "openpres-dev");
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.map_err(|e| anyhow!("couldn't reach GitHub: {e}"))?;
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        let json = serde_json::from_str(&text).unwrap_or(Value::Null);
        Ok(Resp { status, json })
    }

    pub async fn get(&self, repo: RepoId, path: &str) -> Result<Resp> {
        self.call(Method::GET, repo, path, None).await
    }
}
