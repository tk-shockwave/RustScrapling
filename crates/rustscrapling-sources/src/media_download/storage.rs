//! Files named after their content hash, never overwritten.

use super::*;

// ---------------------------------------------------------------------------
// Content-Hash Storage & Atomic No-Overwrite Persistence
// ---------------------------------------------------------------------------

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

#[inline]
fn encode_sha256_hex_buf(digest: &[u8; 32]) -> [u8; 64] {
    let mut buf = [0u8; 64];
    for (i, &b) in digest.iter().enumerate() {
        buf[i * 2] = HEX_LOWER[(b >> 4) as usize];
        buf[i * 2 + 1] = HEX_LOWER[(b & 0x0F) as usize];
    }
    buf
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest: [u8; 32] = hasher.finalize().into();
    let hex_buf = encode_sha256_hex_buf(&digest);
    String::from_utf8(hex_buf.to_vec()).expect("hex digits are valid ASCII")
}

/// Verify whether an existing file at `dest` matches `expected_len` and
/// `expected_sha256` without loading the entire file into heap memory.
fn verify_existing_file_matches(
    dest: &Path,
    expected_len: usize,
    expected_sha256: &str,
) -> Result<bool, ImageDownloadError> {
    let meta = fs::metadata(dest).map_err(|e| ImageDownloadError::Io {
        path: dest.to_path_buf(),
        message: e.to_string(),
    })?;
    if meta.len() != expected_len as u64 {
        return Ok(false);
    }

    let mut file = File::open(dest).map_err(|e| ImageDownloadError::Io {
        path: dest.to_path_buf(),
        message: e.to_string(),
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| ImageDownloadError::Io {
            path: dest.to_path_buf(),
            message: e.to_string(),
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest: [u8; 32] = hasher.finalize().into();
    let hex_buf = encode_sha256_hex_buf(&digest);
    Ok(hex_buf.as_slice() == expected_sha256.as_bytes())
}

/// Atomically write `bytes` to `dest` via a sibling `.part.<pid>.<seq>` file
/// and `hard_link` without ever silently overwriting a different existing file.
///
/// Returns:
/// - `Ok(false)` when newly written
/// - `Ok(true)` when `dest` already existed with identical `expected_sha256` (deduplicated)
/// - `Err(ImageDownloadError::PathConflict)` when `dest` already existed with different content
pub fn atomic_write_no_overwrite(
    dest: &Path,
    bytes: &[u8],
    expected_sha256: &str,
) -> Result<bool, ImageDownloadError> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() && !parent.is_dir() {
            fs::create_dir_all(parent).map_err(|e| ImageDownloadError::Io {
                path: parent.to_path_buf(),
                message: e.to_string(),
            })?;
        }
    }

    // Fast path: if destination already exists, check length first and stream-hash
    // without allocating a temp file or reading the full file into memory.
    if dest.exists() {
        if verify_existing_file_matches(dest, bytes.len(), expected_sha256)? {
            return Ok(true);
        }
        return Err(ImageDownloadError::PathConflict {
            path: dest.to_path_buf(),
        });
    }

    let file_name = dest.file_name().and_then(|s| s.to_str()).unwrap_or("image");
    let seq = PART_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!("{file_name}.part.{}.{seq}", std::process::id());
    let tmp_path = dest.with_file_name(tmp_name);

    let write_res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(ImageDownloadError::Io {
            path: tmp_path,
            message: e.to_string(),
        });
    }

    match fs::hard_link(&tmp_path, dest) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp_path);
            Ok(false)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&tmp_path);
            if verify_existing_file_matches(dest, bytes.len(), expected_sha256)? {
                Ok(true)
            } else {
                Err(ImageDownloadError::PathConflict {
                    path: dest.to_path_buf(),
                })
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
            // Fallback for filesystems without hard links: re-check existence before rename.
            if dest.exists() {
                let _ = fs::remove_file(&tmp_path);
                if verify_existing_file_matches(dest, bytes.len(), expected_sha256)? {
                    Ok(true)
                } else {
                    Err(ImageDownloadError::PathConflict {
                        path: dest.to_path_buf(),
                    })
                }
            } else {
                fs::rename(&tmp_path, dest).map_err(|io_err| {
                    let _ = fs::remove_file(&tmp_path);
                    ImageDownloadError::Io {
                        path: dest.to_path_buf(),
                        message: io_err.to_string(),
                    }
                })?;
                Ok(false)
            }
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            Err(ImageDownloadError::Io {
                path: dest.to_path_buf(),
                message: e.to_string(),
            })
        }
    }
}

/// Store verified image bytes in `out_dir` under `<sha256_prefix>.<ext>` with
/// automatic SHA-256 deduplication and full-hash collision fallback.
pub fn store_content_hashed_image(
    out_dir: &Path,
    bytes: &[u8],
    sha256: &str,
    format: ImageFormat,
) -> Result<(PathBuf, bool), ImageDownloadError> {
    let ext = format.extension();
    let prefix = &sha256[..sha256.len().min(CONTENT_HASH_PREFIX_LEN)];
    let primary = out_dir.join(format!("{prefix}.{ext}"));

    match atomic_write_no_overwrite(&primary, bytes, sha256) {
        Ok(deduplicated) => Ok((primary, deduplicated)),
        Err(ImageDownloadError::PathConflict { .. }) => {
            // Prefix collision with a different file: try full 64-char SHA-256 name
            // rather than overwriting the existing file.
            let full = out_dir.join(format!("{sha256}.{ext}"));
            let deduplicated = atomic_write_no_overwrite(&full, bytes, sha256)?;
            Ok((full, deduplicated))
        }
        Err(other) => Err(other),
    }
}

/// Verify and store raw image bytes into `out_dir`, enforcing per-file and
/// cumulative `total_bytes_budget` limits.
#[allow(clippy::too_many_arguments)]
pub fn verify_and_store_image(
    out_dir: &Path,
    bytes: &[u8],
    source_url: &str,
    final_url: &str,
    page_url: Option<&str>,
    limits: &DownloadLimits,
    total_bytes_used: &AtomicUsize,
) -> Result<DownloadedImage, ImageDownloadError> {
    let detected = verify_image_bytes(bytes, limits)?;
    let size = bytes.len();

    // Reserve against cumulative total-bytes budget atomically.
    let mut prev = total_bytes_used.load(Ordering::Acquire);
    loop {
        let next = prev.saturating_add(size);
        if next > limits.max_total_bytes {
            return Err(ImageDownloadError::TotalSizeLimitExceeded {
                total_bytes: next,
                max_total_bytes: limits.max_total_bytes,
            });
        }
        match total_bytes_used.compare_exchange_weak(
            prev,
            next,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(actual) => prev = actual,
        }
    }

    let sha256 = sha256_hex(bytes);
    let (path, deduplicated) =
        match store_content_hashed_image(out_dir, bytes, &sha256, detected.format) {
            Ok(res) => res,
            Err(err) => {
                total_bytes_used.fetch_sub(size, Ordering::AcqRel);
                return Err(err);
            }
        };

    let fetched_at = unix_secs_to_iso_utc(now_unix_secs() as i64);
    Ok(DownloadedImage {
        source_url: source_url.to_owned(),
        final_url: final_url.to_owned(),
        page_url: page_url.map(str::to_owned),
        fetched_at,
        format: detected.format,
        width: detected.width,
        height: detected.height,
        bytes: size,
        sha256,
        path,
        deduplicated,
        svg_has_script: detected.contains_script,
    })
}
