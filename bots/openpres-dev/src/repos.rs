//! The five OpenPres repositories, and the short names used for them everywhere: in
//! commands ("M", "SD"…), in the bots' buttons and saved state, and in the JSON.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RepoId {
    /// OpenPres: the server.
    #[serde(rename = "server")]
    Server,
    /// OpenPres-M: the Manager.
    M,
    /// OpenPres-V: the viewer app.
    V,
    /// OpenPres-SD: the Stream Deck plugin.
    SD,
    /// OpenPres-T: the Translation app.
    T,
}

/// All five, in the order they're shown.
pub const ALL: [RepoId; 5] = [RepoId::Server, RepoId::M, RepoId::V, RepoId::SD, RepoId::T];

impl RepoId {
    /// The id in JSON, in saved state and in buttons: "server", "M", "V", "SD" or "T".
    pub fn key(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::M => "M",
            Self::V => "V",
            Self::SD => "SD",
            Self::T => "T",
        }
    }

    /// What comes before a pull request's number: nothing for the server ("#97"), the
    /// letters for the others ("M#4").
    pub fn short(self) -> &'static str {
        match self {
            Self::Server => "",
            other => other.key(),
        }
    }

    /// The repository's name on GitHub.
    pub fn name(self) -> &'static str {
        match self {
            Self::Server => "OpenPres",
            Self::M => "OpenPres-M",
            Self::V => "OpenPres-V",
            Self::SD => "OpenPres-SD",
            Self::T => "OpenPres-T",
        }
    }

    /// What it's called in messages.
    pub fn product(self) -> &'static str {
        match self {
            Self::Server => "OpenPres Server",
            Self::M => "OpenPres Manager",
            Self::V => "OpenPres Viewer",
            Self::SD => "the Stream Deck plugin",
            Self::T => "OpenPres Translation",
        }
    }

    /// The name of its topic in the Telegram group, and of its card in overviews.
    pub fn topic(self) -> &'static str {
        match self {
            Self::Server => "Server",
            Self::M => "Manager (M)",
            Self::V => "Viewer (V)",
            Self::SD => "Stream Deck plugin (SD)",
            Self::T => "Translation (T)",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Server => "🖥️",
            Self::M => "🎛️",
            Self::V => "📺",
            Self::SD => "🎚️",
            Self::T => "🌐",
        }
    }

    /// "#97" for the server, "M#4" for the Manager.
    pub fn label(self, number: u64) -> String {
        format!("{}#{number}", self.short())
    }

    /// "M", "m", "OpenPres-M", "server", "s", "OpenPres" or "" → the repository.
    pub fn parse(word: &str) -> Option<Self> {
        let lower = word.trim().to_lowercase();
        let w = match lower.strip_prefix("openpres") {
            Some(rest) => rest.strip_prefix('-').unwrap_or(rest),
            None => lower.as_str(),
        };
        match w {
            "" | "server" | "s" => Some(Self::Server),
            "m" => Some(Self::M),
            "v" => Some(Self::V),
            "sd" => Some(Self::SD),
            "t" => Some(Self::T),
            _ => None,
        }
    }
}

impl fmt::Display for RepoId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_spelling() {
        for (word, repo) in [
            ("", RepoId::Server),
            ("server", RepoId::Server),
            ("OpenPres", RepoId::Server),
            ("M", RepoId::M),
            ("m", RepoId::M),
            ("OpenPres-M", RepoId::M),
            ("openpres-sd", RepoId::SD),
            (" T ", RepoId::T),
        ] {
            assert_eq!(RepoId::parse(word), Some(repo), "{word:?}");
        }
        assert_eq!(RepoId::parse("X"), None);
        assert_eq!(RepoId::parse("OpenPres-X"), None);
    }

    #[test]
    fn labels() {
        assert_eq!(RepoId::Server.label(97), "#97");
        assert_eq!(RepoId::M.label(4), "M#4");
        assert_eq!(serde_json::to_string(&RepoId::Server).unwrap(), "\"server\"");
        assert_eq!(serde_json::from_str::<RepoId>("\"SD\"").unwrap(), RepoId::SD);
    }
}
