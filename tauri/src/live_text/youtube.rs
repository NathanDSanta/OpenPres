//! A channel's live text as YouTube's closed captions, while the stream is sent: YouTube Live
//! takes one caption track over HTTP POST to the stream's captions ingestion URL (YouTube Help,
//! "Live caption requirements"). Each POST carries captions as a timestamp line (UTC, to the
//! millisecond, no zone) and the caption's text, and a sequence number in the URL (`&seq=`)
//! that grows with each POST. YouTube refuses timestamps more than about a minute from its own
//! clock, so the computer's clock must be right.
//!
//! Finished lines are sent (a line ends when the interpreter pauses), cut into pieces that fit
//! on the player, timed between when the line started and when it ended. YouTube suggests a
//! broadcast delay of 30 or 60 seconds, so they're on screen with the words.

use super::Snapshot;
use crate::state::SharedState;
use serde::Serialize;
use std::{sync::Mutex, time::Duration};
use tokio::sync::broadcast::error::RecvError;

/// Characters in a caption: about two lines of YouTube's player.
const PIECE: usize = 84;

/// What's being sent now, for the Stream page.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct CaptionsStatus {
    /// Captions sent since the stream started.
    pub sent: u64,
    pub problem: Option<String>,
}

#[derive(Default)]
pub struct YoutubeCaptions {
    status: Mutex<CaptionsStatus>,
}

impl YoutubeCaptions {
    pub fn status(&self) -> CaptionsStatus {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set(&self, f: impl FnOnce(&mut CaptionsStatus)) {
        f(&mut self.status.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

/// Turns a channel's changes into captions: which lines are new, cut and timed.
#[derive(Debug, Clone)]
pub struct Captions {
    /// Lines sent so far (by their number).
    sent: u64,
    /// When the line in progress started (ms since 1970).
    started: Option<i64>,
}

impl Captions {
    /// From now on: lines finished before `done` aren't sent.
    pub fn new(done: u64) -> Self {
        Self { sent: done, started: None }
    }

    /// The captions for a change: every line finished since the last one, cut into pieces and
    /// spread between when it started and `now`.
    pub fn take(&mut self, change: &Snapshot, now: i64) -> Vec<(i64, String)> {
        if change.done < self.sent {
            // The server started over: its lines are all new.
            self.sent = change.done - change.lines.len() as u64;
        }
        let first = change.done - change.lines.len() as u64 + 1;
        let new: Vec<&String> = change.lines.iter().enumerate().filter(|(i, _)| first + *i as u64 > self.sent).map(|(_, l)| l).collect();
        let mut captions = Vec::new();
        if !new.is_empty() {
            let pieces: Vec<String> = new.iter().flat_map(|line| pieces(line)).collect();
            let start = self.started.unwrap_or(now - 2000).min(now);
            let n = pieces.len() as i64;
            for (i, piece) in pieces.into_iter().enumerate() {
                captions.push((start + (now - start) * i as i64 / n, piece));
            }
            self.sent = change.done;
            self.started = None;
        }
        if self.started.is_none() && !(change.text.is_empty() && change.partial.trim().is_empty()) {
            self.started = Some(now);
        }
        captions
    }
}

/// A line cut at spaces into pieces of at most PIECE characters, about as long as each other
/// (no lonely last word); a longer word stays whole.
fn pieces(line: &str) -> Vec<String> {
    let length = line.split_whitespace().map(|w| w.chars().count() + 1).sum::<usize>().saturating_sub(1);
    let count = length.div_ceil(PIECE).max(1);
    let target = length.div_ceil(count);
    let mut out: Vec<String> = Vec::new();
    let mut piece = String::new();
    for word in line.split_whitespace() {
        let longer = piece.chars().count() + 1 + word.chars().count();
        if !piece.is_empty() && (longer > PIECE || piece.chars().count() >= target) {
            out.push(std::mem::take(&mut piece));
        }
        if !piece.is_empty() {
            piece.push(' ');
        }
        piece.push_str(word);
    }
    if !piece.is_empty() {
        out.push(piece);
    }
    out
}

/// The POST's body: each caption's time (UTC) on a line, its text on the next.
pub fn body(captions: &[(i64, String)]) -> String {
    let mut body = String::new();
    for (at, text) in captions {
        let time = chrono::DateTime::from_timestamp_millis(*at).unwrap_or_default();
        body.push_str(&time.format("%Y-%m-%dT%H:%M:%S%.3f").to_string());
        body.push('\n');
        body.push_str(text);
        body.push('\n');
    }
    body
}

/// The ingestion URL with the sequence number.
pub fn url(base: &str, seq: u64) -> String {
    let join = if base.contains('?') { '&' } else { '?' };
    format!("{base}{join}seq={seq}")
}

/// Sends a channel's live text to YouTube while the stream is sent and the Stream page names
/// a captions URL and a channel. Call once.
pub fn spawn(s: SharedState) {
    tokio::spawn(async move {
        let client = match reqwest::Client::builder().timeout(Duration::from_secs(10)).build() {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("captions: no HTTP client: {e}");
                return;
            }
        };
        let mut changes = s.live_text.subscribe();
        // Per stream: what was sent, and the sequence number.
        let mut sending: Option<(Captions, u64)> = None;
        loop {
            let change = match changes.recv().await {
                Ok(change) => change,
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            };
            let settings = s.stream.settings_snapshot();
            let status = s.stream.status();
            let on = status.running && status.streaming && !settings.captions_url.trim().is_empty() && !settings.captions_track.is_empty();
            if !on {
                if sending.take().is_some() {
                    s.live_text.youtube.set(|c| *c = CaptionsStatus::default());
                }
                continue;
            }
            if change.track != settings.captions_track {
                continue;
            }
            let (captions, seq) = sending.get_or_insert_with(|| (Captions::new(change.done), 0));
            let now = chrono::Utc::now().timestamp_millis();
            let new = captions.take(&change, now);
            if new.is_empty() {
                continue;
            }
            *seq += 1;
            let sent = client
                .post(url(settings.captions_url.trim(), *seq))
                .header(reqwest::header::CONTENT_TYPE, "text/plain")
                .body(body(&new))
                .send()
                .await;
            let problem = match sent {
                Ok(r) if r.status().is_success() => None,
                Ok(r) => Some(format!("YouTube answered {}: check the captions URL and that the stream is live", r.status())),
                Err(e) => Some(format!("couldn't reach YouTube: {e}")),
            };
            if let Some(problem) = &problem {
                tracing::warn!("captions: {problem}");
            }
            let count = new.len() as u64;
            s.live_text.youtube.set(|c| {
                if problem.is_none() {
                    c.sent += count;
                }
                c.problem = problem;
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(done: u64, lines: &[&str], text: &str) -> Snapshot {
        Snapshot { track: "es".into(), done, lines: lines.iter().map(|l| l.to_string()).collect(), text: text.into(), partial: String::new(), at: 0 }
    }

    #[test]
    fn finished_lines_are_sent_once_and_timed() {
        let mut c = Captions::new(3);
        // A line before the stream started isn't sent; the new one starts being spoken.
        assert!(c.take(&change(3, &["Antes."], "Hoy"), 10_000).is_empty());
        let sent = c.take(&change(4, &["Antes.", "Hoy leemos Hechos dos."], ""), 13_000);
        assert_eq!(sent, vec![(10_000, "Hoy leemos Hechos dos.".to_string())]);
        // The same lines again (a phone reconnecting gets them too): nothing more.
        assert!(c.take(&change(4, &["Antes.", "Hoy leemos Hechos dos."], ""), 14_000).is_empty());
        // A long line: pieces spread over the time it took.
        let long = "palabra ".repeat(30);
        c.take(&change(4, &["Hoy leemos Hechos dos."], "palabra"), 20_000);
        let sent = c.take(&change(5, &[long.trim()], ""), 26_000);
        assert_eq!(sent.len(), 3);
        assert_eq!(sent.iter().map(|(at, _)| *at).collect::<Vec<_>>(), [20_000, 22_000, 24_000]);
        assert!(sent.iter().all(|(_, piece)| piece.chars().count() <= PIECE));
        // The server started over.
        assert_eq!(c.take(&change(1, &["De nuevo."], ""), 30_000).len(), 1);
    }

    #[test]
    fn what_youtube_gets() {
        assert_eq!(body(&[(1_764_900_133_250, "Cristo vive.".into())]), "2025-12-05T02:02:13.250\nCristo vive.\n");
        assert_eq!(url("http://upload.youtube.com/closedcaption?cid=abc", 3), "http://upload.youtube.com/closedcaption?cid=abc&seq=3");
        assert_eq!(url("http://example.com/captions", 1), "http://example.com/captions?seq=1");
        assert_eq!(pieces("una dos  tres"), ["una dos tres"]);
        assert!(pieces("").is_empty());
        // Two halves, not a full piece and a lonely word.
        let halves = pieces("El Espíritu Santo no vino sobre unos pocos, sino sobre todos los que esperaban juntos.");
        assert_eq!(halves, ["El Espíritu Santo no vino sobre unos pocos,", "sino sobre todos los que esperaban juntos."]);
    }
}
