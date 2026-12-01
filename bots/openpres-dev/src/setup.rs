//! Where settings live, and how secrets are read. Shared by openpres-dev and the bots.
//!
//! Rule: tokens never go in the TOML files (~/.config may be a git repository). Each program
//! keeps its non-secret settings in `~/.config/<program>/config.toml` and its token in a
//! `.env` file next to it (mode 600). A token in the environment wins over the file, so a
//! systemd `EnvironmentFile=` and running by hand both work.

use anyhow::{bail, Context, Result};
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn xdg(var: &str, fallback: &[&str]) -> PathBuf {
    match std::env::var_os(var) {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => fallback.iter().fold(home(), |path, part| path.join(part)),
    }
}

/// ~/.config (or $XDG_CONFIG_HOME).
pub fn config_home() -> PathBuf {
    xdg("XDG_CONFIG_HOME", &[".config"])
}

/// ~/.local/share (or $XDG_DATA_HOME).
pub fn data_home() -> PathBuf {
    xdg("XDG_DATA_HOME", &[".local", "share"])
}

/// `~/.config/<program>/config.toml`, or the path in the environment variable `override_var`.
pub fn config_path(program: &str, override_var: &str) -> PathBuf {
    match std::env::var_os(override_var) {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => config_home().join(program).join("config.toml"),
    }
}

/// The `.env` file next to a config file.
pub fn env_path(config: &Path) -> PathBuf {
    config.with_file_name(".env")
}

/// A secret: from the environment first, then from the `.env` file. The file may use
/// `export`, quotes and `# comments` (also after an unquoted value).
pub fn read_secret(var: &str, env_file: &Path) -> Option<String> {
    if let Ok(value) = std::env::var(var) {
        if !value.trim().is_empty() {
            return Some(value.trim().to_string());
        }
    }
    let text = std::fs::read_to_string(env_file).ok()?;
    env_value(&text, var)
}

/// The value of `var` in the text of a `.env` file.
pub fn env_value(text: &str, var: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line);
        if line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        if key.trim() != var {
            continue;
        }
        let value = value.trim();
        let value = if let Some(quote) = value.chars().next().filter(|c| *c == '"' || *c == '\'') {
            let inner = &value[1..];
            inner.find(quote).map(|end| &inner[..end]).unwrap_or(inner).to_string()
        } else if value.starts_with('#') {
            // Only a comment: no value.
            String::new()
        } else {
            // An unquoted value ends at " #" (a comment).
            match value.char_indices().find(|&(at, c)| c.is_whitespace() && value[at..].trim_start().starts_with('#')).map(|(at, _)| at) {
                Some(at) => value[..at].trim_end().to_string(),
                None => value.to_string(),
            }
        };
        return (!value.is_empty()).then_some(value);
    }
    None
}

/// Reads a TOML config. A missing file is an error that says how to make one.
pub fn load_config<T: DeserializeOwned>(path: &Path, program: &str) -> Result<T> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!("{} doesn't exist. Run `{program} init` to create it, then fill it in.", path.display())
        }
        Err(e) => return Err(e).with_context(|| format!("couldn't read {}", path.display())),
    };
    toml::from_str(&text).with_context(|| format!("{} isn't valid", path.display()))
}

/// Reads a TOML config that may be missing (then everything takes its default).
pub fn load_optional_config<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).with_context(|| format!("{} isn't valid", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e).with_context(|| format!("couldn't read {}", path.display())),
    }
}

/// Configs have a `token` field only to catch a token pasted into the wrong file.
pub fn refuse_token_in_config(token: &Option<String>, config: &Path, var: &str) -> Result<()> {
    if token.as_deref().is_some_and(|t| !t.trim().is_empty()) {
        bail!(
            "found a token in {}. Tokens must not live there (it may end up in git): move it to {} as {var}=... and delete the `token` line.",
            config.display(),
            env_path(config).display()
        );
    }
    Ok(())
}

/// Writes a new file, never over an existing one. `private` makes it mode 600.
/// Returns false if the file was already there.
pub fn write_new(path: &Path, content: &str, private: bool) -> Result<bool> {
    if path.exists() {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("couldn't create {}", dir.display()))?;
    }
    write_private(path, content, private)?;
    Ok(true)
}

/// Writes a file (replacing it atomically: a temporary file, then a rename).
pub fn write_atomic(path: &Path, content: &str, private: bool) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("couldn't create {}", dir.display()))?;
    }
    let tmp = path.with_extension("tmp");
    write_private(&tmp, content, private)?;
    std::fs::rename(&tmp, path).with_context(|| format!("couldn't write {}", path.display()))
}

fn write_private(path: &Path, content: &str, private: bool) -> Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).with_context(|| format!("couldn't write {}", path.display()))?;
    file.write_all(content.as_bytes()).with_context(|| format!("couldn't write {}", path.display()))?;
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// The settings of the old JavaScript bot (`~/.config/openpres-bot/env`), so `init` can fill
/// in the new files from it.
pub fn old_setting(var: &str) -> Option<String> {
    let text = std::fs::read_to_string(config_home().join("openpres-bot").join("env")).ok()?;
    env_value(&text, var)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_values() {
        let text = "# comment\nexport A=1\nB = \"two words\" # note\nC='x'\nD=plain # note\nE=\nF=a#b\nH=  # only a comment\nI=x\t# tab\nJ=a b # c\n";
        assert_eq!(env_value(text, "A").as_deref(), Some("1"));
        assert_eq!(env_value(text, "B").as_deref(), Some("two words"));
        assert_eq!(env_value(text, "C").as_deref(), Some("x"));
        assert_eq!(env_value(text, "D").as_deref(), Some("plain"));
        assert_eq!(env_value(text, "E"), None);
        assert_eq!(env_value(text, "F").as_deref(), Some("a#b"));
        assert_eq!(env_value(text, "G"), None);
        assert_eq!(env_value(text, "H"), None);
        assert_eq!(env_value(text, "I").as_deref(), Some("x"));
        assert_eq!(env_value(text, "J").as_deref(), Some("a b"));
    }

    #[test]
    fn token_in_config_is_refused() {
        let path = Path::new("/x/config.toml");
        assert!(refuse_token_in_config(&None, path, "T").is_ok());
        assert!(refuse_token_in_config(&Some("  ".into()), path, "T").is_ok());
        let err = refuse_token_in_config(&Some("123:abc".into()), path, "T").unwrap_err().to_string();
        assert!(err.contains("/x/.env") && err.contains("T=..."), "{err}");
    }
}
