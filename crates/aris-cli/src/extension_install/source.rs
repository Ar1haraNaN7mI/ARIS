use anyhow::{anyhow, bail, ensure, Context, Result};
use percent_encoding::percent_decode_str;
use reqwest::{redirect, Client, Url};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::package::{component, MAX_DOWNLOAD};

pub(super) enum Download {
    Local,
    Archive(Vec<u8>),
    Directory(Vec<(PathBuf, Vec<u8>, u32)>),
}

pub(super) enum Source {
    Local(PathBuf),
    Github {
        owner: String,
        repo: String,
        revision: String,
        subdir: Vec<String>,
    },
    Archive(Url),
}

impl Source {
    pub(super) fn parse(source: &str, revision: Option<&str>) -> Result<Self> {
        let source = source.trim();
        ensure!(
            !source.is_empty(),
            "enter a GitHub URL, HTTPS package archive, or local directory"
        );
        if !source.contains("://") {
            ensure!(revision.is_none(), "ref applies only to GitHub sources");
            ensure!(
                !source.starts_with("\\\\") && !source.starts_with("//"),
                "network shares and device paths are not supported"
            );
            let path = Path::new(source);
            ensure!(path.is_dir(), "local extension directory does not exist");
            ensure!(
                !super::package::is_link(&std::fs::symlink_metadata(path)?),
                "the package directory must not be a symbolic link"
            );
            return Ok(Self::Local(path.canonicalize()?));
        }
        let mut url = Url::parse(source).context("invalid source URL")?;
        url.set_fragment(None);
        validate_url(&url)?;
        if url.host_str() != Some("github.com") && url.host_str() != Some("www.github.com") {
            ensure!(revision.is_none(), "ref applies only to GitHub sources");
            return Ok(Self::Archive(url));
        }
        let parts = url
            .path_segments()
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .map(|s| percent_decode_str(s).decode_utf8().map(|s| s.into_owned()))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let [owner, repo, tail @ ..] = parts.as_slice() else {
            bail!("expected github.com/owner/repository");
        };
        if matches!(tail,[route,..] if route=="archive")
            || matches!(tail,[route,download,..] if route=="releases" && download=="download")
        {
            ensure!(
                revision.is_none(),
                "a GitHub release archive already identifies its version"
            );
            return Ok(Self::Archive(url));
        }
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        for name in [owner.as_str(), repo] {
            ensure!(
                component(name).is_ok()
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
                "invalid GitHub repository"
            );
        }
        let (branch, subdir) = match tail {
            [] => (revision.unwrap_or("HEAD").to_owned(), vec![]),
            [view, rest @ ..] if matches!(view.as_str(), "tree" | "blob") && !rest.is_empty() => {
                let mut path = rest.to_vec();
                let first = path.remove(0);
                let mut branch = first.clone();
                if let Some(requested) = revision {
                    // A slash in a branch name and a directory separator have the same spelling in a tree URL.
                    let branch_parts: Vec<_> = requested.split('/').collect();
                    if rest.starts_with(
                        &branch_parts
                            .iter()
                            .map(|s| (*s).to_owned())
                            .collect::<Vec<_>>(),
                    ) {
                        path = rest[branch_parts.len()..].to_vec();
                    }
                    branch = requested.to_owned();
                }
                if view == "blob" {
                    let manifest = path.pop().unwrap_or_default();
                    ensure!(
                        matches!(
                            manifest.as_str(),
                            "SKILL.md"
                                | "plugin.json"
                                | "plugin.yml"
                                | "plugin.yaml"
                                | "aris.plugin.yml"
                                | "gemini-extension.json"
                        ),
                        "select a package directory or its manifest"
                    );
                }
                (branch, path)
            }
            _ => bail!("use a GitHub repository or its tree directory URL"),
        };
        ensure!(
            !branch.is_empty()
                && !branch.starts_with('-')
                && branch.split('/').all(|p| component(p).is_ok()),
            "invalid GitHub ref"
        );
        for part in &subdir {
            component(part)?;
        }
        Ok(Self::Github {
            owner: owner.clone(),
            repo: repo.to_owned(),
            revision: branch,
            subdir,
        })
    }

    pub(super) fn identity(&self) -> String {
        match self {
            Self::Local(path) => format!("local:{}", path.display()),
            Self::Github {
                owner,
                repo,
                subdir,
                ..
            } => format!(
                "github:{}/{}/{}",
                owner.to_ascii_lowercase(),
                repo.to_ascii_lowercase(),
                subdir.join("/")
            ),
            Self::Archive(url) => {
                let mut identity = url.clone();
                identity.set_query(None);
                format!("archive:{identity}")
            }
        }
    }

    pub(super) async fn download(&self) -> Result<Download> {
        tokio::time::timeout(Duration::from_secs(180), self.fetch())
            .await
            .context("extension download timed out")?
    }

    async fn fetch(&self) -> Result<Download> {
        let url = match self {
            Self::Local(_) => return Ok(Download::Local),
            Self::Github {
                owner,
                repo,
                revision,
                subdir,
            } => {
                if !subdir.is_empty() {
                    match github_directory(owner, repo, revision, subdir).await {
                        Ok(files) => return Ok(Download::Directory(files)),
                        Err(e)
                            if e.downcast_ref::<reqwest::Error>()
                                .and_then(|err| err.status())
                                .is_some_and(|status| matches!(status.as_u16(), 403 | 429)) => {}
                        Err(e) => return Err(e),
                    }
                }
                let mut url = Url::parse("https://codeload.github.com/")?;
                url.path_segments_mut().expect("HTTPS URL").extend([
                    owner.as_str(),
                    repo.as_str(),
                    "tar.gz",
                    revision.as_str(),
                ]);
                url
            }
            Self::Archive(url) => url.clone(),
        };
        download_bytes(url, MAX_DOWNLOAD)
            .await
            .map(Download::Archive)
    }
}

fn validate_url(url: &Url) -> Result<()> {
    ensure!(
        url.scheme() == "https" && url.has_host(),
        "only public HTTPS sources are supported"
    );
    ensure!(
        url.username().is_empty() && url.password().is_none() && url.fragment().is_none(),
        "use a public HTTPS package URL without an embedded username or password"
    );
    Ok(())
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || a == 10
        || a == 127
        || a >= 224
        || a == 169 && b == 254
        || a == 172 && (16..32).contains(&b)
        || a == 192 && (b == 168 || b == 0 && matches!(c, 0 | 2) || b == 88 && c == 99)
        || a == 100 && (64..128).contains(&b)
        || a == 198 && (matches!(b, 18 | 19) || b == 51 && c == 100)
        || a == 203 && b == 0 && c == 113)
}
fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => ip.to_ipv4_mapped().map_or_else(
            || {
                let s = ip.segments();
                (s[0] & 0xe000) == 0x2000
                    && s[0] != 0x2002
                    && !(s[0] == 0x2001 && (s[1] <= 0x1ff || s[1] == 0xdb8))
                    && ip != Ipv6Addr::LOCALHOST
            },
            public_v4,
        ),
    }
}

async fn download_bytes(mut url: Url, limit: usize) -> Result<Vec<u8>> {
    for _ in 0..=5 {
        validate_url(&url)?;
        let host = url
            .host_str()
            .ok_or_else(|| anyhow!("missing download host"))?
            .trim_matches(['[', ']']);
        let port = url.port_or_known_default().unwrap_or(443);
        let addresses: Vec<_> = tokio::net::lookup_host((host, port))
            .await
            .context("could not resolve extension host")?
            .collect();
        ensure!(
            !addresses.is_empty() && addresses.iter().all(|a| public_ip(a.ip())),
            "the extension host must resolve to public addresses"
        );
        // A fresh no-credentials client pins the validated addresses for this hop, including redirects.
        let client = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(redirect::Policy::none())
            .resolve_to_addrs(host, &addresses)
            .connect_timeout(Duration::from_secs(15))
            .user_agent("ARIS-extension-installer")
            .build()?;
        let mut response = client
            .get(url.clone())
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        if response.status().is_redirection() {
            let next = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|h| h.to_str().ok())
                .context("invalid extension download redirect")?;
            url = url
                .join(next)
                .context("invalid extension download redirect")?;
            continue;
        }
        response
            .error_for_status_ref()
            .map_err(reqwest::Error::without_url)
            .context("could not download the public extension URL or ref")?;
        ensure!(
            response.status().is_success(),
            "unexpected extension download response"
        );
        ensure!(
            response.content_length().unwrap_or(0) <= limit as u64,
            "extension archive is too large"
        );
        let mut data = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            ensure!(
                chunk.len() <= limit - data.len(),
                "extension archive is too large"
            );
            data.extend_from_slice(&chunk);
        }
        return Ok(data);
    }
    bail!("too many extension download redirects")
}

#[derive(Deserialize)]
struct GitTree {
    truncated: bool,
    tree: Vec<GitEntry>,
}
#[derive(Deserialize)]
struct GitEntry {
    path: String,
    mode: String,
    sha: String,
    size: Option<usize>,
}

async fn github_directory(
    owner: &str,
    repo: &str,
    revision: &str,
    subdir: &[String],
) -> Result<Vec<(PathBuf, Vec<u8>, u32)>> {
    let mut listing = Url::parse("https://api.github.com")?;
    let spec = format!("{revision}:{}", subdir.join("/"));
    listing
        .path_segments_mut()
        .unwrap()
        .extend(["repos", owner, repo, "git", "trees", &spec]);
    listing.set_query(Some("recursive=1"));
    let tree: GitTree = serde_json::from_slice(&download_bytes(listing, 16 * 1024 * 1024).await?)?;
    ensure!(
        !tree.truncated && tree.tree.len() <= 65536,
        "GitHub directory listing is incomplete or too large; use a smaller package directory"
    );
    let mut raw = Url::parse("https://raw.githubusercontent.com")?;
    raw.path_segments_mut()
        .unwrap()
        .extend([owner, repo, revision])
        .extend(subdir);
    let mut total = 0usize;
    let mut entries = Vec::new();
    for entry in tree.tree {
        let parts: Vec<_> = entry.path.split('/').collect();
        ensure!(parts.len() <= 64, "too many nested GitHub directories");
        for piece in &parts {
            component(piece)?;
        }
        let mode = match entry.mode.as_str() {
            "040000" => continue,
            "100644" => 0o644,
            "100755" => 0o755,
            _ => bail!(
                "links and submodules are not supported inside the selected GitHub package: {}",
                entry.path
            ),
        };
        let size = entry.size.context("GitHub file size is unavailable")?;
        total = total
            .checked_add(size)
            .context("GitHub package size overflow")?;
        ensure!(
            total <= MAX_DOWNLOAD,
            "selected GitHub package is too large"
        );
        let mut url = raw.clone();
        url.path_segments_mut().unwrap().extend(parts);
        entries.push((entry, url, size, mode));
    }
    ensure!(
        !entries.is_empty(),
        "the selected GitHub directory has no files"
    );
    let mut tasks = tokio::task::JoinSet::new();
    let mut entries = entries.into_iter();
    let mut files = Vec::new();
    loop {
        while tasks.len() < 6 {
            let Some((entry, url, size, mode)) = entries.next() else {
                break;
            };
            tasks.spawn(async move {
                let bytes = download_bytes(url, size).await?;
                let mut hash = Sha1::new();
                hash.update(format!("blob {}\0", bytes.len()).as_bytes());
                hash.update(&bytes);
                ensure!(
                    bytes.len() == size && hex::encode(hash.finalize()) == entry.sha,
                    "file changed while downloading the GitHub package; retry or pin a commit"
                );
                Ok::<_, anyhow::Error>((PathBuf::from(entry.path), bytes, mode))
            });
        }
        match tasks.join_next().await {
            Some(result) => files.push(result.context("GitHub file download stopped")??),
            None => break,
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_ref_and_manifest_links_select_the_same_source() {
        let tree = Source::parse(
            "https://github.com/acme/tools/tree/release/v2/skills/report",
            Some("release/v2"),
        )
        .unwrap();
        let blob = Source::parse(
            "https://github.com/acme/tools/blob/main/skills/report/SKILL.md",
            None,
        )
        .unwrap();
        assert_eq!(tree.identity(), blob.identity());
        let Source::Github {
            revision, subdir, ..
        } = tree
        else {
            panic!("expected GitHub source")
        };
        assert_eq!(revision, "release/v2");
        assert_eq!(subdir, ["skills", "report"]);
    }

    #[test]
    fn public_downloads_do_not_use_private_networks_or_persist_signed_queries() {
        for source in [
            "http://example.org/archive.zip",
            "https://user:password@example.org/a.zip",
            "file:///tmp/archive",
            "ssh://host/repo",
        ] {
            assert!(Source::parse(source, None).is_err());
        }
        let release = Source::parse(
            "https://github.com/acme/tools/releases/download/v1/tools.zip?sig=test",
            None,
        )
        .unwrap();
        assert!(matches!(release, Source::Archive(_)));
        assert!(!release.identity().contains("sig="));
        for addr in [
            "127.0.0.1",
            "10.0.0.2",
            "169.254.169.254",
            "::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!public_ip(addr.parse().unwrap()));
        }
    }
}
