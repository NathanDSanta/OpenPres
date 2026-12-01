//! The bot: who may use it, what each command and button does, and the watcher that
//! announces new pull requests. Every bit of real work is one call to the backend.

use crate::api::{Place, Tg};
use crate::format;
use crate::pictures;
use crate::state::{Posted, State};
use openpres_botkit::*;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

/// "merge all" and the release buttons only count for 10 minutes: a late one mustn't act on
/// what changed in the meantime.
const FRESH_SECONDS: i64 = 10 * 60;

/// Where a command came from: its chat and topic, the topic's repository, and the message to
/// answer.
#[derive(Clone, Copy, Debug)]
pub struct Ctx {
    pub place: Place,
    pub repo: Option<RepoId>,
    pub reply_to: Option<i64>,
}

/// A command for the bot: "/merge M 4" → ("merge", "M 4").
#[derive(Debug, PartialEq, Eq)]
pub struct Command {
    pub name: String,
    pub args: String,
}

/// Reads a command. Ordinary chat, and commands for another bot ("/start@OtherBot"), give
/// None. "merge all" also counts without the slash.
pub fn parse_command(text: &str, me: &str) -> Option<Command> {
    let text = text.trim();
    let words: Vec<String> = text.trim_start_matches('/').split_whitespace().map(str::to_lowercase).collect();
    if matches!(words.iter().map(String::as_str).collect::<Vec<_>>().as_slice(), ["merge", "all"] | ["mergeall"]) {
        return Some(Command { name: "mergeall".into(), args: String::new() });
    }
    let rest = text.strip_prefix('/')?;
    let (head, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let (name, to) = match head.split_once('@') {
        Some((name, to)) => (name, Some(to)),
        None => (head, None),
    };
    if to.is_some_and(|to| !me.is_empty() && !to.eq_ignore_ascii_case(me)) || name.is_empty() {
        return None;
    }
    Some(Command { name: name.to_lowercase(), args: args.trim().to_string() })
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub struct Bot {
    pub tg: Tg,
    backend: Backend,
    /// Who may use the bot (numeric Telegram user ids).
    allowed: Vec<i64>,
    group: Option<i64>,
    state: Mutex<State>,
    state_path: PathBuf,
    /// The bot's username, to tell its commands from other bots'.
    me: String,
    /// One lock per chat: a chat's commands run one after another, different chats at once.
    locks: std::sync::Mutex<HashMap<i64, Arc<Mutex<()>>>>,
    /// The last problem reading the pull requests (logged once, not every minute).
    last_problem: Mutex<String>,
    /// Where a pull request's pictures may also come from, besides GitHub.
    pub image_hosts: Vec<String>,
}

impl Bot {
    pub fn new(tg: Tg, backend: Backend, allowed: Vec<i64>, group: Option<i64>, state: State, state_path: PathBuf, me: String) -> Self {
        Self {
            tg,
            backend,
            allowed,
            group,
            state: Mutex::new(state),
            state_path,
            me,
            locks: Default::default(),
            last_problem: Default::default(),
            image_hosts: Vec::new(),
        }
    }

    fn is_allowed(&self, user: i64) -> bool {
        self.allowed.contains(&user)
    }

    /// The group, or a private chat.
    fn is_our_chat(&self, chat: &Value) -> bool {
        chat["type"] == "private" || (self.group.is_some() && chat["id"].as_i64() == self.group)
    }

    fn lock(&self, chat: i64) -> Arc<Mutex<()>> {
        self.locks.lock().expect("not poisoned").entry(chat).or_default().clone()
    }

    async fn context(&self, message: &Value) -> Ctx {
        let chat = message["chat"]["id"].as_i64().unwrap_or(0);
        let thread = if message["is_topic_message"] == true { message["message_thread_id"].as_i64() } else { None };
        let repo = match (thread, self.group) {
            (Some(thread), Some(group)) if group == chat => self.state.lock().await.repo_of_topic(thread),
            _ => None,
        };
        Ctx { place: Place { chat, thread }, repo, reply_to: message["message_id"].as_i64() }
    }

    /// Where the bot posts on its own: the group (in the repository's topic, or General), or
    /// without a group each allowed user's private chat.
    async fn home(&self, repo: Option<RepoId>) -> Vec<Place> {
        match self.group {
            Some(group) => {
                let thread = match repo {
                    Some(repo) => self.state.lock().await.topic(repo),
                    None => None,
                };
                vec![Place { chat: group, thread }]
            }
            None => self.allowed.iter().map(|&user| Place { chat: user, thread: None }).collect(),
        }
    }

    pub async fn send(&self, place: Place, text: &str, reply_to: Option<i64>, markup: Option<&Value>) -> Option<i64> {
        match self.tg.send(place, text, reply_to, markup).await {
            Ok(id) => Some(id),
            Err(e) => {
                log(&format!("{e:#}"));
                None
            }
        }
    }

    async fn reply(&self, ctx: &Ctx, text: &str, markup: Option<&Value>) -> Option<i64> {
        self.send(ctx.place, text, ctx.reply_to, markup).await
    }

    /// Sends a message about a pull request with its Merge button, and remembers it so it can
    /// say the pull request is merged (and lose the button) once it is.
    async fn send_pr(&self, place: Place, text: &str, pr: &PrInfo) -> Option<i64> {
        let message = self.send(place, text, None, Some(&format::merge_button(pr.repo, pr.number))).await?;
        let mut state = self.state.lock().await;
        state.remember(&pr.key(), Posted { chat: place.chat, message, text: text.to_string() });
        state.save(&self.state_path);
        Some(message)
    }

    /// Once a pull request is merged or closed, its messages say so and lose their Merge
    /// button. Returns the messages changed.
    async fn finish(&self, pr: &PrInfo) -> Vec<(i64, i64)> {
        if !pr.merged && pr.state != "closed" {
            return Vec::new();
        }
        let posted = {
            let mut state = self.state.lock().await;
            let posted = state.take(&pr.key());
            if !posted.is_empty() {
                state.save(&self.state_path);
            }
            posted
        };
        let mut changed = Vec::new();
        for message in posted {
            match self.tg.edit(message.chat, message.message, &format::finished(&message.text, pr), None).await {
                Ok(()) => changed.push((message.chat, message.message)),
                Err(e) => log(&format!("couldn't mark {} as done in message {}: {e:#}", pr.label(), message.message)),
            }
        }
        changed
    }

    /// Runs the backend; slow requests say "⏳ …" first.
    async fn ask<T: serde::de::DeserializeOwned>(&self, ctx: &Ctx, request: &Request) -> Result<T, String> {
        if request.is_slow() {
            self.reply(ctx, &format!("⏳ {}…", html(&request.title())), None).await;
        }
        self.tg.typing(ctx.place).await;
        self.backend.call(request).await
    }

    // ---- Start-up ----

    /// The "/" menu, for each allowed user: in their private chat and in the group.
    pub async fn register_commands(&self) {
        let commands = format::commands();
        for &user in &self.allowed {
            let mut scopes = vec![json!({ "type": "chat", "chat_id": user })];
            if let Some(group) = self.group {
                scopes.push(json!({ "type": "chat_member", "chat_id": group, "user_id": user }));
            }
            for scope in scopes {
                if let Err(e) = self.tg.call("setMyCommands", json!({ "commands": commands, "scope": scope })).await {
                    log(&format!("couldn't set the \"/\" menu for {scope}: {e:#}"));
                }
            }
        }
    }

    /// Makes a topic for each repository that has none yet (the bot has to be an admin of the
    /// group who may manage topics).
    pub async fn set_up_topics(&self) {
        let Some(group) = self.group else { return };
        let mut failed = Vec::new();
        for repo in REPOS {
            if self.state.lock().await.topic(repo).is_some() {
                continue;
            }
            match self.tg.call("createForumTopic", json!({ "chat_id": group, "name": repo.topic() })).await {
                Ok(topic) => {
                    let Some(id) = topic["message_thread_id"].as_i64() else { continue };
                    let mut state = self.state.lock().await;
                    state.topics.insert(repo.key().to_string(), id);
                    state.save(&self.state_path);
                    log(&format!("made the topic \"{}\" ({id})", repo.topic()));
                }
                Err(e) => {
                    log(&format!("couldn't make the topic \"{}\": {e:#}", repo.topic()));
                    failed.push(repo.topic());
                }
            }
        }
        if !failed.is_empty() {
            let text = format!(
                "⚠️ I couldn't make the topics for {}. Make me an admin who can manage topics and restart me, or make each topic yourself and send <code>/settopic M</code> in it (M, V, SD, T, or server).",
                html(&failed.join(", "))
            );
            self.send(Place { chat: group, thread: None }, &text, None, None).await;
        }
    }

    // ---- Updates ----

    pub async fn handle(self: Arc<Self>, update: Value) {
        if let Some(button) = update.get("callback_query") {
            self.on_button(button).await;
        } else if let Some(message) = update.get("message") {
            self.on_message(message).await;
        }
    }

    async fn on_message(&self, message: &Value) {
        let text = message["text"].as_str().unwrap_or("");
        let Some(command) = parse_command(text, &self.me) else { return };
        let user = message["from"]["id"].as_i64().unwrap_or(0);
        let chat = &message["chat"];
        if !self.is_allowed(user) {
            log(&format!("refused user {user} in chat {}", chat["id"]));
            let ctx = self.context(message).await;
            let text = format!("⛔ You are not allowed to use this bot. (Your Telegram user id is {user})");
            self.reply(&ctx, &text, None).await;
            return;
        }
        if !self.is_our_chat(chat) {
            log(&format!("ignored a command in chat {} ({})", chat["id"], chat["title"].as_str().unwrap_or("?")));
            return;
        }
        let ctx = self.context(message).await;
        let lock = self.lock(ctx.place.chat);
        let _turn = lock.lock().await;
        self.on_command(command, ctx, message["date"].as_i64().unwrap_or(0)).await;
    }

    async fn on_command(&self, command: Command, ctx: Ctx, sent_at: i64) {
        let args = command.args.as_str();
        match command.name.as_str() {
            "mergeall" => self.merge_all(&ctx, sent_at).await,
            "merge" if args.eq_ignore_ascii_case("all") => self.merge_all(&ctx, sent_at).await,
            "merge" if args.is_empty() => {
                let example = if ctx.repo.is_some() { "" } else { " (/merge M 4 for the Manager's #4)" };
                self.reply(&ctx, &format!("Which one? Tap its button, or send /merge 33{example}."), None).await;
                self.list_pulls(&ctx).await;
            }
            "merge" => match self.repo_and_number(&ctx, args, "Use /merge 33, /merge M 4 or /merge all.") {
                Ok((repo, number)) => self.merge(&ctx, repo, number).await,
                Err(message) => {
                    self.reply(&ctx, &message, None).await;
                }
            },
            "prs" => self.list_pulls(&ctx).await,
            "release" if args.is_empty() => {
                let (text, repos) = match ctx.repo {
                    Some(repo) => (format!("Release {} now? (develop goes into main, X.Y+1.0)", html(repo.product())), vec![repo]),
                    None => ("Release which one? (develop goes into main, X.Y+1.0)".to_string(), REPOS.to_vec()),
                };
                self.reply(&ctx, &text, Some(&format::release_buttons(&repos))).await;
            }
            "release" => match RepoId::parse(args) {
                Some(repo) => self.release(&ctx, repo).await,
                None => self.unknown_repo(&ctx, args).await,
            },
            "hotfix" => {
                let usage = match ctx.repo {
                    Some(_) => "Which pull request? /hotfix 12.",
                    None => "Which pull request? /hotfix 12, or /hotfix M 12 for the Manager's #12.",
                };
                match self.repo_and_number(&ctx, args, usage) {
                    Ok((repo, number)) => self.outcome(&ctx, Request::Hotfix(repo, number)).await,
                    Err(message) => {
                    self.reply(&ctx, &message, None).await;
                }
                }
            }
            "overview" => self.overview(&ctx).await,
            "settopic" => self.set_topic(&ctx, args).await,
            "start" | "help" => {
                    self.reply(&ctx, format::HELP, None).await;
                }
            _ => {
                    self.reply(&ctx, &format!("I don't know that command.\n\n{}", format::HELP), None).await;
                }
        }
    }

    /// "[REPO] NUMBER": a repository named in the command wins; otherwise the topic's, otherwise
    /// the server.
    fn repo_and_number(&self, ctx: &Ctx, args: &str, usage: &str) -> Result<(RepoId, u64), String> {
        let words: Vec<&str> = args.split_whitespace().collect();
        let (word, number) = match words.as_slice() {
            [number] => (None, *number),
            [word, number] => (Some(*word), *number),
            _ => return Err(usage.to_string()),
        };
        let number = number.trim_start_matches('#').parse().map_err(|_| usage.to_string())?;
        let repo = match word {
            Some(word) => RepoId::parse(word).ok_or_else(|| unknown_repo_text(word))?,
            None => ctx.repo.unwrap_or(RepoId::Server),
        };
        Ok((repo, number))
    }

    async fn unknown_repo(&self, ctx: &Ctx, word: &str) {
        self.reply(ctx, &unknown_repo_text(word), None).await;
    }

    async fn merge(&self, ctx: &Ctx, repo: RepoId, number: u64) {
        self.outcome(ctx, Request::Merge(repo, number)).await;
    }

    /// Runs a merge, release or hotfix and answers with what happened.
    async fn outcome(&self, ctx: &Ctx, request: Request) {
        match self.ask::<Outcome>(ctx, &request).await {
            Ok(outcome) => {
                self.reply(ctx, &html(&outcome.text), None).await;
                if let Some(pr) = &outcome.pr {
                    self.finish(pr).await;
                }
            }
            Err(e) => {
                self.reply(ctx, &format!("❌ {}", html(&e)), None).await;
            }
        }
    }

    async fn merge_all(&self, ctx: &Ctx, sent_at: i64) {
        let age = now() - sent_at;
        if age > FRESH_SECONDS {
            let text = format!("ℹ️ That /merge all is from {} minutes ago, so I left it. Send it again to merge what's open now.", age / 60);
            self.reply(ctx, &text, None).await;
            return;
        }
        match self.ask::<MergeAll>(ctx, &Request::MergeAll(ctx.repo)).await {
            Ok(all) => {
                self.reply(ctx, &html(&all.text), None).await;
                for pr in all.results.iter().filter_map(|outcome| outcome.pr.as_ref()) {
                    self.finish(pr).await;
                }
            }
            Err(e) => {
                self.reply(ctx, &format!("❌ {}", html(&e)), None).await;
            }
        }
    }

    async fn release(&self, ctx: &Ctx, repo: RepoId) {
        self.outcome(ctx, Request::Release(repo)).await;
    }

    async fn list_pulls(&self, ctx: &Ctx) {
        let list = match self.ask::<PrList>(ctx, &Request::Prs(ctx.repo)).await {
            Ok(list) => list,
            Err(e) => {
                self.reply(ctx, &format!("❌ {}", html(&e)), None).await;
                return;
            }
        };
        for pr in &list.prs {
            self.send_pr(ctx.place, &format::describe(pr), pr).await;
        }
        if list.prs.is_empty() {
            let text = match ctx.repo {
                Some(repo) => format!("No open pull requests in {}.", html(repo.product())),
                None => "No open pull requests.".to_string(),
            };
            self.send(ctx.place, &text, None, None).await;
        }
        for e in &list.errors {
            self.send(ctx.place, &format!("❌ {}", html(&e.error)), None, None).await;
        }
    }

    /// /overview goes to General (or, without a group, to the chat it was sent in).
    async fn overview(&self, ctx: &Ctx) {
        let overview = match self.ask::<Overview>(ctx, &Request::Overview(None)).await {
            Ok(overview) => overview,
            Err(e) => {
                self.reply(ctx, &format!("❌ {}", html(&e)), None).await;
                return;
            }
        };
        let text = format::overview(&overview);
        let place = match self.group {
            Some(group) => Place { chat: group, thread: None },
            None => Place { chat: ctx.place.chat, thread: None },
        };
        let sent = self.send(place, &text, None, None).await;
        if ctx.place != place {
            let note = if sent.is_some() { "📊 Sent the overview to General." } else { "❌ Couldn't send the overview." };
            self.reply(ctx, note, None).await;
        }
    }

    async fn set_topic(&self, ctx: &Ctx, args: &str) {
        let in_group_topic = self.group == Some(ctx.place.chat) && ctx.place.thread.is_some();
        let Some(thread) = ctx.place.thread.filter(|_| in_group_topic) else {
            self.reply(ctx, "Send /settopic M inside the topic that should be the Manager's (M, V, SD, T or server).", None).await;
            return;
        };
        if args.is_empty() {
            self.reply(ctx, "Which repository? /settopic M (M, V, SD, T or server).", None).await;
            return;
        }
        let Some(repo) = RepoId::parse(args) else {
            self.unknown_repo(ctx, args).await;
            return;
        };
        {
            let mut state = self.state.lock().await;
            state.topics.retain(|_, id| *id != thread);
            state.topics.insert(repo.key().to_string(), thread);
            state.save(&self.state_path);
        }
        let text = format!("✅ This is now {}'s topic: its pull requests are announced here, and commands here act on it.", html(repo.product()));
        self.reply(ctx, &text, None).await;
    }

    // ---- Buttons ----

    async fn on_button(&self, button: &Value) {
        let id = button["id"].as_str().unwrap_or("");
        let user = button["from"]["id"].as_i64().unwrap_or(0);
        let data = button["data"].as_str().unwrap_or("");
        if !self.is_allowed(user) {
            log(&format!("refused user {user} (button {data})"));
            self.tg.answer_button(id, &format!("⛔ You are not allowed to use this bot. (Your Telegram user id is {user})"), true).await;
            return;
        }
        let message = &button["message"];
        if message.is_null() || !self.is_our_chat(&message["chat"]) {
            self.tg.answer_button(id, "", false).await;
            return;
        }
        let ctx = self.context(message).await;
        let message_id = message["message_id"].as_i64().unwrap_or(0);
        let lock = self.lock(ctx.place.chat);
        let _turn = lock.lock().await;

        if let Some(key) = data.strip_prefix("release:") {
            let repo = RepoId::parse(key);
            let note = repo.map(|r| format!("Releasing {}…", r.product())).unwrap_or_default();
            self.tg.answer_button(id, &note, false).await;
            if let Err(e) = self.tg.remove_buttons(ctx.place.chat, message_id).await {
                log(&format!("{e:#}"));
            }
            let Some(repo) = repo else { return };
            // Buttons stay in the chat: only a fresh one may publish a release.
            let age = now() - message["date"].as_i64().unwrap_or(0);
            if age > FRESH_SECONDS {
                let text = format!("ℹ️ That button is from {} minutes ago, so I didn't release anything. Send /release again.", age / 60);
                self.reply(&ctx, &text, None).await;
            } else {
                self.release(&ctx, repo).await;
            }
            return;
        }

        let Some((repo, number)) = format::parse_merge_data(data) else {
            self.tg.answer_button(id, "", false).await;
            return;
        };
        self.tg.answer_button(id, &format!("Merging {}…", repo.label(number)), false).await;
        match self.backend.call::<Outcome>(&Request::Merge(repo, number)).await {
            Ok(outcome) => {
                self.reply(&ctx, &html(&outcome.text), None).await;
                if let Some(pr) = outcome.pr.as_ref().filter(|pr| pr.merged || pr.state == "closed") {
                    let changed = self.finish(pr).await;
                    // A button the bot doesn't remember (an older message): that message too.
                    if !changed.contains(&(ctx.place.chat, message_id)) {
                        let text = format::finished(&format::describe(pr), pr);
                        if let Err(e) = self.tg.edit(ctx.place.chat, message_id, &text, None).await {
                            log(&format!("{e:#}"));
                        }
                    }
                }
            }
            Err(e) => {
                self.reply(&ctx, &format!("❌ {}", html(&e)), None).await;
            }
        }
    }

    // ---- Watching for new pull requests ----

    pub async fn watch(self: Arc<Self>, every: Duration) {
        loop {
            self.announce_new().await;
            tokio::time::sleep(every).await;
        }
    }

    /// Announces each open pull request that hasn't been yet (no "telegram-announced" label),
    /// in its repository's topic: the pictures in its description, then a message with the
    /// first paragraph of its description and a Merge button.
    async fn announce_new(&self) {
        let list = match self.backend.call::<PrList>(&Request::Prs(None)).await {
            Ok(list) => list,
            Err(e) => {
                self.problem(e).await;
                return;
            }
        };
        self.problem(list.errors.iter().map(|e| e.error.clone()).collect::<Vec<_>>().join("; ")).await;
        // Forget pull requests that are no longer open (of the repositories that could be read).
        let unread: HashSet<RepoId> = list.errors.iter().map(|e| e.repo).collect();
        let open: BTreeSet<String> = list.prs.iter().map(PrInfo::key).collect();
        {
            let mut state = self.state.lock().await;
            let before = state.announced.len();
            state.announced.retain(|key| open.contains(key) || unread.iter().any(|repo| key.starts_with(&format!("{}#", repo.key()))));
            if state.announced.len() != before {
                state.save(&self.state_path);
            }
        }
        for pr in &list.prs {
            if pr.draft || pr.labels.iter().any(|label| label == ANNOUNCED) || self.state.lock().await.announced.contains(&pr.key()) {
                continue;
            }
            let pictures = pictures::download(&pr.images, &self.image_hosts).await;
            let text = format::announcement(pr, pr.images.len() - pictures.len());
            let mut sent = false;
            for place in self.home(Some(pr.repo)).await {
                if let Err(e) = self.tg.send_pictures(place, &pictures, &format::pictures_caption(pr)).await {
                    log(&format!("couldn't send {}'s pictures: {e:#}", pr.label()));
                }
                sent |= self.send_pr(place, &text, pr).await.is_some();
            }
            if !sent {
                continue;
            }
            {
                let mut state = self.state.lock().await;
                state.announced.insert(pr.key());
                state.save(&self.state_path);
            }
            if let Err(e) = self.backend.call::<Value>(&Request::Label(pr.repo, pr.number, ANNOUNCED.into())).await {
                log(&format!("couldn't label {}: {e}", pr.label()));
            }
        }
        self.check_finished(&open, &unread).await;
    }

    /// The pull requests with remembered messages that aren't open any more (merged on GitHub,
    /// say): their messages say so and lose their button.
    async fn check_finished(&self, open: &BTreeSet<String>, unread: &HashSet<RepoId>) {
        let keys: Vec<String> = self.state.lock().await.posted.keys().filter(|key| !open.contains(*key)).cloned().collect();
        for key in keys {
            let Some((repo, number)) = parse_key(&key) else {
                self.state.lock().await.take(&key);
                continue;
            };
            if unread.contains(&repo) {
                continue;
            }
            match self.backend.call::<PrAnswer>(&Request::Pr(repo, number)).await {
                Ok(answer) if answer.pr.merged || answer.pr.state == "closed" => {
                    self.finish(&answer.pr).await;
                }
                Ok(_) => {}
                Err(e) if e.contains("no such pull request") => {
                    let mut state = self.state.lock().await;
                    state.take(&key);
                    state.save(&self.state_path);
                }
                Err(e) => log(&format!("checking {}: {e}", repo.label(number))),
            }
        }
    }

    /// Logs a problem reading the pull requests once, not every minute.
    async fn problem(&self, problem: String) {
        let mut last = self.last_problem.lock().await;
        if *last != problem {
            if problem.is_empty() {
                log("reading the pull requests works again");
            } else {
                log(&format!("reading the pull requests: {problem}"));
            }
            *last = problem;
        }
    }
}

/// What `openpres-dev pr` prints.
#[derive(serde::Deserialize)]
struct PrAnswer {
    pr: PrInfo,
}

/// "M#4" → the Manager's #4.
fn parse_key(key: &str) -> Option<(RepoId, u64)> {
    let (repo, number) = key.split_once('#')?;
    Some((RepoId::parse(repo)?, number.parse().ok()?))
}

fn unknown_repo_text(word: &str) -> String {
    format!("❌ I don't know \"{}\": use M, V, SD or T (or server).", html(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(name: &str, args: &str) -> Option<Command> {
        Some(Command { name: name.into(), args: args.into() })
    }

    #[test]
    fn commands() {
        assert_eq!(parse_command("/merge M 4", "bot"), cmd("merge", "M 4"));
        assert_eq!(parse_command("/Merge@Bot 4", "bot"), cmd("merge", "4"));
        assert_eq!(parse_command("/prs@OtherBot", "bot"), None);
        assert_eq!(parse_command("merge all", "bot"), cmd("mergeall", ""));
        assert_eq!(parse_command("Merge   All", "bot"), cmd("mergeall", ""));
        assert_eq!(parse_command("/mergeall", "bot"), cmd("mergeall", ""));
        assert_eq!(parse_command("/merge all", "bot"), cmd("mergeall", ""));
        assert_eq!(parse_command("hello there", "bot"), None);
        assert_eq!(parse_command("/", "bot"), None);
        assert_eq!(parse_command("/release\nM", "bot"), cmd("release", "M"));
    }

    #[test]
    fn keys() {
        assert_eq!(parse_key("M#4"), Some((RepoId::M, 4)));
        assert_eq!(parse_key("server#97"), Some((RepoId::Server, 97)));
        assert_eq!(parse_key("X#1"), None);
    }
}
