//! What the bot keeps between runs (~/.local/share/openpres-telegram/state.json, mode 600):
//! the group's topic for each repository, and the pull requests it has announced.

use openpres_botkit::{log, setup, RepoId, REPOS};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct State {
    /// The group the topics belong to.
    #[serde(default)]
    pub group: Option<i64>,
    /// Repository key ("server", "M"…) → its topic (message_thread_id).
    #[serde(default)]
    pub topics: BTreeMap<String, i64>,
    /// Pull requests announced ("M#4"), while they're open.
    #[serde(default)]
    pub announced: BTreeSet<String>,
    /// The messages with a pull request's Merge button ("M#4" → its messages), so they can
    /// say it's merged (and lose the button) once it is.
    #[serde(default)]
    pub posted: BTreeMap<String, Vec<Posted>>,
}

/// A message with a Merge button.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Posted {
    pub chat: i64,
    pub message: i64,
    /// Its text (HTML), as sent.
    pub text: String,
}

/// At most this many messages are remembered per pull request (lists add one each time).
const POSTED_PER_PR: usize = 20;

impl State {
    /// Reads the saved state. The first time, it takes the topics of the old JavaScript bot
    /// (~/.config/openpres-bot/state.json) if they were made in the same group. Topics made
    /// in another group don't count.
    pub fn load(path: &Path, group: Option<i64>) -> State {
        let state = match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                log(&format!("{} can't be read ({e}); starting from nothing", path.display()));
                State::default()
            }),
            Err(_) => State::from_old_bot(group).unwrap_or_default(),
        };
        if state.group == group {
            return state;
        }
        if !state.topics.is_empty() {
            log("the group changed, so the old topics don't count");
        }
        State { group, ..State::default() }
    }

    fn from_old_bot(group: Option<i64>) -> Option<State> {
        let group = group?;
        let text = std::fs::read_to_string(setup::config_home().join("openpres-bot").join("state.json")).ok()?;
        let old: Value = serde_json::from_str(&text).ok()?;
        // The old bot saved the group as text.
        let old_group = match &old["group"] {
            Value::String(id) => id.trim().parse().ok(),
            other => other.as_i64(),
        };
        if old_group != Some(group) {
            return None;
        }
        let topics: BTreeMap<String, i64> =
            old["topics"].as_object()?.iter().filter_map(|(key, id)| id.as_i64().map(|id| (key.clone(), id))).collect();
        log(&format!("took {} topics from the old bot (~/.config/openpres-bot/state.json)", topics.len()));
        Some(State { group: Some(group), topics, ..State::default() })
    }

    pub fn save(&self, path: &Path) {
        let result = serde_json::to_string_pretty(self).map_err(anyhow::Error::from).and_then(|text| setup::write_atomic(path, &text, true));
        if let Err(e) = result {
            log(&format!("couldn't save {}: {e:#}", path.display()));
        }
    }

    /// Remembers a message with a pull request's Merge button.
    pub fn remember(&mut self, key: &str, posted: Posted) {
        let list = self.posted.entry(key.to_string()).or_default();
        list.push(posted);
        if list.len() > POSTED_PER_PR {
            list.remove(0);
        }
    }

    /// The messages with this pull request's button (and forgets them).
    pub fn take(&mut self, key: &str) -> Vec<Posted> {
        self.posted.remove(key).unwrap_or_default()
    }

    pub fn topic(&self, repo: RepoId) -> Option<i64> {
        self.topics.get(repo.key()).copied()
    }

    /// The repository whose topic this is.
    pub fn repo_of_topic(&self, thread: i64) -> Option<RepoId> {
        REPOS.into_iter().find(|repo| self.topic(*repo) == Some(thread))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_belong_to_their_group() {
        let dir = std::env::temp_dir().join(format!("openpres-telegram-state-{}", std::process::id()));
        let path = dir.join("state.json");
        let mut state = State { group: Some(-100), ..State::default() };
        state.topics.insert("M".into(), 58);
        state.save(&path);
        let same = State::load(&path, Some(-100));
        assert_eq!(same.topic(RepoId::M), Some(58));
        assert_eq!(same.repo_of_topic(58), Some(RepoId::M));
        assert_eq!(State::load(&path, Some(-200)).topic(RepoId::M), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn remembers_a_few_messages_per_pull_request() {
        let mut state = State::default();
        for message in 0..25 {
            state.remember("M#4", Posted { chat: -100, message, text: String::new() });
        }
        let taken = state.take("M#4");
        assert_eq!(taken.len(), POSTED_PER_PR);
        assert_eq!(taken[0].message, 5);
        assert!(state.take("M#4").is_empty());
    }
}
