//! The pictures in a pull request's description, downloaded to go with its announcement. Only
//! from GitHub (over https), or from hosts named in `image_hosts`.

use anyhow::{bail, Result};
use openpres_botkit::log;
use std::time::Duration;

/// Telegram takes at most 10 pictures in an album.
pub const MAX_PICTURES: usize = 10;
/// Telegram takes photos up to 10 MB.
const MAX_BYTES: usize = 10 * 1024 * 1024;

/// Where GitHub keeps pictures: files in a repository, and pictures pasted into a description.
const GITHUB_HOSTS: [&str; 6] = [
    "raw.githubusercontent.com",
    "github.com",
    "user-images.githubusercontent.com",
    "private-user-images.githubusercontent.com",
    "objects.githubusercontent.com",
    "camo.githubusercontent.com",
];

pub struct Picture {
    pub name: String,
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

/// GitHub's hosts over https; the hosts in `extra` (`image_hosts`) over https or http.
pub fn allowed(url: &str, extra: &[String]) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else { return false };
    let Some(host) = url.host_str() else { return false };
    let extra = extra.iter().any(|h| h.eq_ignore_ascii_case(host));
    match url.scheme() {
        "https" => extra || GITHUB_HOSTS.contains(&host),
        "http" => extra,
        _ => false,
    }
}

/// The kind of picture, from its first bytes (None: not a picture).
fn kind(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG") {
        Some(("png", "image/png"))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("jpg", "image/jpeg"))
    } else if bytes.starts_with(b"GIF8") {
        Some(("gif", "image/gif"))
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("webp", "image/webp"))
    } else {
        None
    }
}

async fn fetch(http: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let response = http.get(url).send().await?.error_for_status()?;
    if response.content_length().is_some_and(|length| length as usize > MAX_BYTES) {
        bail!("bigger than 10 MB");
    }
    let bytes = response.bytes().await?;
    if bytes.len() > MAX_BYTES {
        bail!("bigger than 10 MB");
    }
    Ok(bytes.to_vec())
}

/// Downloads the allowed pictures (at most 10). One that can't be had is left out and logged.
pub async fn download(urls: &[String], extra: &[String]) -> Vec<Picture> {
    let Ok(http) = reqwest::Client::builder().timeout(Duration::from_secs(20)).build() else { return Vec::new() };
    let mut pictures = Vec::new();
    for url in urls.iter().filter(|url| allowed(url, extra)).take(MAX_PICTURES) {
        match fetch(&http, url).await {
            Ok(bytes) => match kind(&bytes) {
                Some((extension, mime)) => {
                    pictures.push(Picture { name: format!("picture{}.{extension}", pictures.len() + 1), mime, bytes });
                }
                None => log(&format!("{url} isn't a picture; left out")),
            },
            Err(e) => log(&format!("couldn't download {url}: {e}; left out")),
        }
    }
    pictures
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_from_github_or_named_hosts() {
        let none: Vec<String> = Vec::new();
        assert!(allowed("https://raw.githubusercontent.com/x/y/s/a.png", &none));
        assert!(allowed("https://github.com/user-attachments/assets/x", &none));
        assert!(!allowed("http://raw.githubusercontent.com/x/y/s/a.png", &none));
        assert!(!allowed("https://example.com/a.png", &none));
        assert!(!allowed("file:///etc/passwd", &none));
        let extra = vec!["127.0.0.1".to_string()];
        assert!(allowed("http://127.0.0.1:8000/img/a.png", &extra));
        assert!(!allowed("http://127.0.0.2/img/a.png", &extra));
    }

    #[test]
    fn kinds() {
        assert_eq!(kind(b"\x89PNG\r\n").map(|k| k.0), Some("png"));
        assert_eq!(kind(&[0xFF, 0xD8, 0xFF, 0xE0]).map(|k| k.0), Some("jpg"));
        assert_eq!(kind(b"<html>"), None);
    }
}
