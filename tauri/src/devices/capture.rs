//! Live camera / capture-card frames. A capture thread starts the first time a device's
//! frames are requested and stops by itself when nobody asked for a while. Frames are
//! kept as JPEG, which browsers, webviews and canvases can all draw.
//!
//! A camera that stops sending (a USB hiccup, a driver error, unplugged) is closed and
//! opened again by its thread, as often as it takes, while someone still wants its frames:
//! the last picture stays until frames come again. A new capture of a device waits until the
//! old one has let go of it.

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
/// No frames for this long: the camera is closed and opened again.
const REOPEN_AFTER_MS: i64 = 3_000;
/// Failing for this long before it's reported (a single bad frame isn't).
const REPORT_AFTER_MS: i64 = 1_000;
/// A stopped capture whose thread still holds the device is waited for this long at most.
const RELEASE_WAIT_MS: i64 = 3_000;
/// A capture that ended with an error starts again only after this long.
const RETRY_AFTER_MS: i64 = 2_000;

pub struct Session {
    latest: RwLock<Option<Arc<Vec<u8>>>>,
    seq: AtomicU64,
    last_access: AtomicI64,
    stop: AtomicBool,
    error: Mutex<Option<String>>,
    /// When it was asked to stop (0: not asked).
    stop_at: AtomicI64,
    /// The thread has ended and let go of the device (when: 0 while it runs).
    ended_at: AtomicI64,
    /// It ended on an error of its own (not asked to stop, not idle).
    failed: AtomicBool,
}

impl Session {
    fn new() -> Self {
        Self {
            latest: RwLock::new(None),
            seq: AtomicU64::new(0),
            last_access: AtomicI64::new(now_ms()),
            stop: AtomicBool::new(false),
            error: Mutex::new(None),
            stop_at: AtomicI64::new(0),
            ended_at: AtomicI64::new(0),
            failed: AtomicBool::new(false),
        }
    }
    fn touch(&self) {
        self.last_access.store(now_ms(), Ordering::Relaxed);
    }
    pub fn frame(&self) -> Option<(u64, Arc<Vec<u8>>)> {
        self.touch();
        let frame = self.latest.read().unwrap().clone()?;
        Some((self.seq.load(Ordering::Relaxed), frame))
    }
    /// What's wrong while the camera isn't sending (it keeps trying); None once it does.
    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }
    /// Stopped (restarted, its format changed, idle, or failed): asking the manager for the
    /// device again starts a new capture.
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
    fn request_stop(&self) {
        let _ = self.stop_at.compare_exchange(0, now_ms(), Ordering::Relaxed, Ordering::Relaxed);
        self.stop.store(true, Ordering::Relaxed);
    }
    /// Still capturing: not stopped, and someone asked for a frame lately.
    fn wanted(&self) -> bool {
        !self.stopped() && now_ms() - self.last_access.load(Ordering::Relaxed) <= IDLE_STOP_MS
    }
    /// Sleeps `ms`, or less if the capture stops meanwhile.
    fn wait(&self, ms: i64) {
        let until = now_ms() + ms;
        while self.wanted() && now_ms() < until {
            thread::sleep(Duration::from_millis(50));
        }
    }
    fn put(&self, jpeg: Vec<u8>) {
        *self.latest.write().unwrap() = Some(Arc::new(jpeg));
        self.seq.fetch_add(1, Ordering::Relaxed);
        let mut error = self.error.lock().unwrap();
        if error.is_some() {
            *error = None;
        }
    }
    fn fail(&self, why: String) {
        *self.error.lock().unwrap() = Some(why);
    }
    /// Whether a new capture of the device may start in place of this one.
    fn replaceable(&self, now: i64) -> bool {
        if !self.stopped() {
            return false;
        }
        let ended = self.ended_at.load(Ordering::Acquire);
        if ended == 0 {
            // Still letting go of the device (opening it now could fail or fight over it).
            return now - self.stop_at.load(Ordering::Relaxed) > RELEASE_WAIT_MS;
        }
        // Failed: not again straight away (callers ask every few milliseconds).
        !self.failed.load(Ordering::Relaxed) || now - ended > RETRY_AFTER_MS
    }
}

#[derive(Default)]
pub struct CaptureManager {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Preferred (width, height, fps) per device, from the configured video inputs.
    formats: Mutex<HashMap<String, (u32, u32, u32)>>,
}

impl CaptureManager {
    /// The session for a namespaced device id (`nokhwa:0`), starting it if needed. While a
    /// stopped one still holds the device, that one is returned (with its last picture).
    pub fn session(&self, device_id: &str) -> Arc<Session> {
        let mut sessions = self.sessions.lock().unwrap();
        if let Some(existing) = sessions.get(device_id) {
            if !existing.replaceable(now_ms()) {
                existing.touch();
                return existing.clone();
            }
        }
        let session = Arc::new(Session::new());
        sessions.insert(device_id.to_string(), session.clone());
        let id = device_id.to_string();
        let worker = session.clone();
        let format = self.formats.lock().unwrap().get(device_id).copied();
        thread::Builder::new()
            .name(format!("capture-{id}"))
            .spawn(move || {
                if let Err(e) = run(&id, &worker, format) {
                    tracing::warn!("capture `{id}` stopped: {e}");
                    worker.fail(e);
                    worker.failed.store(true, Ordering::Relaxed);
                }
                worker.request_stop();
                worker.ended_at.store(now_ms(), Ordering::Release);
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
                session.request_stop();
            }
        }
        *current = formats;
    }

    /// Starts the device's capture again (a frozen picture, a camera plugged back in). Previews
    /// and the stream carry on with the new one, once the old one has let go of the camera.
    pub fn restart(&self, device_id: &str) {
        if let Some(session) = self.sessions.lock().unwrap().get(device_id) {
            session.request_stop();
        }
    }

    pub fn stop_all(&self) {
        for session in self.sessions.lock().unwrap().values() {
            session.request_stop();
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

fn open_camera(raw: &str, (width, height, fps): (u32, u32, u32)) -> Result<nokhwa::Camera, String> {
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
        .or_else(|_| Camera::new(index, RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate)))
        .map_err(|e| e.to_string())?;
    camera.open_stream().map_err(|e| e.to_string())?;
    Ok(camera)
}

/// Takes frames while they're wanted. A bad frame is skipped; frames failing for
/// REOPEN_AFTER_MS end it with the error (the camera is then opened again).
fn capture(camera: &mut nokhwa::Camera, session: &Session) -> Result<(), String> {
    let mut failing_since: Option<i64> = None;
    while session.wanted() {
        match camera.frame().map_err(|e| e.to_string()).and_then(|buffer| jpeg_of(&buffer)) {
            Ok(jpeg) => {
                failing_since = None;
                session.put(jpeg);
            }
            Err(e) => {
                let since = *failing_since.get_or_insert_with(now_ms);
                let failing = now_ms() - since;
                if failing > REPORT_AFTER_MS {
                    session.fail(e.clone());
                }
                if failing > REOPEN_AFTER_MS {
                    return Err(e);
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
    Ok(())
}

/// A frame as JPEG: MJPEG frames as they come, others encoded.
fn jpeg_of(buffer: &nokhwa::Buffer) -> Result<Vec<u8>, String> {
    use nokhwa::{pixel_format::RgbFormat, utils::FrameFormat};
    if buffer.source_frame_format() == FrameFormat::MJPEG {
        if buffer.buffer().is_empty() {
            return Err("empty camera frame".into());
        }
        return Ok(buffer.buffer().to_vec());
    }
    let image = buffer.decode_image::<RgbFormat>().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
        .encode_image(&image)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

fn run_nokhwa(raw: &str, session: &Session, format: (u32, u32, u32)) -> Result<(), String> {
    let mut attempts = 0u32;
    while session.wanted() {
        let mut camera = match open_camera(raw, format) {
            Ok(camera) => camera,
            Err(e) => {
                // Gone, or still held by something else: try again, less often over time.
                session.fail(format!("cannot open the camera: {e}"));
                attempts += 1;
                session.wait(500 * i64::from(attempts.min(6)));
                continue;
            }
        };
        attempts = 0;
        let result = capture(&mut camera, session);
        let _ = camera.stop_stream();
        drop(camera);
        if let Err(e) = result {
            tracing::warn!("camera `{raw}` stopped sending ({e}): opening it again");
            session.wait(500);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let start = now_ms();
        while !done() {
            assert!(now_ms() - start < 5_000, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_good_frame_clears_the_error() {
        let session = Session::new();
        session.fail("timeout".into());
        assert!(session.error().is_some());
        session.put(vec![0xFF, 0xD8]);
        assert_eq!(session.error(), None);
        assert_eq!(session.frame().map(|(seq, _)| seq), Some(1));
    }

    #[test]
    fn a_stopped_capture_is_replaced_once_it_lets_go() {
        let now = now_ms();
        let session = Session::new();
        assert!(!session.replaceable(now), "running");
        session.request_stop();
        assert!(!session.replaceable(now), "still holding the device");
        assert!(session.replaceable(now + RELEASE_WAIT_MS + 1), "stuck: not waited for forever");
        session.ended_at.store(now, Ordering::Release);
        assert!(session.replaceable(now));
        session.failed.store(true, Ordering::Relaxed);
        assert!(!session.replaceable(now + 10), "failed: not again straight away");
        assert!(session.replaceable(now + RETRY_AFTER_MS + 1));
    }

    #[test]
    fn a_failing_device_is_not_started_again_and_again() {
        let manager = CaptureManager::default();
        let first = manager.session("unknown:0");
        wait_for("the capture to fail", || first.ended_at.load(Ordering::Acquire) != 0);
        // The stream asks every few milliseconds.
        for _ in 0..100 {
            assert!(Arc::ptr_eq(&manager.session("unknown:0"), &first));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(first.error().is_some());
    }

    #[test]
    fn a_restarted_camera_carries_on_after_the_old_capture_ends() {
        let manager = CaptureManager::default();
        let first = manager.session("mock-video:cam");
        wait_for("frames", || first.frame().is_some());
        manager.restart("mock-video:cam");
        assert!(first.stopped());
        // Until the old thread has ended, it's the one returned (with its last picture).
        let mut second = manager.session("mock-video:cam");
        if first.ended_at.load(Ordering::Acquire) == 0 {
            assert!(Arc::ptr_eq(&second, &first));
            assert!(second.frame().is_some());
        }
        wait_for("a new capture", || {
            second = manager.session("mock-video:cam");
            !Arc::ptr_eq(&second, &first)
        });
        assert_ne!(first.ended_at.load(Ordering::Acquire), 0, "the old capture had ended");
        wait_for("new frames", || second.frame().is_some());
        manager.stop_all();
    }
}
