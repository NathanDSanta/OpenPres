"""Fake Telegram Bot API and GitHub REST API for testing the OpenPres bots (standard library only).

Telegram lives under /bot<token>/<method>, GitHub under /gh/repos/<owner>/<repo>/..., and
pictures under /img/<name>.png. The test changes `fake.repos` and `fake.updates` directly and
reads what the bots did from `fake.calls` and `fake.messages`.
"""

import base64
import hashlib
import json
import queue
import re
import socket
import threading
import time
import zlib
import struct
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

TG_TOKEN = "test-token"
GH_TOKEN = "test-gh"
DISCORD_TOKEN = "test-discord"
DISCORD_APP = "1"
ALLOWED_TAGS = {"b", "strong", "i", "em", "u", "s", "a", "code", "pre", "blockquote"}


def png(width=4, height=3, rgb=(80, 120, 200)):
    """A tiny valid PNG."""
    raw = b"".join(b"\x00" + bytes(rgb) * width for _ in range(height))
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))


def check_html(text):
    """What Telegram says when HTML uses a tag it doesn't know or isn't closed."""
    stack = []
    for closing, tag in re.findall(r"<(/?)([a-zA-Z0-9-]+)[^>]*>", text):
        tag = tag.lower()
        if tag not in ALLOWED_TAGS:
            return f"Bad Request: can't parse entities: Unsupported start tag \"{tag}\""
        if closing:
            if not stack or stack.pop() != tag:
                return f"Bad Request: can't parse entities: Unexpected end tag \"{tag}\""
        else:
            stack.append(tag)
    if stack:
        return "Bad Request: can't parse entities: Can't find end tag"
    if re.search(r"&(?!(lt|gt|amp|quot);)", text):
        return "Bad Request: can't parse entities: Unsupported HTML entity"
    return None


class Fake:
    def __init__(self, owner="NathanDSanta"):
        self.owner = owner
        self.lock = threading.Lock()
        self.updates = []
        self.next_update = 1
        self.confirmed = 0
        self.calls = []          # (method, params) for every Telegram call
        self.messages = {}       # (chat, message_id) -> {"text", "markup", "thread", "html"}
        self.next_message = 1000
        self.next_topic = 50
        self.gh_calls = []       # (method, path, body)
        self.images = {}         # name -> bytes
        self.repos = {}          # repo name -> {"prs": {n: pr}, "labels": set(), "tags": [], "releases": [], "ahead": 0, "runs": []}
        self.missing = set()     # repositories that answer 404
        self.discord_calls = []  # (method, path, body) for Discord's REST API
        self.gateway = None      # the fake Discord gateway (start_gateway)

    # ---- Test helpers ----

    def repo(self, name):
        return self.repos.setdefault(name, {"prs": {}, "labels": set(), "tags": [], "releases": [], "ahead": 0, "runs": []})

    def add_pr(self, repo, number, title, base="develop", head=None, draft=False, labels=(), body=""):
        pr = {
            "number": number, "title": title, "state": "open", "draft": draft, "merged": False, "merged_at": None,
            "mergeable": True, "body": body,
            "html_url": f"https://github.com/{self.owner}/{repo}/pull/{number}",
            "base": {"ref": base}, "head": {"ref": head or f"feature/pr-{number}", "sha": f"sha{number}"},
            "labels": [{"name": name} for name in labels],
        }
        self.repo(repo)["prs"][number] = pr
        return pr

    def merge_on_github(self, repo, number):
        pr = self.repo(repo)["prs"][number]
        pr.update(state="closed", merged=True, merged_at=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()))

    def close_on_github(self, repo, number):
        self.repo(repo)["prs"][number]["state"] = "closed"

    def push(self, update):
        with self.lock:
            update["update_id"] = self.next_update
            self.next_update += 1
            self.updates.append(update)
            return update["update_id"]

    def message_update(self, text, user=42, chat=-100500, thread=None, date=None, chat_type="supergroup"):
        with self.lock:
            self.next_message += 1
            message_id = self.next_message
        message = {"message_id": message_id, "date": int(date if date is not None else time.time()), "text": text,
                   "from": {"id": user, "is_bot": False, "first_name": "U"},
                   "chat": {"id": chat, "type": chat_type, "title": "OpenPres" if chat < 0 else None}}
        if thread:
            message["message_thread_id"] = thread
            message["is_topic_message"] = True
        self.push({"message": message})
        return message_id

    def button_update(self, data, message_id, user=42, chat=-100500, thread=None, date=None):
        message = {"message_id": message_id, "date": int(date if date is not None else time.time()),
                   "chat": {"id": chat, "type": "supergroup" if chat < 0 else "private"}, "text": "…"}
        if thread:
            message["message_thread_id"] = thread
            message["is_topic_message"] = True
        self.push({"callback_query": {"id": f"q{self.next_update}", "from": {"id": user, "is_bot": False, "first_name": "U"},
                                      "data": data, "message": message}})

    def sent(self, method=None):
        with self.lock:
            return [(m, p) for (m, p) in self.calls if method is None or m == method]

    def find(self, method, pred):
        return [p for (m, p) in self.sent(method) if pred(p)]


def make_handler(fake):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def reply(self, status, body, content_type="application/json"):
            data = body if isinstance(body, bytes) else json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            try:
                self.wfile.write(data)
            except (BrokenPipeError, ConnectionResetError):
                pass  # the bot was stopped while waiting

        def body(self):
            length = int(self.headers.get("Content-Length") or 0)
            return self.rfile.read(length) if length else b""

        def do_GET(self):
            self.route("GET")

        def do_POST(self):
            self.route("POST")

        def do_PUT(self):
            self.route("PUT")

        def do_PATCH(self):
            self.route("PATCH")

        def route(self, method):
            url = urlparse(self.path)
            if url.path.startswith("/img/"):
                name = url.path[len("/img/"):]
                data = fake.images.get(name)
                return self.reply(200, data, "image/png") if data else self.reply(404, {"message": "no such picture"})
            if url.path.startswith("/bot"):
                return self.telegram(url)
            if url.path.startswith("/gh/"):
                return self.github(method, url)
            if url.path.startswith("/api/v10/"):
                return self.discord(method, url)
            self.reply(404, {"message": "not here"})

        # ---- Telegram ----

        def telegram(self, url):
            token, _, name = url.path[len("/bot"):].partition("/")
            raw = self.body()
            if token != TG_TOKEN:
                return self.reply(401, {"ok": False, "error_code": 401, "description": "Unauthorized"})
            content_type = self.headers.get("Content-Type", "")
            if content_type.startswith("multipart/form-data"):
                params = parse_multipart(raw, content_type)
            else:
                params = json.loads(raw or b"{}")
            with fake.lock:
                fake.calls.append((name, params))
            ok = lambda result: self.reply(200, {"ok": True, "result": result})
            fail = lambda description, code=400: self.reply(code, {"ok": False, "error_code": code, "description": description})
            if name == "getMe":
                return ok({"id": 1, "is_bot": True, "first_name": "OpenPres", "username": "testbot"})
            if name == "getUpdates":
                offset = int(params.get("offset") or 0)
                timeout = float(params.get("timeout") or 0)
                deadline = time.time() + min(timeout, 0.5)
                while True:
                    with fake.lock:
                        fake.confirmed = max(fake.confirmed, offset)
                        pending = [u for u in fake.updates if u["update_id"] >= offset]
                    if pending or time.time() >= deadline:
                        return ok(pending)
                    time.sleep(0.05)
            if name in ("sendMessage", "editMessageText"):
                if params.get("parse_mode") == "HTML":
                    problem = check_html(params.get("text", ""))
                    if problem:
                        return fail(problem)
            if name == "sendMessage":
                with fake.lock:
                    fake.next_message += 1
                    message_id = fake.next_message
                    fake.messages[(params["chat_id"], message_id)] = {
                        "text": params.get("text", ""), "markup": params.get("reply_markup"),
                        "thread": params.get("message_thread_id"), "html": params.get("parse_mode") == "HTML"}
                return ok({"message_id": message_id, "date": int(time.time()), "chat": {"id": params["chat_id"]}, "text": params.get("text")})
            if name in ("sendPhoto", "sendDocument"):
                with fake.lock:
                    fake.next_message += 1
                    return ok({"message_id": fake.next_message, "date": int(time.time())})
            if name == "sendMediaGroup":
                media = json.loads(params.get("media", "[]"))
                ids = []
                with fake.lock:
                    for _ in media:
                        fake.next_message += 1
                        ids.append(fake.next_message)
                return ok([{"message_id": i, "date": int(time.time())} for i in ids])
            if name == "editMessageText":
                key = (params["chat_id"], params["message_id"])
                with fake.lock:
                    if key not in fake.messages:
                        return fail("Bad Request: message to edit not found")
                    old = fake.messages[key]
                    if old["text"] == params.get("text") and old["markup"] == params.get("reply_markup"):
                        return fail("Bad Request: message is not modified: specified new message content and reply markup are exactly the same")
                    old.update(text=params.get("text", ""), markup=params.get("reply_markup"))
                return ok({"message_id": params["message_id"]})
            if name == "editMessageReplyMarkup":
                key = (params["chat_id"], params["message_id"])
                with fake.lock:
                    if key in fake.messages:
                        fake.messages[key]["markup"] = params.get("reply_markup")
                return ok(True)
            if name == "createForumTopic":
                with fake.lock:
                    fake.next_topic += 1
                    return ok({"message_thread_id": fake.next_topic, "name": params.get("name")})
            return ok(True)

        # ---- GitHub ----

        def github(self, method, url):
            raw = self.body()
            body = json.loads(raw) if raw else None
            with fake.lock:
                fake.gh_calls.append((method, url.path + ("?" + url.query if url.query else ""), body))
            if self.headers.get("Authorization") != f"Bearer {GH_TOKEN}":
                return self.reply(401, {"message": "Bad credentials"})
            m = re.match(r"^/gh/repos/([^/]+)/([^/]+)(/.*)?$", url.path)
            if not m or m.group(1) != fake.owner:
                return self.reply(404, {"message": "Not Found"})
            name, path = m.group(2), m.group(3) or ""
            if name in fake.missing:
                return self.reply(404, {"message": "Not Found"})
            repo = fake.repo(name)
            query = {k: v[0] for k, v in parse_qs(url.query).items()}
            prs = repo["prs"]
            if method == "GET" and path == "/pulls":
                state = query.get("state", "open")
                found = [pr for pr in prs.values() if state == "all" or pr["state"] == state]
                if "base" in query:
                    found = [pr for pr in found if pr["base"]["ref"] == query["base"]]
                if "head" in query:
                    found = [pr for pr in found if pr["head"]["ref"] == query["head"].split(":")[-1]]
                return self.reply(200, sorted(found, key=lambda pr: -pr["number"]))
            m = re.match(r"^/pulls/(\d+)(/merge)?$", path)
            if m:
                number = int(m.group(1))
                pr = prs.get(number)
                if not pr:
                    return self.reply(404, {"message": "Not Found"})
                if m.group(2) and method == "PUT":
                    if pr["state"] != "open":
                        return self.reply(405, {"message": "Pull Request is not mergeable"})
                    if body.get("sha") != pr["head"]["sha"]:
                        return self.reply(409, {"message": "Head branch was modified"})
                    pr.update(state="closed", merged=True, merged_at=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()))
                    return self.reply(200, {"merged": True, "message": "Pull Request successfully merged"})
                return self.reply(200, pr)
            if method == "POST" and path == "/pulls":
                number = max(list(prs) + [100]) + 1
                pr = fake.add_pr(name, number, body["title"], base=body["base"], head=body["head"], body=body.get("body", ""))
                return self.reply(201, pr)
            if method == "POST" and path == "/labels":
                if body["name"] in repo["labels"]:
                    return self.reply(422, {"message": "Validation Failed"})
                repo["labels"].add(body["name"])
                return self.reply(201, {"name": body["name"]})
            m = re.match(r"^/issues/(\d+)/labels$", path)
            if m and method == "POST":
                pr = prs.get(int(m.group(1)))
                if not pr:
                    return self.reply(404, {"message": "Not Found"})
                for label in body["labels"]:
                    if label not in [l["name"] for l in pr["labels"]]:
                        pr["labels"].append({"name": label})
                return self.reply(200, pr["labels"])
            if path == "/compare/main...develop":
                return self.reply(200, {"ahead_by": repo["ahead"], "commits": [{"sha": "develop-head"}] if repo["ahead"] else []})
            if path == "/actions/runs":
                return self.reply(200, {"workflow_runs": repo["runs"]})
            if path == "/tags":
                return self.reply(200, [{"name": tag} for tag in repo["tags"]])
            if path == "/releases":
                return self.reply(200, repo["releases"])
            return self.reply(404, {"message": "Not Found"})

        # ---- Discord (REST) ----

        def discord(self, method, url):
            raw = self.body()
            body = json.loads(raw) if raw else None
            path = url.path[len("/api/v10"):]
            with fake.lock:
                fake.discord_calls.append((method, path, body))
            if self.headers.get("Authorization") != f"Bot {DISCORD_TOKEN}":
                return self.reply(401, {"message": "401: Unauthorized", "code": 0})
            ws = f"ws://127.0.0.1:{fake.gateway.port}" if fake.gateway else "ws://127.0.0.1:1"
            if path == "/gateway":
                return self.reply(200, {"url": ws})
            if path == "/gateway/bot":
                return self.reply(200, {"url": ws, "shards": 1, "session_start_limit": {"total": 1000, "remaining": 999, "reset_after": 0, "max_concurrency": 1}})
            if path == "/users/@me":
                return self.reply(200, discord_user("1", "openpres", bot=True))
            if path == "/oauth2/applications/@me":
                return self.reply(200, {"id": DISCORD_APP, "name": "OpenPres", "icon": None, "description": "", "bot_public": True,
                                        "bot_require_code_grant": False, "verify_key": "x", "flags": 0, "team": None,
                                        "owner": discord_user("555", "nathan")})
            m = re.match(r"^/applications/(\d+)(?:/guilds/(\d+))?/commands$", path)
            if m and method == "PUT":
                commands = [dict(c, id=str(3000 + i), application_id=m.group(1), version="1", type=c.get("type", 1),
                                 default_member_permissions=None, dm_permission=True, nsfw=False, guild_id=m.group(2))
                            for i, c in enumerate(body or [])]
                return self.reply(200, commands)
            if re.match(r"^/interactions/\d+/[^/]+/callback$", path):
                self.send_response(204)
                self.end_headers()
                return
            if re.match(r"^/webhooks/\d+/[^/]+/messages/@original$", path):
                return self.reply(200, discord_message("888", body or {}))
            if path == "/users/@me/channels" and method == "POST":
                return self.reply(200, {"id": "4444", "type": 1, "last_message_id": None,
                                        "recipients": [discord_user(body["recipient_id"], "nathan")]})
            m = re.match(r"^/channels/(\d+)/messages$", path)
            if m and method == "POST":
                return self.reply(200, discord_message(m.group(1), body or {}))
            return self.reply(404, {"message": "Unknown", "code": 0})

    return Handler


def parse_multipart(raw, content_type):
    """Form fields as text, files as {"filename", "size"}."""
    boundary = content_type.split("boundary=", 1)[1].strip('"').encode()
    fields = {}
    for part in raw.split(b"--" + boundary):
        part = part.strip(b"\r\n")
        if not part or part == b"--":
            continue
        head, _, data = part.partition(b"\r\n\r\n")
        headers = head.decode(errors="replace")
        name = re.search(r'name="([^"]+)"', headers)
        filename = re.search(r'filename="([^"]*)"', headers)
        if not name:
            continue
        if filename:
            fields[name.group(1)] = {"filename": filename.group(1), "size": len(data)}
        else:
            fields[name.group(1)] = data.decode(errors="replace")
    return fields


# ---- Discord ----

def discord_user(user_id, name, bot=False):
    return {"id": str(user_id), "username": name, "discriminator": "0", "global_name": name.title(), "avatar": None,
            "bot": bot, "flags": 0, "public_flags": 0}


def discord_message(channel, body):
    return {"id": "9001", "channel_id": str(channel), "author": discord_user("1", "openpres", bot=True),
            "content": body.get("content", ""), "timestamp": "2026-12-01T17:00:00+00:00", "edited_timestamp": None,
            "tts": False, "mention_everyone": False, "mentions": [], "mention_roles": [], "attachments": [],
            "embeds": body.get("embeds", []), "pinned": False, "type": 0, "flags": 0, "components": body.get("components", [])}


def discord_interaction(kind, interaction_id, user="555", channel="888", guild="777", name="overview", options=None, custom_id=None):
    """An INTERACTION_CREATE: kind 2 = a slash command, 3 = a button."""
    member = {"user": discord_user(user, "user" + user), "roles": [], "joined_at": "2026-01-01T00:00:00+00:00", "deaf": False,
              "mute": False, "flags": 0, "pending": False, "permissions": "2147483647"}
    interaction = {"id": str(interaction_id), "application_id": DISCORD_APP, "type": kind, "guild_id": guild, "channel_id": channel,
                   "channel": {"id": channel, "type": 0, "guild_id": guild, "name": "general"},
                   "member": member, "token": f"tok{interaction_id}", "version": 1, "app_permissions": "2147483647",
                   "locale": "en-US", "guild_locale": "en-US", "entitlements": [], "authorizing_integration_owners": {"0": guild},
                   "context": 0, "attachment_size_limit": 10485760}
    if kind == 2:
        interaction["data"] = {"id": "3000", "name": name, "type": 1, "guild_id": guild,
                               "options": [{"name": k, "type": 3, "value": v} for k, v in (options or {}).items()]}
    else:
        interaction["data"] = {"custom_id": custom_id, "component_type": 2}
        interaction["message"] = discord_message(channel, {})
    return interaction


GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


class Gateway:
    """A minimal Discord gateway: the WebSocket handshake, HELLO, IDENTIFY → READY, heartbeats,
    and whatever dispatches the test queues."""

    def __init__(self):
        self.server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.server.bind(("127.0.0.1", 0))
        self.server.listen(4)
        self.port = self.server.getsockname()[1]
        self.identify = None
        self.dispatches = queue.Queue()
        self.ready = threading.Event()
        threading.Thread(target=self.accept, daemon=True).start()

    def dispatch(self, event, data):
        self.dispatches.put((event, data))

    def accept(self):
        while True:
            try:
                conn, _ = self.server.accept()
            except OSError:
                return
            threading.Thread(target=self.session, args=(conn,), daemon=True).start()

    @staticmethod
    def recv_exact(conn, n):
        data = b""
        while len(data) < n:
            chunk = conn.recv(n - len(data))
            if not chunk:
                raise EOFError
            data += chunk
        return data

    def read_frame(self, conn):
        b1, b2 = self.recv_exact(conn, 2)
        length = b2 & 0x7F
        if length == 126:
            length = struct.unpack(">H", self.recv_exact(conn, 2))[0]
        elif length == 127:
            length = struct.unpack(">Q", self.recv_exact(conn, 8))[0]
        mask = self.recv_exact(conn, 4) if b2 & 0x80 else b""
        data = self.recv_exact(conn, length)
        if mask:
            data = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        return b1 & 0x0F, data

    @staticmethod
    def send(conn, lock, payload):
        data = json.dumps(payload).encode()
        header = bytes([0x81])
        if len(data) < 126:
            header += bytes([len(data)])
        elif len(data) < 65536:
            header += bytes([126]) + struct.pack(">H", len(data))
        else:
            header += bytes([127]) + struct.pack(">Q", len(data))
        with lock:
            conn.sendall(header + data)

    def session(self, conn):
        request = b""
        while b"\r\n\r\n" not in request:
            request += conn.recv(4096)
        key = re.search(rb"(?i)sec-websocket-key:\s*(\S+)", request).group(1).decode()
        accept = base64.b64encode(hashlib.sha1((key + GUID).encode()).digest()).decode()
        conn.sendall(("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                      f"Sec-WebSocket-Accept: {accept}\r\n\r\n").encode())
        lock = threading.Lock()
        self.send(conn, lock, {"op": 10, "d": {"heartbeat_interval": 41250}, "s": None, "t": None})
        seq = [0]
        closed = threading.Event()

        def reader():
            try:
                while True:
                    opcode, data = self.read_frame(conn)
                    if opcode == 8:
                        break
                    if opcode != 1:
                        continue
                    payload = json.loads(data)
                    if payload.get("op") == 1:
                        self.send(conn, lock, {"op": 11, "d": None, "s": None, "t": None})
                    elif payload.get("op") == 2:
                        self.identify = payload["d"]
                        seq[0] += 1
                        ready = {"v": 10, "user": discord_user("1", "openpres", bot=True), "guilds": [], "session_id": "session",
                                 "resume_gateway_url": f"ws://127.0.0.1:{self.port}", "shard": [0, 1],
                                 "application": {"id": DISCORD_APP, "flags": 0}}
                        self.send(conn, lock, {"op": 0, "s": seq[0], "t": "READY", "d": ready})
                        self.ready.set()
            except (EOFError, OSError, ValueError):
                pass
            closed.set()

        threading.Thread(target=reader, daemon=True).start()
        while not closed.is_set():
            try:
                event, data = self.dispatches.get(timeout=0.1)
            except queue.Empty:
                continue
            seq[0] += 1
            try:
                self.send(conn, lock, {"op": 0, "s": seq[0], "t": event, "d": data})
            except OSError:
                break
        conn.close()


def start_gateway(fake):
    fake.gateway = Gateway()
    return fake.gateway


def start(fake):
    server = ThreadingHTTPServer(("127.0.0.1", 0), make_handler(fake))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, f"http://127.0.0.1:{server.server_address[1]}"
