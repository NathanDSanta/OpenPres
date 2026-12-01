# The Telegram and Discord bots

Two bots look after the five OpenPres repositories: the server (OpenPres), the Manager
(**M**, OpenPres-M), the viewer app (**V**, OpenPres-V), the Stream Deck plugin (**SD**,
OpenPres-SD) and the Translation app (**T**, OpenPres-T).

- **Telegram** (@natandsantacbot), in the "OpenPres" group: a topic per repository, a message
  with a **✅ Merge** button for every new pull request, merging, stable releases and
  hotfixes on request, and an overview.
- **Discord**: `/overview`, the same overview as cards.

Both are thin front ends for **`openpres-dev`**, a command-line program that does the actual
work on GitHub and also runs on its own in a terminal. They're built the same way as the
repoman and Kestrel bots: Rust, a shared library, one small program per chat app, settings
in TOML, tokens only in `.env` files, and a strict allowlist of user ids.

The code is in [`bots/`](../bots):

| Crate | What it is |
|---|---|
| `bots/openpres-dev` | The backend: pull requests, merges, releases, hotfixes, overview, labels. Prints text, or JSON with `--json` (what the bots read). |
| `bots/common` | `openpres-botkit`: what both bots share (calling openpres-dev, settings and secrets, chunking long text, notifications). |
| `bots/telegram` | `openpres-telegram`: the Telegram bot. |
| `bots/discord` | `openpres-discord`: the Discord bot. |

## Using it on Telegram

In a repository's topic, commands act on that repository. In General (or in a private chat
with the bot), add **M**, **V**, **SD** or **T**; nothing means the server.

| In Telegram | What happens |
|---|---|
| **✅ Merge #33** / **✅ Merge M#4** button | Merges that pull request (**Create a merge commit**). The reply says ✅ merged, or why not (conflicts, stacked on another pull request…). |
| `/merge 33`, `/merge M 4` | The same, typed. `/merge` on its own lists the open pull requests to pick from. |
| `/mergeall` or `merge all` | Merges every open pull request into `develop`, oldest first, and says how each went: in a topic only that repository's, in General all of them. Not drafts, and not the ones into `main` (those are `/release` and `/hotfix`). Only counts if the bot gets it within 10 minutes, so a late one doesn't merge pull requests opened since. |
| `/release` | Asks which repository (in a topic: whether to release that one), with a button. The button is a **stable release**: `develop` goes into `main` through a pull request the bot opens and merges at once, and X.**Y+1**.0 is built and published. Refused while develop's checks run or after they fail, and when develop has nothing new. A button older than 10 minutes does nothing. |
| `/release M` | The same without asking. |
| `/hotfix 12`, `/hotfix M 12` | Merges **hotfix** pull request #12 (a `hotfix/…` branch into `main`): X.Y.**Z+1** is published, then the fix goes into `develop` and a beta with it follows. |
| `/prs` | The open pull requests, each with its button (in a topic: that repository's). |
| `/overview` | Where every repository stands, posted in General. |
| `/settopic M` | Makes the topic it's sent in the Manager's. |
| `/help` | The commands. Typing `/` shows them as a menu. |

- **Each new pull request comes with its pictures.** The screenshots in its description (from
  GitHub only) come first, as an album, then the message with the first paragraph of its
  description and the Merge button. A picture that can't be downloaded is left out (and
  logged); the message says how many more are in the pull request.
- **Merged pull requests say so.** Once a pull request is merged (with its button, `/merge`,
  `merge all`, `/hotfix`, or on GitHub), every message with its button changes to
  "✅ Merged into develop · 1 Dec, 17:44" and loses the button, so nothing merged can be
  tapped again. One closed without merging says "✖️ Closed without merging". The bot looks
  at GitHub every minute (`poll_seconds`). Tapping the button of an older message, from
  before the bot remembered it, updates that message too.
- **Only the allowed users** (`allowed_users`, numeric ids) can use it. Anyone else who sends
  a command or taps a button is told no, with their own user id, and it's logged.
- **Betas need nothing from you:** they're published from `develop` by themselves
  (docs/RELEASING.md). Major releases (X+1) only when Nathan asks for one.
- **It merges into** `develop`, `main` and `gh-pages` (the website). **Stacked pull
  requests** (based on another pull request's branch) are refused: merge the one below first.
- **Drafts aren't announced** until they're marked ready. Announced pull requests get the
  label `telegram-announced`; removing it makes the bot announce that one again.

## Using it on Discord

`/overview` shows a summary card and a card per repository, coloured by how develop's checks
are doing, with a **🔄 Refresh** button and a button to each repository. `/overview repo:M`
shows one repository with all its pull requests. Only the allowed users get an answer (others
see their own id, only to them), and with `channel_ids` set only in those channels.

## Using openpres-dev in a terminal

```bash
openpres-dev prs              # the open pull requests of all five
openpres-dev prs M            # the Manager's
openpres-dev merge M 4        # merge M#4 (merge commit); `merge 97` for the server
openpres-dev merge-all        # every open pull request into develop, oldest first
openpres-dev release M        # a stable release of the Manager
openpres-dev hotfix M 12      # merge a hotfix pull request
openpres-dev overview         # where everything stands
openpres-dev --json overview  # the same as JSON (what the bots read)
```

## Setting it up (once, on the Linux machine)

Needs Rust (`rustup`, stable) and git.

1. **Install the three programs** (into `~/.cargo/bin`):

   ```bash
   git clone https://github.com/NathanDSanta/OpenPres.git ~/src/OpenPres   # or git pull
   cd ~/src/OpenPres
   cargo install --locked --path bots/openpres-dev
   cargo install --locked --path bots/telegram
   cargo install --locked --path bots/discord     # only if you use Discord
   ```

2. **Create the settings.** Each `init` writes a commented `config.toml` and a `.env`
   (mode 600) and never overwrites. If the old JavaScript bot's `~/.config/openpres-bot/env`
   is there, they're filled in from it.

   ```bash
   openpres-dev init
   openpres-telegram init
   openpres-discord init
   ```

   | File | What goes in it |
   |---|---|
   | `~/.config/openpres-dev/.env` | `OPENPRES_GITHUB_TOKEN=`: a fine-grained token (below). |
   | `~/.config/openpres-telegram/config.toml` | `allowed_users = [your id]` (@userinfobot tells you), `group = -100…` (the group's id). |
   | `~/.config/openpres-telegram/.env` | `OPENPRES_TELEGRAM_TOKEN=`: the token from @BotFather. |
   | `~/.config/openpres-discord/config.toml` | `allowed_users`, `guild_ids` (registers `/overview` in your server at once), `channel_ids` (where it answers; empty = anywhere), `notify_channel_ids`. |
   | `~/.config/openpres-discord/.env` | `OPENPRES_DISCORD_TOKEN=`: Developer Portal → Bot → Reset Token. |

   **Tokens never go in a `config.toml`** (it's safe to keep those in a dotfiles repository; the
   bots refuse to start if they find a token there). Keep the `.env` files out of git.

3. **The GitHub token:** GitHub → Settings → Developer settings → Personal access tokens →
   Fine-grained tokens (edit the old merge token, or make a new one):
   - **Repository access:** `NathanDSanta/OpenPres`, `OpenPres-M`, `OpenPres-V`, `OpenPres-SD`
     and `OpenPres-T`.
   - **Permissions:** Contents, Pull requests and Issues (for the label): read and write;
     Actions: read (develop's checks, before `/release`); Workflows: read and write (to merge
     pull requests that change `.github/workflows`).

   Merges are made as you, so they start the other workflows as usual: merging into `main`
   publishes the release.

4. **Telegram:** the group needs **Topics** on, and the bot must be an **admin who can manage
   topics** (it makes a topic per repository the first time; as an admin it also sees a plain
   "merge all"). The topics of the old bot are kept: on its first start the new bot reads
   `~/.config/openpres-bot/state.json`. To use topics you made yourself, send `/settopic M`
   (or V, SD, T, server) in each.

5. **Discord** (optional): Developer Portal → New Application → **Bot** → Reset Token. No
   privileged intents are needed (slash commands only). The bot prints its invite link, with
   the right permissions, in its log when it starts.

6. **Run them as systemd user services.** Stop the old bot first: only one program may read
   the Telegram bot's messages.

   ```bash
   systemctl --user disable --now openpres-bot      # the old JavaScript bot, if it's there
   cp bots/systemd/openpres-telegram.service bots/systemd/openpres-discord.service ~/.config/systemd/user/
   systemctl --user daemon-reload
   systemctl --user enable --now openpres-telegram openpres-discord
   loginctl enable-linger "$USER"                    # keep them running when logged out
   journalctl --user -u openpres-telegram -f         # what it's doing
   ```

   Send `/help` to the bot to check it answers.

**Updating:** `git pull`, the same `cargo install` lines, then
`systemctl --user restart openpres-telegram openpres-discord`.

## Notifications from anything else

Both bots have a `notify` command: pipe a message into it, the first line being the title.

```bash
printf 'Backup done\nAll five repositories.\n' | openpres-telegram notify          # General
printf 'Build failed\nSee the log.\n' | openpres-telegram notify --repo M           # the Manager's topic
printf 'Backup done\n' | openpres-discord notify                                    # notify_channel_ids, or DMs
```

It exits with an error only if nobody could be reached.

## When something's wrong

The log says what to fix: `journalctl --user -u openpres-telegram -n 50`.

- **"allowed_users is empty" / "found a token in config.toml" / "no bot token"**: the file
  it names needs fixing. The service retries every 30 seconds.
- **"could not run `openpres-dev`"**: install it (step 1); the service looks in `~/.cargo/bin`.
- **"another program is reading this bot's messages"**: the old bot (or a second copy) is
  still running. Stop it.
- **"reading the pull requests: OpenPres-X: Not Found"**: the GitHub token doesn't reach that
  repository.

## Testing changes

```bash
cd bots
cargo test --workspace
cargo build && python3 tests/integration.py   # the real programs against fake Telegram and GitHub
```
