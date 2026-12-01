//! Live camera / capture-card frames. A capture thread starts the first time a device's
//! frames are requested and stops by itself when nobody asked for a while. Frames are
//! kept as JPEG, which browsers, webviews and canvases can all draw.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
        Arc, Mutex, RwLock,
    },
    thread,
    time::Duration,
};

use crate::storage::now_ms;

const IDLE_STOP_MS: i64 = 8_000;

pub struct Session {
    latest: RwLock<Option<Arc<Vec<u8>>>>,
    seq: AtomicU64,
    last_access: AtomicI64,
    stop: AtomicBool,
    error: Mutex<Option<String>>,
}

impl Session {
    fn touch(&self) {
        self.last_access.store(now_ms(), Ordering::Relaxed);
    }
    pub fn frame(&self) -> Option<(u64, Arc<Vec<u8>>)> {
        self.touch();
        let frame = self.latest.read().unwrap().clone()?;
        Some((self.seq.load(Ordering::Relaxed), frame))
    }
    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }
    /// Stopped (restarted, its format changed, idle, or failed): asking the manager for the
    /// device again starts a new capture.
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

#[derive(Default)]
pub struct CaptureManager {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Preferred (width, height, fps) per device, from the configured video inputs.
    formats: Mutex<HashMap<String, (u32, u32, u32)>>,
}

impl CaptureManager {
    /// The session for a namespaced device id (`nokhwa:0`), starting it if needed.
    pub fn session(&self, device_id: &str) -> Arc<Session> {
        let mut sessions = self.sessions.lock().unwrap();
        if let Some(existing) = sessions.get(device_id) {
            if !existing.stop.load(Ordering::Relaxed) {
                existing.touch();
                return existing.clone();
            }
        }
        let session = Arc::new(Session {
            latest: RwLock::new(None),
            seq: AtomicU64::new(0),
            last_access: AtomicI64::new(now_ms()),
            stop: AtomicBool::new(false),
            error: Mutex::new(None),
        });
        sessions.insert(device_id.to_string(), session.clone());
        let id = device_id.to_string();
        let worker = session.clone();
        let format = self.formats.lock().unwrap().get(device_id).copied();
        thread::Builder::new()
            .name(format!("capture-{id}"))
            .spawn(move || {
                if let Err(e) = run(&id, &worker, format) {
                    tracing::warn!("capture `{id}` stopped: {e}");
                    *worker.error.lock().unwrap() = Some(e);
                }
                worker.stop.store(true, Ordering::Relaxed);
            })
            .expect("cannot start capture thread");
        session
    }

    /// Sets the formats to capture in; devices whose format changed restart.
    pub fn set_formats(&self, formats: HashMap<String, (u32, u32, u32)>) {
        let mut current = self.formats.lock().unwrap();
        let sessions = self.sessions.lock().unwrap();
        for (device, session) in sessions.iter() {
            if current.get(device) != formats.get(device) {
                session.stop.store(true, Ordering::Relaxed);
            }
        }
        *current = formats;
    }

    /// Starts the device's capture again (a frozen picture, a camera plugged back in). Previews
    /// and the stream carry on with the new one.
    pub fn restart(&self, device_id: &str) {
        if let Some(session) = self.sessions.lock().unwrap().remove(device_id) {
            session.stop.store(true, Ordering::Relaxed);
        }
    }

    pub fn stop_all(&self) {
        for session in self.sessions.lock().unwrap().values() {
            session.stop.store(true, Ordering::Relaxed);
        }
    }
}

fn run(device_id: &str, session: &Session, format: Option<(u32, u32, u32)>) -> Result<(), String> {
    if let Some(name) = device_id.strip_prefix("mock-video:") {
        return run_mock(name, session, format.unwrap_or((640, 360, 30)));
    }
    let raw = device_id.strip_prefix("nokhwa:").ok_or("unsupported video device")?;
    run_nokhwa(raw, session, format.unwrap_or((1280, 720, 30)))
}

fn run_nokhwa(raw: &str, session: &Session, (width, height, fps): (u32, u32, u32)) -> Result<(), String> {
    use nokhwa::{
        pixel_format::RgbFormat,
        utils::{CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType, Resolution},
        Camera,
    };
    let index = match raw.parse::<u32>() {
        Ok(n) => CameraIndex::Index(n),
        Err(_) => CameraIndex::String(raw.to_string()),
    };
    let preferred = RequestedFormat::new::<RgbFormat>(RequestedFormatType::Closest(CameraFormat::new(
        Resolution::new(width, height),
        FrameFormat::MJPEG,
        fps,
    )));
    let mut camera = Camera::new(index.clone(), preferred)
        .or_else(|_| {
            Camera::new(
                index,
                RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate),
            )
        })
        .map_err(|e| e.to_string())?;
    camera.open_stream().map_err(|e| e.to_string())?;
    while !session.stop.load(Ordering::Relaxed) {
        if now_ms() - session.last_access.load(Ordering::Relaxed) > IDLE_STOP_MS {
            break;
        }
        let buffer = match camera.frame() {
            Ok(b) => b,
            Err(e) => {
                *session.error.lock().unwrap() = Some(e.to_string());
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        let jpeg = if buffer.source_frame_format() == FrameFormat::MJPEG {
            buffer.buffer().to_vec()
        } else {
            let image = buffer.decode_image::<RgbFormat>().map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
                .encode_image(&image)
                .map_err(|e| e.to_string())?;
            out
        };
        *session.latest.write().unwrap() = Some(Arc::new(jpeg));
        session.seq.fetch_add(1, Ordering::Relaxed);
    }
    let _ = camera.stop_stream();
    Ok(())
}

/// OPENPRES_MOCK_PICTURE=<a .jpg file>: the mock cameras show this picture (filling the
/// frame) instead of the test pattern, for screenshots that look like a real room. The
/// capture card shows all of it, the other mock cameras a closer shot of its middle.
fn mock_picture(name: &str, w: u32, h: u32) -> Option<Arc<Vec<u8>>> {
    let path = std::env::var_os("OPENPRES_MOCK_PICTURE")?;
    let picture = image::open(&path)
        .map_err(|e| e.to_string())
        .and_then(|img| {
            let img = if name == "capture0" {
                img
            } else {
                let (cw, ch) = (img.width() * 11 / 20, img.height() * 11 / 20);
                img.crop_imm((img.width() - cw) / 2, (img.height() - ch) / 2, cw, ch)
            };
            let img = img.resize_to_fill(w, h, image::imageops::FilterType::Triangle).to_rgb8();
            let mut out = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
                .encode_image(&img)
                .map_err(|e| e.to_string())?;
            Ok(out)
        });
    match picture {
        Ok(jpeg) => Some(Arc::new(jpeg)),
        Err(e) => {
            tracing::warn!("OPENPRES_MOCK_PICTURE {}: {e}; showing the test pattern", std::path::Path::new(&path).display());
            None
        }
    }
}

/// A moving test pattern for the mock devices (OPENPRES_MOCK_DEVICES), at the configured
/// size and frame rate, so the stream's smoothness can be checked without a camera; or the
/// picture of OPENPRES_MOCK_PICTURE.
fn run_mock(name: &str, session: &Session, (w, h, fps): (u32, u32, u32)) -> Result<(), String> {
    let (w, h) = (w.clamp(160, 1920), h.clamp(90, 1080));
    let period = std::time::Duration::from_secs_f64(1.0 / fps.clamp(1, 60) as f64);
    let mut next = std::time::Instant::now();
    let mut t = 0u32;
    let shift = name.bytes().fold(0u32, |a, b| a.wrapping_add(b as u32));
    let picture = mock_picture(name, w, h);
    while !session.stop.load(Ordering::Relaxed) {
        if now_ms() - session.last_access.load(Ordering::Relaxed) > IDLE_STOP_MS {
            break;
        }
        let frame = match &picture {
            Some(picture) => picture.clone(),
            None => {
                let img = image::RgbImage::from_fn(w, h, |x, y| {
                    let bar = ((x + t * 4 + shift) / (w / 8).max(1)) % 6;
                    let base: [u8; 3] = [[200, 60, 60], [60, 200, 60], [60, 60, 200], [200, 200, 60], [60, 200, 200], [200, 60, 200]][bar as usize];
                    let shade = (y * 255 / h) as u8 / 3;
                    image::Rgb([base[0].saturating_sub(shade), base[1].saturating_sub(shade), base[2].saturating_sub(shade)])
                });
                let mut out = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 70)
                    .encode_image(&img)
                    .map_err(|e| e.to_string())?;
                Arc::new(out)
            }
        };
        *session.latest.write().unwrap() = Some(frame);
        session.seq.fetch_add(1, Ordering::Relaxed);
        t = t.wrapping_add(1);
        next += period;
        let now = std::time::Instant::now();
        if next > now {
            thread::sleep(next - now);
        } else {
            next = now;
        }
    }
    Ok(())
}
