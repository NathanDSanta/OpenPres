//! openpres-telegram: the Telegram bot for the OpenPres repositories (docs/TELEGRAM.md).
//! A thin front end: every command becomes one run of openpres-dev.

mod api;
mod bot;
mod format;
mod pictures;
mod state;

use anyhow::{anyhow, bail, Result};
use api::{Place, Tg};
use bot::Bot;
use clap::{Parser, Subcommand};
use openpres_botkit::{chunk_lines, html, log, read_notification, setup, Backend, RepoId};
use serde::Deserialize;
use serde_json::{json, Value};
use state::State;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::signal::unix::{signal, SignalKind};

const PROGRAM: &str = "openpres-telegram";
const CONFIG_VAR: &str = "OPENPRES_TELEGRAM_CONFIG";
const TOKEN_VAR: &str = "OPENPRES_TELEGRAM_TOKEN";

#[derive(Parser)]
#[command(name = PROGRAM, version, about = "Telegram bot for the OpenPres repositories (a front end for openpres-dev).")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the bot (the default)
    Run,
    /// Create a starter config file and an empty .env (mode 600), and print where they are
    Init,
    /// Send stdin to the group's General topic (or to the allowed users); the first line is the title
    Notify {
        /// Post in this repository's topic instead (server, M, V, SD or T)
        #[arg(long)]
        repo: Option<String>,
    },
}

#[derive(Deserialize)]
struct Config {
    /// Only here to catch a token pasted into the wrong file.
    #[serde(default)]
    token: Option<String>,
    /// Who may use the bot: numeric Telegram user ids. Required.
    #[serde(default)]
    allowed_users: Vec<i64>,
    /// The group with a topic per repository. Without it, the bot works in private chats.
    #[serde(default)]
    group: Option<i64>,
    /// The backend program.
    #[serde(default = "default_backend")]
    openpres_dev: String,
    /// How often to look for new pull requests, in seconds.
    #[serde(default = "default_poll")]
    poll_seconds: u64,
    /// Where a pull request's pictures may also come from, besides GitHub (host names).
    #[serde(default)]
    image_hosts: Vec<String>,
}

fn default_backend() -> String {
    "openpres-dev".into()
}

fn default_poll() -> u64 {
    60
}

struct Settings {
    config: Config,
    token: String,
    state_path: PathBuf,
    api: String,
}

fn settings() -> Result<Settings> {
    let path = setup::config_path(PROGRAM, CONFIG_VAR);
    let config: Config = setup::load_config(&path, PROGRAM)?;
    setup::refuse_token_in_config(&config.token, &path, TOKEN_VAR)?;
    if config.allowed_users.is_empty() {
        bail!(
            "allowed_users is empty in {}. For safety the bot won't run without it. Message @userinfobot on Telegram to get your user id.",
            path.display()
        );
    }
    let env_file = setup::env_path(&path);
    let token = setup::read_secret(TOKEN_VAR, &env_file)
        .ok_or_else(|| anyhow!("no bot token: put {TOKEN_VAR}=... (the token from @BotFather) in {}", env_file.display()))?;
    let state_path = match std::env::var_os("OPENPRES_TELEGRAM_STATE") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => setup::data_home().join(PROGRAM).join("state.json"),
    };
    let api = std::env::var("OPENPRES_TELEGRAM_API").ok().filter(|a| !a.is_empty()).unwrap_or_else(|| "https://api.telegram.org".into());
    Ok(Settings { config, token, state_path, api })
}

async fn run() -> Result<()> {
    let s = settings()?;
    let tg = Tg::new(&s.api, &s.token)?;
    let me = tg.call("getMe", json!({})).await.map_err(|e| anyhow!("{e:#}. Is {TOKEN_VAR} right?"))?;
    let username = me["username"].as_str().unwrap_or("").to_string();
    log(&format!("running as @{username}"));
    let backend = Backend::new(s.config.openpres_dev.clone());
    backend.check().await.map_err(|e| anyhow!(e))?;

    let state = State::load(&s.state_path, s.config.group);
    let mut bot = Bot::new(tg.clone(), backend, s.config.allowed_users.clone(), s.config.group, state, s.state_path.clone(), username);
    bot.image_hosts = s.config.image_hosts.clone();
    let bot = Arc::new(bot);
    bot.register_commands().await;
    bot.set_up_topics().await;
    tokio::spawn(bot.clone().watch(Duration::from_secs(s.config.poll_seconds.max(5))));

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut jobs = tokio::task::JoinSet::new();
    let mut offset: i64 = 0;
    loop {
        let body = json!({ "offset": offset, "timeout": 50, "allowed_updates": ["message", "callback_query"] });
        let answer = tokio::select! {
            answer = tg.call("getUpdates", body) => answer,
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
        };
        while jobs.try_join_next().is_some() {}
        match answer {
            Ok(Value::Array(updates)) => {
                for update in updates {
                    if let Some(id) = update["update_id"].as_i64() {
                        offset = offset.max(id + 1);
                    }
                    // Each update in its own task: a slow job in one chat doesn't hold up the others.
                    jobs.spawn(bot.clone().handle(update));
                }
            }
            Ok(_) => {}
            Err(e) => {
                if e.to_string().contains("Conflict") {
                    log("another program is reading this bot's messages (Telegram allows one). If it's the old bot: systemctl --user disable --now openpres-bot");
                } else {
                    log(&format!("getUpdates error: {e:#}; retrying in 5s"));
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    _ = terminate.recv() => break,
                    _ = interrupt.recv() => break,
                }
            }
        }
    }
    // Let running jobs finish (a merge in progress), then confirm what was handled, so the
    // next start doesn't get it again.
    let _ = tokio::time::timeout(Duration::from_secs(20), async { while jobs.join_next().await.is_some() {} }).await;
    if offset > 0 {
        let _ = tg.call("getUpdates", json!({ "offset": offset, "timeout": 0, "limit": 1 })).await;
    }
    log("stopped");
    Ok(())
}

/// Sends stdin ("title\nbody") to the group (General, or a repository's topic), or without a
/// group to each allowed user. Fails only if nobody got it.
async fn notify(repo: Option<String>) -> Result<()> {
    let s = settings()?;
    let repo = match repo {
        Some(word) => Some(RepoId::parse(&word).ok_or_else(|| anyhow!("unknown repository \"{word}\": use server, M, V, SD or T"))?),
        None => None,
    };
    let (title, body) = read_notification()?;
    if title.is_empty() && body.is_empty() {
        bail!("nothing to send: pipe the message in (the first line is the title)");
    }
    let mut text = format!("<b>{}</b>", html(&title));
    if !body.is_empty() {
        text += "\n";
        text += &html(&body);
    }
    let tg = Tg::new(&s.api, &s.token)?;
    let places: Vec<Place> = match s.config.group {
        Some(group) => {
            let thread = repo.and_then(|repo| State::load(&s.state_path, Some(group)).topic(repo));
            vec![Place { chat: group, thread }]
        }
        None => s.config.allowed_users.iter().map(|&user| Place { chat: user, thread: None }).collect(),
    };
    let mut reached = 0;
    let mut last_error = String::new();
    for place in places {
        let mut ok = true;
        for chunk in chunk_lines(&text, api::LIMIT) {
            if let Err(e) = tg.send(place, &chunk, None, None).await {
                last_error = format!("{e:#}");
                ok = false;
                break;
            }
        }
        reached += ok as usize;
    }
    if reached == 0 {
        let hint = if s.config.group.is_none() { " Each allowed user has to send /start to the bot once." } else { "" };
        bail!("couldn't send it to anyone ({last_error}).{hint}");
    }
    Ok(())
}

fn init() -> Result<()> {
    let path = setup::config_path(PROGRAM, CONFIG_VAR);
    let env_file = setup::env_path(&path);
    // Fill in what the old JavaScript bot knew (~/.config/openpres-bot/env).
    let user = setup::old_setting("TELEGRAM_USER_ID").or_else(|| setup::old_setting("TELEGRAM_CHAT_ID")).filter(|u| u.parse::<i64>().is_ok());
    let group = setup::old_setting("TELEGRAM_GROUP_ID").filter(|g| g.parse::<i64>().is_ok());
    let token = setup::old_setting("TELEGRAM_BOT_TOKEN").unwrap_or_default();
    let config = format!(
        "# openpres-telegram settings (docs/TELEGRAM.md in the OpenPres repository).\n\
         # No secrets here: the bot's token goes in .env next to this file, as {TOKEN_VAR}=...\n\n\
         # Who may use the bot: numeric Telegram user ids (message @userinfobot to get yours).\n\
         # The bot won't start while this is empty.\n\
         allowed_users = [{}]\n\n\
         # The group with a topic per repository (its id starts with -100). Without it, the bot\n\
         # works in the allowed users' private chats only.\n\
         {}\n\n\
         # The backend program (on PATH, or a full path).\n\
         # openpres_dev = \"openpres-dev\"\n\n\
         # How often to look for new pull requests, in seconds.\n\
         # poll_seconds = 60\n\n\
         # Announcements show the pictures in a pull request's description, from GitHub only.\n\
         # Other hosts they may come from:\n\
         # image_hosts = []\n",
        user.clone().unwrap_or_default(),
        match &group {
            Some(group) => format!("group = {group}"),
            None => "# group = -100...".to_string(),
        }
    );
    let env = format!("# The bot's token from @BotFather.\n{TOKEN_VAR}={token}\n");
    for (file, content, private) in [(&path, config.as_str(), false), (&env_file, env.as_str(), true)] {
        let made = setup::write_new(file, content, private)?;
        println!("{} {}", if made { "created" } else { "kept (already there)" }, file.display());
    }
    if user.is_some() || !token.is_empty() {
        println!("Filled in from the old bot's settings (~/.config/openpres-bot/env).");
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    let result = match Cli::parse().cmd.unwrap_or(Cmd::Run) {
        Cmd::Run => run().await,
        Cmd::Init => init(),
        Cmd::Notify { repo } => notify(repo).await,
    };
    if let Err(e) = result {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}
