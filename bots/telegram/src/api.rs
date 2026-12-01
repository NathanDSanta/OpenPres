//! The Telegram Bot API, called directly (no framework): one helper for any method, and one
//! for sending a message the way the bot always does.

use anyhow::{anyhow, bail, Result};
use openpres_botkit::{chunk_lines, log, strip_html};
use serde_json::{json, Value};
use std::time::Duration;

/// Telegram allows 4096 characters; staying well under leaves room for what HTML adds.
pub const LIMIT: usize = 3500;

/// Where a message goes: a chat, and a topic in it (none = the chat itself, or General).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub chat: i64,
    pub thread: Option<i64>,
}

#[derive(Clone)]
pub struct Tg {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl Tg {
    pub fn new(base: &str, token: &str) -> Result<Self> {
        // Longer than getUpdates' 50-second wait.
        let http = reqwest::Client::builder().timeout(Duration::from_secs(90)).build()?;
        Ok(Self { http, base: base.trim_end_matches('/').to_string(), token: token.to_string() })
    }

    fn url(&self, method: &str) -> String {
        format!("{}/bot{}/{method}", self.base, self.token)
    }

    /// Calls any Bot API method. The token is part of Telegram's URLs, so it's kept out of
    /// every error (and so out of the logs).
    pub async fn call(&self, method: &str, body: Value) -> Result<Value> {
        let response = self.http.post(self.url(method)).json(&body).send().await.map_err(|e| anyhow!("telegram {method}: {}", e.without_url()))?;
        Self::answer(method, response).await
    }

    async fn answer(method: &str, response: reqwest::Response) -> Result<Value> {
        let v: Value = response.json().await.map_err(|e| anyhow!("telegram {method}: {}", e.without_url()))?;
        if v["ok"] != json!(true) {
            bail!("telegram {method} failed: {}", v["description"].as_str().unwrap_or("no reason given"));
        }
        Ok(v["result"].clone())
    }

    /// Sends HTML. Long text goes in pieces, with the buttons on the last one. If Telegram
    /// rejects the HTML, the piece goes again as plain text; if the topic is gone, to General.
    /// Returns the last message's id.
    pub async fn send(&self, place: Place, text: &str, reply_to: Option<i64>, markup: Option<&Value>) -> Result<i64> {
        let chunks = chunk_lines(text, LIMIT);
        let count = chunks.len();
        let mut last = Err(anyhow!("nothing to send"));
        for (i, chunk) in chunks.iter().enumerate() {
            let markup = if i + 1 == count { markup } else { None };
            let reply_to = if i == 0 { reply_to } else { None };
            last = self.send_one(place, chunk, reply_to, markup).await;
            if last.is_err() {
                break;
            }
        }
        last
    }

    async fn send_one(&self, place: Place, text: &str, reply_to: Option<i64>, markup: Option<&Value>) -> Result<i64> {
        let mut body = json!({
            "chat_id": place.chat,
            "text": text,
            "parse_mode": "HTML",
            "link_preview_options": { "is_disabled": true },
        });
        if let Some(thread) = place.thread {
            body["message_thread_id"] = json!(thread);
        }
        if let Some(id) = reply_to {
            body["reply_parameters"] = json!({ "message_id": id, "allow_sending_without_reply": true });
        }
        if let Some(markup) = markup {
            body["reply_markup"] = markup.clone();
        }
        let first = match self.call("sendMessage", body.clone()).await {
            Ok(message) => return Ok(message["message_id"].as_i64().unwrap_or(0)),
            Err(e) => e,
        };
        let why = first.to_string();
        let fields = body.as_object_mut().expect("an object");
        if why.contains("can't parse entities") {
            fields.insert("text".into(), json!(strip_html(text)));
            fields.remove("parse_mode");
        } else if place.thread.is_some() && (why.contains("thread not found") || why.contains("TOPIC_")) {
            log(&format!("topic {} is gone: sending to General", place.thread.unwrap_or(0)));
            fields.remove("message_thread_id");
            fields.remove("reply_parameters");
        } else {
            return Err(first);
        }
        let message = self.call("sendMessage", body).await?;
        Ok(message["message_id"].as_i64().unwrap_or(0))
    }

    /// Replaces a message's text (and buttons: none if `markup` is None).
    pub async fn edit(&self, chat: i64, message: i64, text: &str, markup: Option<&Value>) -> Result<()> {
        let body = json!({
            "chat_id": chat,
            "message_id": message,
            "text": text,
            "parse_mode": "HTML",
            "link_preview_options": { "is_disabled": true },
            "reply_markup": markup.cloned().unwrap_or_else(|| json!({ "inline_keyboard": [] })),
        });
        match self.call("editMessageText", body.clone()).await {
            Ok(_) => Ok(()),
            Err(e) if e.to_string().contains("message is not modified") => Ok(()),
            Err(e) if e.to_string().contains("can't parse entities") => {
                let mut body = body;
                body["text"] = json!(strip_html(text));
                body.as_object_mut().expect("an object").remove("parse_mode");
                self.call("editMessageText", body).await.map(|_| ())
            }
            Err(e) => Err(e),
        }
    }

    /// Takes the buttons off a message.
    pub async fn remove_buttons(&self, chat: i64, message: i64) -> Result<()> {
        let body = json!({ "chat_id": chat, "message_id": message, "reply_markup": { "inline_keyboard": [] } });
        match self.call("editMessageReplyMarkup", body).await {
            Err(e) if !e.to_string().contains("message is not modified") => Err(e),
            _ => Ok(()),
        }
    }

    /// Stops a button's spinner, optionally with a short note (or a pop-up with `alert`).
    pub async fn answer_button(&self, id: &str, text: &str, alert: bool) {
        let body = json!({ "callback_query_id": id, "text": text, "show_alert": alert });
        if let Err(e) = self.call("answerCallbackQuery", body).await {
            log(&format!("{e:#}"));
        }
    }

    /// "typing…" for a few seconds.
    pub async fn typing(&self, place: Place) {
        let mut body = json!({ "chat_id": place.chat, "action": "typing" });
        if let Some(thread) = place.thread {
            body["message_thread_id"] = json!(thread);
        }
        let _ = self.call("sendChatAction", body).await;
    }
}
