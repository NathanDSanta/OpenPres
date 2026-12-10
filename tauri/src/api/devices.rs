use crate::{
    devices::{audio::AudioDevice, video::VideoDevice},
    error::AppError,
    state::SharedState,
};
use axum::{
    body::Body,
    extract::{Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

pub fn routes() -> Router<SharedState> {
    Router::new()
        .route("/devices/video", get(list_video))
        .route("/devices/audio", get(list_audio))
        .route("/devices/refresh", post(refresh))
        .route("/devices/video/frame", get(frame))
        .route("/devices/video/mjpeg", get(mjpeg))
        .route("/devices/video/restart", post(restart))
        .route("/video-inputs", get(list_inputs).post(create_input))
        .route("/video-inputs/:id", axum::routing::put(update_input).delete(delete_input))
}

// ---------- named video inputs ----------

use crate::devices::inputs::{self, VideoInput};
use uuid::Uuid;

async fn save_inputs(s: &SharedState, list: Vec<VideoInput>) -> Result<Vec<VideoInput>, AppError> {
    for i in &list {
        inputs::validate(i)?;
    }
    s.capture.set_formats(list.iter().map(|i| (i.device_id.clone(), (i.width, i.height, i.fps))).collect());
    let mut doc = s.video_inputs.write().await;
    doc.value.inputs = list.clone();
    doc.save()?;
    Ok(list)
}

async fn list_inputs(State(s): State<SharedState>) -> Json<Vec<VideoInput>> {
    Json(s.video_inputs.read().await.value.inputs.clone())
}

async fn create_input(State(s): State<SharedState>, Json(mut input): Json<VideoInput>) -> Result<(StatusCode, Json<VideoInput>), AppError> {
    input.id = Uuid::new_v4();
    input.name = input.name.trim().to_string();
    let mut list = s.video_inputs.read().await.value.inputs.clone();
    list.push(input.clone());
    save_inputs(&s, list).await?;
    Ok((StatusCode::CREATED, Json(input)))
}

async fn update_input(State(s): State<SharedState>, axum::extract::Path(id): axum::extract::Path<Uuid>, Json(mut input): Json<VideoInput>) -> Result<Json<VideoInput>, AppError> {
    input.id = id;
    input.name = input.name.trim().to_string();
    let mut list = s.video_inputs.read().await.value.inputs.clone();
    let slot = list.iter_mut().find(|i| i.id == id).ok_or_else(|| AppError::NotFound(format!("video input {id}")))?;
    *slot = input.clone();
    save_inputs(&s, list).await?;
    Ok(Json(input))
}

async fn delete_input(State(s): State<SharedState>, axum::extract::Path(id): axum::extract::Path<Uuid>) -> Result<StatusCode, AppError> {
    let mut list = s.video_inputs.read().await.value.inputs.clone();
    let before = list.len();
    list.retain(|i| i.id != id);
    if before == list.len() {
        return Err(AppError::NotFound(format!("video input {id}")));
    }
    save_inputs(&s, list).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_video(State(s): State<SharedState>) -> Json<Vec<VideoDevice>> {
    Json(s.devices.video_devices().await)
}
async fn list_audio(State(s): State<SharedState>) -> Json<Vec<AudioDevice>> {
    Json(s.devices.audio_devices().await)
}
/// Re-scans all providers. Returns both lists plus warnings from failing providers.
async fn refresh(State(s): State<SharedState>) -> Json<Value> {
    let warnings = s.devices.refresh().await;
    let video = s.devices.video_devices().await;
    let audio = s.devices.audio_devices().await;
    Json(json!({ "video": video, "audio": audio, "warnings": warnings }))
}

#[derive(Deserialize)]
struct DeviceQuery {
    device: String,
}

async fn known(s: &SharedState, device: &str) -> Result<(), AppError> {
    if s.devices.video_devices().await.iter().any(|d| d.id == device) {
        Ok(())
    } else {
        Err(AppError::NotFound(format!("video device `{device}`")))
    }
}

#[derive(Deserialize)]
struct FrameQuery {
    device: String,
    /// How wide the viewer draws it (pixels): a preview about that wide instead of the
    /// camera's whole frame (100 Mbit/s and more per viewer at 1080p).
    w: Option<u32>,
    /// The number (`x-frame`) of the frame the viewer has: wait for the next one (up to a
    /// second) instead of sending the same one again.
    after: Option<u64>,
    /// MJPEG: frames a second at most.
    fps: Option<u32>,
}

/// The session's latest frame, shrunk to `width` when asked (off the async workers).
async fn latest(session: &Arc<crate::devices::capture::Session>, width: Option<u32>) -> Option<(u64, Arc<Vec<u8>>)> {
    match crate::devices::capture::preview_width(width) {
        None => session.frame(),
        Some(w) => {
            let session = session.clone();
            tokio::task::spawn_blocking(move || session.preview(w)).await.ok().flatten()
        }
    }
}

fn jpeg_body(jpeg: Arc<Vec<u8>>) -> Body {
    Body::from(axum::body::Bytes::from_owner(SharedBytes(jpeg)))
}

/// A frame shared with the capture without copying it.
struct SharedBytes(Arc<Vec<u8>>);
impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

/// GET /devices/video/frame?device=nokhwa:0[&w=640][&after=<x-frame>] -> latest JPEG (204
/// while the camera starts, or when no new frame came within a second of `after`).
async fn frame(State(s): State<SharedState>, Query(q): Query<FrameQuery>) -> Result<Response, AppError> {
    known(&s, &q.device).await?;
    let session = s.capture.session(&q.device);
    if let Some(seen) = q.after {
        if !session.next_frame(seen, Duration::from_secs(1)).await {
            return Ok(match session.error() {
                Some(e) => AppError::Device(e).into_response(),
                None => StatusCode::NO_CONTENT.into_response(),
            });
        }
    }
    match latest(&session, q.w).await {
        Some((seq, jpeg)) => Ok((
            [
                (header::CONTENT_TYPE, "image/jpeg".to_string()),
                (header::CACHE_CONTROL, "no-store".to_string()),
                (header::HeaderName::from_static("x-frame"), seq.to_string()),
            ],
            jpeg_body(jpeg),
        )
            .into_response()),
        None => match session.error() {
            Some(e) => Err(AppError::Device(e)),
            None => Ok(StatusCode::NO_CONTENT.into_response()),
        },
    }
}

/// GET /devices/video/mjpeg?device=...[&w=640][&fps=15] -> multipart MJPEG stream for <img>
/// previews, each new frame once (shrunk to about `w` pixels wide, at most `fps` a second).
async fn mjpeg(State(s): State<SharedState>, Query(q): Query<FrameQuery>) -> Result<Response, AppError> {
    known(&s, &q.device).await?;
    let session = s.capture.session(&q.device);
    let device = q.device.clone();
    let (width, gap) = (q.w, Duration::from_millis(1000 / u64::from(q.fps.unwrap_or(60).clamp(1, 60))));
    let stream = futures_util::stream::unfold((s, device, session, 0u64), move |(s, device, mut session, mut last)| async move {
        loop {
            // A camera that fails keeps being tried (capture.rs): the preview waits on the last
            // picture instead of ending, and goes on when frames come again.
            if session.stopped() {
                // Restarted, or its format changed: carry on with the new capture (the manager
                // starts it once the old one has let go of the camera).
                tokio::time::sleep(Duration::from_millis(100)).await;
                let next = s.capture.session(&device);
                if !Arc::ptr_eq(&next, &session) {
                    session = next;
                    last = 0;
                }
                continue;
            }
            if !session.next_frame(last, Duration::from_millis(500)).await {
                continue;
            }
            let started = tokio::time::Instant::now();
            if let Some((seq, jpeg)) = latest(&session, width).await {
                if seq != last {
                    let mut part = format!(
                        "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
                        jpeg.len()
                    )
                    .into_bytes();
                    part.extend_from_slice(&jpeg);
                    part.extend_from_slice(b"\r\n");
                    tokio::time::sleep_until(started + gap).await;
                    return Some((Ok::<_, std::io::Error>(part), (s, device, session, seq)));
                }
            }
        }
    });
    Ok((
        [
            (header::CONTENT_TYPE, "multipart/x-mixed-replace; boundary=frame"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}

/// POST /devices/video/restart?device=... -> starts the camera's capture again: previews (and
/// the stream, if it shows it) pick up the new one.
async fn restart(State(s): State<SharedState>, Query(q): Query<DeviceQuery>) -> Result<StatusCode, AppError> {
    known(&s, &q.device).await?;
    s.capture.restart(&q.device);
    // Give the old capture time to let go of the camera before anyone opens it again.
    tokio::time::sleep(Duration::from_millis(400)).await;
    Ok(StatusCode::NO_CONTENT)
}
