//! `.tar.gz` extraction for the self-update release archives.

use std::io::{BufReader, Read};
use std::path::{Component, Path};

use super::{copy_within, fail, io_failure, Failure, STREAM_BUF_BYTES};

/// A relative member path that stays inside the destination.
fn is_contained(path: &Path) -> bool {
    path.components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

/// Unpack a `.tar.gz` stream of plain files and directories, writing at most
/// `limit` bytes. Links and special files are refused.
fn extract_tar_gz_reader<R: Read>(
    reader: R,
    destination: &Path,
    limit: u64,
) -> Result<u64, Failure> {
    let damaged = |e: std::io::Error| {
        fail(
            "archive",
            e.to_string(),
            "The download is not a valid tar.gz archive",
        )
    };
    let mut budget = limit;
    let mut files = 0;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(reader));
    for entry in tar.entries().map_err(damaged)? {
        let mut entry = entry.map_err(damaged)?;
        let relative = entry.path().map_err(damaged)?.into_owned();
        if !is_contained(&relative) {
            return Err(fail(
                "archive",
                format!("unsafe path in archive: {}", relative.display()),
                "Refusing to extract outside the install directory",
            ));
        }
        let target = destination.join(&relative);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            std::fs::create_dir_all(&target).map_err(io_failure)?;
            continue;
        }
        if !kind.is_file() {
            return Err(fail(
                "archive",
                format!("unsupported entry in archive: {}", relative.display()),
                "Refusing to extract links and special files",
            ));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(io_failure)?;
        }
        let mut output = std::fs::File::create(&target).map_err(io_failure)?;
        copy_within(&mut entry, &mut output, &mut budget)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = entry.header().mode().map_err(damaged)?;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode & 0o755))
                .map_err(io_failure)?;
        }
        files += 1;
    }
    Ok(files)
}

/// Unpack a `.tar.gz` archive from disk via a buffered file reader (zero full-archive RAM buffering).
pub(super) fn extract_tar_gz_file(
    path: &Path,
    destination: &Path,
    limit: u64,
) -> Result<u64, Failure> {
    let file = std::fs::File::open(path).map_err(io_failure)?;
    extract_tar_gz_reader(
        BufReader::with_capacity(STREAM_BUF_BYTES, file),
        destination,
        limit,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tar_gz(build: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        build(&mut builder);
        let tar = builder.into_inner().unwrap();
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(&tar).unwrap();
        gzip.finish().unwrap()
    }

    fn header(kind: tar::EntryType, size: usize) -> tar::Header {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_size(size as u64);
        header.set_mode(0o755);
        header
    }

    fn files(entries: &[(&str, &[u8])]) -> Vec<u8> {
        tar_gz(|builder| {
            for (name, data) in entries {
                let mut header = header(tar::EntryType::Regular, data.len());
                builder.append_data(&mut header, name, *data).unwrap();
            }
        })
    }

    #[test]
    fn tar_extraction_rejects_traversal_links_and_oversize() {
        let dir = std::env::temp_dir().join(format!("rs-tar-gz-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let inside = dir.join("inside");
        std::fs::create_dir_all(&inside).unwrap();

        let ok = files(&[("rustscrapling", b"1234"), ("LICENSE", b"5678")]);
        assert_eq!(extract_tar_gz_reader(&ok[..], &inside, 8).ok(), Some(2));
        assert_eq!(
            extract_tar_gz_reader(&ok[..], &inside, 7)
                .err()
                .map(|e| e.kind),
            Some("archive")
        );

        // `Builder` refuses `..`, so the name is written into the header.
        let traversal = tar_gz(|builder| {
            let mut header = header(tar::EntryType::Regular, 1);
            header.as_old_mut().name[..9].copy_from_slice(b"../escape");
            header.set_cksum();
            builder.append(&header, &b"x"[..]).unwrap();
        });
        let error = extract_tar_gz_reader(&traversal[..], &inside, 64)
            .err()
            .unwrap();
        assert_eq!(error.kind, "archive");
        assert!(error.message.contains("unsafe path"), "{}", error.message);
        assert!(!dir.join("escape").exists());

        let link = tar_gz(|builder| {
            let mut header = header(tar::EntryType::Symlink, 0);
            builder
                .append_link(&mut header, "link", "/etc/passwd")
                .unwrap();
        });
        assert_eq!(
            extract_tar_gz_reader(&link[..], &inside, 64)
                .err()
                .map(|e| e.kind),
            Some("archive")
        );
        assert!(std::fs::symlink_metadata(inside.join("link")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
