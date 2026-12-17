pub mod api;
pub mod audio;
pub mod auth;
pub mod bible;
pub mod clear_groups;
pub mod compatibility;
pub mod compositor;
pub mod config;
pub mod devices;
pub mod encoders;
pub mod error;
pub mod events;
pub mod extras;
pub mod groups;
pub mod layers;
pub mod linux_graphics;
pub mod live;
pub mod live_text;
pub mod logging;
pub mod macros;
pub mod media;
pub mod mkv;
pub mod paths;
pub mod presentation;
pub mod presenter;
pub mod screens;
pub mod server;
pub mod state;
pub mod storage;
pub mod stream;
pub mod stream_scene;
pub mod templates;
pub mod theme;
pub mod timers;
pub mod tools;
pub mod translation;
pub mod updates;
pub mod video_source;
pub mod workspace;
pub mod yuv;

use crate::{
    audio::{AudioConfig, AudioEngine},
    auth::AuthState,
    config::AppConfig,
    devices::{capture::CaptureManager, DeviceRegistry},
    error::AppError,
    events::EventHub,
    live::LiveLayers,
    media::{MediaLibrary, MediaPlayer},
    presentation::{library::LibraryManager, playlist::PlaylistManager},
    presenter::PresenterEngine,
    screens::{physical::DisplayProvider, ScreenManager},
    state::{AppState, SharedState},
    storage::StoragePaths,
    stream::StreamManager,
    theme::ThemeManager,
    timers::TimerManager,
};

use std::{sync::Arc, time::Duration};
use tokio::sync::{Mutex, RwLock};

/// Builds the full application state without Tauri, so tests can use it
/// with mock device providers and a temporary data dir.
pub fn build_app(
    config: AppConfig,
    devices: DeviceRegistry,
    displays: Box<dyn DisplayProvider>,
    frontend_dir: std::path::PathBuf,
) -> Result<SharedState, AppError> {
    let paths = StoragePaths::new(config.data_dir.clone());
    let screens = ScreenManager::load(paths.file("screens.json"))?;
    let libraries = LibraryManager::load(paths.libraries_dir())?;
    let playlists = PlaylistManager::load(paths.playlists_dir())?;
    let mut themes = ThemeManager::load(paths.themes_dir())?;
    if let Err(e) = themes.add_defaults() {
        tracing::warn!("could not add the default themes: {e}");
    }
    let groups = groups::load(paths.file("groups.json"), &config.group_styles)?;
    let templates = templates::load(paths.file("import_templates.json"))?;
    let clear_groups = clear_groups::load(paths.file("clear_groups.json"))?;
    let screen_presets = screens::presets::load(paths.file("screen_presets.json"))?;
    let macros = macros::load(paths.file("macros.json"))?;
    let translation = translation::Translation::load(paths.file("translation.json"))?;
    let macro_runs = macros::load_runs(paths.file("macro_runs.json"))?;
    let workspace = workspace::load(paths.file("workspace.json"))?;
    let ui_settings = workspace::load(paths.file("ui.json"))?;
    let dashboards = workspace::load(paths.file("dashboards.json"))?;
    let timers = TimerManager::load(paths.file("timers.json"))?;
    let media = MediaLibrary::load(paths.media_dir())?;
    let mut media_playlists = media::playlists::load(paths.media_dir().join("playlists.json"))?;
    if media::playlists::organise(&mut media_playlists.value, &media.items) {
        media_playlists.save()?;
    }
    let stream = StreamManager::load(paths.file("stream.json"))?;
    let bibles = bible::BibleStore::load(paths.file("bibles"))?;
    let video_inputs = devices::inputs::load(paths.file("video_inputs.json"))?;

    let audio_config_path = paths.file("audio.json");
    let mut audio_config = AudioConfig::load(&audio_config_path, &paths.file("audio_routing.json"))?;
    {
        // Once: the stream, the recording, the phones and media become inputs and outputs of
        // the buses where their sound came from.
        let stream_bus = stream.settings.lock().unwrap().value.bus;
        let mut media_buses: Vec<u8> = media_playlists.value.playlists.iter().map(|p| p.bus).collect();
        media_buses.push(1); // what plays outside a folder
        let phone_buses: Vec<u8> = translation.current().tracks.iter().filter_map(|t| t.bus).collect();
        if audio_config.route_apps(stream_bus, &media_buses, &phone_buses) {
            let _ = audio_config.validate();
            if let Err(e) = audio_config.save(&audio_config_path) {
                tracing::warn!("could not save audio.json: {e}");
            }
        }
    }
    let audio = AudioEngine::start();
    audio.apply(&audio_config, true);
    let player = MediaPlayer::new(audio.graph.clone());

    Ok(Arc::new(AppState {
        config: RwLock::new(config),
        devices,
        display_provider: displays,
        screens: RwLock::new(screens),
        libraries: RwLock::new(libraries),
        playlists: RwLock::new(playlists),
        themes: RwLock::new(themes),
        presenter: RwLock::new(PresenterEngine::default()),
        live: RwLock::new(LiveLayers::default()),
        bibles: RwLock::new(bibles),
        bible_live: RwLock::new(None),
        focus: RwLock::new(Default::default()),
        timers: RwLock::new(timers),
        groups: RwLock::new(groups),
        templates: RwLock::new(templates),
        clear_groups: RwLock::new(clear_groups),
        screen_presets: RwLock::new(screen_presets),
        macros: RwLock::new(macros),
        translation,
        live_text: Default::default(),
        macro_runs,
        workspace: RwLock::new(workspace),
        dashboards: RwLock::new(dashboards),
        outputs_hidden: RwLock::new(Default::default()),
        identify_until: Default::default(),
        ui_settings: RwLock::new(ui_settings),
        started_at: std::time::Instant::now(),
        updates: Default::default(),
        media: RwLock::new(media),
        media_playlists: RwLock::new(media_playlists),
        player,
        audio_config: RwLock::new(audio_config),
        audio_config_path,
        audio,
        capture: {
            let capture = CaptureManager::default();
            capture.set_formats(
                video_inputs
                    .value
                    .inputs
                    .iter()
                    .map(|i| (i.device_id.clone(), (i.width, i.height, i.fps)))
                    .collect(),
            );
            capture
        },
        video_inputs: RwLock::new(video_inputs),
        stream,
        events: Arc::new(EventHub::default()),
        auth: AuthState::load(Some(paths.file("sessions.json"))),
        frontend_dir,
        server_shutdown: Mutex::new(None),
    }))
}

/// Background work: media end-of-item handling, stream housekeeping, macros that start by
/// themselves and the live text of translation channels. Call once from inside the async runtime.
pub fn spawn_background(state: SharedState) {
    // The song lists are ready before anyone asks (reading 10,000 songs takes a moment).
    let libraries = state.clone();
    tokio::task::spawn_blocking(move || libraries.libraries.blocking_read().warm());
    macros::spawn_triggers(state.clone());
    live_text::spawn(state.clone());
    live_text::youtube::spawn(state.clone());
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        loop {
            tick.tick().await;
            for due in state.player.due() {
                let media::player::Due::Ended(slot) = due;
                if let Err(e) = api::media::on_item_ended(&state, slot).await {
                    tracing::warn!("media end handling failed: {e}");
                }
                state.events.changed();
            }
            state.stream.reap(&state.audio.graph);
        }
    });
}

/// Stops background threads that hold devices (call when the app exits).
pub fn shutdown(state: &SharedState) {
    state.stream.stop(&state.audio.graph, &state.events);
    state.capture.stop_all();
    state.audio.shutdown();
}
