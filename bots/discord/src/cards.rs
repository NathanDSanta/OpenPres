//! The /overview message: a summary card, a card per repository (coloured by how it's
//! doing), Discord timestamps that show in the reader's time zone, a Refresh button and a link
//! button to each repository.

use openpres_botkit::{Overview, RepoOverview};
use serenity::all::{
    ButtonStyle, CreateActionRow, CreateButton, CreateEmbed, CreateEmbedAuthor, CreateEmbedFooter, ReactionType, Timestamp,
};

const OK: u32 = 0x3ba55d;
const RUNNING: u32 = 0xfaa61a;
const FAILED: u32 = 0xed4245;
const UNREACHABLE: u32 = 0x747f8d;
const BRAND: u32 = 0x8f7cff;

/// Escapes what Discord would read as Markdown in a title.
fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '*' | '_' | '~' | '`' | '|' | '[' | ']' | '<' | '>') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn link(text: &str, url: &str) -> String {
    format!("[{}]({url})", text.replace(['[', ']'], ""))
}

/// "2 hours ago", in the reader's language and time zone.
fn ago(iso: &str) -> String {
    match chrono::DateTime::parse_from_rfc3339(iso) {
        Ok(at) => format!("<t:{}:R>", at.timestamp()),
        Err(_) => iso.to_string(),
    }
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        text.chars().take(max - 1).collect::<String>() + "…"
    }
}

/// The custom ids of the Refresh buttons: "overview", or "overview:M" for one repository.
pub fn is_refresh(custom_id: &str) -> bool {
    custom_id == "overview" || custom_id.strip_prefix("overview:").is_some_and(|key| openpres_botkit::RepoId::parse(key).is_some())
}

fn state_color(o: &RepoOverview) -> u32 {
    match &o.checks {
        _ if o.error.is_some() => UNREACHABLE,
        Some(c) if c.running() => RUNNING,
        Some(c) if !c.passed() => FAILED,
        _ => OK,
    }
}

/// One repository's card, listing up to `prs` open pull requests.
pub fn repo_card(o: &RepoOverview, prs: usize) -> CreateEmbed {
    let card = CreateEmbed::new().title(format!("{}  {}", o.repo.icon(), o.repo.topic())).url(&o.url).color(state_color(o));
    if let Some(error) = &o.error {
        return card.description(format!("Not reachable: {}", esc(error)));
    }
    let stable = match &o.stable {
        Some(r) => format!("{}\n{}", link(&r.tag, &r.url), ago(&r.published_at)),
        None => "none yet".into(),
    };
    let beta = match o.newer_beta() {
        Some(r) => format!("{}\n{}", link(&r.tag, &r.url), ago(&r.published_at)),
        None => "—".into(),
    };
    let ahead = match o.ahead {
        None => "?".to_string(),
        Some(0) => "all released".to_string(),
        Some(n) => format!("**{n}** commit{} to release", if n == 1 { "" } else { "s" }),
    };
    let checks = match &o.checks {
        None => "—".to_string(),
        Some(c) if c.running() => format!("⏳ {}", link("running", &c.url)),
        Some(c) if c.passed() => format!("✅ {}", link("passing", &c.url)),
        Some(c) => format!("❌ {}", link("failed", &c.url)),
    };
    let mut list: Vec<String> = o
        .open
        .iter()
        .take(prs)
        .map(|pr| format!("{} {}{}", link(&pr.label(), &pr.url), esc(&cut(&pr.title, 80)), if pr.draft { " *(draft)*" } else { "" }))
        .collect();
    if o.open.len() > prs {
        list.push(format!("…and {} more", o.open.len() - prs));
    }
    let list = if list.is_empty() { "None 🎉".to_string() } else { cut(&list.join("\n"), 1024) };
    card.field("Stable", stable, true)
        .field("Beta", beta, true)
        .field("develop", format!("{ahead}\nchecks {checks}"), true)
        .field(format!("Open pull requests · {}", o.open.len()), list, false)
        .footer(CreateEmbedFooter::new(format!("{} merged in the last 7 days", o.merged_week)))
}

/// The cards and buttons. `single`: one repository, with all its pull requests.
pub fn message(ov: &Overview, single: bool) -> (Vec<CreateEmbed>, Vec<CreateActionRow>) {
    // The owner, from a repository's address (https://github.com/<owner>/<repo>).
    let home = ov.repos.first().map(|o| o.url.clone()).unwrap_or_default();
    let owner = home.split('/').nth(3).unwrap_or("NathanDSanta").to_string();
    let author = CreateEmbedAuthor::new("OpenPres").url(format!("https://github.com/{owner}/OpenPres")).icon_url(format!("https://github.com/{owner}.png"));
    let open: usize = ov.repos.iter().map(|o| o.open.len()).sum();
    let merged: u64 = ov.repos.iter().map(|o| o.merged_week).sum();
    let failing = ov.repos.iter().filter(|o| o.checks.as_ref().is_some_and(|c| !c.running() && !c.passed())).count();

    let embeds = match (single, ov.repos.first()) {
        (true, Some(o)) => vec![repo_card(o, 15).author(author).timestamp(Timestamp::now())],
        _ => {
            let summary = format!(
                "**{open}** open pull request{} · **{merged}** merged this week · {}",
                if open == 1 { "" } else { "s" },
                if failing > 0 { format!("❌ **{failing}** failing") } else { "✅ all checks passing".to_string() }
            );
            let head = CreateEmbed::new()
                .color(BRAND)
                .author(author)
                .title("📊 Project overview")
                .description(summary)
                .footer(CreateEmbedFooter::new("Refresh for the latest"))
                .timestamp(Timestamp::now());
            std::iter::once(head).chain(ov.repos.iter().map(|o| repo_card(o, 5))).collect()
        }
    };

    let refresh_id = match (single, ov.repos.first()) {
        (true, Some(o)) => format!("overview:{}", o.repo.key()),
        _ => "overview".to_string(),
    };
    let refresh = CreateButton::new(refresh_id).label("Refresh").style(ButtonStyle::Secondary).emoji(ReactionType::Unicode("🔄".into()));
    let links = ov
        .repos
        .iter()
        .map(|o| {
            let label = match o.repo.short() {
                "" => "Server",
                short => short,
            };
            CreateButton::new_link(&o.url).label(label).emoji(ReactionType::Unicode(o.repo.icon().into()))
        })
        .collect();
    (embeds, vec![CreateActionRow::Buttons(vec![refresh]), CreateActionRow::Buttons(links)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use openpres_botkit::{Checks, PrInfo, Release, RepoId};

    pub fn sample() -> Overview {
        let pr = |repo: RepoId, number: u64, title: &str| PrInfo {
            repo,
            number,
            title: title.into(),
            url: format!("https://github.com/NathanDSanta/{}/pull/{number}", repo.name()),
            base: "develop".into(),
            head: "feature/x".into(),
            draft: false,
            state: "open".into(),
            merged: false,
            merged_at: None,
            labels: vec![],
            summary: None,
            images: vec![],
        };
        let checks = |status: &str, conclusion: Option<&str>| Checks {
            status: status.into(),
            conclusion: conclusion.map(str::to_string),
            url: "https://github.com/NathanDSanta/OpenPres/actions/runs/1".into(),
        };
        let release = |tag: &str, at: &str| Release { tag: tag.into(), url: format!("https://github.com/NathanDSanta/OpenPres/releases/tag/{tag}"), published_at: at.into() };
        let repo = |repo: RepoId| RepoOverview {
            repo,
            url: format!("https://github.com/NathanDSanta/{}", repo.name()),
            error: None,
            stable: None,
            beta: None,
            ahead: Some(0),
            checks: Some(checks("completed", Some("success"))),
            open: vec![],
            merged_week: 0,
        };
        let mut server = repo(RepoId::Server);
        server.stable = Some(release("v0.10.0", "2026-12-01T16:12:00Z"));
        server.beta = Some(release("v0.10.0.1-beta", "2026-12-01T18:00:00Z"));
        server.ahead = Some(3);
        server.open = vec![pr(RepoId::Server, 97, "chore: the test cameras can show a photo instead of colour bars")];
        server.merged_week = 9;
        let mut manager = repo(RepoId::M);
        manager.stable = Some(release("v0.10.0", "2026-12-01T15:58:00Z"));
        manager.open = vec![pr(RepoId::M, 20, "fix: hyphenated lines aren't markers"), pr(RepoId::M, 21, "feat: the imported order is \"main\"")];
        manager.checks = Some(checks("in_progress", None));
        manager.merged_week = 12;
        let mut viewer = repo(RepoId::V);
        viewer.stable = Some(release("v0.7.0", "2026-11-25T22:20:00Z"));
        let mut plugin = repo(RepoId::SD);
        plugin.stable = Some(release("v0.7.0", "2026-11-25T22:20:00Z"));
        plugin.checks = Some(checks("completed", Some("failure")));
        let mut translation = repo(RepoId::T);
        translation.error = Some("not found: does the token include this repository?".into());
        Overview { repos: vec![server, manager, viewer, plugin, translation] }
    }

    #[test]
    fn cards_and_buttons() {
        let (embeds, rows) = message(&sample(), false);
        assert_eq!(embeds.len(), 6);
        let json = serde_json::to_value(&embeds).unwrap();
        assert_eq!(json[0]["title"], "📊 Project overview");
        assert!(json[0]["description"].as_str().unwrap().contains("❌ **1** failing"));
        assert_eq!(json[2]["color"], RUNNING);
        assert_eq!(json[4]["color"], FAILED);
        assert_eq!(json[5]["color"], UNREACHABLE);
        assert!(json[1]["fields"][1]["value"].as_str().unwrap().contains("v0.10.0.1-beta"));
        let rows = serde_json::to_value(&rows).unwrap();
        assert_eq!(rows[0]["components"][0]["custom_id"], "overview");
        assert_eq!(rows[1]["components"].as_array().unwrap().len(), 5);
        // To look at the message: OPENPRES_CARDS_JSON=/tmp/cards.json cargo test
        if let Ok(path) = std::env::var("OPENPRES_CARDS_JSON") {
            std::fs::write(path, serde_json::to_string_pretty(&serde_json::json!({ "embeds": json, "components": rows })).unwrap()).unwrap();
        }
    }

    #[test]
    fn one_repository() {
        let mut ov = sample();
        ov.repos.truncate(1);
        let (embeds, rows) = message(&ov, true);
        assert_eq!(embeds.len(), 1);
        assert_eq!(serde_json::to_value(&rows).unwrap()[0]["components"][0]["custom_id"], "overview:server");
        assert!(is_refresh("overview:server") && is_refresh("overview") && !is_refresh("overview:X") && !is_refresh("merge:1"));
    }

    #[test]
    fn titles_are_escaped() {
        assert_eq!(esc("a*b_[c]"), "a\\*b\\_\\[c\\]");
        assert_eq!(link("[x]", "u"), "[x](u)");
    }
}
