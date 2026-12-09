//! Small pictures of media items for lists (the Media page), so a folder of photos doesn't
//! download every photo whole: a phone's 12 megapixel photo is about 3 MB and takes about
//! 85 ms to decode in a browser; its 320 pixel thumbnail is about 15 KB. Made on first request
//! and kept next to the media (`thumbs/<id>-<width>.jpg`).

use super::MediaKind;
use crate::error::AppError;
use std::{
    path::{Path, PathBuf},
    process::Command,
};
use uuid::Uuid;

/// Thumbnail widths: a request is rounded up to one of these (wider: the largest).
const WIDTHS: [u32; 4] = [160, 320, 480, 640];

/// How many thumbnails are made at once: a folder of photos asks for all of them together,
/// and each full-size photo takes some 50 MB to decode.
pub static MAKING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub fn width(asked: Option<u32>) -> u32 {
    let asked = asked.unwrap_or(320);
    WIDTHS.iter().copied().find(|&w| w >= asked).unwrap_or(WIDTHS[WIDTHS.len() - 1])
}

pub fn file(media_dir: &Path, id: Uuid, width: u32) -> PathBuf {
    media_dir.join("thumbs").join(format!("{id}-{width}.jpg"))
}

/// Deletes an item's thumbnails (when the item is deleted).
pub fn delete(media_dir: &Path, id: Uuid) {
    for w in WIDTHS {
        let _ = std::fs::remove_file(file(media_dir, id, w));
    }
}

/// Makes the thumbnail of `source` at `out`. Blocking.
pub fn make(kind: MediaKind, source: &Path, out: &Path, width: u32, ffmpeg: &str) -> Result<(), AppError> {
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = out.with_extension("part");
    let jpeg = source.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg"));
    let made = match kind {
        MediaKind::Audio => return Err(AppError::NotFound("audio has no picture".into())),
        // Photos are turned the way the camera was held (EXIF), as browsers show them.
        MediaKind::Image if jpeg => from_jpeg(source, &tmp, width),
        MediaKind::Image => with_ffmpeg(ffmpeg, source, &tmp, width, None),
        // A frame a second in (the first is often black), else the first.
        MediaKind::Video => with_ffmpeg(ffmpeg, source, &tmp, width, Some(1.0)).or_else(|_| with_ffmpeg(ffmpeg, source, &tmp, width, None)),
    };
    if let Err(e) = made {
        let _ = std::fs::remove_file(&tmp);
        return Err(AppError::Internal(format!("no thumbnail for {}: {e}", source.display())));
    }
    std::fs::rename(&tmp, out)?;
    Ok(())
}

fn from_jpeg(source: &Path, out: &Path, width: u32) -> Result<(), String> {
    use image::ImageDecoder;
    let bytes = std::fs::read(source).map_err(|e| e.to_string())?;
    let orientation = image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(&bytes))
        .and_then(|mut d| d.orientation())
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    // Decoded straight at the smallest fraction of its size (down to 1/8) that still covers
    // the width: a 12 megapixel photo in a few tens of milliseconds instead of most of a second.
    let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(&bytes));
    decoder.read_info().map_err(|e| e.to_string())?;
    let info = decoder.info().ok_or("no picture size")?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    // The thumbnail's width is the photo's width as shown (turned or not).
    let turned = matches!(
        orientation,
        image::metadata::Orientation::Rotate90 | image::metadata::Orientation::Rotate270 | image::metadata::Orientation::Rotate90FlipH | image::metadata::Orientation::Rotate270FlipH
    );
    let (shown_w, shown_h) = if turned { (h, w) } else { (w, h) };
    let target = width.min(shown_w).max(1);
    let target_h = (u64::from(shown_h) * u64::from(target) / u64::from(shown_w.max(1))).max(1) as u32;
    let (want_w, want_h) = if turned { (target_h, target) } else { (target, target_h) };
    decoder.scale(want_w.min(u32::from(u16::MAX)) as u16, want_h.min(u32::from(u16::MAX)) as u16).map_err(|e| e.to_string())?;
    let pixels = decoder.decode().map_err(|e| e.to_string())?;
    let info = decoder.info().ok_or("no picture size")?;
    let (dw, dh) = (u32::from(info.width), u32::from(info.height));
    let rgb = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => image::RgbImage::from_raw(dw, dh, pixels),
        jpeg_decoder::PixelFormat::L8 => image::GrayImage::from_raw(dw, dh, pixels).map(|g| image::DynamicImage::ImageLuma8(g).to_rgb8()),
        other => return Err(format!("{other:?} photos aren't supported")),
    }
    .ok_or("wrong picture size")?;
    let mut img = image::DynamicImage::ImageRgb8(rgb);
    img.apply_orientation(orientation);
    let img = if img.width() > target { img.thumbnail(target, u32::MAX) } else { img };
    let mut file = std::io::BufWriter::new(std::fs::File::create(out).map_err(|e| e.to_string())?);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 80).encode_image(&img.to_rgb8()).map_err(|e| e.to_string())
}

fn with_ffmpeg(ffmpeg: &str, source: &Path, out: &Path, width: u32, at: Option<f64>) -> Result<(), String> {
    let mut cmd = Command::new(ffmpeg);
    crate::tools::no_window(&mut cmd);
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
    if let Some(at) = at {
        cmd.args(["-ss", &at.to_string()]);
    }
    cmd.arg("-i").arg(source);
    // Never wider than the picture; the height follows (even).
    let scale = format!("scale='min({width},iw)':-2");
    cmd.args(["-frames:v", "1", "-vf", &scale, "-q:v", "4", "-f", "image2", "-c:v", "mjpeg"]).arg(out);
    let done = cmd.output().map_err(|e| e.to_string())?;
    let size = std::fs::metadata(out).map(|m| m.len()).unwrap_or(0);
    if !done.status.success() || size == 0 {
        return Err(String::from_utf8_lossy(&done.stderr).trim().to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_are_rounded_up() {
        assert_eq!(width(None), 320);
        assert_eq!(width(Some(200)), 320);
        assert_eq!(width(Some(100)), 160);
        assert_eq!(width(Some(5000)), 640);
    }

    #[test]
    fn photos_shrink_and_keep_their_proportions() {
        let dir = std::env::temp_dir().join(format!("openpres-thumbs-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let photo = dir.join("photo.jpg");
        image::RgbImage::from_pixel(1200, 800, image::Rgb([200, 100, 50])).save(&photo).unwrap();
        let out = file(&dir, Uuid::nil(), 320);
        make(MediaKind::Image, &photo, &out, 320, "ffmpeg").unwrap();
        let thumb = image::open(&out).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (320, 213));
        assert!(make(MediaKind::Audio, &photo, &out, 320, "ffmpeg").is_err());
        // A narrow photo isn't made bigger.
        let small = dir.join("small.jpg");
        image::RgbImage::from_pixel(100, 50, image::Rgb([0, 0, 0])).save(&small).unwrap();
        let out = file(&dir, Uuid::from_u128(1), 320);
        make(MediaKind::Image, &small, &out, 320, "ffmpeg").unwrap();
        assert_eq!(image::open(&out).unwrap().width(), 100);
        std::fs::remove_dir_all(dir).ok();
    }
}
