//! openpres-discord: the Discord bot for the OpenPres repositories (docs/TELEGRAM.md).
//! One slash command, /overview, answered from openpres-dev. Slash commands only, so it
//! needs no privileged intents.

mod cards;

use anyhow::{anyhow, bail, Result};
use clap::{Parser, Subcommand};
use openpres_botkit::{chunk_lines, escape_markdown, log, read_notification, setup, Backend, Overview, RepoId, Request, REPOS};
use serde::Deserialize;
use serenity::all::{
    ActivityData, ChannelId, ClientBuilder, Command, CommandInteraction, CommandOptionType, ComponentInteraction, Context,
    CreateAllowedMentions, CreateCommand, CreateCommandOption, CreateInteractionResponse, CreateInteractionResponseMessage,
    CreateMessage, EditInteractionResponse, EventHandler, GatewayIntents, GuildId, Http, HttpBuilder, Interaction, Ready, UserId,
};
use tokio::signal::unix::{signal, SignalKind};

const PROGRAM: &str = "openpres-discord";
const CONFIG_VAR: &str = "OPENPRES_DISCORD_CONFIG";
const TOKEN_VAR: &str = "OPENPRES_DISCORD_TOKEN";

/// What the bot asks for when it's invited: View Channels, Send Messages, Embed Links, Read
/// Message History and Use Application Commands.
const PERMISSIONS: u64 = 1024 + 2048 + 16384 + 65536 + 2147483648;

/// Discord allows 2000 characters.
const LIMIT: usize = 1900;

#[derive(Parser)]
#[command(name = PROGRAM, version, about = "Discord bot for the OpenPres repositories (an /overview front end for openpres-dev).")]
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
    /// Send stdin to notify_channel_ids (or a DM to each allowed user); the first line is the title
    Notify,
}

#[derive(Deserialize)]
struct Config {
    /// Only here to catch a token pasted into the wrong file.
    #[serde(default)]
    token: Option<String>,
    /// Who may use the bot: numeric Discord user ids. Required.
    #[serde(default)]
    allowed_users: Vec<u64>,
    /// Servers to register /overview in (it shows at once). Empty: everywhere, which can take
    /// up to an hour to appear.
    #[serde(default)]
    guild_ids: Vec<u64>,
    /// Channels where it answers. Empty: any.
    #[serde(default)]
    channel_ids: Vec<u64>,
    /// Where `notify` posts. Empty: a DM to each allowed user.
    #[serde(default)]
    notify_channel_ids: Vec<u64>,
    /// The backend program.
    #[serde(default = "default_backend")]
    openpres_dev: String,
}

fn default_backend() -> String {
    "openpres-dev".into()
}

fn settings() -> Result<(Config, String)> {
    let path = setup::config_path(PROGRAM, CONFIG_VAR);
    let config: Config = setup::load_config(&path, PROGRAM)?;
    setup::refuse_token_in_config(&config.token, &path, TOKEN_VAR)?;
    if config.allowed_users.is_empty() {
        bail!(
            "allowed_users is empty in {}. For safety the bot won't run without it. In Discord: Developer Mode on, then right-click yourself > Copy User ID.",
            path.display()
        );
    }
    let env_file = setup::env_path(&path);
    let token = setup::read_secret(TOKEN_VAR, &env_file)
        .ok_or_else(|| anyhow!("no bot token: put {TOKEN_VAR}=... (Developer Portal > Bot > Reset Token) in {}", env_file.display()))?;
    Ok((config, token))
}

/// Discord's API. OPENPRES_DISCORD_API sends every call somewhere else (only for tests).
fn http(token: &str) -> Http {
    match std::env::var("OPENPRES_DISCORD_API").ok().filter(|api| !api.is_empty()) {
        Some(api) => HttpBuilder::new(token).proxy(api).ratelimiter_disabled(true).build(),
        None => Http::new(token),
    }
}

fn overview_command() -> CreateCommand {
    let mut repo = CreateCommandOption::new(CommandOptionType::String, "repo", "Only this one, with all its pull requests").required(false);
    for r in REPOS {
        repo = repo.add_string_choice(r.topic(), r.key());
    }
    CreateCommand::new("overview").description("Where the OpenPres repositories stand").add_option(repo)
}

struct Handler {
    backend: Backend,
    allowed: Vec<u64>,
    guilds: Vec<u64>,
    channels: Vec<u64>,
}

impl Handler {
    /// Who may ask, and where. `None` = go ahead; otherwise the answer only they see.
    fn refusal(&self, user: UserId, channel: ChannelId) -> Option<String> {
        if !self.allowed.contains(&user.get()) {
            log(&format!("refused Discord user {user}"));
            return Some(format!("⛔ You are not allowed to use this bot. (Your Discord user id is {user})"));
        }
        match self.channels.first() {
            Some(first) if !self.channels.contains(&channel.get()) => Some(format!("Use /overview in <#{first}>.")),
            _ => None,
        }
    }

    /// The overview message (or what went wrong).
    async fn answer(&self, repo: Option<RepoId>) -> EditInteractionResponse {
        let edit = EditInteractionResponse::new().allowed_mentions(CreateAllowedMentions::new());
        match self.backend.call::<Overview>(&Request::Overview(repo)).await {
            Ok(overview) => {
                let (embeds, components) = cards::message(&overview, repo.is_some());
                edit.content("").embeds(embeds).components(components)
            }
            Err(e) => edit.content(format!("❌ {}", escape_markdown(&e))),
        }
    }

    async fn on_command(&self, ctx: &Context, command: &CommandInteraction) {
        if let Some(text) = self.refusal(command.user.id, command.channel_id) {
            let _ = command.create_response(&ctx.http, private(text)).await;
            return;
        }
        let repo = command.data.options.iter().find(|o| o.name == "repo").and_then(|o| o.value.as_str()).and_then(RepoId::parse);
        // Discord wants an answer within 3 seconds: "thinking…" first.
        if let Err(e) = command.defer(&ctx.http).await {
            log(&format!("Discord: {e}"));
            return;
        }
        if let Err(e) = command.edit_response(&ctx.http, self.answer(repo).await).await {
            log(&format!("Discord: {e}"));
        }
    }

    /// The Refresh button: the same message, brought up to date.
    async fn on_refresh(&self, ctx: &Context, button: &ComponentInteraction) {
        if let Some(text) = self.refusal(button.user.id, button.channel_id) {
            let _ = button.create_response(&ctx.http, private(text)).await;
            return;
        }
        let repo = button.data.custom_id.split_once(':').and_then(|(_, key)| RepoId::parse(key));
        if let Err(e) = button.defer(&ctx.http).await {
            log(&format!("Discord: {e}"));
            return;
        }
        if let Err(e) = button.edit_response(&ctx.http, self.answer(repo).await).await {
            log(&format!("Discord: {e}"));
        }
    }
}

/// An answer only the one who asked sees.
fn private(text: String) -> CreateInteractionResponse {
    CreateInteractionResponse::Message(
        CreateInteractionResponseMessage::new().content(text).ephemeral(true).allowed_mentions(CreateAllowedMentions::new()),
    )
}

#[serenity::async_trait]
impl EventHandler for Handler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        log(&format!("connected to Discord as {}", ready.user.name));
        log(&format!(
            "invite link: https://discord.com/oauth2/authorize?client_id={}&scope=bot+applications.commands&permissions={PERMISSIONS}",
            ready.application.id
        ));
        if self.guilds.is_empty() {
            if let Err(e) = Command::set_global_commands(&ctx.http, vec![overview_command()]).await {
                log(&format!("couldn't register /overview: {e}"));
            }
            return;
        }
        for &guild in &self.guilds {
            if let Err(e) = GuildId::new(guild).set_commands(&ctx.http, vec![overview_command()]).await {
                log(&format!("couldn't register /overview in server {guild}: {e}"));
            }
        }
        // So it doesn't show up twice.
        if let Err(e) = Command::set_global_commands(&ctx.http, vec![]).await {
            log(&format!("couldn't clear the global commands: {e}"));
        }
    }

    async fn interaction_create(&self, ctx: Context, interaction: Interaction) {
        match interaction {
            Interaction::Command(command) if command.data.name == "overview" => self.on_command(&ctx, &command).await,
            Interaction::Component(button) if cards::is_refresh(&button.data.custom_id) => self.on_refresh(&ctx, &button).await,
            _ => {}
        }
    }
}

async fn run() -> Result<()> {
    let (config, token) = settings()?;
    let backend = Backend::new(config.openpres_dev.clone());
    backend.check().await.map_err(|e| anyhow!(e))?;
    let handler = Handler { backend, allowed: config.allowed_users, guilds: config.guild_ids, channels: config.channel_ids };
    let mut client = ClientBuilder::new_with_http(http(&token), GatewayIntents::empty())
        .event_handler(handler)
        .activity(ActivityData::watching("OpenPres · /overview"))
        .await
        .map_err(|e| anyhow!("Discord: {e}"))?;
    let shards = client.shard_manager.clone();
    tokio::spawn(async move {
        let mut terminate = signal(SignalKind::terminate()).expect("a signal handler");
        let mut interrupt = signal(SignalKind::interrupt()).expect("a signal handler");
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
        shards.shutdown_all().await;
    });
    client.start().await.map_err(|e| anyhow!("Discord: {e}. Is {TOKEN_VAR} right?"))?;
    log("stopped");
    Ok(())
}

/// Sends stdin ("title\nbody") to notify_channel_ids, or a DM to each allowed user, through
/// the REST API (no gateway). Fails only if nobody got it.
async fn notify() -> Result<()> {
    let (config, token) = settings()?;
    let (title, body) = read_notification()?;
    if title.is_empty() && body.is_empty() {
        bail!("nothing to send: pipe the message in (the first line is the title)");
    }
    let mut text = format!("**{}**", escape_markdown(&title));
    if !body.is_empty() {
        text += "\n";
        text += &escape_markdown(&body);
    }
    let http = http(&token);
    let mut targets = Vec::new();
    let mut last_error = String::new();
    if config.notify_channel_ids.is_empty() {
        for &user in &config.allowed_users {
            match UserId::new(user).create_dm_channel(&http).await {
                Ok(dm) => targets.push(dm.id),
                Err(e) => last_error = e.to_string(),
            }
        }
    } else {
        targets.extend(config.notify_channel_ids.iter().map(|&id| ChannelId::new(id)));
    }
    let mut reached = 0;
    for channel in targets {
        let mut ok = true;
        for chunk in chunk_lines(&text, LIMIT) {
            let message = CreateMessage::new().content(chunk).allowed_mentions(CreateAllowedMentions::new());
            if let Err(e) = channel.send_message(&http, message).await {
                last_error = e.to_string();
                ok = false;
                break;
            }
        }
        reached += ok as usize;
    }
    if reached == 0 {
        bail!("couldn't send it to anyone ({last_error})");
    }
    Ok(())
}

fn init() -> Result<()> {
    let path = setup::config_path(PROGRAM, CONFIG_VAR);
    let env_file = setup::env_path(&path);
    // Fill in what the old JavaScript bot knew (~/.config/openpres-bot/env).
    let number = |var: &str| setup::old_setting(var).filter(|v| v.parse::<u64>().is_ok());
    let (user, guild, channel) = (number("DISCORD_USER_ID"), number("DISCORD_GUILD_ID"), number("DISCORD_CHANNEL_ID"));
    let token = setup::old_setting("DISCORD_BOT_TOKEN").unwrap_or_default();
    let list = |value: &Option<String>| value.clone().unwrap_or_default();
    let config = format!(
        "# openpres-discord settings (docs/TELEGRAM.md in the OpenPres repository).\n\
         # No secrets here: the bot's token goes in .env next to this file, as {TOKEN_VAR}=...\n\n\
         # Who may use the bot: numeric Discord user ids (Developer Mode on, then right-click\n\
         # yourself > Copy User ID). The bot won't start while this is empty.\n\
         allowed_users = [{}]\n\n\
         # Servers to register /overview in, so it shows at once (right-click the server > Copy\n\
         # Server ID). Empty: everywhere, which can take up to an hour to appear.\n\
         guild_ids = [{}]\n\n\
         # Channels where the bot answers. Empty: any.\n\
         channel_ids = [{}]\n\n\
         # Where `openpres-discord notify` posts. Empty: a DM to each allowed user.\n\
         notify_channel_ids = []\n\n\
         # The backend program (on PATH, or a full path).\n\
         # openpres_dev = \"openpres-dev\"\n",
        list(&user),
        list(&guild),
        list(&channel)
    );
    let env = format!("# The bot's token (Developer Portal > Bot > Reset Token).\n{TOKEN_VAR}={token}\n");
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
        Cmd::Notify => notify().await,
    };
    if let Err(e) = result {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}
