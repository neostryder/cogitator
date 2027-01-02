//! Downloads with resume and SHA-256 checking, and safe zip unpacking.

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("server answered {0}")]
    Status(u16),
    #[error("hash mismatch for {name}: expected {expected}, got {actual}")]
    Mismatch { name: String, expected: String, actual: String },
    #[error("unsafe path in archive: {0}")]
    UnsafePath(String),
    #[error("bad archive: {0}")]
    Archive(String),
}

pub struct Fetched {
    pub sha256: String,
    pub size: u64,
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

/// Downloads `url` to `dest`. With `expected` set, the finished file must hash to it or it is deleted.
/// Without it (trust on first download) the computed hash is returned for the caller to record.
/// A partial file from an earlier attempt is resumed when the server honours `Range`.
pub async fn download(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    expected: Option<&str>,
    progress: &(dyn Fn(u64, Option<u64>) + Sync),
) -> Result<Fetched, FetchError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if dest.exists() {
        let have = cogitator_core::hashing::sha256_file(dest)?;
        match expected {
            Some(want) if have.eq_ignore_ascii_case(want) => {
                return Ok(Fetched { sha256: have, size: std::fs::metadata(dest)?.len() });
            }
            None => return Ok(Fetched { sha256: have, size: std::fs::metadata(dest)?.len() }),
            _ => std::fs::remove_file(dest)?,
        }
    }

    let part = part_path(dest);
    let mut hasher = Sha256::new();
    let mut have = 0u64;
    if part.exists() {
        let mut f = std::fs::File::open(&part)?;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            have += n as u64;
        }
    }

    let mut req = client.get(url);
    if have > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
    }
    let resp = req.send().await?;
    let status = resp.status().as_u16();
    let mut out;
    match status {
        206 => {
            out = std::fs::OpenOptions::new().append(true).open(&part)?;
        }
        200 => {
            // The server ignored the range or this is a fresh start: begin again.
            hasher = Sha256::new();
            have = 0;
            out = std::fs::File::create(&part)?;
        }
        416 => {
            // Nothing left to send; the partial file may already be complete.
            std::fs::remove_file(&part).ok();
            return Box::pin(download(client, url, dest, expected, progress)).await;
        }
        other => return Err(FetchError::Status(other)),
    }
    let total = resp.content_length().map(|n| n + have);
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        hasher.update(&chunk);
        out.write_all(&chunk)?;
        have += chunk.len() as u64;
        progress(have, total);
    }
    out.flush()?;
    drop(out);

    let actual = hex::encode(hasher.finalize());
    if let Some(want) = expected
        && !actual.eq_ignore_ascii_case(want)
    {
        std::fs::remove_file(&part).ok();
        return Err(FetchError::Mismatch {
            name: dest.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            expected: want.to_lowercase(),
            actual,
        });
    }
    std::fs::rename(&part, dest)?;
    Ok(Fetched { sha256: actual, size: have })
}

/// Unpacks a zip into `into`. Entries that would land outside the folder are refused.
pub fn unzip(archive: &Path, into: &Path) -> Result<usize, FetchError> {
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| FetchError::Archive(e.to_string()))?;
    std::fs::create_dir_all(into)?;
    let mut count = 0;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| FetchError::Archive(e.to_string()))?;
        let Some(rel) = entry.enclosed_name() else {
            return Err(FetchError::UnsafePath(String::from_utf8_lossy(entry.name_raw()).into_owned()));
        };
        let target = into.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&target)?;
        std::io::copy(&mut entry, &mut out)?;
        drop(out);
        if let Some(mode) = entry.unix_mode() {
            set_mode(&target, mode)?;
        }
        count += 1;
    }
    Ok(count)
}

/// Marks a file executable. Zip files written on Windows carry no permission bits, so an engine that ships as a zip
/// for Linux or macOS would otherwise unpack as a file that cannot be started.
#[cfg(unix)]
pub fn make_executable(path: &Path) -> Result<(), FetchError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)?.permissions().mode();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode | 0o755))?;
    Ok(())
}

#[cfg(not(unix))]
pub fn make_executable(_path: &Path) -> Result<(), FetchError> {
    Ok(())
}

/// Unpacks only the zip entries whose file name is in `names` (compared without regard to case), flat into `into`.
/// Every name must be found, so a vendor re-layout fails loudly instead of leaving a half-installed runtime.
pub fn unzip_only(archive: &Path, into: &Path, names: &[String]) -> Result<usize, FetchError> {
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| FetchError::Archive(e.to_string()))?;
    std::fs::create_dir_all(into)?;
    let mut wanted: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    let mut count = 0;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| FetchError::Archive(e.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let Some(rel) = entry.enclosed_name() else {
            return Err(FetchError::UnsafePath(String::from_utf8_lossy(entry.name_raw()).into_owned()));
        };
        let Some(file_name) = rel.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        let Some(at) = wanted.iter().position(|w| *w == file_name.to_lowercase()) else {
            continue;
        };
        wanted.remove(at);
        let mut out = std::fs::File::create(into.join(&file_name))?;
        std::io::copy(&mut entry, &mut out)?;
        count += 1;
    }
    if !wanted.is_empty() {
        return Err(FetchError::Archive(format!("the archive has no {}", wanted.join(", "))));
    }
    Ok(count)
}

/// Unpacks a .tar.gz into `into`, dropping the single top-level folder such archives carry.
/// Entries that would land outside the folder are refused.
pub fn untar_gz(archive: &Path, into: &Path) -> Result<usize, FetchError> {
    let file = std::fs::File::open(archive)?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    std::fs::create_dir_all(into)?;
    let mut count = 0;
    let entries = tar.entries().map_err(|e| FetchError::Archive(e.to_string()))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| FetchError::Archive(e.to_string()))?;
        let raw = entry.path().map_err(|e| FetchError::Archive(e.to_string()))?.into_owned();
        let mut parts = Vec::new();
        for c in raw.components() {
            match c {
                std::path::Component::Normal(p) => parts.push(p.to_owned()),
                std::path::Component::CurDir => {}
                _ => return Err(FetchError::UnsafePath(raw.display().to_string())),
            }
        }
        if parts.len() < 2 {
            continue;
        }
        let target: PathBuf = into.join(parts[1..].iter().collect::<PathBuf>());
        if entry.header().entry_type().is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if entry.header().entry_type().is_symlink() {
            // Shared libraries ship as `libx.dylib -> libx.0.dylib`. A link may only name a sibling or a
            // descendant: a target with `..`, a root or a drive prefix could point outside the engine folder.
            let link = entry.link_name().map_err(|e| FetchError::Archive(e.to_string()))?.ok_or_else(|| FetchError::UnsafePath(raw.display().to_string()))?.into_owned();
            if link.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
                return Err(FetchError::UnsafePath(format!("{} links to {}", raw.display(), link.display())));
            }
            make_symlink(&link, &target)?;
            count += 1;
            continue;
        }
        if !entry.header().entry_type().is_file() {
            return Err(FetchError::UnsafePath(format!("{} is not a plain file", raw.display())));
        }
        let mode = entry.header().mode().unwrap_or(0o644);
        let mut out = std::fs::File::create(&target)?;
        std::io::copy(&mut entry, &mut out)?;
        drop(out);
        set_mode(&target, mode)?;
        count += 1;
    }
    Ok(count)
}

#[cfg(unix)]
fn make_symlink(link: &Path, target: &Path) -> Result<(), FetchError> {
    if std::fs::symlink_metadata(target).is_ok() {
        std::fs::remove_file(target)?;
    }
    std::os::unix::fs::symlink(link, target)?;
    Ok(())
}

#[cfg(not(unix))]
fn make_symlink(link: &Path, _target: &Path) -> Result<(), FetchError> {
    Err(FetchError::UnsafePath(format!("a symbolic link to {} cannot be unpacked on this platform", link.display())))
}

/// Keeps the archive's permission bits (the executable ones matter: engines ship as plain executables).
#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), FetchError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode((mode | 0o600) & 0o777))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<(), FetchError> {
    Ok(())
}
