//! What openpres-dev prints in a terminal (without --json).

use crate::model::*;

pub fn pr_line(pr: &PrInfo) -> String {
    let draft = if pr.draft { " (draft)" } else { "" };
    format!("{:<6} {} → {}  {}{draft}", pr.label(), pr.head, pr.base, pr.title)
}

pub fn prs(list: &PrList) -> String {
    let mut lines: Vec<String> = list.prs.iter().map(pr_line).collect();
    if lines.is_empty() {
        lines.push("No open pull requests.".into());
    }
    for e in &list.errors {
        lines.push(format!("❌ {}", e.error));
    }
    lines.join("\n")
}

pub fn pr(pr: &PrInfo) -> String {
    let state = if pr.merged {
        format!("merged{}", pr.merged_at.as_deref().map(|at| format!(" {at}")).unwrap_or_default())
    } else {
        pr.state.clone()
    };
    format!("{}\n{state}\n{}", pr_line(pr), pr.url)
}

/// "2026-11-24T19:55:00Z" → "24 Nov" (in this computer's time zone).
pub fn day(iso: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(iso)
        .map(|at| at.with_timezone(&chrono::Local).format("%-d %b").to_string())
        .unwrap_or_else(|_| iso.to_string())
}

pub fn overview(ov: &Overview) -> String {
    let mut parts = Vec::new();
    for o in &ov.repos {
        let mut lines = vec![format!("{} ({})", o.repo.topic(), o.url)];
        if let Some(error) = &o.error {
            lines.push(format!("  not reachable: {error}"));
            parts.push(lines.join("\n"));
            continue;
        }
        let mut releases = match &o.stable {
            Some(r) => format!("  stable {} ({})", r.tag, day(&r.published_at)),
            None => "  no stable release yet".into(),
        };
        if let Some(beta) = o.newer_beta() {
            releases += &format!(" · beta {} ({})", beta.tag, day(&beta.published_at));
        }
        lines.push(releases);
        let ahead = match o.ahead {
            None => "  develop: ?".to_string(),
            Some(0) => "  develop: nothing new since the last release".to_string(),
            Some(n) => format!("  develop: {n} commit{} not released yet", if n == 1 { "" } else { "s" }),
        };
        let checks = match &o.checks {
            None => String::new(),
            Some(c) if c.running() => " · checks running".into(),
            Some(c) if c.passed() => " · checks passing".into(),
            Some(c) => format!(" · checks failed ({})", c.url),
        };
        lines.push(ahead + &checks);
        if o.open.is_empty() {
            lines.push("  open pull requests: none".into());
        } else {
            lines.push(format!("  open pull requests ({}):", o.open.len()));
            lines.extend(o.open.iter().map(|pr| format!("    {}", pr_line(pr))));
        }
        lines.push(format!("  merged in the last 7 days: {}", o.merged_week));
        parts.push(lines.join("\n"));
    }
    parts.join("\n\n")
}
