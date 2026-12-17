use crate::{
    audio::{
        config::{input_node_id, output_node_id, InputKind, OutputKind},
        graph::AppOutput,
        AudioConfig, BusConfig, BUSES,
    },
    error::AppError,
    state::SharedState,
};
use axum::{
    extract::{Path, State},
    routing::{get, post, put},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<SharedState> {
    Router::new()
        .route("/audio", get(get_audio).put(replace))
        .route("/audio/buses/:n", put(update_bus))
        .route("/audio/buses/:n/levels", put(set_levels))
        .route("/audio/meters", get(meters))
        .route("/audio/devices/names", put(set_device_name))
        .route("/audio/restart", post(restart))
}

async fn view(s: &SharedState) -> Value {
    let config = s.audio_config.read().await.clone();
    let status = s.audio.status();
    // Buses also carry the one-input fields older Managers read.
    let buses: Vec<Value> = config.buses.iter().map(BusConfig::legacy_view).collect();
    json!({
        "config": { "buses": buses, "device_names": config.device_names },
        "status": status,
        "buses": BUSES,
        "multi_input": true,
        // Outputs can be the stream, the recording and the phones; inputs the media player.
        "app_routes": true,
    })
}

/// Validates, saves and applies a new configuration.
async fn commit(s: &SharedState, mut config: AudioConfig) -> Result<(), AppError> {
    {
        let old = s.audio_config.read().await;
        // What an older Manager sends lacks the app's inputs and outputs: keep them.
        config.validate()?;
        config.keep_app_routes(&old);
    }
    config.validate()?;
    config.save(&s.audio_config_path)?;
    s.audio.apply(&config, false);
    // The Stream page's bus is the bus whose output is the stream.
    if let Some((bus, _)) = config.app_output(OutputKind::Stream) {
        let mut doc = s.stream.settings.lock().unwrap();
        if doc.value.bus != bus {
            let mut settings = doc.value.clone();
            settings.bus = bus;
            if let Err(e) = doc.replace(settings) {
                tracing::warn!("could not save the stream's bus: {e}");
            }
        }
    }
    *s.audio_config.write().await = config;
    Ok(())
}

/// Changes the routing from elsewhere (the Stream page's bus, a media folder's bus, a
/// translation channel's bus) when `change` says it changed something.
pub async fn reroute(s: &SharedState, change: impl FnOnce(&mut AudioConfig) -> bool) -> Result<(), AppError> {
    let mut config = s.audio_config.read().await.clone();
    if change(&mut config) {
        commit(s, config).await?;
        s.events.changed();
    }
    Ok(())
}

fn bus_index(n: u8) -> Result<usize, AppError> {
    if (1..=BUSES).contains(&n) {
        Ok(n as usize - 1)
    } else {
        Err(AppError::NotFound(format!("bus {n}")))
    }
}

async fn get_audio(State(s): State<SharedState>) -> Json<Value> {
    Json(view(&s).await)
}

async fn replace(State(s): State<SharedState>, Json(config): Json<AudioConfig>) -> Result<Json<Value>, AppError> {
    commit(&s, config).await?;
    Ok(Json(view(&s).await))
}

/// Replaces one bus (name, mute, inputs and outputs with their levels).
async fn update_bus(State(s): State<SharedState>, Path(n): Path<u8>, Json(bus): Json<BusConfig>) -> Result<Json<Value>, AppError> {
    let i = bus_index(n)?;
    let mut config = s.audio_config.read().await.clone();
    // The stream and the recording take one bus: given to this one, they leave the other.
    for kind in [OutputKind::Stream, OutputKind::Recording] {
        if bus.output(kind).is_some() {
            for other in config.buses.iter_mut() {
                other.outputs.retain(|o| o.kind != kind);
            }
        }
    }
    config.buses[i] = bus;
    commit(&s, config).await?;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await; // let the devices open
    Ok(Json(view(&s).await))
}

/// Quick level changes from faders, knobs and mute buttons (no device reopen). `gain_db`
/// is for input number `input` (0-based), `volume_db` for output number `output`; without the
/// number (older Managers) it is for every input or output of the bus.
#[derive(Deserialize)]
struct Levels {
    volume_db: Option<f32>,
    gain_db: Option<f32>,
    muted: Option<bool>,
    input: Option<usize>,
    output: Option<usize>,
}

async fn set_levels(State(s): State<SharedState>, Path(n): Path<u8>, Json(body): Json<Levels>) -> Result<Json<Value>, AppError> {
    let i = bus_index(n)?;
    let mut config = s.audio_config.read().await.clone();
    let bus = &mut config.buses[i];
    if let Some(v) = body.volume_db {
        match body.output {
            Some(k) => bus.outputs.get_mut(k).ok_or_else(|| AppError::NotFound(format!("output {k}")))?.volume_db = v,
            None => bus.outputs.iter_mut().for_each(|o| o.volume_db = v),
        }
    }
    if let Some(v) = body.gain_db {
        match body.input {
            Some(k) => bus.inputs.get_mut(k).ok_or_else(|| AppError::NotFound(format!("input {k}")))?.gain_db = v,
            None => bus.inputs.iter_mut().for_each(|i| i.gain_db = v),
        }
    }
    if let Some(v) = body.muted {
        bus.muted = v;
    }
    commit(&s, config).await?;
    Ok(Json(view(&s).await))
}

#[derive(Deserialize)]
struct DeviceName {
    device_id: String,
    /// Empty: back to the device's own name.
    name: String,
}

/// Gives a device a nickname, shown in place of its name.
async fn set_device_name(State(s): State<SharedState>, Json(body): Json<DeviceName>) -> Result<Json<Value>, AppError> {
    let mut config = s.audio_config.read().await.clone();
    config.device_names.insert(body.device_id, body.name);
    commit(&s, config).await?;
    Ok(Json(view(&s).await))
}

/// Peak levels (0..1) since the last call: `buses` is what leaves each bus (after its mute),
/// `input_levels` and `output_levels` are each bus' inputs after their gain and outputs after
/// their volume, and `inputs` is each bus' first input (older Managers).
async fn meters(State(s): State<SharedState>) -> Json<Value> {
    let config = s.audio_config.read().await;
    let graph = &s.audio.graph;
    let peaks = |node: Option<std::sync::Arc<crate::audio::Node>>| {
        node.map(|n| {
            let (l, r) = n.take_peaks();
            [l, r]
        })
        .unwrap_or([0.0, 0.0])
    };
    let buses: Vec<[f32; 2]> = graph.buses.take_peaks().into_iter().map(|(l, r)| [l, r]).collect();
    let mut input_levels = Vec::new();
    let mut output_levels = Vec::new();
    for (i, bus) in config.buses.iter().enumerate() {
        let n = i as u8 + 1;
        input_levels.push((0..bus.inputs.len()).map(|k| peaks(graph.producer(input_node_id(n, k)))).collect::<Vec<_>>());
        output_levels.push((0..bus.outputs.len()).map(|k| peaks(graph.consumer(output_node_id(n, k)))).collect::<Vec<_>>());
    }
    // The app's own inputs and outputs have their meters elsewhere.
    let feeds = &s.audio.feeds;
    for (i, bus) in config.buses.iter().enumerate() {
        let n = i as u8 + 1;
        for (k, input) in bus.inputs.iter().enumerate() {
            if input.kind == InputKind::Media {
                let (l, r) = graph.media_peaks(n);
                input_levels[i][k] = [l, r];
            }
        }
        for (k, output) in bus.outputs.iter().enumerate() {
            let peaks = match output.kind {
                OutputKind::Device => continue,
                OutputKind::Phones => feeds.phones_peaks(n),
                OutputKind::Stream => graph.consumer(crate::stream::app_node_id(AppOutput::Stream)).map(|n| n.take_peaks()).unwrap_or_default(),
                OutputKind::Recording => graph.consumer(crate::stream::app_node_id(AppOutput::Recording)).map(|n| n.take_peaks()).unwrap_or_default(),
            };
            output_levels[i][k] = [peaks.0, peaks.1];
        }
    }
    let inputs: Vec<[f32; 2]> = input_levels.iter().map(|l| l.first().copied().unwrap_or([0.0, 0.0])).collect();
    Json(json!({ "buses": buses, "inputs": inputs, "input_levels": input_levels, "output_levels": output_levels }))
}

/// Reopens every device (after plugging in an interface).
async fn restart(State(s): State<SharedState>) -> Json<Value> {
    s.devices.refresh().await;
    let config = s.audio_config.read().await.clone();
    s.audio.apply(&config, true);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    Json(view(&s).await)
}
