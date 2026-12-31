//! Thumbnails are derived from the authorized, already-opened source file.
//! The cache is private to the daemon and never resolves a client-supplied key.

use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::types::MissionId;
use helmroom_store::SharedImageSource;
use image::codecs::{jpeg::JpegDecoder, png::PngDecoder, webp::WebPDecoder};
use image::{DynamicImage, ImageDecoder, ImageFormat, Limits};
use serde::Deserialize;
use tokio::sync::Semaphore;

use super::{AppState, err_response_with_status, resolve_request_principal, try_acquire_permit};

const MIB: u64 = 1024 * 1024;
const MAX_SOURCE: u64 = 32 * MIB;
const CACHE_BYTES: u64 = 64 * MIB;
const CACHE_FILES: usize = 1024;
static DECODERS: Semaphore = Semaphore::const_new(3);
static CACHE_WRITE: parking_lot::Mutex<()> = parking_lot::const_mutex(());

#[derive(Deserialize)]
pub(super) struct ThumbnailQuery {
    path: String,
    w: Option<i64>,
}

pub(super) async fn thumbnail(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<ThumbnailQuery>,
    headers: HeaderMap,
) -> Response {
    let permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let Ok(slot) = DECODERS.acquire().await else {
        return unsupported();
    };
    let width = u32::try_from(q.w.unwrap_or(480).clamp(64, 1024)).unwrap_or(480);
    let job = tokio::task::spawn_blocking(move || {
        let _hold = (permit, slot);
        let principal = resolve_request_principal(&state, &headers, false)?;
        let mid = MissionId::parse(&id)?;
        let source = state.store.open_shared_image(&principal, &mid, &q.path)?;
        let cache = state.config.data_dir.join("thumbnails");
        Ok::<_, CaptainError>(source.and_then(|file| render(file, width, &cache)))
    });
    match job.await {
        Ok(Ok(Some(bytes))) => (
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("image/png")),
                (
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, max-age=3600"),
                ),
                (
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                ),
            ],
            bytes,
        )
            .into_response(),
        Ok(Err(e)) => super::err_response(e),
        _ => unsupported(),
    }
}

fn unsupported() -> Response {
    err_response_with_status(
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        CaptainError::new(
            ErrorCode::InvalidInput,
            "No thumbnail is available for this file.",
            "Open the original file instead.",
        ),
    )
}

fn render(source: SharedImageSource, width: u32, cache: &Path) -> Option<Bytes> {
    let SharedImageSource {
        path,
        file,
        total_len,
    } = source;
    if total_len > MAX_SOURCE {
        return None;
    }
    let modified = file
        .metadata()
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?;
    let mut hash = blake3::Hasher::new();
    hash.update(path.as_os_str().as_encoded_bytes());
    hash.update(&total_len.to_le_bytes());
    hash.update(&modified.as_nanos().to_le_bytes());
    hash.update(&width.to_le_bytes());
    let key = cache.join(format!("{}.png", hash.finalize().to_hex()));
    if let Ok(meta) = key.symlink_metadata()
        && meta.is_file()
        && meta.len() <= MAX_SOURCE
        && let Ok(bytes) = fs::read(&key)
    {
        return Some(Bytes::from(bytes));
    }
    let mut data = Vec::new();
    file.take(total_len + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 != total_len {
        return None;
    }
    let thumb = resize(&data, width)?;
    let _ = cache_thumbnail(cache, &key, &thumb, CACHE_BYTES);
    Some(Bytes::from(thumb))
}

fn resize(data: &[u8], width: u32) -> Option<Vec<u8>> {
    if data.len() as u64 > MAX_SOURCE {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_alloc = Some(48 * MIB);
    limits.max_image_height = Some(16384);
    limits.max_image_width = Some(16384);
    let input = Cursor::new(data);
    let mut decoder: Box<dyn ImageDecoder + '_> = match image::guess_format(data).ok()? {
        ImageFormat::Png => {
            let png = PngDecoder::with_limits(input, limits.clone()).ok()?;
            if png.is_apng().ok()? {
                return None;
            }
            Box::new(png)
        }
        ImageFormat::Jpeg => Box::new(JpegDecoder::new(input).ok()?),
        ImageFormat::WebP => {
            let webp = WebPDecoder::new(input).ok()?;
            if webp.has_animation() {
                return None;
            }
            Box::new(webp)
        }
        _ => return None,
    };
    decoder.set_limits(limits).ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || decoder.total_bytes() > 48 * MIB
        || u64::from(w) * u64::from(h) > 12 * MIB
    {
        return None;
    }
    let target = width.min(w);
    let height = ((h * target + w / 2) / w).max(1);
    if u64::from(target) * u64::from(height) > 4 * MIB {
        return None;
    }
    let image = DynamicImage::from_decoder(decoder).ok()?;
    let image = if w > target {
        image.thumbnail_exact(target, height)
    } else {
        image
    };
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, ImageFormat::Png).ok()?;
    Some(bytes.into_inner())
}

fn cache_thumbnail(dir: &Path, key: &Path, bytes: &[u8], budget: u64) -> std::io::Result<()> {
    let _guard = CACHE_WRITE.lock();
    if key.exists() || bytes.len() as u64 > budget {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    let mut files = Vec::new();
    let mut total = bytes.len() as u64;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let meta = entry.metadata()?;
        total = total.saturating_add(meta.len());
        files.push((
            meta.modified().unwrap_or(UNIX_EPOCH),
            meta.len(),
            entry.path(),
        ));
    }
    let mut count = files.len();
    files.sort_unstable_by_key(|f| f.0);
    for (_, size, path) in files {
        if total <= budget && count < CACHE_FILES {
            break;
        }
        fs::remove_file(path)?;
        count -= 1;
        total = total.saturating_sub(size);
    }
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.persist(key)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_three_decoder_slots_can_be_held() -> Result<(), Box<dyn std::error::Error>> {
        let three = DECODERS.acquire_many(3).await?;
        assert!(DECODERS.try_acquire().is_err());
        drop(three);
        assert!(DECODERS.try_acquire().is_ok());
        Ok(())
    }

    #[test]
    fn cache_evicts_before_crossing_its_budget() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let old = dir.path().join("old.png");
        let new = dir.path().join("new.png");
        cache_thumbnail(dir.path(), &old, b"old", 5)?;
        cache_thumbnail(dir.path(), &new, b"new", 5)?;
        assert!(!old.exists());
        assert_eq!(fs::read(new)?, b"new");
        Ok(())
    }
}
