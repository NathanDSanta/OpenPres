//! Translation channels (translation.rs): the settings, for the manager; and for phones (the
//! Translation app, no login) the channels, their sound and their live text while they're on.

use crate::{
    api::viewer::{flag, sound_until},
    audio::listen::Format,
    error::AppError,
    live_text::{Snapshot, LINES_PER_CHANGE},
    state::SharedState,
    translation::{Track, TranslationSettings, LANGUAGES},
};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::header,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::get,
    Json, Router,
};
use futures_util::{stream, Stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{convert::Infallible, time::Duration};
use tokio::sync::broadcast::error::RecvError;

pub fn routes() -> Router<SharedState> {
    Router::new()
        .route("/translation", get(get_translation).put(put_translation))
        .route("/translation/text", get(texts))
        .route("/translation/text/events", get(text_events))
        .route("/translation/tracks", get(tracks))
        .route("/translation/tracks/:key/listen", get(listen))
        .route("/translation/tracks/:key/text", get(text))
}

/// Lines a phone gets when it starts following a channel's text.
const LINES_AT_FIRST: usize = 20;

/// The settings, with what each channel does now: whether phones hear it (and if not, why),
/// and how many are listening.
/// For a channel with live text, whether it's being written (`text.running`) and if not, why
/// (`text.problem`). The speech engine listens to the bus too, but isn't counted as a phone.
async fn status(s: &SharedState, settings: &TranslationSettings) -> Value {
    let (reachable, speech_key_set) = {
        let c = s.config.read().await;
        (c.remote_access, !c.speech_key.is_empty())
    };
    let tracks: Vec<Value> = settings
        .tracks
        .iter()
        .map(|t| {
            let sound = t.sound();
            let mut v = json!(t);
            v["live"] = json!(sound.is_ok());
            v["problem"] = json!(if t.on { sound.as_ref().err() } else { None });
            v["listeners"] = json!(sound.as_ref().map(|bus| s.audio.feeds.listeners(*bus)).unwrap_or(0));
            v["captions"] = json!(t.captions());
            v["text"] = if t.captions() { json!(s.live_text.state(&t.id)) } else { Value::Null };
            v
        })
        .collect();
    // Phones reach the server only with remote access on (it listens on localhost otherwise).
    json!({ "languages": LANGUAGES, "tracks": tracks, "words": settings.words, "speech_key_set": speech_key_set, "reachable": reachable })
}

async fn get_translation(State(s): State<SharedState>) -> Json<Value> {
    let settings = s.translation.settings().await;
    Json(status(&s, &settings).await)
}

#[derive(Deserialize)]
struct TranslationUpdate {
    tracks: Vec<Track>,
    /// Left out (managers older than live text): the words stay as they are.
    words: Option<Vec<String>>,
}

async fn put_translation(State(s): State<SharedState>, Json(body): Json<TranslationUpdate>) -> Result<Json<Value>, AppError> {
    let words = match body.words {
        Some(words) => words,
        None => s.translation.settings().await.words,
    };
    let settings = s.translation.replace(TranslationSettings { tracks: body.tracks, words }).await?;
    // Phones hear a channel's bus through its Phones output.
    let buses: Vec<u8> = settings.tracks.iter().filter_map(|t| t.bus).collect();
    super::audio::reroute(&s, |c| buses.iter().fold(false, |changed, &bus| c.ensure_phones(bus, 0.0) | changed)).await?;
    Ok(Json(status(&s, &settings).await))
}

/// Every channel's live text now (for screens), with its last lines.
async fn texts(State(s): State<SharedState>) -> Json<Value> {
    let settings = s.translation.settings().await;
    let texts: Vec<Snapshot> = settings.tracks.iter().filter(|t| t.captions()).map(|t| s.live_text.snapshot(&t.id, LINES_PER_CHANGE)).collect();
    Json(json!({ "texts": texts }))
}

/// Every change to any channel's live text, for managers in a browser (the server's own windows
/// get the same as `openpres://live-text` events).
async fn text_events(State(s): State<SharedState>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let changes = stream::unfold(s.live_text.subscribe(), |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(snapshot) => {
                    let event = Event::default().event("text").json_data(&snapshot).unwrap_or_default();
                    return Some((Ok(event), rx));
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(changes).keep_alive(KeepAlive::default())
}

/// For phones: every channel, and whether it can be heard now. `id` is the key to listen
/// with; `language` carries it too, for the apps (0.1) that listened by language.
async fn tracks(State(s): State<SharedState>) -> Json<Value> {
    let settings = s.translation.settings().await;
    let tracks: Vec<Value> = settings
        .tracks
        .iter()
        .map(|t| json!({ "id": t.id, "language": t.id, "lang": t.language, "name": t.name, "live": t.sound().is_ok(), "captions": t.captions() }))
        .collect();
    Json(json!({ "tracks": tracks }))
}

#[derive(Deserialize)]
struct ListenQuery {
    /// Speech: 24 kHz mono unless asked otherwise.
    #[serde(default = "speech_rate")]
    rate: u32,
    #[serde(default = "yes", deserialize_with = "flag")]
    mono: bool,
}

fn speech_rate() -> u32 {
    24_000
}
fn yes() -> bool {
    true
}

/// A channel's sound while it's on (see viewer::listen for the format). A phone is cut off
/// when the channel goes off, moves to another bus or is removed; it reconnects and finds out.
async fn listen(State(s): State<SharedState>, Path(key): Path<String>, Query(q): Query<ListenQuery>) -> Result<Response, AppError> {
    let settings = s.translation.settings().await;
    let track = settings.track(&key).ok_or_else(|| AppError::NotFound(format!("no translation channel {key:?}")))?;
    let id = track.id.clone();
    let bus = track.sound().map_err(|why| AppError::Conflict(format!("{}: {why}", track.name)))?;
    let format = Format::new(q.rate, q.mono)?;
    let rx = s.audio.feeds.listen(bus, format)?;
    let mut changes = s.translation.watch();
    let stop = async move {
        while changes.changed().await.is_ok() {
            let same = changes.borrow().tracks.iter().find(|t| t.id == id).map(|t| t.sound() == Ok(bus)).unwrap_or(false);
            if !same {
                return;
            }
        }
    };
    Ok(sound_until(rx, format, stop))
}

/// A channel's live text, for phones: a line of JSON (a Snapshot) to start with, its last 20
/// lines, then one on every change with the last few; an empty line every 10 seconds of
/// silence. The phone is cut off when the channel stops having live text; it reconnects and
/// finds out. Answers 409 for a channel without live text.
async fn text(State(s): State<SharedState>, Path(key): Path<String>) -> Result<Response, AppError> {
    let settings = s.translation.settings().await;
    let track = settings.track(&key).ok_or_else(|| AppError::NotFound(format!("no translation channel {key:?}")))?;
    if !track.captions() {
        return Err(AppError::Conflict(format!("{}: this channel has no live text", track.name)));
    }
    let id = track.id.clone();
    let first = line(&s.live_text.snapshot(&id, LINES_AT_FIRST));
    let state = (s.live_text.subscribe(), s.translation.watch(), s.clone(), id);
    let changes = stream::unfold(state, |(mut rx, mut settings, s, id)| async move {
        loop {
            tokio::select! {
                received = rx.recv() => match received {
                    Ok(snapshot) if snapshot.track == id => return Some((Ok(line(&snapshot)), (rx, settings, s, id))),
                    Ok(_) => continue,
                    // Fell behind: the whole text again.
                    Err(RecvError::Lagged(_)) => {
                        let snapshot = s.live_text.snapshot(&id, LINES_AT_FIRST);
                        return Some((Ok(line(&snapshot)), (rx, settings, s, id)));
                    }
                    Err(RecvError::Closed) => return None,
                },
                changed = settings.changed() => {
                    let still = changed.is_ok() && settings.borrow().tracks.iter().any(|t| t.id == id && t.captions());
                    if !still {
                        return None;
                    }
                }
                _ = tokio::time::sleep(Duration::from_secs(10)) => return Some((Ok("\n".to_string()), (rx, settings, s, id))),
            }
        }
    });
    let body = stream::once(async move { Ok::<_, Infallible>(first) }).chain(changes);
    Ok((
        [(header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"), (header::CACHE_CONTROL, "no-store")],
        Body::from_stream(body),
    )
        .into_response())
}

fn line(snapshot: &Snapshot) -> String {
    let mut line = serde_json::to_string(snapshot).unwrap_or_default();
    line.push('\n');
    line
}
