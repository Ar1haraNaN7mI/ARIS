use anyhow::{bail, ensure, Context, Result};
use std::collections::HashSet;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};

pub(super) const MAX_DOWNLOAD: usize = 128 * 1024 * 1024;
const MAX_EXPANDED: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 65536;

/// Names must resolve identically on Unix and Windows, including archives imported on another OS.
pub(super) fn component(s: &str) -> Result<()> {
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    ensure!(
        !s.is_empty()
            && s != "."
            && s != ".."
            && !s.ends_with(['.', ' '])
            && !device
            && !s
                .chars()
                .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c)),
        "unsafe package path component"
    );
    Ok(())
}

pub(super) fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn split_path(raw: &str) -> Result<PathBuf> {
    ensure!(
        !raw.starts_with('/') && !raw.contains('\\'),
        "unsafe archive path"
    );
    let mut path = PathBuf::new();
    for segment in raw.trim_end_matches('/').split('/') {
        if segment == "." {
            continue;
        }
        component(segment)?;
        path.push(segment);
    }
    ensure!(
        path.components().count() <= 64,
        "too many nested archive directories"
    );
    Ok(path)
}

#[derive(Default)]
struct Budget {
    remaining: u64,
    count: usize,
    files: HashSet<String>,
}
impl Budget {
    fn new() -> Self {
        Self {
            remaining: MAX_EXPANDED,
            ..Self::default()
        }
    }
    fn entry(&mut self) -> Result<()> {
        self.count += 1;
        ensure!(
            self.count <= MAX_ENTRIES,
            "extension package contains too many entries"
        );
        Ok(())
    }
    fn file(&mut self, root: &Path, path: &Path, reader: impl Read, mode: u32) -> Result<()> {
        ensure!(!path.as_os_str().is_empty(), "missing package file name");
        ensure!(
            self.files.insert(path.to_string_lossy().to_lowercase()),
            "duplicate package file: {}",
            path.display()
        );
        let target = root.join(path);
        fs::create_dir_all(target.parent().context("missing package parent")?)?;
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
        let copied = io::copy(&mut reader.take(self.remaining + 1), &mut out)?;
        ensure!(
            copied <= self.remaining,
            "expanded extension package is too large"
        );
        self.remaining -= copied;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if mode & 0o111 != 0 {
                fs::set_permissions(&target, fs::Permissions::from_mode(0o755))?;
            }
        }
        #[cfg(not(unix))]
        let _ = mode;
        Ok(())
    }
}

pub(super) fn unpack(bytes: &[u8], root: &Path, github_subdir: Option<&str>) -> Result<()> {
    let selected = |raw: &str| {
        github_subdir.is_none_or(|prefix| {
            raw.split_once('/').is_some_and(|(_, part)| {
                part.trim_end_matches('/') == prefix
                    || part
                        .strip_prefix(prefix)
                        .is_some_and(|suffix| suffix.starts_with('/'))
            })
        })
    };
    let mut budget = Budget::new();
    if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") {
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes))?;
        ensure!(
            zip.len() <= MAX_ENTRIES,
            "extension archive contains too many entries"
        );
        for index in 0..zip.len() {
            let mut item = zip.by_index(index)?;
            let raw =
                std::str::from_utf8(item.name_raw()).context("package paths must use UTF-8")?;
            if !selected(raw) {
                continue;
            }
            let path = split_path(raw)?;
            let mode = item.unix_mode().unwrap_or(0);
            ensure!(
                matches!(mode & 0o170000, 0 | 0o100000 | 0o040000),
                "package contains a link or special file"
            );
            budget.entry()?;
            if item.is_dir() {
                fs::create_dir_all(root.join(path))?;
            } else {
                ensure!(
                    item.size() <= budget.remaining,
                    "expanded extension package is too large"
                );
                budget.file(root, &path, &mut item, mode)?;
            }
        }
    } else if bytes.starts_with(b"\x1f\x8b") {
        let tar = flate2::read::GzDecoder::new(Cursor::new(bytes));
        // Also bound decompressed headers and padding that do not count toward regular files.
        let mut archive = tar::Archive::new(tar.take(MAX_EXPANDED + 64 * 1024 * 1024));
        for entry in archive.entries()? {
            let mut item = entry?;
            // GitHub tarballs start with a global PAX record containing the commit ID.
            // These records describe the archive and never become files.
            let ty = item.header().entry_type();
            if ty.is_pax_global_extensions() || ty.is_pax_local_extensions() {
                continue;
            }
            let name = item.path_bytes();
            let raw = std::str::from_utf8(&name).context("package paths must use UTF-8")?;
            if !selected(raw) {
                continue;
            }
            let path = split_path(raw)?;
            budget.entry()?;
            if ty.is_dir() {
                fs::create_dir_all(root.join(path))?;
            } else {
                ensure!(ty.is_file(), "package contains a link or special file");
                ensure!(
                    item.size() <= budget.remaining,
                    "expanded extension package is too large"
                );
                let mode = item.header().mode()?;
                budget.file(root, &path, &mut item, mode)?;
            }
        }
    } else {
        bail!("provide a ZIP or .tar.gz package archive, or a GitHub repository directory URL");
    }
    ensure!(!budget.files.is_empty(), "extension archive is empty");
    Ok(())
}

pub(super) fn write_directory(root: &Path, files: &[(PathBuf, Vec<u8>, u32)]) -> Result<()> {
    let mut budget = Budget::new();
    for (path, data, mode) in files {
        budget.entry()?;
        budget.file(root, path, &data[..], *mode)?;
    }
    Ok(())
}

pub(super) fn copy_tree(source: &Path, dest: &Path) -> Result<()> {
    ensure!(
        source.is_dir() && !is_link(&fs::symlink_metadata(source)?),
        "expected a regular package directory"
    );
    fs::create_dir_all(dest)?;
    let mut budget = Budget::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(dir) = pending.pop() {
        ensure!(
            dir.components().count() <= 64,
            "too many nested package directories"
        );
        for entry in fs::read_dir(source.join(&dir))? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_str().context("package paths must use UTF-8")?;
            if name.eq_ignore_ascii_case(".git") {
                continue;
            }
            component(name)?;
            budget.entry()?;
            let relative = dir.join(name);
            let meta = fs::symlink_metadata(entry.path())?;
            ensure!(
                !is_link(&meta),
                "symbolic links are not supported: {}",
                relative.display()
            );
            if meta.is_dir() {
                fs::create_dir_all(dest.join(&relative))?;
                pending.push(relative);
            } else {
                ensure!(meta.is_file(), "special files are not supported");
                ensure!(
                    meta.len() <= budget.remaining,
                    "extension package is too large"
                );
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    meta.permissions().mode()
                };
                #[cfg(not(unix))]
                let mode = 0;
                budget.file(dest, &relative, File::open(entry.path())?, mode)?;
            }
        }
    }
    Ok(())
}

/// GitHub and most release archives include one enclosing repository directory.
pub(super) fn archive_root(root: &Path) -> Result<PathBuf> {
    let entries = fs::read_dir(root)?.collect::<io::Result<Vec<_>>>()?;
    if let [one] = entries.as_slice() {
        if one.file_type()?.is_dir() {
            return Ok(one.path());
        }
    }
    Ok(root.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn unpack_keeps_files_inside_the_package_on_all_platforms() {
        for raw in [
            "../other",
            "a/../other",
            "/root",
            "a\\b",
            "C:/tmp",
            "nested/AUX.txt",
            "a:stream",
            "end.",
        ] {
            assert!(split_path(raw).is_err(), "{raw}");
        }
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("../outside", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"outside").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let temp = tempfile::tempdir().unwrap();
        assert!(unpack(&bytes, temp.path(), None).is_err());
    }

    #[test]
    fn github_global_pax_metadata_is_not_a_package_file() {
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let mut metadata = tar::Header::new_gnu();
        metadata.set_entry_type(tar::EntryType::new(b'g'));
        metadata.set_size(0);
        metadata.set_mode(0o644);
        archive
            .append_data(&mut metadata, "pax_global_header", io::empty())
            .unwrap();
        let mut file = tar::Header::new_gnu();
        file.set_mode(0o644);
        file.set_size(4);
        archive
            .append_data(&mut file, "repo-main/SKILL.md", &b"body"[..])
            .unwrap();
        let bytes = archive.into_inner().unwrap().finish().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        unpack(&bytes, tmp.path(), None).unwrap();
        assert!(tmp.path().join("repo-main/SKILL.md").is_file());
        assert!(!tmp.path().join("pax_global_header").exists());
    }

    #[test]
    fn sparse_archive_ignores_unrelated_links_but_rejects_links_in_the_skill() {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for path in ["repo-main/unrelated/link", "repo-main/skills/unsafe/link"] {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            builder
                .append_link(&mut header, path, "../../../outside")
                .unwrap();
        }
        let mut header = tar::Header::new_gnu();
        header.set_size(4);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "repo-main/skills/valid/SKILL.md", &b"body"[..])
            .unwrap();
        let bytes = builder.into_inner().unwrap().finish().unwrap();
        let temp = tempfile::tempdir().unwrap();
        unpack(&bytes, temp.path(), Some("skills/valid")).unwrap();
        assert!(temp
            .path()
            .join("repo-main/skills/valid/SKILL.md")
            .is_file());
        assert!(!temp.path().join("repo-main/unrelated").exists());
        assert!(unpack(&bytes, temp.path(), Some("skills/unsafe")).is_err());
    }
}
