
use super::*;

fn make_png(width: u32, height: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    buf.extend_from_slice(&13u32.to_be_bytes()); // IHDR length
    buf.extend_from_slice(b"IHDR");
    buf.extend_from_slice(&width.to_be_bytes());
    buf.extend_from_slice(&height.to_be_bytes());
    buf.extend_from_slice(&[8, 2, 0, 0, 0]); // bit depth, color type, etc.
    buf.extend_from_slice(&[0, 0, 0, 0]); // dummy CRC
    buf
}

fn make_jpeg(width: u16, height: u16) -> Vec<u8> {
    let mut buf = vec![0xFF, 0xD8]; // SOI
                                    // APP0 segment (length 16)
    buf.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x10]);
    buf.extend_from_slice(b"JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00");
    // SOF0 segment (length 11: 2 len + 1 precision + 2 height + 2 width + 4 rest)
    buf.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08]);
    buf.extend_from_slice(&height.to_be_bytes());
    buf.extend_from_slice(&width.to_be_bytes());
    buf.extend_from_slice(&[0x01, 0x01, 0x11, 0x00]);
    // EOI
    buf.extend_from_slice(&[0xFF, 0xD9]);
    buf
}

fn make_gif(width: u16, height: u16) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"GIF89a");
    buf.extend_from_slice(&width.to_le_bytes());
    buf.extend_from_slice(&height.to_le_bytes());
    buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x3B]);
    buf
}

fn make_webp_vp8x(width: u32, height: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&22u32.to_le_bytes());
    buf.extend_from_slice(b"WEBP");
    buf.extend_from_slice(b"VP8X");
    buf.extend_from_slice(&10u32.to_le_bytes());
    buf.extend_from_slice(&[0, 0, 0, 0]); // flags
    let wm1 = width - 1;
    let hm1 = height - 1;
    buf.extend_from_slice(&[
        (wm1 & 0xFF) as u8,
        ((wm1 >> 8) & 0xFF) as u8,
        ((wm1 >> 16) & 0xFF) as u8,
    ]);
    buf.extend_from_slice(&[
        (hm1 & 0xFF) as u8,
        ((hm1 >> 8) & 0xFF) as u8,
        ((hm1 >> 16) & 0xFF) as u8,
    ]);
    buf
}

fn make_webp_vp8l(width: u32, height: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&17u32.to_le_bytes());
    buf.extend_from_slice(b"WEBP");
    buf.extend_from_slice(b"VP8L");
    buf.extend_from_slice(&5u32.to_le_bytes());
    buf.push(0x2F);
    let bits = (width - 1) | ((height - 1) << 14);
    buf.extend_from_slice(&bits.to_le_bytes());
    buf
}

fn make_bmp(width: i32, height: i32) -> Vec<u8> {
    let mut buf = vec![0u8; 54];
    buf[0..2].copy_from_slice(b"BM");
    buf[2..6].copy_from_slice(&54u32.to_le_bytes());
    buf[14..18].copy_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER
    buf[18..22].copy_from_slice(&width.to_le_bytes());
    buf[22..26].copy_from_slice(&height.to_le_bytes());
    buf
}

fn make_webp_vp8_lossy(width: u16, height: u16) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&22u32.to_le_bytes());
    buf.extend_from_slice(b"WEBP");
    buf.extend_from_slice(b"VP8 ");
    buf.extend_from_slice(&10u32.to_le_bytes());
    buf.extend_from_slice(&[0x00, 0x00, 0x00]); // 3-byte frame tag
    buf.extend_from_slice(&[0x9D, 0x01, 0x2A]); // VP8 start code
    buf.extend_from_slice(&(width & 0x3FFF).to_le_bytes());
    buf.extend_from_slice(&(height & 0x3FFF).to_le_bytes());
    buf
}

fn make_ico(width: u8, height: u8) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&[0x00, 0x00, 0x01, 0x00]); // ICONDIR reserved + type=1
    buf.extend_from_slice(&1u16.to_le_bytes()); // count = 1
                                                // 16-byte ICONDIRENTRY
    buf.push(width);
    buf.push(height);
    buf.extend_from_slice(&[0u8; 14]);
    buf
}

fn make_avif(width: u32, height: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    // ftyp box (24 bytes): major = avif, minor = 0, compatible = mif1
    buf.extend_from_slice(&24u32.to_be_bytes());
    buf.extend_from_slice(b"ftyp");
    buf.extend_from_slice(b"avif");
    buf.extend_from_slice(&0u32.to_be_bytes());
    buf.extend_from_slice(b"mif1");
    buf.extend_from_slice(b"miaf");
    // ispe box (20 bytes)
    buf.extend_from_slice(&20u32.to_be_bytes());
    buf.extend_from_slice(b"ispe");
    buf.extend_from_slice(&0u32.to_be_bytes()); // version + flags
    buf.extend_from_slice(&width.to_be_bytes());
    buf.extend_from_slice(&height.to_be_bytes());
    buf
}

fn unique_temp_dir(label: &str) -> PathBuf {
    let seq = PART_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "rustscrapling_media_download_{label}_{}_{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn detects_magic_bytes_and_dimensions_across_formats() {
    let png = detect_image_format(&make_png(640, 480)).unwrap();
    assert_eq!(png.format, ImageFormat::Png);
    assert_eq!((png.width, png.height), (Some(640), Some(480)));
    assert!(!png.contains_script);

    let jpg = detect_image_format(&make_jpeg(1920, 1080)).unwrap();
    assert_eq!(jpg.format, ImageFormat::Jpeg);
    assert_eq!((jpg.width, jpg.height), (Some(1920), Some(1080)));

    let gif = detect_image_format(&make_gif(320, 240)).unwrap();
    assert_eq!(gif.format, ImageFormat::Gif);
    assert_eq!((gif.width, gif.height), (Some(320), Some(240)));

    let webp_x = detect_image_format(&make_webp_vp8x(800, 600)).unwrap();
    assert_eq!(webp_x.format, ImageFormat::WebP);
    assert_eq!((webp_x.width, webp_x.height), (Some(800), Some(600)));

    let webp_l = detect_image_format(&make_webp_vp8l(256, 128)).unwrap();
    assert_eq!(webp_l.format, ImageFormat::WebP);
    assert_eq!((webp_l.width, webp_l.height), (Some(256), Some(128)));

    let webp_lossy = detect_image_format(&make_webp_vp8_lossy(1024, 768)).unwrap();
    assert_eq!(webp_lossy.format, ImageFormat::WebP);
    assert_eq!(
        (webp_lossy.width, webp_lossy.height),
        (Some(1024), Some(768))
    );

    let ico = detect_image_format(&make_ico(0, 0)).unwrap();
    assert_eq!(ico.format, ImageFormat::Ico);
    assert_eq!((ico.width, ico.height), (Some(256), Some(256)));

    let bmp = detect_image_format(&make_bmp(512, -384)).unwrap();
    assert_eq!(bmp.format, ImageFormat::Bmp);
    assert_eq!((bmp.width, bmp.height), (Some(512), Some(384)));

    let avif = detect_image_format(&make_avif(1280, 720)).unwrap();
    assert_eq!(avif.format, ImageFormat::Avif);
    assert_eq!((avif.width, avif.height), (Some(1280), Some(720)));

    let svg = detect_image_format(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80"><rect width="120" height="80"/></svg>"#,
        )
        .unwrap();
    assert_eq!(svg.format, ImageFormat::Svg);
    assert_eq!((svg.width, svg.height), (Some(120), Some(80)));
    assert!(!svg.contains_script);
}

#[test]
fn rejects_html_json_text_and_empty_bodies_masquerading_as_images() {
    assert_eq!(detect_image_format(b""), Err(ImageDownloadError::EmptyBody));

    let html_err = detect_image_format(
        b"<!DOCTYPE html><html><head><title>403 Forbidden</title></head><body>Denied</body></html>",
    );
    assert!(matches!(
        html_err,
        Err(ImageDownloadError::NotAnImage {
            detected_hint: Some(ref hint),
            ..
        }) if hint == "html"
    ));

    let json_err = detect_image_format(br#"{"error":"rate_limited"}"#);
    assert!(matches!(
        json_err,
        Err(ImageDownloadError::NotAnImage {
            detected_hint: Some(ref hint),
            ..
        }) if hint == "json"
    ));

    let text_err = detect_image_format(b"404 Not Found");
    assert!(matches!(
        text_err,
        Err(ImageDownloadError::NotAnImage {
            detected_hint: Some(ref hint),
            ..
        }) if hint == "text"
    ));
}

#[test]
fn rejects_1x1_tracking_pixel_placeholder() {
    let pixel = make_gif(1, 1);
    let limits = DownloadLimits::default();
    let err = verify_image_bytes(&pixel, &limits).unwrap_err();
    assert_eq!(
        err,
        ImageDownloadError::PlaceholderImage {
            width: 1,
            height: 1,
            min_dimension: DEFAULT_MIN_DIMENSION,
        }
    );
}

#[test]
fn detects_svg_active_script_vectors_without_false_positives() {
    assert!(svg_contains_script(
        r#"<svg><script>alert(1)</script></svg>"#
    ));
    assert!(svg_contains_script(
        r#"<svg onload="alert(1)"><circle r="10"/></svg>"#
    ));
    assert!(svg_contains_script(
        r#"<svg><a xlink:href="javascript:alert(1)"><text>x</text></a></svg>"#
    ));
    assert!(svg_contains_script(
        r#"<svg><foreignObject width="100" height="100"><div>x</div></foreignObject></svg>"#
    ));
    // Benign SVG containing words like `version=` or `polygon` must NOT false-positive.
    assert!(!svg_contains_script(
        r#"<svg xmlns="http://www.w3.org/2000/svg" version="1.1" viewBox="0 0 64 64"><polygon points="0,0 64,0 32,64"/></svg>"#
    ));

    let dangerous =
        br#"<svg width="64" height="64" onerror="x()"><rect width="64" height="64"/></svg>"#;
    let detected = detect_image_format(dangerous).unwrap();
    assert_eq!(detected.format, ImageFormat::Svg);
    assert!(detected.contains_script);

    let strict = DownloadLimits {
        reject_svg_scripts: true,
        ..Default::default()
    };
    assert_eq!(
        verify_image_bytes(dangerous, &strict),
        Err(ImageDownloadError::SvgScriptRejected)
    );
}

#[test]
fn enforces_file_size_dimension_and_total_bytes_limits() {
    let png = make_png(300, 200);
    let tiny_file_limit = DownloadLimits {
        max_bytes_per_file: 16,
        ..Default::default()
    };
    assert!(matches!(
        verify_image_bytes(&png, &tiny_file_limit),
        Err(ImageDownloadError::FileSizeLimitExceeded { .. })
    ));

    let bomb = make_png(20_000, 20_000);
    assert!(matches!(
        verify_image_bytes(&bomb, &DownloadLimits::default()),
        Err(ImageDownloadError::DimensionLimitExceeded {
            width: 20_000,
            height: 20_000,
            max_dimension: DEFAULT_MAX_DIMENSION,
        })
    ));

    let dir = unique_temp_dir("total_limit");
    let limits = DownloadLimits {
        max_total_bytes: png.len() + 5,
        ..Default::default()
    };
    let used = AtomicUsize::new(0);
    let first = verify_and_store_image(
        &dir,
        &png,
        "https://example.com/a.png",
        "https://example.com/a.png",
        None,
        &limits,
        &used,
    )
    .unwrap();
    assert!(!first.deduplicated);

    let second = verify_and_store_image(
        &dir,
        &png,
        "https://example.com/b.png",
        "https://example.com/b.png",
        None,
        &limits,
        &used,
    );
    assert!(matches!(
        second,
        Err(ImageDownloadError::TotalSizeLimitExceeded { .. })
    ));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sha256_deduplication_and_atomic_no_overwrite_safety() {
    let dir = unique_temp_dir("dedup_and_conflict");
    let png = make_png(120, 90);
    let sha = sha256_hex(&png);
    let used = AtomicUsize::new(0);
    let limits = DownloadLimits::default();

    let first = verify_and_store_image(
        &dir,
        &png,
        "https://example.com/1.png",
        "https://example.com/1.png",
        Some("https://example.com/page"),
        &limits,
        &used,
    )
    .unwrap();
    assert!(!first.deduplicated);
    assert_eq!(first.sha256, sha);
    assert!(first.path.exists());

    let second = verify_and_store_image(
        &dir,
        &png,
        "https://example.com/2.png",
        "https://example.com/2.png",
        Some("https://example.com/page"),
        &limits,
        &used,
    )
    .unwrap();
    assert!(second.deduplicated);
    assert_eq!(second.path, first.path);

    // Atomic no-overwrite: pre-existing different file at exact target path must NOT be overwritten.
    let conflict_path = dir.join("occupied.png");
    fs::write(&conflict_path, b"different-existing-content").unwrap();
    let conflict = atomic_write_no_overwrite(&conflict_path, &png, &sha);
    assert_eq!(
        conflict,
        Err(ImageDownloadError::PathConflict {
            path: conflict_path.clone()
        })
    );
    assert_eq!(
        fs::read(&conflict_path).unwrap(),
        b"different-existing-content"
    );

    // Ensure no leftover `.part.*` files remain in the directory.
    let leftovers: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".part."))
        .collect();
    assert!(leftovers.is_empty(), "leftover part files: {leftovers:?}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn resolves_and_ranks_srcset_lazy_load_ogp_and_relative_urls() {
    let html = r#"<!DOCTYPE html>
        <html>
        <head>
            <meta property="og:image" content="/meta/og-hero.jpg">
            <meta name="twitter:image" content="https://cdn.example.com/tw-card.png">
        </head>
        <body>
            <picture>
                <source srcset="https://cdn.example.com/photo-400.webp 400w, https://cdn.example.com/photo-1600.webp 1600w">
                <img src="data:image/gif;base64,R0lGODlhAQABAAAAACw=" data-original="/images/lazy-full.png" alt="Hero">
            </picture>
            <img src="relative/thumb.jpg" srcset="relative/small.jpg 1x, relative/retina.jpg 2x">
            <img src="/meta/og-hero.jpg">
        </body>
        </html>"#;

    let candidates =
        extract_image_candidates_from_html(html, "https://example.com/blog/post/").unwrap();
    let urls: Vec<&str> = candidates.iter().map(|c| c.url.as_str()).collect();

    // Highest-resolution srcset entries selected (1600w over 400w; 2x over 1x).
    assert!(urls.contains(&"https://cdn.example.com/photo-1600.webp"));
    assert!(!urls.contains(&"https://cdn.example.com/photo-400.webp"));
    assert!(urls.contains(&"https://example.com/blog/post/relative/retina.jpg"));
    assert!(!urls.contains(&"https://example.com/blog/post/relative/small.jpg"));

    // Lazy-load original, OGP, and Twitter images resolved against page URL.
    assert!(urls.contains(&"https://example.com/images/lazy-full.png"));
    assert!(urls.contains(&"https://example.com/meta/og-hero.jpg"));
    assert!(urls.contains(&"https://cdn.example.com/tw-card.png"));

    // `data:` URIs filtered out.
    assert!(!urls.iter().any(|u| u.starts_with("data:")));

    // Deduplicated: `/meta/og-hero.jpg` appears once and keeps higher-priority OgImage source.
    let og_entries: Vec<_> = candidates
        .iter()
        .filter(|c| c.url == "https://example.com/meta/og-hero.jpg")
        .collect();
    assert_eq!(og_entries.len(), 1);
    assert_eq!(og_entries[0].source, CandidateSource::OgImage);

    // Highest-res srcset (1600w) ranks ahead of plain `<img src>`.
    let pos_srcset = urls
        .iter()
        .position(|u| *u == "https://cdn.example.com/photo-1600.webp")
        .unwrap();
    let pos_thumb = urls
        .iter()
        .position(|u| *u == "https://example.com/blog/post/relative/thumb.jpg")
        .unwrap();
    assert!(pos_srcset < pos_thumb);
}

#[test]
fn writes_manifest_and_sidecar_provenance() {
    let dir = unique_temp_dir("provenance");
    let png = make_png(256, 256);
    let used = AtomicUsize::new(0);
    let limits = DownloadLimits::default();

    let img = verify_and_store_image(
        &dir,
        &png,
        "https://example.com/pic.png",
        "https://cdn.example.com/pic.png",
        Some("https://example.com/article"),
        &limits,
        &used,
    )
    .unwrap();

    let sidecar = write_image_sidecar(&img).unwrap();
    assert!(sidecar.exists());
    let sidecar_val: Value = serde_json::from_str(&fs::read_to_string(&sidecar).unwrap()).unwrap();
    assert_eq!(sidecar_val["sha256"], img.sha256);
    assert_eq!(sidecar_val["format"], "png");

    let manifest = write_manifest(
        &dir,
        "https://example.com/article",
        &limits,
        std::slice::from_ref(&img),
        &[],
    )
    .unwrap();
    let manifest_val: Value =
        serde_json::from_str(&fs::read_to_string(&manifest).unwrap()).unwrap();
    assert_eq!(manifest_val["schema_version"], 1);
    assert_eq!(manifest_val["summary"]["downloaded"], 1);
    assert_eq!(manifest_val["images"][0]["sha256"], img.sha256);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mock_http_download_verifies_magic_bytes_dedup_and_rejects_html_masquerading_as_jpg() {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().unwrap();
    let png_bytes = make_png(320, 200);
    let pixel_bytes = make_gif(1, 1);
    let png_for_server = png_bytes.clone();
    let pixel_for_server = pixel_bytes.clone();

    let server = thread::spawn(move || {
        // Handle 5 requests: page + 4 image candidates.
        for _ in 0..5 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut req_buf = [0u8; 2048];
            let n = stream.read(&mut req_buf).unwrap_or(0);
            let req_str = String::from_utf8_lossy(&req_buf[..n]);
            let path = req_str
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");

            let (content_type, body): (&str, Vec<u8>) = match path {
                "/gallery" => (
                    "text/html; charset=utf-8",
                    br#"<!DOCTYPE html><html><body>
                            <img src="/real.png" alt="Real">
                            <img data-src="/dup.png" alt="Dup">
                            <img src="/fake.jpg" alt="Fake">
                            <img src="/pixel.gif" alt="Pixel">
                        </body></html>"#
                        .to_vec(),
                ),
                "/real.png" | "/dup.png" => ("application/octet-stream", png_for_server.clone()),
                "/fake.jpg" => (
                    "image/jpeg",
                    b"<!DOCTYPE html><html><body>403 Access Denied</body></html>".to_vec(),
                ),
                "/pixel.gif" => ("image/gif", pixel_for_server.clone()),
                _ => ("text/plain", b"not found".to_vec()),
            };

            let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        }
    });

    let out_dir = unique_temp_dir("mock_http_e2e");
    let url = format!("http://{addr}/gallery");

    let args = ImagesArgs {
        url,
        download: true,
        out: Some(out_dir.clone()),
        sidecar: true,
        max_images: 10,
        max_bytes: DEFAULT_MAX_BYTES_PER_FILE,
        max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
        max_dimension: DEFAULT_MAX_DIMENSION,
        min_dimension: DEFAULT_MIN_DIMENSION,
        concurrency: 2,
        reject_svg_scripts: false,
        timeout: 10,
        direct: true,
        proxy: None,
        ca_bundle: None,
    };

    run(args).expect("rscr source images mock run succeeds");
    let _ = server.join();

    let manifest_raw = fs::read_to_string(out_dir.join("manifest.json")).unwrap();
    let manifest: Value = serde_json::from_str(&manifest_raw).unwrap();
    assert_eq!(manifest["summary"]["downloaded"], 2);
    assert_eq!(manifest["summary"]["deduplicated"], 1);
    assert_eq!(manifest["summary"]["failed"], 2);

    let error_kinds: Vec<&str> = manifest["errors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["error"]["kind"].as_str())
        .collect();
    assert!(error_kinds.contains(&"not_an_image"));
    assert!(error_kinds.contains(&"placeholder_image"));

    // Verify SHA-256 file exists and matches png_bytes.
    let expected_sha = sha256_hex(&png_bytes);
    let stored_path = out_dir.join(format!("{}.png", &expected_sha[..CONTENT_HASH_PREFIX_LEN]));
    assert_eq!(fs::read(&stored_path).unwrap(), png_bytes);

    let _ = fs::remove_dir_all(&out_dir);
}

#[test]
fn srcset_retains_fallback_urls_and_downloads_fallback_when_primary_fails() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let html_extract = r#"
            <html><body>
              <img srcset="https://cdn.example.com/img-400.png 400w,
                           https://cdn.example.com/img-1600.png 1600w,
                           https://cdn.example.com/img-800.png 800w"
                   alt="Hero">
            </body></html>
        "#;
    let cands =
        extract_image_candidates_from_html(html_extract, "https://example.com/post").unwrap();
    assert_eq!(cands.len(), 1);
    assert_eq!(cands[0].url, "https://cdn.example.com/img-1600.png");
    assert_eq!(
        cands[0].fallback_urls,
        vec![
            "https://cdn.example.com/img-800.png".to_owned(),
            "https://cdn.example.com/img-400.png".to_owned(),
        ]
    );

    // End-to-end mock HTTP: primary 1600w URL returns 404, 800w fallback succeeds.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().unwrap();
    let fallback_png = make_png(800, 600);
    let fallback_png_srv = fallback_png.clone();

    let server = thread::spawn(move || {
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut req_buf = [0u8; 4096];
            let n = stream.read(&mut req_buf).unwrap_or(0);
            let req_str = String::from_utf8_lossy(&req_buf[..n]);
            let path = req_str
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");

            let (status, content_type, body): (&str, &str, Vec<u8>) = match path {
                "/page" => (
                    "200 OK",
                    "text/html; charset=utf-8",
                    b"<html><body><img srcset=\"/hi.png 1600w, /med.png 800w\"></body></html>"
                        .to_vec(),
                ),
                "/hi.png" => ("404 Not Found", "text/plain", b"missing".to_vec()),
                "/med.png" => ("200 OK", "image/png", fallback_png_srv.clone()),
                _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
            };
            let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        }
    });

    let out_dir = unique_temp_dir("srcset_fallback_e2e");
    let args = ImagesArgs {
        url: format!("http://{addr}/page"),
        download: true,
        out: Some(out_dir.clone()),
        sidecar: false,
        max_images: 5,
        max_bytes: DEFAULT_MAX_BYTES_PER_FILE,
        max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
        max_dimension: DEFAULT_MAX_DIMENSION,
        min_dimension: DEFAULT_MIN_DIMENSION,
        concurrency: 2,
        reject_svg_scripts: false,
        timeout: 10,
        direct: true,
        proxy: None,
        ca_bundle: None,
    };

    run(args).expect("fallback download succeeds");
    let _ = server.join();

    let manifest_raw = fs::read_to_string(out_dir.join("manifest.json")).unwrap();
    let manifest: Value = serde_json::from_str(&manifest_raw).unwrap();
    assert_eq!(manifest["summary"]["downloaded"], 1);
    assert_eq!(manifest["summary"]["failed"], 0);
    assert_eq!(
        manifest["images"][0]["source_url"],
        format!("http://{addr}/med.png")
    );

    let _ = fs::remove_dir_all(&out_dir);
}

#[test]
fn single_pass_handles_late_base_tag_and_fast_path_urls() {
    let html = r#"
            <html>
              <head>
                <meta property="OG:IMAGE" content="og/card.png">
                <base href="https://assets.example.com/v2/">
              </head>
              <body>
                <img src="/root/logo.png" alt="Logo">
                <img src="gallery/pic.jpg" alt="Pic">
                <img src="../up/other.jpg" alt="Up">
                <img src="DATA:image/png;base64,AAAA">
              </body>
            </html>
        "#;
    let cands =
        extract_image_candidates_from_html(html, "https://example.com/blog/index.html").unwrap();
    let urls: Vec<&str> = cands.iter().map(|c| c.url.as_str()).collect();
    assert!(urls.contains(&"https://assets.example.com/v2/og/card.png"));
    assert!(urls.contains(&"https://assets.example.com/root/logo.png"));
    assert!(urls.contains(&"https://assets.example.com/v2/gallery/pic.jpg"));
    assert!(urls.contains(&"https://assets.example.com/up/other.jpg"));
    assert_eq!(urls.len(), 4);
}

#[test]
fn svg_single_pass_scanner_edge_cases_and_atomic_length_mismatch_conflict() {
    assert!(svg_contains_script("<svg><SCRIPT>alert(1)</SCRIPT></svg>"));
    assert!(svg_contains_script(
        "<svg><FoReIgNoBjEcT></FoReIgNoBjEcT></svg>"
    ));
    assert!(svg_contains_script(
        "<svg><a href=\"JaVaScRiPt:alert(1)\"/></svg>"
    ));
    assert!(svg_contains_script("<svg/OnLoad = \"alert(1)\"/>"));
    assert!(!svg_contains_script(
            "<svg width=\"100\" height=\"50\"><g class=\"icon-layer\"><rect fill=\"orange\" stroke-linejoin=\"round\"/></g></svg>"
        ));

    let dir = unique_temp_dir("atomic_len_conflict");
    let target = dir.join("conflict.png");
    let a = make_png(32, 32);
    let mut b = make_png(64, 64);
    b.extend_from_slice(&[0u8; 128]);
    let sha_a = sha256_hex(&a);
    let sha_b = sha256_hex(&b);

    assert!(!atomic_write_no_overwrite(&target, &a, &sha_a).unwrap());
    assert!(atomic_write_no_overwrite(&target, &a, &sha_a).unwrap());
    let err = atomic_write_no_overwrite(&target, &b, &sha_b).unwrap_err();
    assert!(matches!(err, ImageDownloadError::PathConflict { .. }));

    let _ = fs::remove_dir_all(&dir);
}
