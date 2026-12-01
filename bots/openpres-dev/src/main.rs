//! openpres-dev: pull requests, merges, releases and an overview of the five OpenPres
//! repositories, from a terminal. The OpenPres bots run it with --json (docs/TELEGRAM.md).

use anyhow::{anyhow, bail, Context, Result};
use clap::{Parser, Subcommand};
use openpres_dev::github::{GitHub, DEFAULT_API};
use openpres_dev::model::Failure;
use openpres_dev::repos::{RepoId, ALL};
use openpres_dev::{ops, setup, text};
use serde::{Deserialize, Serialize};

const PROGRAM: &str = "openpres-dev";
const TOKEN_VAR: &str = "OPENPRES_GITHUB_TOKEN";
const DEFAULT_OWNER: &str = "NathanDSanta";

#[derive(Parser)]
#[command(
    name = PROGRAM,
    version,
    about = "Pull requests, merges, releases and an overview of the five OpenPres repositories.",
    after_help = "Repositories: server (OpenPres), M (OpenPres-M), V (OpenPres-V), SD (OpenPres-SD), T (OpenPres-T).\nSettings: ~/.config/openpres-dev/config.toml; the GitHub token in ~/.config/openpres-dev/.env as OPENPRES_GITHUB_TOKEN=..."
)]
struct Cli {
    /// Print one JSON value instead of text (what the bots read)
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// The open pull requests (of one repository, or of all five)
    Prs { repo: Option<String> },
    /// One pull request, as it is now
    Pr { repo: String, number: u64 },
    /// Merge a pull request with a merge commit: `merge M 4`, or `merge 97` for the server
    Merge {
        #[arg(num_args = 1..=2, required = true, value_name = "[REPO] NUMBER")]
        args: Vec<String>,
    },
    /// Merge every open pull request into develop (or gh-pages), oldest first; not the ones into main
    MergeAll { repo: Option<String> },
    /// A stable release: develop goes into main (version X.Y+1.0)
    Release { repo: String },
    /// Merge a hotfix pull request (a hotfix/… branch into main): version X.Y.Z+1
    Hotfix {
        #[arg(num_args = 1..=2, required = true, value_name = "[REPO] NUMBER")]
        args: Vec<String>,
    },
    /// Where every repository stands (or one)
    Overview { repo: Option<String> },
    /// Add a label to a pull request
    Label { repo: String, number: u64, label: String },
    /// Create a starter config file and an empty .env (mode 600), and print where they are
    Init,
}

#[derive(Deserialize, Default)]
struct Config {
    /// Only here to catch a token pasted into the wrong file.
    #[serde(default)]
    token: Option<String>,
    /// Who owns the five repositories on GitHub.
    #[serde(default)]
    owner: Option<String>,
    /// GitHub's API (only changed for tests).
    #[serde(default)]
    api: Option<String>,
}

fn repo(word: &str) -> Result<RepoId> {
    RepoId::parse(word).ok_or_else(|| anyhow!("unknown repository \"{word}\": use server, M, V, SD or T"))
}

/// "[REPO] NUMBER" → the repository (the server if left out) and the number.
fn repo_and_number(args: &[String]) -> Result<(RepoId, u64)> {
    let (word, number) = match args {
        [number] => ("server", number),
        [word, number] => (word.as_str(), number),
        _ => bail!("give a pull request's number, and its repository if it isn't the server"),
    };
    let number = number.trim_start_matches('#').parse().map_err(|_| anyhow!("\"{number}\" isn't a pull request number"))?;
    Ok((repo(word)?, number))
}

fn scope(word: &Option<String>) -> Result<Vec<RepoId>> {
    Ok(match word {
        Some(word) => vec![repo(word)?],
        None => ALL.to_vec(),
    })
}

fn github() -> Result<GitHub> {
    let path = setup::config_path(PROGRAM, "OPENPRES_DEV_CONFIG");
    let config: Config = setup::load_optional_config(&path)?;
    setup::refuse_token_in_config(&config.token, &path, TOKEN_VAR)?;
    let env_file = setup::env_path(&path);
    let Some(token) = setup::read_secret(TOKEN_VAR, &env_file) else {
        bail!(
            "no GitHub token: put {TOKEN_VAR}=... in {} (a fine-grained token that reaches the five OpenPres repositories; docs/TELEGRAM.md says which permissions). `{PROGRAM} init` creates the file.",
            env_file.display()
        );
    };
    let api = std::env::var("OPENPRES_GITHUB_API").ok().filter(|a| !a.is_empty()).or(config.api).unwrap_or_else(|| DEFAULT_API.into());
    GitHub::new(&api, config.owner.as_deref().unwrap_or(DEFAULT_OWNER), &token)
}

/// Prints the answer: JSON with --json, otherwise the text. `ok` = false exits with 1.
fn show<T: Serialize>(json: bool, value: &T, text: String, ok: bool) -> Result<bool> {
    if json {
        println!("{}", serde_json::to_string(value)?);
    } else {
        println!("{text}");
    }
    Ok(ok)
}

fn init() -> Result<bool> {
    let path = setup::config_path(PROGRAM, "OPENPRES_DEV_CONFIG");
    let env_file = setup::env_path(&path);
    let config = "# openpres-dev settings (docs/TELEGRAM.md in the OpenPres repository).\n\
                  # No secrets here: the GitHub token goes in .env next to this file, as OPENPRES_GITHUB_TOKEN=...\n\n\
                  # Who owns the five OpenPres repositories on GitHub.\n\
                  # owner = \"NathanDSanta\"\n";
    let token = setup::old_setting("GH_TOKEN").unwrap_or_default();
    let env = format!(
        "# A fine-grained GitHub token that reaches OpenPres, OpenPres-M, -V, -SD and -T\n\
         # (Contents, Pull requests, Issues: read and write; Actions: read; Workflows: read and write).\n\
         {TOKEN_VAR}={token}\n"
    );
    for (file, content, private) in [(&path, config, false), (&env_file, env.as_str(), true)] {
        let made = setup::write_new(file, content, private)?;
        println!("{} {}", if made { "created" } else { "kept (already there)" }, file.display());
    }
    if !token.is_empty() {
        println!("The token came from the old bot's settings (~/.config/openpres-bot/env).");
    }
    Ok(true)
}

async fn run(cli: Cli) -> Result<bool> {
    let json = cli.json;
    if let Cmd::Init = cli.cmd {
        return init();
    }
    let gh = github()?;
    match cli.cmd {
        Cmd::Prs { repo } => {
            let list = ops::prs(&gh, &scope(&repo)?).await;
            let ok = list.errors.is_empty();
            show(json, &list, text::prs(&list), ok)
        }
        Cmd::Pr { repo: word, number } => {
            let pr = ops::pr(&gh, repo(&word)?, number).await?;
            show(json, &serde_json::json!({ "pr": pr }), text::pr(&pr), true)
        }
        Cmd::Merge { args } => {
            let (repo, number) = repo_and_number(&args)?;
            let outcome = ops::merge(&gh, repo, number, None).await?;
            show(json, &outcome, outcome.text.clone(), outcome.ok)
        }
        Cmd::MergeAll { repo } => {
            let all = ops::merge_all(&gh, &scope(&repo)?).await?;
            let ok = all.results.iter().all(|r| r.ok);
            show(json, &all, all.text.clone(), ok)
        }
        Cmd::Release { repo: word } => {
            let outcome = ops::release(&gh, repo(&word)?).await?;
            show(json, &outcome, outcome.text.clone(), outcome.ok)
        }
        Cmd::Hotfix { args } => {
            let (repo, number) = repo_and_number(&args)?;
            let outcome = ops::hotfix(&gh, repo, number).await?;
            show(json, &outcome, outcome.text.clone(), outcome.ok)
        }
        Cmd::Overview { repo } => {
            let ov = ops::overview(&gh, &scope(&repo)?).await;
            show(json, &ov, text::overview(&ov), true)
        }
        Cmd::Label { repo: word, number, label } => {
            ops::label(&gh, repo(&word)?, number, &label).await.context("labelling")?;
            show(json, &serde_json::json!({ "ok": true }), format!("Labelled {}.", repo(&word)?.label(number)), true)
        }
        Cmd::Init => unreachable!(),
    }
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let json = cli.json;
    match run(cli).await {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(e) => {
            if json {
                let failure = Failure { ok: false, error: format!("{e:#}") };
                println!("{}", serde_json::to_string(&failure).unwrap_or_default());
            }
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
    }
}
