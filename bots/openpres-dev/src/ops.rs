//! What openpres-dev does: list, merge, release, hotfix, overview, label. Each returns what
//! `--json` prints; the messages are the same in a terminal and in the bots.

use crate::github::GitHub;
use crate::model::*;
use crate::repos::RepoId;
use anyhow::{bail, Result};
use reqwest::Method;
use serde_json::{json, Value};

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// A pull request from GitHub's JSON (a list entry or a single pull request).
pub fn pr_info(repo: RepoId, v: &Value) -> PrInfo {
    PrInfo {
        repo,
        number: v["number"].as_u64().unwrap_or(0),
        title: text(v, "title"),
        url: text(v, "html_url"),
        base: v["base"]["ref"].as_str().unwrap_or("").to_string(),
        head: v["head"]["ref"].as_str().unwrap_or("").to_string(),
        draft: v["draft"].as_bool().unwrap_or(false),
        state: text(v, "state"),
        // Lists don't say "merged", only "merged_at".
        merged: v["merged"].as_bool().unwrap_or(false) || v["merged_at"].is_string(),
        merged_at: v["merged_at"].as_str().map(str::to_string),
        labels: v["labels"]
            .as_array()
            .map(|labels| labels.iter().filter_map(|l| l["name"].as_str().map(str::to_string)).collect())
            .unwrap_or_default(),
        summary: v["body"].as_str().and_then(summary_of),
        images: v["body"].as_str().map(images_of).unwrap_or_default(),
    }
}

/// The first paragraph of a pull request's description, as plain text (at most 400
/// characters): headings, pictures, tables and code are skipped.
pub fn summary_of(body: &str) -> Option<String> {
    let body = without_comments(&body.replace("\r\n", "\n"));
    let mut in_code = false;
    for paragraph in body.split("\n\n") {
        let p = paragraph.trim();
        if p.starts_with("```") {
            // A code block (it may go on over blank lines): skip it.
            in_code = !in_code && p.matches("```").count() < 2;
            continue;
        }
        if in_code {
            in_code = !p.contains("```");
            continue;
        }
        if p.is_empty() || p.starts_with('#') || p.starts_with("![") || p.starts_with("<img") || p.starts_with('|') || p.starts_with("---") {
            continue;
        }
        let text = plain(p);
        if text.is_empty() {
            continue;
        }
        return Some(if text.chars().count() > 400 { text.chars().take(399).collect::<String>().trim_end().to_string() + "…" } else { text });
    }
    None
}

fn without_comments(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        rest = match rest[start..].find("-->") {
            Some(end) => &rest[start + end + 3..],
            None => "",
        };
    }
    out.push_str(rest);
    out
}

/// Markdown → plain text, on one line: links keep their text, pictures go, emphasis and code
/// marks go.
fn plain(markdown: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = markdown.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let rest: String = chars[i..].iter().collect();
        if c == '!' && rest.starts_with("![") {
            // A picture: skip it whole.
            if let Some(end) = rest.find(')') {
                i += rest[..=end].chars().count();
                continue;
            }
        }
        if c == '[' {
            if let (Some(close), Some(open)) = (rest.find("]("), rest.find(')')) {
                if close < open {
                    out.push_str(&rest[1..close]);
                    i += rest[..=open].chars().count();
                    continue;
                }
            }
        }
        if matches!(c, '*' | '`') || (c == '_' && rest.starts_with("__")) {
            i += 1;
            continue;
        }
        out.push(if c == '\n' { ' ' } else { c });
        i += 1;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The pictures a description shows: `![…](address)` and `<img src="address">`, absolute
/// addresses only, each once, in order.
pub fn images_of(body: &str) -> Vec<String> {
    let mut found: Vec<(usize, String)> = Vec::new();
    let mut from = 0;
    while let Some(at) = body[from..].find("![") {
        let start = from + at;
        let rest = &body[start..];
        if let (Some(open), Some(close)) = (rest.find("]("), rest.find(')')) {
            if open < close {
                let target = rest[open + 2..close].split_whitespace().next().unwrap_or("");
                found.push((start, target.to_string()));
            }
        }
        from = start + 2;
    }
    let lower = body.to_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find("<img") {
        let start = from + at;
        let tag_end = lower[start..].find('>').map(|e| start + e).unwrap_or(lower.len());
        if let Some(src) = lower[start..tag_end].find("src=") {
            let value_start = start + src + 4;
            let quote = body[value_start..].chars().next().unwrap_or(' ');
            let value: String = if quote == '"' || quote == '\'' {
                body[value_start + 1..].chars().take_while(|c| *c != quote).collect()
            } else {
                body[value_start..].chars().take_while(|c| !c.is_whitespace() && *c != '>').collect()
            };
            found.push((start, value));
        }
        from = start + 4;
    }
    found.sort_by_key(|(at, _)| *at);
    let mut images: Vec<String> = Vec::new();
    for (_, url) in found {
        if (url.starts_with("https://") || url.starts_with("http://")) && !images.contains(&url) {
            images.push(url);
        }
    }
    images
}

/// " in OpenPres-M" (nothing for the server).
fn in_repo(repo: RepoId) -> String {
    match repo {
        RepoId::Server => String::new(),
        other => format!(" in {}", other.name()),
    }
}

/// The branches pull requests go into: develop, main (stable releases and hotfixes), gh-pages
/// (the website) and `<component>/develop`. Any other base is another pull request's branch:
/// a stacked one.
pub fn merges_into(base: &str) -> bool {
    matches!(base, "main" | "develop" | "gh-pages")
        || base.strip_suffix("/develop").is_some_and(|component| {
            !component.is_empty() && component.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
}

pub async fn open_pulls(gh: &GitHub, repo: RepoId) -> Result<Vec<PrInfo>> {
    let res = gh.get(repo, "/pulls?state=open&per_page=100").await?;
    if !res.ok() {
        bail!("{}: {}", repo.name(), res.message());
    }
    Ok(res.json.as_array().map(|list| list.iter().map(|v| pr_info(repo, v)).collect()).unwrap_or_default())
}

/// `prs`: the open pull requests of these repositories, oldest first in each.
pub async fn prs(gh: &GitHub, repos: &[RepoId]) -> PrList {
    let answers = futures::future::join_all(repos.iter().map(|&repo| async move { (repo, open_pulls(gh, repo).await) })).await;
    let mut list = PrList::default();
    for (repo, answer) in answers {
        match answer {
            Ok(mut prs) => {
                prs.sort_by_key(|pr| pr.number);
                list.prs.extend(prs);
            }
            Err(e) => list.errors.push(RepoError { repo, error: e.to_string() }),
        }
    }
    list
}

/// `pr`: one pull request, as it is now.
pub async fn pr(gh: &GitHub, repo: RepoId, number: u64) -> Result<PrInfo> {
    let res = gh.get(repo, &format!("/pulls/{number}")).await?;
    if !res.ok() {
        bail!("{}: no such pull request{} ({})", repo.label(number), in_repo(repo), res.message());
    }
    Ok(pr_info(repo, &res.json))
}

/// `merge`: merges a pull request with a merge commit, the same as GitHub's button.
pub async fn merge(gh: &GitHub, repo: RepoId, number: u64, commit_title: Option<&str>) -> Result<Outcome> {
    let label = repo.label(number);
    let res = gh.get(repo, &format!("/pulls/{number}")).await?;
    if !res.ok() {
        return Ok(Outcome::fail(format!("❌ {label}: no such pull request{}.", in_repo(repo)), None));
    }
    let v = res.json;
    let mut info = pr_info(repo, &v);
    if info.merged {
        return Ok(Outcome::fail(format!("ℹ️ {label} was already merged."), Some(info)));
    }
    if info.state != "open" {
        return Ok(Outcome::fail(format!("ℹ️ {label} is closed."), Some(info)));
    }
    if info.draft {
        return Ok(Outcome::fail(format!("❌ {label} is a draft. Mark it ready for review first."), Some(info)));
    }
    if !merges_into(&info.base) {
        let text = format!(
            "❌ {label} is stacked on {}. Merge that pull request first; GitHub then moves {label} onto the branch it went into.",
            info.base
        );
        return Ok(Outcome::fail(text, Some(info)));
    }
    let mut body = json!({ "merge_method": "merge", "sha": v["head"]["sha"] });
    if let Some(title) = commit_title {
        body["commit_title"] = json!(title);
    }
    let done = gh.call(Method::PUT, repo, &format!("/pulls/{number}/merge"), Some(&body)).await?;
    if done.ok() {
        info.merged = true;
        info.state = "closed".into();
        info.merged_at = Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        let mut text = format!("✅ Merged {label} into {}: {}", info.base, info.title);
        if info.base == "main" {
            text += &format!("\n🚀 {}'s release is being built now.", capitalized(repo.product()));
        }
        return Ok(Outcome { ok: true, merged: true, text, pr: Some(info) });
    }
    let mut why = done.message();
    if done.status == 405 && v["mergeable"].as_bool() == Some(false) {
        why = "it has conflicts with its base branch".into();
    } else if done.status == 409 {
        why = "it changed while merging; try again".into();
    } else if why.to_lowercase().contains("status check") || why.to_lowercase().contains("expected") {
        why = format!("the required checks haven't passed yet ({why})");
    }
    let text = format!("❌ Couldn't merge {label}: {why}.\n{}", info.url);
    Ok(Outcome::fail(text, Some(info)))
}

/// "the Stream Deck plugin" → "The Stream Deck plugin", at the start of a sentence.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// `merge-all`: every open pull request into develop (or gh-pages), oldest first. Not the
/// ones into main: those are releases and hotfixes.
pub async fn merge_all(gh: &GitHub, repos: &[RepoId]) -> Result<MergeAll> {
    let mut results = Vec::new();
    let mut left = Vec::new();
    let mut lines = Vec::new();
    for &repo in repos {
        let mut open = match open_pulls(gh, repo).await {
            Ok(open) => open,
            Err(e) => {
                lines.push(format!("❌ {e}"));
                continue;
            }
        };
        open.retain(|pr| !pr.draft);
        open.sort_by_key(|pr| pr.number);
        for pr in open {
            if pr.base == "main" {
                left.push(pr.label());
                continue;
            }
            let outcome = merge(gh, repo, pr.number, None).await?;
            lines.push(outcome.text.clone());
            results.push(outcome);
        }
    }
    if !left.is_empty() {
        lines.push(format!("Left alone (into main, so a release or a hotfix): {}.", left.join(", ")));
    }
    let text = if lines.is_empty() {
        match repos {
            [one] => format!("ℹ️ No open pull requests in {}.", one.product()),
            _ => "ℹ️ No open pull requests.".to_string(),
        }
    } else {
        lines.join("\n")
    };
    Ok(MergeAll { results, left, text })
}

/// "v0.6.0" or "v0.6.0.2-beta" → [0, 6, 0] (a beta counts as the stable it builds on).
pub fn parse_version(tag: &str) -> Option<[u64; 3]> {
    let parts: Vec<&str> = tag.strip_prefix('v')?.split('.').collect();
    let number = |part: &str| -> Option<u64> {
        (!part.is_empty() && part.chars().all(|c| c.is_ascii_digit())).then(|| part.parse().ok()).flatten()
    };
    match parts.as_slice() {
        [x, y, z] => Some([number(x)?, number(y)?, number(z)?]),
        [x, y, z, beta] => {
            number(beta.strip_suffix("-beta")?)?;
            Some([number(x)?, number(y)?, number(z)?])
        }
        _ => None,
    }
}

/// The newest stable version among the tags (betas count as the stable they build on).
pub async fn newest_stable(gh: &GitHub, repo: RepoId) -> Result<Option<[u64; 3]>> {
    let res = gh.get(repo, "/tags?per_page=100").await?;
    let tags = res.json.as_array().cloned().unwrap_or_default();
    Ok(tags.iter().filter_map(|t| t["name"].as_str().and_then(parse_version)).max())
}

/// `release`: develop goes into main through a pull request that's opened and merged right
/// away; the repository's release.yaml then builds and publishes X.Y+1.0 from main.
pub async fn release(gh: &GitHub, repo: RepoId) -> Result<Outcome> {
    let product = capitalized(repo.product());
    let cmp = gh.get(repo, "/compare/main...develop").await?;
    if !cmp.ok() {
        return Ok(Outcome::fail(format!("❌ {product}: couldn't compare develop with main ({}).", cmp.message()), None));
    }
    if cmp.json["ahead_by"].as_u64().unwrap_or(0) == 0 {
        return Ok(Outcome::fail(format!("ℹ️ {product}: develop has nothing that main doesn't, so there's nothing to release."), None));
    }
    // develop's checks have to be green.
    if let Some(sha) = cmp.json["commits"].as_array().and_then(|c| c.last()).and_then(|c| c["sha"].as_str()) {
        let runs = gh.get(repo, &format!("/actions/runs?head_sha={sha}&per_page=50")).await?;
        let checks: Vec<&Value> = runs.json["workflow_runs"]
            .as_array()
            .map(|runs| runs.iter().filter(|w| w["name"] == "Checks").collect())
            .unwrap_or_default();
        if checks.iter().any(|w| w["status"] != "completed") {
            return Ok(Outcome::fail(format!("⏳ {product}: develop's checks are still running. Try again when they're done."), None));
        }
        if let Some(failed) = checks.iter().find(|w| w["conclusion"] != "success") {
            let url = text(failed, "html_url");
            return Ok(Outcome::fail(format!("❌ {product}: develop's checks failed, so it isn't released.\n{url}"), None));
        }
    }
    let next = newest_stable(gh, repo).await?.map(|[x, y, _]| format!("{x}.{}.0", y + 1));
    let title = match &next {
        Some(version) => format!("Release v{version}"),
        None => "Release".to_string(),
    };
    let existing = gh.get(repo, &format!("/pulls?state=open&base=main&head={}:develop", gh.owner)).await?;
    let number = match existing.json.as_array().and_then(|list| list.first()).and_then(|pr| pr["number"].as_u64()) {
        Some(number) => number,
        None => {
            let body = json!({
                "title": title,
                "head": "develop",
                "base": "main",
                "body": "Asked for with /release. Merging it publishes the stable release (docs/RELEASING.md).",
            });
            let opened = gh.call(Method::POST, repo, "/pulls", Some(&body)).await?;
            match opened.json["number"].as_u64() {
                Some(number) if opened.ok() => number,
                _ => return Ok(Outcome::fail(format!("❌ {product}: couldn't open the release pull request ({}).", opened.message()), None)),
            }
        }
    };
    let merged = merge(gh, repo, number, Some(&title)).await?;
    if !merged.merged {
        return Ok(merged);
    }
    let version = next.map(|v| format!(" {v}")).unwrap_or_default();
    let text = format!(
        "🚀 {product}{version}: develop went into main ({}). The release is being built and is out in about 15 minutes.\n{}/actions/workflows/release.yaml",
        repo.label(number),
        gh.repo_url(repo)
    );
    Ok(Outcome { text, ..merged })
}

/// `hotfix`: hotfix pull request N goes into main; release.yaml publishes X.Y.Z+1, brings it
/// into develop and publishes a beta with it.
pub async fn hotfix(gh: &GitHub, repo: RepoId, number: u64) -> Result<Outcome> {
    let label = repo.label(number);
    let res = gh.get(repo, &format!("/pulls/{number}")).await?;
    if !res.ok() {
        return Ok(Outcome::fail(format!("❌ {label}: no such pull request{}.", in_repo(repo)), None));
    }
    let info = pr_info(repo, &res.json);
    if info.state == "open" && (info.base != "main" || !info.head.starts_with("hotfix/")) {
        let text = format!(
            "❌ {label} isn't a hotfix: a hotfix is a hotfix/… branch into main (this one is {} → {}).",
            info.head, info.base
        );
        return Ok(Outcome::fail(text, Some(info)));
    }
    let merged = merge(gh, repo, number, None).await?;
    if !merged.merged {
        return Ok(merged);
    }
    let text = format!(
        "🩹 {}: hotfix {label} is in main. The fixed release is being built, then the fix goes into develop and a beta with it follows.",
        capitalized(repo.product())
    );
    Ok(Outcome { text, ..merged })
}

fn release_of(v: &Value) -> Release {
    Release { tag: text(v, "tag_name"), url: text(v, "html_url"), published_at: text(v, "published_at") }
}

/// Where one repository stands: releases, what develop has that isn't released, develop's
/// checks, the open pull requests and what was merged in the last 7 days.
pub async fn repo_overview(gh: &GitHub, repo: RepoId) -> RepoOverview {
    let (releases, cmp, runs, open, closed) = tokio::join!(
        gh.get(repo, "/releases?per_page=30"),
        gh.get(repo, "/compare/main...develop"),
        gh.get(repo, "/actions/runs?branch=develop&per_page=30"),
        open_pulls(gh, repo),
        gh.get(repo, "/pulls?state=closed&sort=updated&direction=desc&per_page=50"),
    );
    let mut overview = RepoOverview {
        repo,
        url: gh.repo_url(repo),
        error: None,
        stable: None,
        beta: None,
        ahead: None,
        checks: None,
        open: Vec::new(),
        merged_week: 0,
    };
    let (releases, cmp) = match (releases, cmp) {
        (Ok(releases), Ok(cmp)) => (releases, cmp),
        (Err(e), _) | (_, Err(e)) => {
            overview.error = Some(e.to_string());
            return overview;
        }
    };
    if releases.status == 404 && cmp.status == 404 {
        overview.error = Some("not found: does the token include this repository?".into());
        return overview;
    }
    let published: Vec<&Value> =
        releases.json.as_array().map(|list| list.iter().filter(|r| r["draft"] != true).collect()).unwrap_or_default();
    overview.stable = published.iter().find(|r| r["prerelease"] != true).map(|r| release_of(r));
    overview.beta = published.iter().find(|r| r["prerelease"] == true).map(|r| release_of(r));
    overview.ahead = cmp.ok().then(|| cmp.json["ahead_by"].as_u64()).flatten();
    if let Ok(runs) = runs {
        overview.checks = runs.json["workflow_runs"].as_array().and_then(|runs| runs.iter().find(|w| w["name"] == "Checks")).map(|w| Checks {
            status: text(w, "status"),
            conclusion: w["conclusion"].as_str().map(str::to_string),
            url: text(w, "html_url"),
        });
    }
    if let Ok(mut open) = open {
        open.sort_by_key(|pr| pr.number);
        overview.open = open;
    }
    if let Ok(closed) = closed {
        let week_ago = chrono::Utc::now() - chrono::Duration::days(7);
        overview.merged_week = closed
            .json
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|pr| pr["merged_at"].as_str())
                    .filter_map(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                    .filter(|at| *at > week_ago)
                    .count() as u64
            })
            .unwrap_or(0);
    }
    overview
}

/// `overview`: where these repositories stand.
pub async fn overview(gh: &GitHub, repos: &[RepoId]) -> Overview {
    Overview { repos: futures::future::join_all(repos.iter().map(|&repo| repo_overview(gh, repo))).await }
}

/// `label`: adds a label to a pull request (making the label first if the repository has none).
pub async fn label(gh: &GitHub, repo: RepoId, number: u64, name: &str) -> Result<()> {
    // It's fine if the label already exists.
    let make = json!({ "name": name, "color": "2aabee", "description": "Sent to Telegram by the bot" });
    gh.call(Method::POST, repo, "/labels", Some(&make)).await?;
    let res = gh.call(Method::POST, repo, &format!("/issues/{number}/labels"), Some(&json!({ "labels": [name] }))).await?;
    if !res.ok() {
        bail!("couldn't label {}: {}", repo.label(number), res.message());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bases_that_can_be_merged() {
        for base in ["main", "develop", "gh-pages", "streamdeck/develop", "android/develop"] {
            assert!(merges_into(base), "{base}");
        }
        for base in ["feature/x", "/develop", "Android/develop", "develop2", "hotfix/y"] {
            assert!(!merges_into(base), "{base}");
        }
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("v0.6.0"), Some([0, 6, 0]));
        assert_eq!(parse_version("v0.6.0.2-beta"), Some([0, 6, 0]));
        assert_eq!(parse_version("v0.0.0.3-beta"), Some([0, 0, 0]));
        assert_eq!(parse_version("0.6.0"), None);
        assert_eq!(parse_version("v0.6"), None);
        assert_eq!(parse_version("v0.6.0-rc1"), None);
        assert_eq!(parse_version("v0.6.0.x-beta"), None);
        assert_eq!(parse_version("v+1.2.3"), None);
    }

    #[test]
    fn a_list_entry_counts_as_merged_when_it_has_a_date() {
        let v = json!({ "number": 4, "title": "t", "html_url": "u", "state": "closed", "merged_at": "2026-12-01T10:00:00Z",
                         "base": { "ref": "develop" }, "head": { "ref": "feature/x" }, "labels": [{ "name": "telegram-announced" }] });
        let pr = pr_info(RepoId::M, &v);
        assert!(pr.merged);
        assert_eq!(pr.label(), "M#4");
        assert_eq!(pr.labels, vec!["telegram-announced".to_string()]);
    }

    #[test]
    fn a_description_s_first_paragraph() {
        let body = "<!-- a template note -->\n## Why\n\nThe import named it **\"Sung order\"**; now it's `main`, as [you chose](https://x).\nSecond line.\n\n## What changed\n\n- a";
        assert_eq!(summary_of(body).as_deref(), Some("The import named it \"Sung order\"; now it's main, as you chose. Second line."));
        assert_eq!(summary_of("## Why\n\n![shot](https://x/a.png)\n\n```\ncode\n```\n\nText after."), Some("Text after.".into()));
        assert_eq!(summary_of("```\na\n\nb\n```\n\nReal."), Some("Real.".into()));
        assert_eq!(summary_of("## Only a heading"), None);
        assert_eq!(summary_of(&"word ".repeat(200)).unwrap().chars().count(), 400);
    }

    #[test]
    fn a_description_s_pictures() {
        let body = "Before ![a](https://raw.githubusercontent.com/x/y/s/a.png) and <img width=\"300\" src=\"https://github.com/user-attachments/assets/b\">\n\
                    ![again](https://raw.githubusercontent.com/x/y/s/a.png \"title\") ![relative](docs/c.png) ![c](http://127.0.0.1:1/img/c.png)";
        assert_eq!(
            images_of(body),
            ["https://raw.githubusercontent.com/x/y/s/a.png", "https://github.com/user-attachments/assets/b", "http://127.0.0.1:1/img/c.png"]
        );
        assert!(images_of("no pictures").is_empty());
    }

    #[test]
    fn capitals() {
        assert_eq!(capitalized("the Stream Deck plugin"), "The Stream Deck plugin");
        assert_eq!(capitalized("OpenPres Manager"), "OpenPres Manager");
    }
}
