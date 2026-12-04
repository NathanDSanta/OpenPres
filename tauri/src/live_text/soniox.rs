//! The speech engine: Soniox's real-time API, over a WebSocket. A session is a start request
//! (model, audio format, language, vocabulary), then the audio as binary messages; the engine
//! answers with tokens, words that are final or may still change (soniox.com/docs, "WebSocket
//! API"). The key goes with the connection (Authorization header), not in the start request.

use super::{vocabulary, Job, LiveText};
use crate::translation::language;
use axum::body::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::{sync::broadcast, time::Instant};
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest, http::HeaderValue, Message};

pub const URL: &str = "wss://stt-rt.soniox.com/transcribe-websocket";
pub const MODEL: &str = "stt-rt-v6";
/// A token that ends an utterance (the speaker paused).
pub const END: &str = "<end>";
/// A token that confirms a finalize request.
pub const FIN: &str = "<fin>";
/// Soniox ends a session after 300 minutes; a new one starts a little before.
const SESSION: Duration = Duration::from_secs(290 * 60);
/// How long the speaker may pause before the line ends (Soniox allows 500-3000 ms).
const PAUSE_MS: u32 = 1500;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Token {
    pub text: String,
    #[serde(default)]
    pub is_final: bool,
}

/// One message from the engine.
#[derive(Debug, Default, PartialEq)]
pub struct Reply {
    pub tokens: Vec<Token>,
    /// The session is over (after the empty message that ends it).
    pub finished: bool,
}

/// Reads a message from the engine; an error message becomes what to tell the user.
pub fn parse(message: &str) -> Result<Reply, String> {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(default)]
        tokens: Vec<Token>,
        #[serde(default)]
        finished: bool,
        error_code: Option<u16>,
        error_message: Option<String>,
    }
    let raw: Raw = serde_json::from_str(message).map_err(|e| format!("Soniox answered something unexpected ({e})"))?;
    if raw.error_code.is_some() || raw.error_message.is_some() {
        return Err(explain(raw.error_code, raw.error_message.as_deref().unwrap_or("")));
    }
    Ok(Reply { tokens: raw.tokens, finished: raw.finished })
}

/// An error from Soniox, as the admin or an operator can act on it.
fn explain(code: Option<u16>, message: &str) -> String {
    match code {
        Some(401) | Some(403) => "Soniox refused the key: check it in Settings".into(),
        Some(402) => "the Soniox account has no credit left".into(),
        Some(429) => "too many sessions at once for this Soniox account".into(),
        Some(code) => format!("Soniox: {message} ({code})"),
        None => format!("Soniox: {message}"),
    }
}

/// The start request: 16 kHz mono PCM, the channel's language only (the interpreter's
/// microphone also hears the preacher), a line per pause, and the vocabulary.
pub fn start_request(job: &Job) -> Value {
    let mut request = json!({
        "model": MODEL,
        "audio_format": "pcm_s16le",
        "sample_rate": 16_000,
        "num_channels": 1,
        "enable_endpoint_detection": true,
        "max_endpoint_delay_ms": PAUSE_MS,
        "context": {
            "general": vocabulary::general(&job.language),
            "terms": vocabulary::terms(&job.language, &job.words),
        },
        "client_reference_id": format!("openpres-{}", job.track),
    });
    if language(&job.language).is_some() {
        request["language_hints"] = json!([job.language]);
        request["language_hints_strict"] = json!(true);
    }
    request
}

/// One session for a channel, until it ends by itself (Ok: start another) or fails (Err: what
/// went wrong). The engine's words go to `live` as they come.
pub async fn session(job: &Job, audio: broadcast::Receiver<Bytes>, live: &LiveText) -> Result<(), String> {
    session_at(URL, job, audio, live).await
}

async fn session_at(url: &str, job: &Job, mut audio: broadcast::Receiver<Bytes>, live: &LiveText) -> Result<(), String> {
    let mut request = url.into_client_request().map_err(|e| e.to_string())?;
    let auth = HeaderValue::from_str(&format!("Bearer {}", job.key)).map_err(|_| "the Soniox key has characters a key can't have".to_string())?;
    request.headers_mut().insert("Authorization", auth);
    let (socket, _) = tokio::time::timeout(Duration::from_secs(10), tokio_tungstenite::connect_async(request))
        .await
        .map_err(|_| "Soniox didn't answer: is the internet up?".to_string())?
        .map_err(refused)?;
    let (mut to_engine, mut from_engine) = socket.split();
    to_engine.send(Message::text(start_request(job).to_string())).await.map_err(lost)?;
    let ends = Instant::now() + SESSION;
    loop {
        tokio::select! {
            chunk = audio.recv() => match chunk {
                Ok(chunk) => to_engine.send(Message::Binary(chunk)).await.map_err(lost)?,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return Err("the bus stopped".into()),
            },
            message = from_engine.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    let reply = parse(&text)?;
                    if !reply.tokens.is_empty() {
                        live.apply(&job.track, &reply.tokens);
                    }
                    if reply.finished {
                        return Ok(());
                    }
                }
                Some(Ok(Message::Close(_))) | None => return Err("Soniox closed the connection".into()),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(lost(e)),
            },
            _ = tokio::time::sleep_until(ends) => {
                // An empty message ends the session; the last words come before "finished".
                to_engine.send(Message::Binary(Bytes::new())).await.map_err(lost)?;
                let last_words = async {
                    while let Some(Ok(message)) = from_engine.next().await {
                        if let Message::Text(text) = message {
                            let reply = parse(&text)?;
                            if !reply.tokens.is_empty() {
                                live.apply(&job.track, &reply.tokens);
                            }
                            if reply.finished {
                                break;
                            }
                        }
                    }
                    Ok::<(), String>(())
                };
                let _ = tokio::time::timeout(Duration::from_secs(5), last_words).await;
                return Ok(());
            }
        }
    }
}

/// Why the connection wasn't made.
fn refused(e: tungstenite::Error) -> String {
    match e {
        tungstenite::Error::Http(response) => explain(Some(response.status().as_u16()), "the connection was refused"),
        e => format!("couldn't reach Soniox: {e}"),
    }
}

fn lost(e: tungstenite::Error) -> String {
    format!("the connection to Soniox was lost: {e}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(language: &str) -> Job {
        Job { track: "es".into(), bus: 9, language: language.into(), key: "k".into(), words: vec!["Pastor Ionescu".into()] }
    }

    #[test]
    fn reads_the_engines_messages() {
        let reply = parse(r#"{"tokens":[{"text":"Dios","is_final":true,"confidence":0.98},{"text":" es","is_final":false}],"final_audio_proc_ms":1200,"total_audio_proc_ms":1500}"#).unwrap();
        assert_eq!(reply.tokens, vec![Token { text: "Dios".into(), is_final: true }, Token { text: " es".into(), is_final: false }]);
        assert!(!reply.finished);
        assert!(parse(r#"{"tokens":[],"finished":true}"#).unwrap().finished);
        let refused = parse(r#"{"tokens":[],"error_code":401,"error_message":"Invalid API key."}"#).unwrap_err();
        assert!(refused.contains("refused the key"), "{refused}");
        assert_eq!(parse(r#"{"error_code":400,"error_message":"Audio is too long."}"#).unwrap_err(), "Soniox: Audio is too long. (400)");
        assert!(parse("not json").is_err());
    }

    #[test]
    fn asks_for_the_channels_language_only() {
        let request = start_request(&job("es"));
        assert_eq!(request["model"], MODEL);
        assert_eq!((request["audio_format"].as_str(), request["sample_rate"].as_u64(), request["num_channels"].as_u64()), (Some("pcm_s16le"), Some(16_000), Some(1)));
        assert_eq!(request["language_hints"], json!(["es"]));
        assert_eq!(request["language_hints_strict"], json!(true));
        assert!(request.get("api_key").is_none(), "the key goes with the connection");
        let terms = request["context"]["terms"].as_array().unwrap();
        assert_eq!(terms[0], "Pastor Ionescu", "the church's own words first");
        assert!(terms.iter().any(|t| t == "Apocalipsis"));
        // Another language: no restriction, only the church's words.
        let other = start_request(&job(""));
        assert!(other.get("language_hints").is_none());
        assert_eq!(other["context"]["terms"], json!(["Pastor Ionescu"]));
    }

    /// A stand-in for Soniox on this computer: checks the key and the start request, waits for
    /// some audio, answers with words, then ends the session.
    async fn fake_engine(listener: tokio::net::TcpListener) -> (String, Value, usize) {
        use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
        let (tcp, _) = listener.accept().await.unwrap();
        let mut auth = String::new();
        let callback = |request: &Request, response: Response| {
            auth = request.headers().get("Authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            Ok(response)
        };
        let mut socket = tokio_tungstenite::accept_hdr_async(tcp, callback).await.unwrap();
        let start: Value = match socket.next().await.unwrap().unwrap() {
            Message::Text(text) => serde_json::from_str(&text).unwrap(),
            other => panic!("expected the start request, got {other:?}"),
        };
        let mut audio = 0;
        while audio < 3200 {
            if let Message::Binary(chunk) = socket.next().await.unwrap().unwrap() {
                audio += chunk.len();
            }
        }
        let words = r#"{"tokens":[{"text":"Cristo","is_final":true},{"text":" vive","is_final":true},{"text":"<end>","is_final":true},{"text":"Amén","is_final":false}]}"#;
        socket.send(Message::text(words)).await.unwrap();
        socket.send(Message::text(r#"{"tokens":[],"finished":true}"#)).await.unwrap();
        (auth, start, audio)
    }

    #[tokio::test]
    async fn a_session_with_the_engine() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let engine = tokio::spawn(fake_engine(listener));
        let (tx, rx) = broadcast::channel(16);
        let feed = tokio::spawn(async move {
            // 50 ms chunks of 16 kHz mono, like the bus feed.
            for _ in 0..40 {
                if tx.send(Bytes::from(vec![0u8; 1600])).is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        let live = LiveText::default();
        session_at(&url, &job("es"), rx, &live).await.unwrap();
        let (auth, start, audio) = engine.await.unwrap();
        feed.abort();
        assert_eq!(auth, "Bearer k");
        assert_eq!(start["language_hints"], json!(["es"]));
        assert!(audio >= 3200);
        let text = live.snapshot("es", 5);
        assert_eq!((text.lines, text.partial), (vec!["Cristo vive".to_string()], "Amén".to_string()));
    }

    #[tokio::test]
    async fn a_refused_key_says_so() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 2048];
            let _ = tokio::io::AsyncReadExt::read(&mut tcp, &mut request).await;
            let _ = tcp.write_all(b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n").await;
        });
        let (_tx, rx) = broadcast::channel(1);
        let problem = session_at(&url, &job("es"), rx, &LiveText::default()).await.unwrap_err();
        assert!(problem.contains("refused the key"), "{problem}");
    }
}
