//! Pure-Rust zip compression and extraction with strict zip-slip path traversal protection.
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const MAX_ENTRY_BYTES: u64 = 4 * 1024 * 1024 * 1024;
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveSummary {
    pub files: usize,
    pub bytes: u64,
    pub output: PathBuf,
}

fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn normalize_zip_path(rel: &str) -> String {
    rel.replace('\\', "/")
}

fn add_entry<W: std::io::Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    disk_path: &Path,
    archive_rel: &str,
    options: SimpleFileOptions,
    files: &mut usize,
    bytes: &mut u64,
) -> std::result::Result<(), String> {
    let meta = fs::symlink_metadata(disk_path)
        .map_err(|e| format!("Failed to inspect {}: {e}", disk_path.display()))?;
    if is_reparse_or_symlink(&meta) {
        return Ok(());
    }

    if meta.is_dir() {
        let mut dir_name = normalize_zip_path(archive_rel);
        if !dir_name.ends_with('/') {
            dir_name.push('/');
        }
        zip.add_directory(dir_name.as_str(), options)
            .map_err(|e| format!("Failed to add directory {dir_name}: {e}"))?;

        let mut children: Vec<PathBuf> = fs::read_dir(disk_path)
            .map_err(|e| format!("Failed to read directory {}: {e}", disk_path.display()))?
            .flatten()
            .map(|e| e.path())
            .collect();
        children.sort();
        for child in children {
            let Some(name) = child.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let child_rel = format!("{dir_name}{name}");
            add_entry(zip, &child, &child_rel, options, files, bytes)?;
        }
        return Ok(());
    }

    if meta.is_file() {
        let file_name = normalize_zip_path(archive_rel);
        let opts = if meta.len() >= u32::MAX as u64 {
            options.large_file(true)
        } else {
            options
        };
        zip.start_file(file_name.as_str(), opts)
            .map_err(|e| format!("Failed to start zip entry {file_name}: {e}"))?;
        let mut src = File::open(disk_path)
            .map_err(|e| format!("Failed to open {}: {e}", disk_path.display()))?;
        let copied = std::io::copy(&mut src, zip)
            .map_err(|e| format!("Failed to compress {}: {e}", disk_path.display()))?;
        *files = files.saturating_add(1);
        *bytes = bytes.saturating_add(copied);
    }

    Ok(())
}

/// Compresses `sources` into `dest_zip` atomically via a sibling temporary file.
pub fn compress_to_zip(
    sources: &[PathBuf],
    dest_zip: &Path,
) -> std::result::Result<ArchiveSummary, String> {
    if sources.is_empty() {
        return Err("No source paths provided".into());
    }

    if let Some(parent) = dest_zip.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create output directory {}: {e}", parent.display()))?;
    }

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let base_name = dest_zip
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("archive.zip");
    let tmp_name = format!("{base_name}.tmp.{}.{seq}", std::process::id());
    let tmp_path = match dest_zip.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => parent.join(tmp_name),
        None => PathBuf::from(tmp_name),
    };

    let result = (|| -> std::result::Result<(usize, u64), String> {
        let tmp_file = File::create(&tmp_path)
            .map_err(|e| format!("Failed to create temporary archive {}: {e}", tmp_path.display()))?;
        let mut zip = ZipWriter::new(BufWriter::new(tmp_file));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let mut files = 0usize;
        let mut bytes = 0u64;

        for src in sources {
            let meta = fs::symlink_metadata(src)
                .map_err(|e| format!("Failed to access {}: {e}", src.display()))?;
            if is_reparse_or_symlink(&meta) {
                continue;
            }
            let root_name = src
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .ok_or_else(|| format!("Invalid source path: {}", src.display()))?;
            add_entry(&mut zip, src, &root_name, options, &mut files, &mut bytes)?;
        }

        let mut writer = zip
            .finish()
            .map_err(|e| format!("Failed to finalize zip archive: {e}"))?;
        writer
            .flush()
            .map_err(|e| format!("Failed to flush zip archive: {e}"))?;
        drop(writer);
        Ok((files, bytes))
    })();

    match result {
        Ok((files, bytes)) => {
            if let Err(e) = fs::rename(&tmp_path, dest_zip) {
                let _ = fs::remove_file(&tmp_path);
                return Err(format!("Failed to write zip archive {}: {e}", dest_zip.display()));
            }
            Ok(ArchiveSummary {
                files,
                bytes,
                output: dest_zip.to_path_buf(),
            })
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            Err(e)
        }
    }
}

fn validate_safe_rel_path(raw_name: &str, enclosed: Option<PathBuf>) -> std::result::Result<PathBuf, String> {
    if raw_name.is_empty()
        || raw_name.contains('\0')
        || raw_name.starts_with('/')
        || raw_name.starts_with('\\')
    {
        return Err(format!("Unsafe zip entry path: {raw_name}"));
    }

    let mut clean = PathBuf::new();
    for seg in raw_name.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.contains(':') {
            return Err(format!("Unsafe zip entry path: {raw_name}"));
        }
        clean.push(seg);
    }

    let enclosed = enclosed.ok_or_else(|| format!("Unsafe zip entry path: {raw_name}"))?;
    if enclosed.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(format!("Unsafe zip entry path: {raw_name}"));
    }
    for comp in clean.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(format!("Unsafe zip entry path: {raw_name}"));
        }
    }

    Ok(clean)
}

fn ensure_safe_dirs(dest_canon: &Path, rel_dir: &Path) -> std::result::Result<(), String> {
    let mut current = dest_canon.to_path_buf();
    for comp in rel_dir.components() {
        let Component::Normal(seg) = comp else {
            return Err("Invalid path component during extraction".into());
        };
        current.push(seg);
        if let Ok(meta) = fs::symlink_metadata(&current) {
            if is_reparse_or_symlink(&meta) {
                return Err(format!(
                    "Refusing to traverse symlink/reparse directory: {}",
                    current.display()
                ));
            }
            if !meta.is_dir() {
                return Err(format!(
                    "Destination path collision (not a directory): {}",
                    current.display()
                ));
            }
        } else {
            fs::create_dir(&current)
                .map_err(|e| format!("Failed to create directory {}: {e}", current.display()))?;
        }
    }
    Ok(())
}

/// Extracts `zip_path` into `dest_dir` with zip-slip path-traversal protection and per-file size caps.
pub fn extract_zip(
    zip_path: &Path,
    dest_dir: &Path,
) -> std::result::Result<ArchiveSummary, String> {
    let file = File::open(zip_path)
        .map_err(|e| format!("Failed to open archive {}: {e}", zip_path.display()))?;
    let mut archive = ZipArchive::new(BufReader::new(file))
        .map_err(|e| format!("Invalid zip archive {}: {e}", zip_path.display()))?;

    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Failed to create destination {}: {e}", dest_dir.display()))?;
    let dest_canon = fs::canonicalize(dest_dir)
        .map_err(|e| format!("Failed to resolve destination {}: {e}", dest_dir.display()))?;

    let mut files = 0usize;
    let mut bytes = 0u64;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Failed to read zip entry {i}: {e}"))?;
        let raw_name = entry.name().to_string();
        let is_dir = entry.is_dir() || raw_name.ends_with('/') || raw_name.ends_with('\\');
        let rel_path = validate_safe_rel_path(&raw_name, entry.enclosed_name())?;

        if rel_path.as_os_str().is_empty() {
            continue;
        }

        let target = dest_canon.join(&rel_path);
        if !target.starts_with(&dest_canon) {
            return Err(format!("Zip-slip path escaped destination: {raw_name}"));
        }

        if is_dir {
            ensure_safe_dirs(&dest_canon, &rel_path)?;
            continue;
        }

        if entry.size() > MAX_ENTRY_BYTES {
            return Err(format!("Zip entry exceeds 4 GiB limit: {raw_name}"));
        }

        if let Some(rel_parent) = rel_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            ensure_safe_dirs(&dest_canon, rel_parent)?;
        }

        if let Ok(meta) = fs::symlink_metadata(&target) {
            if is_reparse_or_symlink(&meta) {
                return Err(format!(
                    "Refusing to overwrite symlink/reparse target: {}",
                    target.display()
                ));
            }
        }

        let mut out_file = File::create(&target)
            .map_err(|e| format!("Failed to create extracted file {}: {e}", target.display()))?;
        let mut limited = (&mut entry).take(MAX_ENTRY_BYTES + 1);
        let copied = std::io::copy(&mut limited, &mut out_file)
            .map_err(|e| format!("Failed to extract {raw_name}: {e}"))?;
        drop(out_file);

        if copied > MAX_ENTRY_BYTES {
            let _ = fs::remove_file(&target);
            return Err(format!("Zip entry exceeded 4 GiB safety limit: {raw_name}"));
        }

        files = files.saturating_add(1);
        bytes = bytes.saturating_add(copied);
    }

    Ok(ArchiveSummary {
        files,
        bytes,
        output: dest_dir.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn test_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vespera-archive-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn round_trip_single_file_and_nested_directory() {
        let root = test_root("roundtrip");
        let src_dir = root.join("src");
        let nested = src_dir.join("tree").join("a").join("b");
        let empty = src_dir.join("tree").join("empty");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&empty).unwrap();

        let single = src_dir.join("hello.txt");
        let deep = nested.join("c.bin");
        fs::write(&single, b"hello vespera zip").unwrap();
        fs::write(&deep, [1u8, 2, 3, 4, 5, 250, 255]).unwrap();

        let zip_path = root.join("out.zip");
        let summary = compress_to_zip(&[single.clone(), src_dir.join("tree")], &zip_path).unwrap();
        assert_eq!(summary.files, 2);
        assert_eq!(summary.output, zip_path);
        assert!(zip_path.is_file());

        let extract_dir = root.join("extracted");
        let extracted = extract_zip(&zip_path, &extract_dir).unwrap();
        assert_eq!(extracted.files, 2);
        assert_eq!(fs::read(extract_dir.join("hello.txt")).unwrap(), b"hello vespera zip");
        assert_eq!(
            fs::read(extract_dir.join("tree").join("a").join("b").join("c.bin")).unwrap(),
            [1u8, 2, 3, 4, 5, 250, 255]
        );
        assert!(extract_dir.join("tree").join("empty").is_dir());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_zip_slip_traversal_entries() {
        let root = test_root("zipslip");
        let malicious_names = [
            "../evil.txt",
            "sub/../../evil.txt",
            "..\\evil.txt",
            "/etc/passwd",
            r"C:\evil.txt",
        ];

        for (idx, bad_name) in malicious_names.iter().enumerate() {
            let zip_path = root.join(format!("bad-{idx}.zip"));
            let out_dir = root.join(format!("out-{idx}"));
            {
                let f = File::create(&zip_path).unwrap();
                let mut w = ZipWriter::new(f);
                let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
                w.start_file(*bad_name, opts).unwrap();
                w.write_all(b"evil").unwrap();
                w.finish().unwrap();
            }

            let err = extract_zip(&zip_path, &out_dir).unwrap_err();
            assert!(!err.is_empty(), "expected traversal error for {bad_name}");
            assert!(!root.join("evil.txt").exists(), "escaped file created for {bad_name}");
            assert!(!out_dir.join("evil.txt").exists(), "evil file created for {bad_name}");
            assert!(!out_dir.join("passwd").exists(), "passwd created for {bad_name}");
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_empty_sources() {
        let root = test_root("empty");
        let zip_path = root.join("empty.zip");
        assert!(compress_to_zip(&[], &zip_path).is_err());
        assert!(!zip_path.exists());
        let _ = fs::remove_dir_all(&root);
    }
}
