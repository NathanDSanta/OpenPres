//! How things look on Telegram (HTML): pull requests, their buttons, the overview, the help.

use openpres_botkit::{day, html, Overview, PrInfo, RepoId};
use serde_json::{json, Value};

fn link(text: &str, url: &str) -> String {
    format!("<a href=\"{}\">{}</a>", html(url).replace('"', "&quot;"), html(text))
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        text.chars().take(max - 1).collect::<String>() + "…"
    }
}

/// A pull request: its number and title, where it goes, and its link.
pub fn describe(pr: &PrInfo) -> String {
    format!("{}\n{}", heading(pr), html(&pr.url))
}

/// Its number and title, and where it goes.
fn heading(pr: &PrInfo) -> String {
    let route = if pr.is_release() {
        "develop → main (merging it publishes a stable release)".to_string()
    } else {
        format!("{} → {}", pr.head, pr.base)
    };
    let repo = match pr.repo {
        RepoId::Server => String::new(),
        other => format!(" ({})", other.name()),
    };
    let draft = if pr.draft { " · draft" } else { "" };
    format!("<b>{}</b> {}\n{}{repo}{draft}", html(&pr.label()), html(&pr.title), html(&route))
}

/// The message for a new pull request, with the first paragraph of its description.
/// `more_pictures`: pictures in its description that aren't shown above it.
pub fn announcement(pr: &PrInfo, more_pictures: usize) -> String {
    let mut lines = vec!["🆕 New pull request".to_string(), heading(pr)];
    if let Some(summary) = &pr.summary {
        lines.push(String::new());
        lines.push(html(summary));
        lines.push(String::new());
    }
    if more_pictures > 0 {
        lines.push(format!("📷 {more_pictures} more picture{} in the pull request", if more_pictures == 1 { "" } else { "s" }));
    }
    lines.push(html(&pr.url));
    lines.join("\n")
}

/// The caption of a pull request's pictures.
pub fn pictures_caption(pr: &PrInfo) -> String {
    format!("📷 <b>{}</b> {}", html(&pr.label()), html(&cut(&pr.title, 200)))
}

/// "2026-12-01T16:44:00Z" → "1 Dec, 17:44" (this computer's time zone).
fn when(iso: &str) -> Option<String> {
    let at = chrono::DateTime::parse_from_rfc3339(iso).ok()?;
    Some(at.with_timezone(&chrono::Local).format("%-d %b, %H:%M").to_string())
}

/// The first line of a pull request's messages once it's done.
pub fn status(pr: &PrInfo) -> String {
    if pr.merged {
        let at = pr.merged_at.as_deref().and_then(when).map(|at| format!(" · {at}")).unwrap_or_default();
        format!("✅ <b>Merged</b> into {}{at}", html(&pr.base))
    } else {
        "✖️ <b>Closed</b> without merging".to_string()
    }
}

/// A message about a pull request that's done: the status takes the place of "New pull
/// request" (or goes on top). The message loses its button when it's edited to this.
pub fn finished(text: &str, pr: &PrInfo) -> String {
    let body = text.strip_prefix("🆕 New pull request\n").unwrap_or(text);
    format!("{}\n{body}", status(pr))
}

/// The button's data: "merge:97" for the server, "merge:OpenPres-M:4" for the others (as the
/// old bot made them, so its buttons keep working).
pub fn merge_data(repo: RepoId, number: u64) -> String {
    match repo {
        RepoId::Server => format!("merge:{number}"),
        other => format!("merge:{}:{number}", other.name()),
    }
}

pub fn parse_merge_data(data: &str) -> Option<(RepoId, u64)> {
    let rest = data.strip_prefix("merge:")?;
    let (repo, number) = match rest.rsplit_once(':') {
        Some((name, number)) => (RepoId::parse(name)?, number),
        None => (RepoId::Server, rest),
    };
    Some((repo, number.parse().ok()?))
}

pub fn merge_button(repo: RepoId, number: u64) -> Value {
    json!({ "inline_keyboard": [[{ "text": format!("✅ Merge {}", repo.label(number)), "callback_data": merge_data(repo, number) }]] })
}

/// /release asks first: one button, or one per repository.
pub fn release_buttons(repos: &[RepoId]) -> Value {
    let row: Vec<Value> = repos
        .iter()
        .map(|repo| {
            let text = match repos {
                [_] => format!("🚀 Release {}", repo.product()),
                _ => match repo {
                    RepoId::Server => "Server".to_string(),
                    other => other.key().to_string(),
                },
            };
            json!({ "text": text, "callback_data": format!("release:{}", repo.key()) })
        })
        .collect();
    json!({ "inline_keyboard": [row] })
}

/// Where every repository stands.
pub fn overview(ov: &Overview) -> String {
    let today = chrono::Local::now().format("%-d %b");
    let mut parts = vec![format!("📊 <b>OpenPres overview</b> · {today}")];
    for o in &ov.repos {
        let mut lines = vec![format!("<b>{}</b> · {}", html(o.repo.topic()), link(o.repo.name(), &o.url))];
        if let Some(error) = &o.error {
            lines.push(format!("Not reachable ({})", html(error)));
            parts.push(lines.join("\n"));
            continue;
        }
        let mut releases = match &o.stable {
            Some(r) => format!("Stable {} ({})", link(&r.tag, &r.url), day(&r.published_at)),
            None => "No stable release yet".to_string(),
        };
        if let Some(beta) = o.newer_beta() {
            releases += &format!(" · beta {} ({})", link(&beta.tag, &beta.url), day(&beta.published_at));
        }
        lines.push(releases);
        let checks = match &o.checks {
            None => String::new(),
            Some(c) if c.running() => " · checks ⏳ running".to_string(),
            Some(c) if c.passed() => " · checks ✅".to_string(),
            Some(c) => format!(" · checks ❌ {}", link("failed", &c.url)),
        };
        let ahead = match o.ahead {
            None => "develop: ?".to_string(),
            Some(0) => "develop: nothing new since the last release".to_string(),
            Some(n) => format!("develop: {n} commit{} not released yet", if n == 1 { "" } else { "s" }),
        };
        lines.push(ahead + &checks);
        if o.open.is_empty() {
            lines.push("Open pull requests: none".into());
        } else {
            lines.push(format!("Open pull requests ({}):", o.open.len()));
            for pr in o.open.iter().take(5) {
                let draft = if pr.draft { " (draft)" } else { "" };
                lines.push(format!("• {} {}{draft}", link(&pr.label(), &pr.url), html(&cut(&pr.title, 70))));
            }
            if o.open.len() > 5 {
                lines.push(format!("• …and {} more", o.open.len() - 5));
            }
        }
        lines.push(format!("Merged in the last 7 days: {}", o.merged_week));
        parts.push(lines.join("\n"));
    }
    parts.join("\n\n")
}

pub const HELP: &str = "Commands (type / to see them). In a repository's topic they act on that repository; in General add M, V, SD or T (nothing = the server):
/prs: the open pull requests, each with a Merge button
/merge 33 (/merge M 4 in General): merge a pull request. /merge on its own: pick from the list
/mergeall (or merge all): merge every open pull request into develop, oldest first. In a topic only that repository's; in General all of them. Not the ones into main
/release: a stable release (develop into main, X.Y+1.0), after a button. /release M releases the Manager at once
/hotfix 12 (/hotfix M 12 in General): merge hotfix pull request #12 into main (X.Y.Z+1); a beta with the fix follows
/overview: where every repository stands, sent to General
/settopic M: make the topic you send it in the Manager's (M, V, SD, T or server)";

/// The "/" menu.
pub fn commands() -> Value {
    json!([
        { "command": "prs", "description": "Open pull requests (in a topic: that repository's)" },
        { "command": "merge", "description": "Merge one: /merge 33 (in General: /merge M 4), or pick" },
        { "command": "mergeall", "description": "Merge every open pull request into develop" },
        { "command": "release", "description": "Stable release (develop into main): asks first" },
        { "command": "hotfix", "description": "Merge a hotfix into main: /hotfix 12" },
        { "command": "overview", "description": "Where every repository stands, sent to General" },
        { "command": "settopic", "description": "Make this topic a repository's: /settopic M" },
        { "command": "help", "description": "What the bot can do" },
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_data_round_trips() {
        for (repo, number) in [(RepoId::Server, 97), (RepoId::M, 4), (RepoId::SD, 1234)] {
            let data = merge_data(repo, number);
            assert!(data.len() <= 64, "{data}");
            assert_eq!(parse_merge_data(&data), Some((repo, number)));
        }
        assert_eq!(parse_merge_data("merge:OpenPres-X:1"), None);
        assert_eq!(parse_merge_data("release:M"), None);
    }

    #[test]
    fn finished_messages() {
        let mut pr = PrInfo {
            repo: RepoId::M,
            number: 4,
            title: "t".into(),
            url: "u".into(),
            base: "develop".into(),
            head: "feature/x".into(),
            draft: false,
            state: "closed".into(),
            merged: true,
            merged_at: Some("2026-12-01T16:44:00Z".into()),
            labels: vec![],
            summary: None,
            images: vec![],
        };
        let done = finished("🆕 New pull request\n<b>M#4</b> t", &pr);
        assert!(done.starts_with("✅ <b>Merged</b> into develop · 1 Dec, "), "{done}");
        assert!(done.ends_with("\n<b>M#4</b> t"), "{done}");
        assert!(finished("<b>M#4</b> t", &pr).ends_with("\n<b>M#4</b> t"));
        pr.merged = false;
        pr.merged_at = None;
        assert_eq!(finished("<b>M#4</b> t", &pr), "✖️ <b>Closed</b> without merging\n<b>M#4</b> t");
    }

    #[test]
    fn a_pull_request_is_escaped() {
        let pr = PrInfo {
            repo: RepoId::M,
            number: 4,
            title: "a <b> & c".into(),
            url: "https://github.com/x/y/pull/4".into(),
            base: "develop".into(),
            head: "feature/x".into(),
            draft: false,
            state: "open".into(),
            merged: false,
            merged_at: None,
            labels: vec![],
            summary: Some("Why <it> matters".into()),
            images: vec![],
        };
        let text = describe(&pr);
        assert!(text.starts_with("<b>M#4</b> a &lt;b&gt; &amp; c\nfeature/x → develop (OpenPres-M)\n"), "{text}");
        let announced = announcement(&pr, 2);
        assert!(announced.contains("(OpenPres-M)\n\nWhy &lt;it&gt; matters\n\n📷 2 more pictures in the pull request\nhttps://"), "{announced}");
        assert!(finished(&announced, &PrInfo { merged: true, ..pr.clone() }).contains("Why &lt;it&gt; matters"));
    }
}
