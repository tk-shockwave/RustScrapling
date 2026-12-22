//! The sidecar of one image and the manifest of a run.

use super::*;

// ---------------------------------------------------------------------------
// Manifest, Sidecar & Ledger Provenance Persistence
// ---------------------------------------------------------------------------

#[inline]
fn write_json_str<W: std::io::Write>(w: &mut W, s: &str) -> std::io::Result<()> {
    serde_json::to_writer(w, s).map_err(std::io::Error::other)
}

#[inline]
fn write_json_opt_str<W: std::io::Write>(w: &mut W, s: Option<&str>) -> std::io::Result<()> {
    match s {
        Some(v) => write_json_str(w, v),
        None => w.write_all(b"null"),
    }
}

#[inline]
fn write_json_opt_u32<W: std::io::Write>(w: &mut W, v: Option<u32>) -> std::io::Result<()> {
    match v {
        Some(n) => write!(w, "{n}"),
        None => w.write_all(b"null"),
    }
}

fn write_downloaded_image_pretty<W: std::io::Write>(
    w: &mut W,
    img: &DownloadedImage,
    indent: &str,
) -> std::io::Result<()> {
    let inner = format!("{indent}  ");
    writeln!(w, "{{")?;
    write!(w, "{inner}\"source_url\": ")?;
    write_json_str(w, &img.source_url)?;
    writeln!(w, ",")?;
    write!(w, "{inner}\"final_url\": ")?;
    write_json_str(w, &img.final_url)?;
    writeln!(w, ",")?;
    write!(w, "{inner}\"page_url\": ")?;
    write_json_opt_str(w, img.page_url.as_deref())?;
    writeln!(w, ",")?;
    write!(w, "{inner}\"fetched_at\": ")?;
    write_json_str(w, &img.fetched_at)?;
    writeln!(w, ",")?;
    write!(w, "{inner}\"format\": ")?;
    write_json_str(w, img.format.as_str())?;
    writeln!(w, ",")?;
    write!(w, "{inner}\"mime_type\": ")?;
    write_json_str(w, img.format.mime_type())?;
    writeln!(w, ",")?;
    write!(w, "{inner}\"width\": ")?;
    write_json_opt_u32(w, img.width)?;
    writeln!(w, ",")?;
    write!(w, "{inner}\"height\": ")?;
    write_json_opt_u32(w, img.height)?;
    writeln!(w, ",")?;
    writeln!(w, "{inner}\"bytes\": {},", img.bytes)?;
    write!(w, "{inner}\"sha256\": ")?;
    write_json_str(w, &img.sha256)?;
    writeln!(w, ",")?;
    write!(w, "{inner}\"path\": ")?;
    let path_str = img.path.to_string_lossy();
    write_json_str(w, &path_str)?;
    writeln!(w, ",")?;
    writeln!(w, "{inner}\"deduplicated\": {},", img.deduplicated)?;
    writeln!(w, "{inner}\"svg_has_script\": {}", img.svg_has_script)?;
    write!(w, "{indent}}}")
}

pub fn write_image_sidecar(img: &DownloadedImage) -> Result<PathBuf, ImageDownloadError> {
    let file_name = img
        .path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("image");
    let sidecar_path = img.path.with_file_name(format!("{file_name}.meta.json"));
    let mut payload = Vec::with_capacity(512);
    write_downloaded_image_pretty(&mut payload, img, "").map_err(|e| ImageDownloadError::Io {
        path: sidecar_path.clone(),
        message: e.to_string(),
    })?;
    atomic_write_bytes(&sidecar_path, &payload).map_err(|e| ImageDownloadError::Io {
        path: sidecar_path.clone(),
        message: e.to_string(),
    })?;
    Ok(sidecar_path)
}

pub fn write_manifest(
    out_dir: &Path,
    page_url: &str,
    limits: &DownloadLimits,
    images: &[DownloadedImage],
    errors: &[FailedImage],
) -> Result<PathBuf, ImageDownloadError> {
    let manifest_path = out_dir.join("manifest.json");
    let deduplicated_count = images.iter().filter(|i| i.deduplicated).count();
    let total_bytes: usize = images.iter().map(|i| i.bytes).sum();
    let fetched_at = unix_secs_to_iso_utc(now_unix_secs() as i64);

    let mut payload = Vec::with_capacity(512 + images.len() * 420 + errors.len() * 200);
    let ser_res = (|| -> std::io::Result<()> {
        writeln!(&mut payload, "{{")?;
        writeln!(&mut payload, "  \"schema_version\": 1,")?;
        write!(&mut payload, "  \"page_url\": ")?;
        write_json_str(&mut payload, page_url)?;
        writeln!(&mut payload, ",")?;
        write!(&mut payload, "  \"fetched_at\": ")?;
        write_json_str(&mut payload, &fetched_at)?;
        writeln!(&mut payload, ",")?;
        writeln!(&mut payload, "  \"limits\": {{")?;
        writeln!(
            &mut payload,
            "    \"max_bytes_per_file\": {},",
            limits.max_bytes_per_file
        )?;
        writeln!(
            &mut payload,
            "    \"max_total_bytes\": {},",
            limits.max_total_bytes
        )?;
        writeln!(
            &mut payload,
            "    \"max_dimension\": {},",
            limits.max_dimension
        )?;
        writeln!(
            &mut payload,
            "    \"min_dimension\": {},",
            limits.min_dimension
        )?;
        writeln!(
            &mut payload,
            "    \"max_concurrency\": {},",
            limits.max_concurrency
        )?;
        writeln!(&mut payload, "    \"max_images\": {},", limits.max_images)?;
        writeln!(
            &mut payload,
            "    \"reject_svg_scripts\": {}",
            limits.reject_svg_scripts
        )?;
        writeln!(&mut payload, "  }},")?;
        writeln!(&mut payload, "  \"summary\": {{")?;
        writeln!(&mut payload, "    \"downloaded\": {},", images.len())?;
        writeln!(
            &mut payload,
            "    \"deduplicated\": {},",
            deduplicated_count
        )?;
        writeln!(&mut payload, "    \"failed\": {},", errors.len())?;
        writeln!(&mut payload, "    \"total_bytes\": {}", total_bytes)?;
        writeln!(&mut payload, "  }},")?;

        if images.is_empty() {
            writeln!(&mut payload, "  \"images\": [],")?;
        } else {
            writeln!(&mut payload, "  \"images\": [")?;
            for (idx, img) in images.iter().enumerate() {
                payload.extend_from_slice(b"    ");
                write_downloaded_image_pretty(&mut payload, img, "    ")?;
                if idx + 1 < images.len() {
                    writeln!(&mut payload, ",")?;
                } else {
                    writeln!(&mut payload)?;
                }
            }
            writeln!(&mut payload, "  ],")?;
        }

        if errors.is_empty() {
            writeln!(&mut payload, "  \"errors\": []")?;
        } else {
            write!(&mut payload, "  \"errors\": ")?;
            let err_vals: Vec<Value> = errors.iter().map(FailedImage::to_json).collect();
            serde_json::to_writer_pretty(&mut payload, &err_vals).map_err(std::io::Error::other)?;
            writeln!(&mut payload)?;
        }
        write!(&mut payload, "}}")
    })();

    if let Err(e) = ser_res {
        return Err(ImageDownloadError::Io {
            path: manifest_path,
            message: e.to_string(),
        });
    }

    atomic_write_bytes(&manifest_path, &payload).map_err(|e| ImageDownloadError::Io {
        path: manifest_path.clone(),
        message: e.to_string(),
    })?;
    Ok(manifest_path)
}
