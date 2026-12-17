//! Live text: what is said on a translation channel, written as it is spoken (speech
//! recognition), for the phones (the Translation app), the screens and the stream (a Live text
//! element in a design). The hybrid mode makes it from the interpreter's bus (translation.rs).
//!
//! The server listens to the channel's bus once, at 16 kHz mono (a shared feed, like the phones',
//! audio::listen), and streams it to the speech engine (Soniox, soniox.rs) with the church's key
//! (config.rs, admin only) and a vocabulary in the channel's language (vocabulary.rs). The engine
//! answers with words as they are recognised: final ones, which never change, and the newest
//! ones, which still may. Each channel keeps its last lines (a transcript), and every change goes
//! to whoever follows it: phones, the server's windows, managers and YouTube's captions.

pub mod soniox;
pub mod vocabulary;
pub mod youtube;

use crate::{audio::listen::Format, config::Power, state::SharedState, translation::TranslationSettings};
use serde::Serialize;
use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
    time::Duration,
};
use tokio::sync::broadcast;

/// Finished lines a channel keeps (a phone that reconnects gets the last ones back).
const KEEP: usize = 50;
/// The line in progress ends at the end of a sentence once it's this long (characters)...
const LONG_LINE: usize = 160;
/// ...and anyway at this length, for speakers who never seem to finish one.
const MAX_LINE: usize = 320;
/// Lines sent with each change (whoever follows keeps the rest).
pub const LINES_PER_CHANGE: usize = 5;

/// What a channel has said: finished lines, the line in progress, and its newest words.
#[derive(Debug, Default, Clone)]
pub struct Transcript {
    /// Finished lines so far (the ones kept are the last of them).
    done: u64,
    lines: VecDeque<String>,
    /// The line in progress: words that won't change.
    text: String,
    /// The newest words, which the engine may still change.
    partial: String,
    /// When it last changed (ms since 1970).
    at: i64,
}

impl Transcript {
    /// Applies the engine's words: final ones join the line in progress (an endpoint, the
    /// speaker's pause, finishes it), the others are the newest words.
    pub fn apply(&mut self, tokens: &[soniox::Token], now: i64) {
        let mut partial = String::new();
        for token in tokens {
            match (token.is_final, token.text.as_str()) {
                (true, soniox::END) => self.end_line(),
                (true, soniox::FIN) => {}
                (true, words) => self.add_final(words),
                (false, words) => partial.push_str(words),
            }
        }
        self.partial = partial;
        self.at = now;
    }

    fn add_final(&mut self, words: &str) {
        if self.text.is_empty() {
            self.text.push_str(words.trim_start());
        } else {
            self.text.push_str(words);
        }
        let length = self.text.chars().count();
        let sentence_ends = self.text.trim_end().ends_with(['.', '?', '!']);
        if (length >= LONG_LINE && sentence_ends) || length >= MAX_LINE {
            self.end_line();
        }
    }

    fn end_line(&mut self) {
        let line = self.text.trim().to_string();
        self.text.clear();
        if line.is_empty() {
            return;
        }
        self.lines.push_back(line);
        self.done += 1;
        while self.lines.len() > KEEP {
            self.lines.pop_front();
        }
    }

    /// The newest words are left as they were last heard when the engine stops.
    fn stop(&mut self, now: i64) {
        self.text.push_str(&std::mem::take(&mut self.partial));
        self.end_line();
        self.at = now;
    }

    /// The transcript with its last `last` lines.
    pub fn snapshot(&self, track: &str, last: usize) -> Snapshot {
        let skip = self.lines.len().saturating_sub(last);
        let partial = if self.text.is_empty() { self.partial.trim_start() } else { self.partial.as_str() };
        Snapshot {
            track: track.to_string(),
            done: self.done,
            lines: self.lines.iter().skip(skip).cloned().collect(),
            text: self.text.clone(),
            partial: partial.to_string(),
            at: self.at,
        }
    }
}

/// A channel's text as it's sent: the last finished lines (`lines`, ending with line number
/// `done`), the line in progress (`text`, final) and its newest words (`partial`, may change).
/// Whoever follows keeps the lines it has and adds those numbered past them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Snapshot {
    pub track: String,
    pub done: u64,
    pub lines: Vec<String>,
    pub text: String,
    pub partial: String,
    /// When it last changed (ms since 1970): screens clear old text after a while.
    pub at: i64,
}

/// Whether a channel's text is being written now, and if not, why.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TextState {
    pub running: bool,
    pub problem: Option<String>,
    /// The bus the engine listens to (its feed isn't a phone).
    #[serde(skip)]
    pub bus: Option<u8>,
}

/// The transcripts of every channel with live text, and who follows them.
pub struct LiveText {
    transcripts: Mutex<HashMap<String, Transcript>>,
    states: Mutex<HashMap<String, TextState>>,
    changes: broadcast::Sender<Snapshot>,
    /// A channel's text as YouTube's closed captions (youtube.rs).
    pub youtube: youtube::YoutubeCaptions,
}

impl Default for LiveText {
    fn default() -> Self {
        let (changes, _) = broadcast::channel(256);
        Self { transcripts: Mutex::new(HashMap::new()), states: Mutex::new(HashMap::new()), changes, youtube: Default::default() }
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl LiveText {
    /// A channel's text with its last `last` lines (empty for a channel that has said nothing).
    pub fn snapshot(&self, track: &str, last: usize) -> Snapshot {
        let transcripts = self.transcripts.lock().unwrap_or_else(|e| e.into_inner());
        transcripts.get(track).cloned().unwrap_or_default().snapshot(track, last)
    }

    /// Every change to any channel's text.
    pub fn subscribe(&self) -> broadcast::Receiver<Snapshot> {
        self.changes.subscribe()
    }

    fn change(&self, track: &str, f: impl FnOnce(&mut Transcript)) {
        let snapshot = {
            let mut transcripts = self.transcripts.lock().unwrap_or_else(|e| e.into_inner());
            let transcript = transcripts.entry(track.to_string()).or_default();
            f(transcript);
            transcript.snapshot(track, LINES_PER_CHANGE)
        };
        let _ = self.changes.send(snapshot);
    }

    /// The engine's words for a channel.
    pub fn apply(&self, track: &str, tokens: &[soniox::Token]) {
        let now = now_ms();
        self.change(track, |t| t.apply(tokens, now));
    }

    pub fn state(&self, track: &str) -> TextState {
        self.states.lock().unwrap_or_else(|e| e.into_inner()).get(track).cloned().unwrap_or_default()
    }

    fn set_state(&self, track: &str, state: TextState) {
        self.states.lock().unwrap_or_else(|e| e.into_inner()).insert(track.to_string(), state);
    }

    /// A channel stopped being written: its newest words are kept as they were.
    fn stopped(&self, track: &str) {
        let now = now_ms();
        self.change(track, |t| t.stop(now));
    }

    /// How many of a bus's listeners are the speech engine rather than phones.
    pub fn listening(&self, bus: u8) -> usize {
        self.states.lock().unwrap_or_else(|e| e.into_inner()).values().filter(|s| s.running && s.bus == Some(bus)).count()
    }
}

/// What the engine needs for one channel; a change to any of it starts a new session.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub track: String,
    pub bus: u8,
    /// A code from translation::LANGUAGES, or empty.
    pub language: String,
    pub key: String,
    pub words: Vec<String>,
}

/// The channels to write now, and why the others with live text aren't written.
fn jobs(settings: &TranslationSettings, power: Power, key: &str) -> (Vec<Job>, Vec<(String, Option<String>)>) {
    let mut jobs = Vec::new();
    let mut idle = Vec::new();
    for track in settings.tracks.iter().filter(|t| t.captions()) {
        let why = match track.text_source() {
            Err(_) if !track.on => None,
            Err(why) => Some(why),
            Ok(_) if key.is_empty() => Some("no speech recognition key: the admin adds it in Settings".to_string()),
            Ok(_) if power != Power::Active => Some("the server isn't active".to_string()),
            Ok(bus) => {
                jobs.push(Job { track: track.id.clone(), bus, language: track.language.clone(), key: key.to_string(), words: settings.words.clone() });
                continue;
            }
        };
        idle.push((track.id.clone(), why));
    }
    (jobs, idle)
}

/// Keeps a session with the engine for every channel that should be written, starting and
/// stopping them as the settings, the key and the server's power change. Call once.
pub fn spawn(s: SharedState) {
    tokio::spawn(async move {
        let mut settings = s.translation.watch();
        let mut events = s.events.subscribe();
        let mut running: HashMap<String, (Job, tokio::task::JoinHandle<()>)> = HashMap::new();
        loop {
            let (power, key) = {
                let c = s.config.read().await;
                (c.power, c.speech_key.clone())
            };
            let current = settings.borrow_and_update().clone();
            let (wanted, idle) = jobs(&current, power, &key);
            let stale: Vec<String> = running.iter().filter(|(_, (job, _))| !wanted.contains(job)).map(|(id, _)| id.clone()).collect();
            for id in stale {
                if let Some((_, task)) = running.remove(&id) {
                    task.abort();
                    s.live_text.set_state(&id, TextState::default());
                    s.live_text.stopped(&id);
                    tracing::info!("live text: {id} stopped");
                }
            }
            for job in wanted {
                if !running.contains_key(&job.track) {
                    tracing::info!("live text: {} from bus {}", job.track, job.bus);
                    let task = tokio::spawn(write(s.clone(), job.clone()));
                    running.insert(job.track.clone(), (job, task));
                }
            }
            for (id, problem) in idle {
                s.live_text.set_state(&id, TextState { running: false, problem, bus: None });
            }
            // Settings, the key or the server's power may change.
            tokio::select! {
                changed = settings.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
                event = events.recv() => {
                    if matches!(event, Err(broadcast::error::RecvError::Closed)) {
                        break;
                    }
                }
            }
        }
    });
}

/// One channel: a session with the engine after another (they last a few hours at most), and
/// after a problem a wait that grows up to a minute.
async fn write(s: SharedState, job: Job) {
    let mut wait = Duration::from_secs(2);
    loop {
        let session = async {
            let format = Format::new(16_000, true).map_err(|e| e.to_string())?;
            let audio = s.audio.feeds.listen_for_speech(job.bus, format).map_err(|e| e.to_string())?;
            s.live_text.set_state(&job.track, TextState { running: true, problem: None, bus: Some(job.bus) });
            soniox::session(&job, audio, &s.live_text).await
        };
        match session.await {
            Ok(()) => wait = Duration::from_secs(2),
            Err(problem) => {
                tracing::warn!("live text: {}: {problem}", job.track);
                s.live_text.set_state(&job.track, TextState { running: false, problem: Some(problem), bus: None });
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(Duration::from_secs(60));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translation::{Mode, Track};

    fn tokens(list: &[(&str, bool)]) -> Vec<soniox::Token> {
        list.iter().map(|(text, is_final)| soniox::Token { text: text.to_string(), is_final: *is_final }).collect()
    }

    #[test]
    fn words_become_lines() {
        let mut t = Transcript::default();
        t.apply(&tokens(&[("Dios", true), (" es", false), (" amor", false)]), 1);
        assert_eq!((t.text.as_str(), t.partial.as_str()), ("Dios", " es amor"));
        // The newest words are sent again each time, as the engine hears them now.
        t.apply(&tokens(&[(" es", true), (" amor.", false)]), 2);
        assert_eq!((t.text.as_str(), t.partial.as_str()), ("Dios es", " amor."));
        // A pause ends the line.
        t.apply(&tokens(&[(" amor.", true), ("<end>", true)]), 3);
        let s = t.snapshot("es", 5);
        assert_eq!((s.done, s.lines, s.text, s.partial, s.at), (1, vec!["Dios es amor.".to_string()], String::new(), String::new(), 3));
        // A new line starts without its leading space.
        t.apply(&tokens(&[(" Amén", false)]), 4);
        assert_eq!(t.snapshot("es", 5).partial, "Amén");
        assert_eq!(t.snapshot("es", 0).lines, Vec::<String>::new());
    }

    #[test]
    fn long_lines_end_at_a_sentence() {
        let mut t = Transcript::default();
        let words = "palabra ".repeat(25);
        t.apply(&tokens(&[(&words, true)]), 1);
        assert_eq!(t.done, 0, "long, but in the middle of a sentence");
        t.apply(&tokens(&[("fin.", true)]), 2);
        assert_eq!((t.done, t.text.as_str()), (1, ""));
        t.apply(&tokens(&[(&"sin punto ".repeat(40), true)]), 3);
        assert_eq!(t.done, 2, "too long anyway");
        // Only the last lines are kept, but they're counted.
        for i in 0..60 {
            t.apply(&tokens(&[(&format!("línea {i}"), true), ("<end>", true)]), 4);
        }
        let s = t.snapshot("es", 100);
        assert_eq!((s.done, s.lines.len(), s.lines.last().unwrap().as_str()), (62, KEEP, "línea 59"));
    }

    #[test]
    fn stopping_keeps_the_last_words() {
        let mut t = Transcript::default();
        t.apply(&tokens(&[("Oremos", true), (" juntos", false)]), 1);
        t.stop(2);
        let s = t.snapshot("es", 5);
        assert_eq!((s.lines, s.text, s.partial), (vec!["Oremos juntos".to_string()], String::new(), String::new()));
    }

    #[test]
    fn changes_reach_followers() {
        let live = LiveText::default();
        let mut rx = live.subscribe();
        live.apply("es", &tokens(&[("Gracia", true), ("<end>", true)]));
        let change = rx.try_recv().unwrap();
        assert_eq!((change.track.as_str(), change.done, change.lines.as_slice()), ("es", 1, ["Gracia".to_string()].as_slice()));
        assert_eq!(live.snapshot("en", 5).done, 0, "a channel that said nothing");
        live.set_state("es", TextState { running: true, problem: None, bus: Some(9) });
        assert_eq!((live.listening(9), live.listening(1)), (1, 0));
    }

    #[test]
    fn which_channels_are_written() {
        let track = |id: &str, mode, on, bus| Track { id: id.into(), mode, on, bus, ..Track::new("es") };
        let settings = TranslationSettings {
            tracks: vec![
                track("es", Mode::Hybrid, true, Some(9)),
                track("es-2", Mode::Manual, true, Some(10)),
                track("es-3", Mode::Hybrid, false, Some(11)),
                track("es-4", Mode::Hybrid, true, None),
            ],
            words: vec!["Betel".into()],
        };
        let (written, idle) = jobs(&settings, Power::Active, "key");
        assert_eq!(written, vec![Job { track: "es".into(), bus: 9, language: "es".into(), key: "key".into(), words: vec!["Betel".into()] }]);
        assert_eq!(idle, vec![("es-3".to_string(), None), ("es-4".to_string(), Some("no interpreter's bus chosen".to_string()))]);
        let (none, idle) = jobs(&settings, Power::Active, "");
        assert!(none.is_empty());
        assert!(idle[0].1.as_deref().unwrap().contains("key"));
        assert!(jobs(&settings, Power::Standby, "key").0.is_empty());
    }
}
