//! Translation: channels that phones listen to (the OpenPres Translation app).
//!
//! The admin adds a channel per interpreter (any number, up to 16; each has a name phones
//! show and, optionally, a language), and each gets its sound one of three ways:
//! - **manual**: someone interprets live into a microphone plugged into this computer. That
//!   input goes to a bus like any other (Audio page), and the track plays the bus.
//! - **hybrid**: the same, and the computer also writes what the interpreter says (speech
//!   recognition, live_text): phones read it, and screens show it in a Live text element.
//! - **automatic**: the computer translates another bus by itself (speech recognition, machine
//!   translation and a voice). Not available yet: the track says so and plays nothing.
//!
//! Phones hear a track's bus through the shared bus feeds (audio::listen), at 24 kHz mono by
//! default.

use crate::{audio::BUSES, error::AppError, storage::JsonDoc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::sync::{watch, RwLock};

/// A language a channel can be in (for the picker, and for the automatic mode later).
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Language {
    /// ISO 639-1 (es).
    pub code: &'static str,
    /// In the language itself, as phones show it.
    pub name: &'static str,
    /// In English, as the manager shows it.
    pub english: &'static str,
}

const fn lang(code: &'static str, name: &'static str, english: &'static str) -> Language {
    Language { code, name, english }
}

/// The languages to choose from (a channel can also have none: any other language).
pub const LANGUAGES: &[Language] = &[
    lang("es", "Español", "Spanish"),
    lang("en", "English", "English"),
    lang("ro", "Română", "Romanian"),
    lang("pt", "Português", "Portuguese"),
    lang("fr", "Français", "French"),
    lang("de", "Deutsch", "German"),
    lang("it", "Italiano", "Italian"),
    lang("ca", "Català", "Catalan"),
    lang("eu", "Euskara", "Basque"),
    lang("gl", "Galego", "Galician"),
    lang("nl", "Nederlands", "Dutch"),
    lang("pl", "Polski", "Polish"),
    lang("uk", "Українська", "Ukrainian"),
    lang("ru", "Русский", "Russian"),
    lang("bg", "Български", "Bulgarian"),
    lang("hu", "Magyar", "Hungarian"),
    lang("el", "Ελληνικά", "Greek"),
    lang("tr", "Türkçe", "Turkish"),
    lang("ar", "العربية", "Arabic"),
    lang("fa", "فارسی", "Persian"),
    lang("he", "עברית", "Hebrew"),
    lang("hi", "हिन्दी", "Hindi"),
    lang("ur", "اردو", "Urdu"),
    lang("zh", "中文", "Chinese"),
    lang("ja", "日本語", "Japanese"),
    lang("ko", "한국어", "Korean"),
    lang("vi", "Tiếng Việt", "Vietnamese"),
    lang("tl", "Tagalog", "Tagalog"),
    lang("id", "Bahasa Indonesia", "Indonesian"),
    lang("sw", "Kiswahili", "Swahili"),
    lang("am", "አማርኛ", "Amharic"),
];

pub fn language(code: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|l| l.code == code)
}

/// The most channels there can be (one interpreter's bus each, and there are 16 buses).
pub const MAX_CHANNELS: usize = 16;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// An interpreter speaks into a microphone on `bus`.
    #[default]
    Manual,
    /// As manual, and what the interpreter says is written as they speak (live text).
    Hybrid,
    /// Made by the computer from `source_bus`. Not available yet.
    Automatic,
}

/// A translation channel: what phones list and listen to. The admin adds as many as they
/// need (two interpreters into English, a Romanian one…).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    /// The key phones listen with: letters, digits and dashes, made from the language (or the
    /// name) when the channel is added, and kept when it is renamed.
    #[serde(default)]
    pub id: String,
    /// What phones show ("Español", "English (2)").
    #[serde(default)]
    pub name: String,
    /// A code from LANGUAGES, or empty (another language).
    #[serde(default)]
    pub language: String,
    /// Phones can listen while it's on.
    #[serde(default)]
    pub on: bool,
    #[serde(default)]
    pub mode: Mode,
    /// Manual and hybrid: the bus the interpreter's microphone goes to (1-16).
    #[serde(default)]
    pub bus: Option<u8>,
    /// Automatic: the bus to translate, usually the preacher's microphone (1-16). Kept while
    /// the mode is manual, so switching back and forth keeps both choices.
    #[serde(default)]
    pub source_bus: Option<u8>,
}

impl Track {
    pub fn new(language: &str) -> Self {
        let name = self::language(language).map(|l| l.name).unwrap_or_default();
        Self { id: language.into(), name: name.into(), language: language.into(), on: false, mode: Mode::Manual, bus: None, source_bus: None }
    }

    /// The bus phones hear now, or why they hear nothing.
    pub fn sound(&self) -> Result<u8, String> {
        if !self.on {
            return Err("off".into());
        }
        match self.mode {
            Mode::Manual | Mode::Hybrid => self.bus.ok_or_else(|| "no interpreter's bus chosen".into()),
            Mode::Automatic => Err("automatic translation isn't available yet".into()),
        }
    }

    /// Whether the channel carries text (live text) besides its sound.
    pub fn captions(&self) -> bool {
        self.mode == Mode::Hybrid
    }

    /// The bus whose speech is written now, or why nothing is.
    pub fn text_source(&self) -> Result<u8, String> {
        if !self.captions() {
            return Err("this channel has no live text".into());
        }
        self.sound()
    }
}

/// Letters, digits and dashes, for a channel's key.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        let c = match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'ă' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            'ș' | 'ş' => 's',
            'ț' | 'ţ' => 't',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.trim_end_matches('-').chars().take(24).collect();
    if out.is_empty() {
        "channel".into()
    } else {
        out
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The most words of its own a church can add to the speech engine's vocabulary.
pub const MAX_WORDS: usize = 300;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranslationSettings {
    /// The channels, in the order phones list them.
    pub tracks: Vec<Track>,
    /// Words the speech engine should expect besides the built-in Bible and church vocabulary
    /// (live_text::vocabulary): pastors' names, the church's, places. (The engine's key is a
    /// general setting, for the admin: config.rs.)
    #[serde(default)]
    pub words: Vec<String>,
}

impl Default for TranslationSettings {
    fn default() -> Self {
        Self { tracks: vec![Track::new("es")], words: Vec::new() }
    }
}

impl TranslationSettings {
    /// Gives new channels their key (and a name), keeps the keys of the others, and refuses
    /// unknown languages and buses that don't exist.
    pub fn validate(&mut self) -> Result<(), AppError> {
        if self.tracks.len() > MAX_CHANNELS {
            return Err(AppError::BadRequest(format!("at most {MAX_CHANNELS} translation channels")));
        }
        let mut ids: Vec<String> = Vec::new();
        for (i, track) in self.tracks.iter_mut().enumerate() {
            if !track.language.is_empty() && language(&track.language).is_none() {
                return Err(AppError::BadRequest(format!("no language {:?}", track.language)));
            }
            track.name = track.name.trim().chars().take(40).collect();
            if track.name.is_empty() {
                track.name = language(&track.language).map(|l| l.name.to_string()).unwrap_or_else(|| format!("Channel {}", i + 1));
            }
            for bus in [track.bus, track.source_bus].into_iter().flatten() {
                if !(1..=BUSES).contains(&bus) {
                    return Err(AppError::BadRequest(format!("{}: there's no bus {bus}", track.name)));
                }
            }
            if !track.id.is_empty() && !valid_id(&track.id) {
                return Err(AppError::BadRequest(format!("{}: a channel's key is letters, digits and dashes", track.name)));
            }
            // A new channel (or a copy of another's key) gets a key of its own: its language
            // (as older files and apps had it) or its name.
            if track.id.is_empty() || ids.contains(&track.id) {
                let base = match (track.id.is_empty(), track.language.is_empty()) {
                    (false, _) => track.id.clone(),
                    (true, false) => track.language.clone(),
                    (true, true) => slug(&track.name),
                };
                track.id = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") }).find(|id| !ids.contains(id)).expect("a free key");
            }
            ids.push(track.id.clone());
        }
        // One word or name per entry, each once.
        let mut words: Vec<String> = Vec::new();
        for word in &self.words {
            let word: String = word.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
            if !word.is_empty() && !words.iter().any(|w| w.to_lowercase() == word.to_lowercase()) {
                words.push(word);
            }
        }
        if words.len() > MAX_WORDS {
            return Err(AppError::BadRequest(format!("at most {MAX_WORDS} words of your own")));
        }
        self.words = words;
        Ok(())
    }

    /// The channel phones ask for: by its key, or (apps that knew one track per language)
    /// the first one in that language.
    pub fn track(&self, key: &str) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == key).or_else(|| self.tracks.iter().find(|t| t.language == key))
    }
}

/// The settings (translation.json), and a signal for listeners when they change: a phone
/// listening to a track that goes off, or moves to another bus, is cut off and reconnects.
pub struct Translation {
    doc: RwLock<JsonDoc<TranslationSettings>>,
    changes: watch::Sender<TranslationSettings>,
}

impl Translation {
    pub fn load(path: PathBuf) -> Result<Self, AppError> {
        let mut doc = JsonDoc::<TranslationSettings>::load(path)?;
        // Older files get their channels' keys and names (their language); a file from a
        // newer version with something this one doesn't know: start over.
        let before = doc.value.clone();
        if doc.value.validate().is_err() {
            doc.value = TranslationSettings::default();
        }
        if doc.value != before {
            doc.save()?;
        }
        let (changes, _) = watch::channel(doc.value.clone());
        Ok(Self { doc: RwLock::new(doc), changes })
    }

    /// The settings, without waiting (at start-up).
    pub fn current(&self) -> TranslationSettings {
        self.changes.borrow().clone()
    }

    pub async fn settings(&self) -> TranslationSettings {
        self.doc.read().await.value.clone()
    }

    pub async fn replace(&self, mut settings: TranslationSettings) -> Result<TranslationSettings, AppError> {
        settings.validate()?;
        self.doc.write().await.replace(settings.clone())?;
        self.changes.send_replace(settings.clone());
        Ok(settings)
    }

    /// Follows the settings as they change.
    pub fn watch(&self) -> watch::Receiver<TranslationSettings> {
        self.changes.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_files_keep_their_spanish_track() {
        let mut old: TranslationSettings = serde_json::from_str(r#"{"tracks":[{"language":"es","on":true,"bus":9}]}"#).unwrap();
        old.validate().unwrap();
        assert_eq!(old.tracks[0], Track { on: true, bus: Some(9), ..Track::new("es") });
        assert_eq!((old.tracks[0].id.as_str(), old.tracks[0].name.as_str()), ("es", "Español"));
    }

    #[test]
    fn channels_get_keys_of_their_own() {
        let mut s = TranslationSettings {
            tracks: vec![
                Track::new("es"),
                Track { id: String::new(), name: "Español (2)".into(), ..Track::new("es") },
                Track { id: String::new(), name: "  ".into(), language: "ro".into(), ..Track::new("") },
                Track { id: String::new(), name: "Sign".into(), language: String::new(), ..Track::new("") },
                Track { id: "es".into(), name: "Copy".into(), ..Track::new("es") },
            ],
            ..Default::default()
        };
        s.validate().unwrap();
        let ids: Vec<&str> = s.tracks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["es", "es-2", "ro", "sign", "es-3"]);
        assert_eq!(s.tracks[2].name, "Română");
        // Renaming keeps the key phones listen with.
        s.tracks[1].name = "Spanish for kids".into();
        s.validate().unwrap();
        assert_eq!(s.tracks[1].id, "es-2");
        assert_eq!(s.track("es-2").unwrap().name, "Spanish for kids");
        assert_eq!(slug("Español (niños)"), "espanol-ninos");
        // Apps that knew one track per language find the first one.
        s.tracks.swap(0, 2);
        assert_eq!(s.track("es").unwrap().name, "Español");
    }

    #[test]
    fn bad_channels_are_refused() {
        let with = |tracks| TranslationSettings { tracks, ..Default::default() };
        let bad_bus = |bus| with(vec![Track { bus: Some(bus), ..Track::new("es") }]);
        assert!(bad_bus(17).validate().is_err());
        assert!(with(vec![Track::new("xx")]).validate().is_err());
        assert!(with(vec![Track { id: "a/b".into(), ..Track::new("es") }]).validate().is_err());
        assert!(with((0..17).map(|_| Track::new("es")).collect()).validate().is_err());
        let mut none = with(vec![]);
        none.validate().unwrap();
        assert!(none.tracks.is_empty(), "no channels is allowed");
    }

    #[test]
    fn what_phones_hear() {
        let off = Track { bus: Some(9), ..Track::new("es") };
        assert_eq!(off.sound(), Err("off".into()));
        let manual = Track { on: true, ..off.clone() };
        assert_eq!(manual.sound(), Ok(9));
        let no_bus = Track { on: true, ..Track::new("es") };
        assert!(no_bus.sound().is_err());
        assert!(!manual.captions() && manual.text_source().is_err());
        // The interpreter's voice as before, and the same bus is written.
        let hybrid = Track { mode: Mode::Hybrid, ..manual.clone() };
        assert_eq!((hybrid.sound(), hybrid.captions(), hybrid.text_source()), (Ok(9), true, Ok(9)));
        assert_eq!(Track { on: false, ..hybrid.clone() }.text_source(), Err("off".into()));
        let automatic = Track { mode: Mode::Automatic, source_bus: Some(1), ..manual };
        assert_eq!(automatic.sound(), Err("automatic translation isn't available yet".into()));
        assert!(!automatic.captions());
    }

    #[test]
    fn the_churchs_own_words() {
        let mut s: TranslationSettings = serde_json::from_str(
            r#"{"tracks":[{"language":"es","mode":"hybrid","bus":9}],"words":[" Pastor  Ionescu ","pastor ionescu","","Betel"]}"#,
        )
        .unwrap();
        s.validate().unwrap();
        assert_eq!(s.tracks[0].mode, Mode::Hybrid);
        assert_eq!(s.words, ["Pastor Ionescu", "Betel"]);
        // Older files have none.
        let old: TranslationSettings = serde_json::from_str(r#"{"tracks":[]}"#).unwrap();
        assert!(old.words.is_empty());
        s.words = (0..=MAX_WORDS).map(|i| format!("word {i}")).collect();
        assert!(s.validate().is_err());
    }
}
