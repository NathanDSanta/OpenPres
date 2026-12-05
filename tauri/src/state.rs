use crate::{
    audio::{AudioConfig, AudioEngine},
    auth::AuthState,
    config::AppConfig,
    devices::{capture::CaptureManager, DeviceRegistry},
    events::EventHub,
    groups::GroupsFile,
    live::LiveLayers,
    media::{playlists::MediaPlaylists, MediaLibrary, MediaPlayer},
    presentation::{library::LibraryManager, playlist::PlaylistManager},
    presenter::PresenterEngine,
    screens::{physical::DisplayProvider, ScreenManager},
    storage::JsonDoc,
    stream::StreamManager,
    templates::TemplatesFile,
    theme::ThemeManager,
    timers::TimerManager,
    workspace::Workspace,
};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{oneshot, Mutex, RwLock};

/// Which content the presentation controls (next / previous) move: the slides or the
/// Bible passage, whichever was put on screen last. Announcements always move too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Focus {
    #[default]
    Slides,
    Bible,
}

pub struct AppState {
    pub config: RwLock<AppConfig>,
    pub devices: DeviceRegistry,
    pub display_provider: Box<dyn DisplayProvider>,
    pub screens: RwLock<ScreenManager>,
    pub libraries: RwLock<LibraryManager>,
    pub playlists: RwLock<PlaylistManager>,
    pub themes: RwLock<ThemeManager>,
    pub presenter: RwLock<PresenterEngine>,
    pub live: RwLock<LiveLayers>,
    pub bibles: RwLock<crate::bible::BibleStore>,
    pub bible_live: RwLock<Option<crate::bible::BibleLive>>,
    pub focus: RwLock<Focus>,
    pub timers: RwLock<TimerManager>,
    pub groups: RwLock<JsonDoc<GroupsFile>>,
    pub templates: RwLock<JsonDoc<TemplatesFile>>,
    /// Buttons that clear a set of layers (clear_groups.json).
    pub clear_groups: RwLock<JsonDoc<crate::clear_groups::ClearGroupsFile>>,
    /// Named layer sets screens switch between (screen_presets.json).
    pub screen_presets: RwLock<JsonDoc<crate::screens::presets::ScreenPresetsFile>>,
    /// Steps the server runs in order, from a button or by themselves (macros.json).
    pub macros: RwLock<JsonDoc<crate::macros::MacrosFile>>,
    /// Language tracks phones listen to (translation.json).
    pub translation: crate::translation::Translation,
    /// What's said on the channels with live text, as it's written (live_text).
    pub live_text: crate::live_text::LiveText,
    /// Macros running now and what they did lately (macro_runs.json).
    pub macro_runs: crate::macros::MacroRuns,
    /// The old single home page; the starting point for every mode's default dashboard.
    pub workspace: RwLock<Workspace>,
    /// Default dashboards per manager mode, set by the admin: {"stage": {...}, ...}.
    pub dashboards: RwLock<Workspace>,
    /// Displays whose output window is hidden for now (Escape, or from a manager).
    pub outputs_hidden: RwLock<crate::server::HiddenOutputs>,
    /// Until when (ms) every output shows which screen and display it is ("Identify").
    pub identify_until: std::sync::atomic::AtomicI64,
    /// UI preferences owned by the frontend (keybindings, command prefixes...).
    pub ui_settings: RwLock<Workspace>,
    pub started_at: std::time::Instant,
    /// This server's own updates (see updates.rs).
    pub updates: crate::updates::Updates,
    pub media: RwLock<MediaLibrary>,
    pub media_playlists: RwLock<MediaPlaylists>,
    pub player: MediaPlayer,
    pub audio_config: RwLock<AudioConfig>,
    pub audio_config_path: PathBuf,
    pub audio: Arc<AudioEngine>,
    pub capture: CaptureManager,
    pub video_inputs: RwLock<crate::devices::inputs::VideoInputs>,
    pub stream: StreamManager,
    pub events: Arc<EventHub>,
    pub auth: AuthState,
    pub frontend_dir: PathBuf,
    pub server_shutdown: Mutex<Option<oneshot::Sender<()>>>,
}

pub type SharedState = Arc<AppState>;

impl AppState {
    /// The ffmpeg to run: the Settings path, the bundled one, or the system one.
    pub async fn ffmpeg(&self) -> String {
        crate::tools::ffmpeg(&self.config.read().await.ffmpeg_path)
    }
    pub async fn data_dir(&self) -> PathBuf {
        self.config.read().await.data_dir.clone()
    }
}
