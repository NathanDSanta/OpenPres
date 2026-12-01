#!/usr/bin/env python3
"""End-to-end test: the real openpres-telegram and openpres-dev against fake Telegram and GitHub.

    cd bots && cargo build && python3 tests/integration.py

Uses $CARGO_TARGET_DIR if set (otherwise bots/target). Standard library only.
"""

import json
import os
import pathlib
import signal
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True  # no __pycache__ in the repository
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import fake_apis  # noqa: E402

BOTS = pathlib.Path(__file__).resolve().parent.parent
TARGET = pathlib.Path(os.environ.get("CARGO_TARGET_DIR") or BOTS / "target") / "debug"
GROUP, ME, STRANGER = -100500, 42, 99
TOPICS = {"server": 57, "M": 58, "V": 59, "SD": 60}  # T has none yet: the bot makes it
failures = []


def check(name, ok, detail=""):
    print(("ok    " if ok else "FAIL  ") + name + ("" if ok else f"\n      {detail}"))
    if not ok:
        failures.append(name)
    return ok


def wait(predicate, timeout=10.0):
    end = time.time() + timeout
    while time.time() < end:
        result = predicate()
        if result:
            return result
        time.sleep(0.1)
    return predicate()


def write(path, text, mode=None):
    path = pathlib.Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    if mode:
        path.chmod(mode)


def clean_env(home, base):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("OPENPRES_", "XDG_"))}
    env.update(HOME=str(home), PATH=f"{TARGET}:{env.get('PATH', '')}",
               OPENPRES_TELEGRAM_API=base, OPENPRES_GITHUB_API=base + "/gh")
    return env


def setup_home(home, config, telegram_token=fake_apis.TG_TOKEN, old_state=True):
    write(home / ".config/openpres-telegram/config.toml", config)
    write(home / ".config/openpres-telegram/.env", f"# test\nOPENPRES_TELEGRAM_TOKEN={telegram_token}  # inline comment\n", 0o600)
    write(home / ".config/openpres-dev/.env", f"OPENPRES_GITHUB_TOKEN=\"{fake_apis.GH_TOKEN}\"\n", 0o600)
    if old_state:
        write(home / ".config/openpres-bot/state.json", json.dumps({"group": str(GROUP), "topics": TOPICS}))


def sent(fake, thread="any", contains="", chat=GROUP):
    """sendMessage calls to this chat (and topic: None = General) whose text contains `contains`."""
    def match(p):
        if p.get("chat_id") != chat or contains not in p.get("text", ""):
            return False
        return thread == "any" or p.get("message_thread_id") == thread
    return fake.find("sendMessage", match)


def message_with_button(fake, data):
    with fake.lock:
        for (chat, message_id), m in fake.messages.items():
            rows = (m.get("markup") or {}).get("inline_keyboard") or []
            if any(b.get("callback_data") == data for row in rows for b in row):
                return chat, message_id, m
    return None


def labels(fake, repo, number):
    return [l["name"] for l in fake.repo(repo)["prs"][number]["labels"]]


def main():
    fake = fake_apis.Fake()
    server, base = fake_apis.start(fake)
    fake.missing.add("OpenPres-T")
    fake.add_pr("OpenPres", 97, "chore: the test cameras can show a photo")
    fake.add_pr("OpenPres", 98, "fix: something <small> & quick", labels=["telegram-announced"])
    fake.add_pr("OpenPres", 99, "fix: urgent", base="main", head="hotfix/urgent", labels=["telegram-announced"])
    fake.add_pr("OpenPres-M", 4, "feat: four", labels=["telegram-announced"])
    fake.add_pr("OpenPres-M", 5, "feat: five")
    fake.add_pr("OpenPres-V", 2, "feat: a draft", draft=True)
    fake.add_pr("OpenPres-V", 3, "feat: three")
    fake.add_pr("OpenPres", 100, "feat: merged on GitHub")
    fake.images.update({"a.png": fake_apis.png(), "b.png": fake_apis.png(rgb=(200, 80, 80)), "page.html": b"<html>"})
    fake.add_pr("OpenPres-M", 7, "feat: with pictures", body=(
        "<!-- template -->\n## Why\n\nPictures <b>and</b> words, in **one** place.\n\n## Screenshots\n\n"
        f"![a]({base}/img/a.png)\n![b]({base}/img/b.png)\n![elsewhere](https://example.com/c.png)\n"))
    fake.add_pr("OpenPres-SD", 8, "feat: one picture", body=f"## Why\n\nJust one.\n\n![a]({base}/img/a.png)")
    fake.add_pr("OpenPres-SD", 9, "feat: a broken picture", body=f"Broken: ![x]({base}/img/missing.png) ![y]({base}/img/page.html)")
    manager = fake.repo("OpenPres-M")
    manager.update(ahead=2, tags=["v0.10.0", "v0.10.0.1-beta", "v0.9.0"],
                   runs=[{"name": "Checks", "status": "completed", "conclusion": "success", "html_url": "https://x/runs/1"}])
    fake.repo("OpenPres").update(releases=[
        {"tag_name": "v0.10.0", "prerelease": False, "draft": False, "html_url": "https://x/r/1", "published_at": "2026-12-01T16:12:00Z"}])

    home = pathlib.Path(tempfile.mkdtemp(prefix="openpres-bots-"))
    setup_home(home, f"allowed_users = [{ME}]\ngroup = {GROUP}\npoll_seconds = 5\nimage_hosts = [\"127.0.0.1\"]\n")
    env = clean_env(home, base)
    log_path = home / "telegram.log"
    log = open(log_path, "w")
    bot = subprocess.Popen([str(TARGET / "openpres-telegram"), "run"], env=env, stderr=log, stdout=log)
    try:
        run_bot_checks(fake, bot, home, log_path)
    finally:
        if bot.poll() is None:
            bot.kill()
        log.close()
    run_discord_checks(fake, base)
    run_tool_checks(fake, home, base)
    server.shutdown()
    print()
    if failures:
        print(f"{len(failures)} failed. Bot log: {log_path}")
        print(log_path.read_text()[-3000:])
        sys.exit(1)
    print("all passed")


def run_bot_checks(fake, bot, home, log_path):
    # ---- Start-up ----
    check("starts and reads its token from .env", wait(lambda: fake.sent("getMe")), log_path.read_text())
    scopes = wait(lambda: len(fake.sent("setMyCommands")) >= 2 and [p["scope"]["type"] for _, p in fake.sent("setMyCommands")])
    check("\"/\" menu in the private chat and in the group", scopes == ["chat", "chat_member"], scopes)
    made = wait(lambda: fake.sent("createForumTopic"))
    check("keeps the old bot's topics and only makes the missing one", [p["name"] for _, p in made] == ["Translation (T)"], made)

    # ---- Announcements ----
    check("announces #97 in the server's topic", wait(lambda: sent(fake, 57, "🆕 New pull request\n<b>#97</b>")))
    check("announces M#5 in the Manager's topic", wait(lambda: sent(fake, 58, "<b>M#5</b> feat: five")))
    check("announcement has its Merge button", message_with_button(fake, "merge:OpenPres-M:5") is not None)
    check("labels what it announced", wait(lambda: "telegram-announced" in labels(fake, "OpenPres", 97) and "telegram-announced" in labels(fake, "OpenPres-M", 5)))
    time.sleep(0.5)
    check("doesn't announce labelled pull requests or drafts", not sent(fake, "any", "M#4") and not sent(fake, "any", "V#2"))
    check("an unreachable repository is logged once", wait(lambda: log_path.read_text().count("OpenPres-T") == 1), log_path.read_text())

    def done(key, start):
        m = fake.messages.get(key) or {}
        return m.get("text", "").startswith(start) and not (m.get("markup") or {}).get("inline_keyboard")

    # ---- Pictures and descriptions ----
    album = wait(lambda: fake.find("sendMediaGroup", lambda p: p.get("message_thread_id") == "58"))
    media = json.loads(album[0]["media"]) if album else []
    check("a pull request's pictures come as an album in its topic", len(media) == 2 and all(album[0].get(f"picture{i}", {}).get("size") for i in range(2)), album)
    check("… with a caption on the first", media and media[0].get("caption") == "📷 <b>M#7</b> feat: with pictures" and media[0].get("parse_mode") == "HTML", media)
    m7 = wait(lambda: sent(fake, 58, "<b>M#7</b>"))
    text = m7[0]["text"] if m7 else ""
    check("… then the announcement, with the description's first paragraph", "\n\nPictures &lt;b&gt;and&lt;/b&gt; words, in one place.\n\n" in text, text)
    check("… and a note about the picture from elsewhere", "📷 1 more picture in the pull request" in text, text)
    with fake.lock:
        order = [m for (m, p) in fake.calls if p.get("chat_id") in (GROUP, str(GROUP)) and "M#7" in (p.get("text", "") + p.get("media", ""))]
    check("… in that order", order[:2] == ["sendMediaGroup", "sendMessage"], order)
    check("a picture from elsewhere isn't downloaded", not any("example.com" in str(c) for c in fake.calls))
    photo = wait(lambda: fake.find("sendPhoto", lambda p: p.get("message_thread_id") == "60"))
    check("a single picture comes as a photo", photo and photo[0].get("photo", {}).get("size") and photo[0].get("caption", "").startswith("📷 <b>SD#8</b>"), photo)
    check("a broken picture doesn't stop the announcement", wait(lambda: sent(fake, 60, "<b>SD#9</b>")))
    check("… it's left out and logged", "isn't a picture; left out" in log_path.read_text() and "missing.png" in log_path.read_text(), log_path.read_text()[-1500:])

    # ---- Merged or closed somewhere else ----
    announced_100 = wait(lambda: message_with_button(fake, "merge:100"))
    fake.merge_on_github("OpenPres", 100)
    check("a pull request merged on GitHub: its message says so", wait(lambda: done((GROUP, announced_100[1]), "✅ <b>Merged</b> into develop"), 15),
          fake.messages.get((GROUP, announced_100[1])))
    announced_v3 = wait(lambda: message_with_button(fake, "merge:OpenPres-V:3"))
    fake.message_update("/prs", thread=59)
    listed_v3 = wait(lambda: [k for k, m in fake.messages.items() if m.get("thread") == 59 and m["text"].startswith("<b>V#3</b>")])
    fake.close_on_github("OpenPres-V", 3)
    check("closed without merging: the announcement says so", wait(lambda: done((GROUP, announced_v3[1]), "✖️ <b>Closed</b> without merging"), 15),
          fake.messages.get((GROUP, announced_v3[1])))
    check("… and so does the /prs list", listed_v3 and wait(lambda: done(listed_v3[0], "✖️ <b>Closed</b> without merging")),
          listed_v3 and fake.messages.get(listed_v3[0]))
    # ---- Strangers ----
    fake.message_update("/prs", user=STRANGER)
    check("a stranger's command is refused with their id", wait(lambda: sent(fake, None, "Your Telegram user id is 99")))
    fake.message_update("just chatting", user=STRANGER)
    chat_button = message_with_button(fake, "merge:97")
    fake.button_update("merge:97", chat_button[1], user=STRANGER, thread=57)
    alert = wait(lambda: fake.find("answerCallbackQuery", lambda p: "99" in p.get("text", "")))
    check("a stranger's tap is refused in a pop-up", alert and alert[0].get("show_alert") is True, alert)
    time.sleep(0.5)
    check("ordinary chat from a stranger gets no answer", len(sent(fake, "any", "not allowed")) == 1)
    check("a stranger's tap merges nothing", fake.repo("OpenPres")["prs"][97]["state"] == "open")
    check("refusals are logged", "refused user 99" in log_path.read_text())

    # ---- Merging ----
    fake.message_update("/merge 4", thread=58)
    check("/merge 4 in the Manager's topic merges M#4", wait(lambda: sent(fake, 58, "✅ Merged M#4 into develop: feat: four")))
    fake.button_update("merge:97", chat_button[1], thread=57)
    check("the Merge button merges #97", wait(lambda: sent(fake, 57, "✅ Merged #97 into develop")))
    check("the announcement now says it's merged, without the button", wait(lambda: done((GROUP, chat_button[1]), "✅ <b>Merged</b> into develop · ")),
          fake.messages.get((GROUP, chat_button[1])))
    check("… and keeps the rest of the message", "<b>#97</b> chore: the test cameras" in fake.messages[(GROUP, chat_button[1])]["text"]
          and "New pull request" not in fake.messages[(GROUP, chat_button[1])]["text"])
    fake.message_update("merge all", thread=58)
    m5 = message_with_button(fake, "merge:OpenPres-M:5")
    check("\"merge all\" in a topic merges that repository's", wait(lambda: sent(fake, 58, "✅ Merged M#5")))
    check("… and M#5's announcement says it's merged", wait(lambda: done((GROUP, m5[1]), "✅ <b>Merged</b> into develop")), fake.messages.get((GROUP, m5[1])))
    check("… and leaves the other repositories alone", fake.repo("OpenPres")["prs"][98]["state"] == "open")
    fake.message_update("/mergeall")
    check("/mergeall in General says it's working first", wait(lambda: sent(fake, None, "⏳ Merging every open pull request")))
    left = wait(lambda: sent(fake, None, "Left alone"))
    check("/mergeall in General merges the rest, not into main", left and "#99" in left[0]["text"] and fake.repo("OpenPres")["prs"][98]["merged"], left)
    fake.message_update("merge all", date=time.time() - 3600)
    check("an old \"merge all\" is left", wait(lambda: sent(fake, None, "is from 60 minutes ago, so I left it")))

    # ---- Buttons on older messages ----
    with fake.lock:  # a message from before (the old bot's), which this bot doesn't remember
        fake.messages[(GROUP, 7777)] = {"text": "🆕 New pull request\nM#4 …", "markup": {"inline_keyboard": [[{"text": "✅ Merge M#4", "callback_data": "merge:OpenPres-M:4"}]]}, "thread": 58, "html": True}
    fake.button_update("merge:OpenPres-M:4", 7777, thread=58)
    check("an older message's button, for a merged pull request: says so", wait(lambda: sent(fake, 58, "ℹ️ M#4 was already merged.")))
    check("… and that message is updated too", wait(lambda: done((GROUP, 7777), "✅ <b>Merged</b> into develop")), fake.messages.get((GROUP, 7777)))
    check("forgets the messages of finished pull requests", wait(lambda: not {"server#97", "M#5", "server#100", "V#3"} &
          set(json.loads((home / ".local/share/openpres-telegram/state.json").read_text()).get("posted", {}))))

    # ---- Releases and hotfixes ----
    fake.message_update("/release")
    asked = wait(lambda: sent(fake, None, "Release which one?"))
    buttons = [b["callback_data"] for row in asked[0]["reply_markup"]["inline_keyboard"] for b in row] if asked else []
    check("/release asks first, with a button for each", buttons == ["release:server", "release:M", "release:V", "release:SD", "release:T"], buttons)
    fake.button_update("release:M", fake.next_message)
    check("the Manager's button releases 0.11.0", wait(lambda: sent(fake, None, "🚀 OpenPres Manager 0.11.0: develop went into main")))
    opened = [b for (m, p, b) in fake.gh_calls if m == "POST" and p.endswith("/OpenPres-M/pulls")]
    check("… through a release pull request", opened and opened[0]["title"] == "Release v0.11.0", opened)
    fake.button_update("release:V", fake.next_message, date=time.time() - 3600)
    check("an old release button does nothing", wait(lambda: sent(fake, None, "is from 60 minutes ago, so I didn't release anything")))
    check("… not even a pull request", not [p for (m, p, b) in fake.gh_calls if m == "POST" and p.endswith("/OpenPres-V/pulls")])
    fake.message_update("/hotfix 99")
    check("/hotfix 99 merges the hotfix", wait(lambda: sent(fake, None, "🩹 OpenPres Server: hotfix #99 is in main")))
    fake.message_update("/release X")
    check("an unknown repository is explained", wait(lambda: sent(fake, None, "I don't know \"X\"")))

    # ---- Overview, topics, help ----
    fake.message_update("/overview", thread=58)
    overview = wait(lambda: sent(fake, None, "📊 <b>OpenPres overview</b>"))
    check("/overview goes to General", overview and "Translation (T)" in overview[0]["text"] and "Not reachable" in overview[0]["text"], overview)
    check("… and says so in the topic", wait(lambda: sent(fake, 58, "📊 Sent the overview to General.")))
    fake.message_update("/settopic V", thread=77)
    check("/settopic V answers", wait(lambda: sent(fake, 77, "✅ This is now OpenPres Viewer's topic")))
    state = json.loads((home / ".local/share/openpres-telegram/state.json").read_text())
    check("… and saves it", state["topics"].get("V") == 77 and state["topics"].get("T") == 51, state)
    check("the state file is private", oct((home / ".local/share/openpres-telegram/state.json").stat().st_mode & 0o777) == "0o600")
    before = len(fake.sent("sendMessage"))
    fake.message_update("/start@OtherBot")
    fake.message_update("/help@testbot")
    check("/help@testbot answers", wait(lambda: sent(fake, None, "Commands (type / to see them)")))
    check("… and another bot's command doesn't", len(fake.sent("sendMessage")) == before + 1)
    fake.message_update("/prs", chat=ME, chat_type="private")
    check("works in the private chat too", wait(lambda: sent(fake, None, "No open pull requests", chat=ME) or sent(fake, None, "<b>", chat=ME)))
    check("every HTML message was valid", "can't parse entities" not in log_path.read_text(), log_path.read_text())

    # ---- Stopping ----
    last = fake.next_update - 1
    bot.send_signal(signal.SIGTERM)
    try:
        code = bot.wait(timeout=30)
    except subprocess.TimeoutExpired:
        code = None
    check("stops cleanly on SIGTERM", code == 0, code)
    check("… after confirming what it handled", fake.confirmed == last + 1, (fake.confirmed, last))


def discord_calls(fake, method, path_part):
    with fake.lock:
        return [(p, b) for (m, p, b) in fake.discord_calls if m == method and path_part in p]


def run_discord_checks(fake, base):
    gateway = fake_apis.start_gateway(fake)
    home = pathlib.Path(tempfile.mkdtemp(prefix="openpres-discord-"))
    write(home / ".config/openpres-discord/config.toml", "allowed_users = [555]\nguild_ids = [777]\nchannel_ids = [888]\n")
    write(home / ".config/openpres-discord/.env", f"OPENPRES_DISCORD_TOKEN={fake_apis.DISCORD_TOKEN}\n", 0o600)
    write(home / ".config/openpres-dev/.env", f"OPENPRES_GITHUB_TOKEN={fake_apis.GH_TOKEN}\n", 0o600)
    env = dict(clean_env(home, base), OPENPRES_DISCORD_API=base)
    log_path = home / "discord.log"
    log = open(log_path, "w")
    bot = subprocess.Popen([str(TARGET / "openpres-discord"), "run"], env=env, stderr=log, stdout=log)
    try:
        check("Discord: connects to the gateway", wait(lambda: gateway.ready.is_set(), 20), log_path.read_text())
        presence = (gateway.identify or {}).get("presence", {})
        activity = (presence.get("activities") or [{}])[0]
        check("Discord: no privileged intents, \"Watching OpenPres · /overview\"",
              (gateway.identify or {}).get("intents") == 0 and activity.get("name") == "OpenPres · /overview" and activity.get("type") == 3, gateway.identify)
        registered = wait(lambda: discord_calls(fake, "PUT", "/guilds/777/commands"))
        choices = [c["value"] for c in registered[0][1][0]["options"][0]["choices"]] if registered else []
        check("Discord: registers /overview in the server, with a choice per repository", choices == ["server", "M", "V", "SD", "T"], registered)
        cleared = wait(lambda: [b for (p, b) in discord_calls(fake, "PUT", "/applications/1/commands") if b == []])
        check("Discord: clears the global commands so it doesn't show twice", cleared)
        check("Discord: logs its invite link", wait(lambda: "permissions=2147568640" in log_path.read_text()), log_path.read_text())

        gateway.dispatch("INTERACTION_CREATE", fake_apis.discord_interaction(2, 101))
        check("Discord: /overview says \"thinking…\" first", wait(lambda: [b for (p, b) in discord_calls(fake, "POST", "/interactions/101/") if b["type"] == 5]))
        edited = wait(lambda: discord_calls(fake, "PATCH", "/tok101/messages/@original"), 20)
        body = edited[0][1] if edited else {}
        titles = [e.get("title") for e in body.get("embeds", [])]
        check("Discord: then the cards", titles[:1] == ["📊 Project overview"] and len(titles) == 6, titles)
        buttons = [b.get("custom_id") or b.get("label") for row in body.get("components", []) for b in row["components"]]
        check("Discord: with Refresh and a button per repository", buttons == ["overview", "Server", "M", "V", "SD", "T"], buttons)
        mentions = body.get("allowed_mentions") or {}
        check("Discord: never pings anyone", mentions and not any(mentions.get(k) for k in ("parse", "users", "roles")), mentions)

        gateway.dispatch("INTERACTION_CREATE", fake_apis.discord_interaction(2, 102, options={"repo": "M"}))
        edited = wait(lambda: discord_calls(fake, "PATCH", "/tok102/messages/@original"), 20)
        body = edited[0][1] if edited else {}
        check("Discord: /overview repo:M shows one card", [e.get("title") for e in body.get("embeds", [])] == ["🎛️  Manager (M)"], body.get("embeds"))

        gateway.dispatch("INTERACTION_CREATE", fake_apis.discord_interaction(2, 103, user="666"))
        refused = wait(lambda: discord_calls(fake, "POST", "/interactions/103/"))
        data = refused[0][1].get("data", {}) if refused else {}
        check("Discord: a stranger is told no, with their id, only to them", "666" in data.get("content", "") and data.get("flags") == 64, refused)
        gateway.dispatch("INTERACTION_CREATE", fake_apis.discord_interaction(2, 104, channel="999"))
        moved = wait(lambda: discord_calls(fake, "POST", "/interactions/104/"))
        data = moved[0][1].get("data", {}) if moved else {}
        check("Discord: in another channel it says where to ask", data.get("content") == "Use /overview in <#888>." and data.get("flags") == 64, moved)
        gateway.dispatch("INTERACTION_CREATE", fake_apis.discord_interaction(3, 105, custom_id="overview:M"))
        check("Discord: Refresh updates the same message", wait(lambda: [b for (p, b) in discord_calls(fake, "POST", "/interactions/105/") if b["type"] == 6])
              and wait(lambda: discord_calls(fake, "PATCH", "/tok105/messages/@original"), 20))
        gateway.dispatch("INTERACTION_CREATE", fake_apis.discord_interaction(3, 106, user="666", custom_id="overview"))
        refused = wait(lambda: discord_calls(fake, "POST", "/interactions/106/"))
        check("Discord: a stranger's Refresh is refused too", refused and refused[0][1].get("data", {}).get("flags") == 64, refused)
        check("Discord: refusals are logged", "refused Discord user 666" in log_path.read_text())
    finally:
        bot.send_signal(signal.SIGTERM)
        try:
            code = bot.wait(timeout=20)
        except subprocess.TimeoutExpired:
            bot.kill()
            code = None
        log.close()
    check("Discord: stops cleanly on SIGTERM", code == 0, (code, log_path.read_text()[-2000:]))

    result = subprocess.run([str(TARGET / "openpres-discord"), "notify"], input="Backup *done*\nAll five.\n", env=env,
                            capture_output=True, text=True, timeout=30)
    check("Discord notify exits 0", result.returncode == 0, result.stderr)
    dm = discord_calls(fake, "POST", "/users/@me/channels")
    posted = discord_calls(fake, "POST", "/channels/4444/messages")
    check("Discord notify opens a DM with the allowed user and posts there, escaped",
          dm and dm[-1][1] == {"recipient_id": "555"} and posted and posted[-1][1]["content"] == "**Backup \\*done\\***\nAll five.", (dm, posted))


def run_tool_checks(fake, home, base):
    env = clean_env(home, base)
    tool = str(TARGET / "openpres-dev")

    # notify
    result = subprocess.run([str(TARGET / "openpres-telegram"), "notify", "--repo", "M"], input="Build done\nAll <good> & green\n",
                            env=env, capture_output=True, text=True, timeout=30)
    check("notify exits 0", result.returncode == 0, result.stderr)
    check("notify posts in the repository's topic, escaped", sent(fake, 58, "<b>Build done</b>\nAll &lt;good&gt; &amp; green"))

    # openpres-dev on its own
    result = subprocess.run([tool, "prs", "V"], env=env, capture_output=True, text=True, timeout=30)
    check("openpres-dev prs works in a terminal", result.returncode == 0 and "V#2" in result.stdout and "(draft)" in result.stdout, result)
    result = subprocess.run([tool, "--json", "merge", "--", "12345"], env=env, capture_output=True, text=True, timeout=30)
    answer = json.loads(result.stdout or "{}")
    check("openpres-dev --json says why a merge didn't happen", result.returncode == 1 and answer.get("text") == "❌ #12345: no such pull request.", result)
    result = subprocess.run([tool, "--json", "prs"], env=dict(env, OPENPRES_GITHUB_TOKEN="wrong"), capture_output=True, text=True, timeout=30)
    errors = [e["error"] for e in json.loads(result.stdout or "{}").get("errors", [])]
    check("the environment's token wins over the .env file", errors and all("Bad credentials" in e for e in errors), result)
    no_token = clean_env(pathlib.Path(tempfile.mkdtemp()), base)
    result = subprocess.run([tool, "--json", "prs"], env=no_token, capture_output=True, text=True, timeout=30)
    check("no GitHub token is a clear error", result.returncode == 1 and "no GitHub token" in json.loads(result.stdout)["error"], result)

    # init, filled in from the old bot's settings
    fresh = pathlib.Path(tempfile.mkdtemp(prefix="openpres-init-"))
    write(fresh / ".config/openpres-bot/env", f"TELEGRAM_BOT_TOKEN=123:abc\nTELEGRAM_USER_ID={ME}\nTELEGRAM_GROUP_ID={GROUP}\nGH_TOKEN=ghp_x\n"
                                              "DISCORD_BOT_TOKEN=d.t\nDISCORD_USER_ID=555\nDISCORD_GUILD_ID=777\n")
    fresh_env = clean_env(fresh, base)
    for program in ("openpres-telegram", "openpres-discord", "openpres-dev"):
        result = subprocess.run([str(TARGET / program), "init"], env=fresh_env, capture_output=True, text=True, timeout=30)
        check(f"{program} init", result.returncode == 0 and "created" in result.stdout, result)
    config = (fresh / ".config/openpres-telegram/config.toml").read_text()
    check("init fills in the user and the group", f"allowed_users = [{ME}]" in config and f"group = {GROUP}" in config, config)
    env_file = fresh / ".config/openpres-telegram/.env"
    check("init moves the token to a private .env", "OPENPRES_TELEGRAM_TOKEN=123:abc" in env_file.read_text() and oct(env_file.stat().st_mode & 0o777) == "0o600")
    discord = (fresh / ".config/openpres-discord/config.toml").read_text()
    check("init fills in Discord's user and server", "allowed_users = [555]" in discord and "guild_ids = [777]" in discord, discord)
    check("init fills in the GitHub token", "OPENPRES_GITHUB_TOKEN=ghp_x" in (fresh / ".config/openpres-dev/.env").read_text())
    result = subprocess.run([str(TARGET / "openpres-telegram"), "init"], env=fresh_env, capture_output=True, text=True, timeout=30)
    check("init never overwrites", result.stdout.count("kept (already there)") == 2, result.stdout)

    # Refusing to start
    for name, config, needle in [
        ("a token in config.toml", f"token = \"123:abc\"\nallowed_users = [{ME}]\n", "found a token in"),
        ("an empty allowlist", "allowed_users = []\n", "allowed_users is empty"),
    ]:
        bad = pathlib.Path(tempfile.mkdtemp())
        setup_home(bad, config, old_state=False)
        result = subprocess.run([str(TARGET / "openpres-telegram"), "run"], env=clean_env(bad, base), capture_output=True, text=True, timeout=30)
        check(f"won't start with {name}", result.returncode == 1 and needle in result.stderr, result.stderr)
    bad = pathlib.Path(tempfile.mkdtemp())
    setup_home(bad, f"allowed_users = [{ME}]\n", telegram_token="", old_state=False)
    result = subprocess.run([str(TARGET / "openpres-telegram"), "run"], env=clean_env(bad, base), capture_output=True, text=True, timeout=30)
    check("won't start without a token", result.returncode == 1 and "no bot token" in result.stderr, result.stderr)
    setup_home(bad, f"allowed_users = [{ME}]\n", telegram_token="wrong", old_state=False)
    result = subprocess.run([str(TARGET / "openpres-telegram"), "run"], env=clean_env(bad, base), capture_output=True, text=True, timeout=30)
    check("a wrong token is a clear error", result.returncode == 1 and "Unauthorized" in result.stderr, result.stderr)


if __name__ == "__main__":
    main()
