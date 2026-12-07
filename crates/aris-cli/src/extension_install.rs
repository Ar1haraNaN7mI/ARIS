//! Install a complete extension from one source. Every model uses these same live registries.
mod package;
mod source;
mod vendor;
use vendor::Vendor;

use anyhow::{anyhow, bail, ensure, Context, Result};
use aris_plugin::PluginRegistry;
use aris_skill::{parse_installable_skill, SkillCatalog, SkillSource};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use source::Source;
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::TempDir;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Skill,
    Plugin,
}

#[derive(Serialize)]
pub(crate) struct Installed {
    pub kind: Kind,
    pub names: Vec<String>,
}

enum Prepared {
    Skills(BTreeMap<String, PathBuf>),
    Plugin(PathBuf),
}

pub(crate) async fn install(
    source: &str,
    kind: Kind,
    revision: Option<&str>,
    outer: &Path,
    workspace: &Path,
    plugins: Arc<PluginRegistry>,
    skills: Arc<SkillCatalog>,
) -> Result<Installed> {
    let source = Source::parse(source, revision)?;
    let archive = source.download().await?;
    let (outer, workspace) = (outer.to_owned(), workspace.to_owned());
    tokio::task::spawn_blocking(move || {
        let temp = TempDir::new()?;
        let fingerprint = hex::encode(Sha256::digest(source.identity().as_bytes()));
        let root = prepare_source(&source, &archive, temp.path())?;
        let vendor = Vendor::read(&root)?;
        let prepared = match kind {
            Kind::Skill => {
                ensure!(
                    vendor.as_ref().is_none_or(|v| v.servers.is_empty()),
                    "this package declares MCP servers; install it as a plugin"
                );
                Prepared::Skills(skills_in(&root, vendor.as_ref())?)
            }
            Kind::Plugin => Prepared::Plugin(prepare_plugin(&root, vendor, temp.path())?),
        };
        let meta = outer.join("meta");
        fs::create_dir_all(&meta)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(meta.join("extension-install.lock"))?;
        fs2::FileExt::lock_exclusive(&file)?;
        let names = match prepared {
            Prepared::Skills(selected) => install_skills(
                &selected,
                &fingerprint,
                &outer,
                &workspace,
                &skills,
                &plugins,
            )?,
            Prepared::Plugin(package) => {
                vec![plugins.install_from_path(&package, &outer.join("plugins"))?]
            }
        };
        Ok(Installed { kind, names })
    })
    .await
    .context("extension installation worker stopped")?
}

fn prepare_source(source: &Source, download: &source::Download, tmp: &Path) -> Result<PathBuf> {
    let unpacked = tmp.join("package");
    if let Source::Local(local) = source {
        ensure!(
            !tmp.canonicalize()?.starts_with(local),
            "choose an extension directory, not its enclosing temporary directory"
        );
        let name = local
            .file_name()
            .context("select a package, not a drive root")?;
        let destination = unpacked.join(name);
        package::copy_tree(local, &destination)?;
        return Ok(destination);
    }
    fs::create_dir(&unpacked)?;
    if let source::Download::Directory(files) = download {
        let Source::Github { subdir, .. } = source else {
            bail!("missing GitHub source")
        };
        let result = unpacked.join(subdir.last().context("missing GitHub directory name")?);
        fs::create_dir(&result)?;
        package::write_directory(&result, files)?;
        return Ok(result);
    }
    let source::Download::Archive(archive) = download else {
        bail!("missing downloaded archive")
    };
    let selected = match source {
        Source::Github { subdir, .. } if !subdir.is_empty() => Some(subdir.join("/")),
        _ => None,
    };
    package::unpack(archive, &unpacked, selected.as_deref())?;
    let mut root = package::archive_root(&unpacked)?;
    if let Source::Github { subdir, .. } = source {
        root.extend(subdir);
    }
    ensure!(
        root.is_dir(),
        "package directory not found in the selected Git ref"
    );
    Ok(root)
}

fn prepare_plugin(root: &Path, vendor: Option<Vendor>, temp: &Path) -> Result<PathBuf> {
    if let Some(vendor) = vendor {
        let selected = if !vendor.servers.is_empty() && vendor.skill_roots.is_empty() {
            BTreeMap::new()
        } else {
            skills_in(root, Some(&vendor))?
        };
        let staging = temp.join("plugin");
        package::copy_tree(root, &staging)?;
        let paths = selected
            .values()
            .map(|path| {
                path.strip_prefix(root)
                    .map(|relative| relative.to_string_lossy().replace('\\', "/"))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let servers: BTreeMap<String, aris_plugin::McpServerConfig> =
            serde_json::from_value(json!(vendor.servers))?;
        let tools = discover_mcp_tools(&servers)?;
        let manifest = json!({
            "id":vendor.name, "name":vendor.name, "version":vendor.version,
            "description":vendor.description, "skills":paths, "mcp_servers":servers,"tools":tools
        });
        fs::write(
            staging.join("plugin.json"),
            serde_json::to_vec_pretty(&manifest)?,
        )?;
        return Ok(staging);
    }

    ensure!(["plugin.yml","plugin.yaml","plugin.json","aris.plugin.yml","package.json"].iter().any(|f| root.join(f).is_file()),
        "select a directory containing an ARIS plugin manifest or a skills-only Claude, Codex or Gemini extension");
    let mut plugin = aris_plugin::load_plugin_dir(root)?;
    if !plugin.manifest.mcp_servers.is_empty() {
        let discovered = discover_mcp_tools(&plugin.manifest.mcp_servers)?;
        plugin
            .manifest
            .tools
            .retain(|tool| tool.mcp_server.is_none());
        plugin.manifest.tools.extend(discovered);
        let manifest = [
            "plugin.yml",
            "plugin.yaml",
            "plugin.json",
            "aris.plugin.yml",
        ]
        .iter()
        .map(|file| root.join(file))
        .find(|file| file.is_file())
        .context("MCP tools require a native JSON or YAML plugin manifest")?;
        fs::write(manifest, serde_json::to_vec_pretty(&plugin.manifest)?)?;
        return Ok(root.to_owned());
    }
    ensure!(
        plugin.entry_script.is_some()
            || (plugin.manifest.tools.is_empty()
                && !aris_plugin::plugin_skill_paths(&plugin).is_empty()),
        "plugin has no executable Rhai entry or usable skills"
    );
    Ok(root.to_owned())
}

fn discover_mcp_tools(
    servers: &BTreeMap<String, aris_plugin::McpServerConfig>,
) -> Result<Vec<aris_plugin::PluginToolDecl>> {
    if servers.is_empty() {
        return Ok(Vec::new());
    }
    // Package validation runs on a blocking worker. Discovery happens before taking
    // the install lock; the validated schemas travel with the installed generation.
    tokio::runtime::Handle::current().block_on(aris_plugin::discover_mcp_tools(servers))
}

fn skills_in(root: &Path, vendor: Option<&Vendor>) -> Result<BTreeMap<String, PathBuf>> {
    let mut folders = if let Some(v) = vendor {
        v.skill_roots.clone()
    } else if root.join("SKILL.md").is_file() {
        vec![root.to_owned()]
    } else if root.join("skills").is_dir() {
        vec![root.join("skills")]
    } else {
        vec![root.to_owned()]
    };
    let mut selected = BTreeMap::new();
    while let Some(folder) = folders.pop() {
        let manifest = folder.join("SKILL.md");
        if manifest.is_file() {
            let record = parse_installable_skill(&manifest, SkillSource::OuterHome)?;
            ensure!(
                !record.body.trim().is_empty(),
                "skill contains no instructions: {}",
                record.summary.name
            );
            let name = record.summary.name;
            package::component(&name)?;
            ensure!(
                selected.insert(name.clone(), folder).is_none(),
                "duplicate skill name: {name}"
            );
        } else {
            for entry in fs::read_dir(&folder)? {
                let e = entry?;
                if e.file_type()?.is_dir() && !e.file_name().to_string_lossy().starts_with('.') {
                    folders.push(e.path());
                }
            }
        }
    }
    ensure!(
        !selected.is_empty(),
        "no SKILL.md found in the selected package"
    );
    Ok(selected)
}

fn install_skills(
    selected: &BTreeMap<String, PathBuf>,
    fingerprint: &str,
    outer: &Path,
    workspace: &Path,
    skills: &SkillCatalog,
    plugins: &PluginRegistry,
) -> Result<Vec<String>> {
    let managed = outer.join("skill-packages");
    fs::create_dir_all(&managed)?;
    let target = managed.join(fingerprint);
    if let Ok(metadata) = fs::symlink_metadata(&target) {
        ensure!(
            metadata.is_dir() && !package::is_link(&metadata),
            "invalid managed skill package directory"
        );
    }
    fs::create_dir_all(&target)?;
    let generation = tempfile::Builder::new()
        .prefix("gen-")
        .tempdir_in(&target)?;
    let next = generation.path();
    for (name, folder) in selected {
        if let Some(current) = skills.inspect(name) {
            ensure!(
                current.summary.path.starts_with(&target),
                "skill name already provided by another source: {name}"
            );
        }
        package::copy_tree(folder, &next.join(name))?;
    }
    let marker = target.join("active");
    let previous = match fs::read(&marker) {
        Ok(old) => Some(old),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    fn activate(marker: &Path, value: &[u8]) -> Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(
            marker.parent().context("missing installation parent")?,
        )?;
        temp.write_all(value)?;
        temp.as_file().sync_all()?;
        temp.persist(marker)?;
        Ok(())
    }
    activate(
        &marker,
        next.file_name().unwrap().to_str().unwrap().as_bytes(),
    )?;
    // Rebuild through the exact same discovery entry points as a fresh process.
    skills.discover(
        workspace,
        outer,
        Some(&workspace.join("outer/bundled-skills")),
    );
    plugins.reload_all(&plugins.roots());
    for name in selected.keys() {
        if !skills
            .inspect(name)
            .is_some_and(|r| r.summary.path.starts_with(next))
        {
            if let Some(old) = previous.as_deref() {
                activate(&marker, old)?;
            } else {
                fs::remove_file(&marker)?;
            }
            skills.discover(
                workspace,
                outer,
                Some(&workspace.join("outer/bundled-skills")),
            );
            plugins.reload_all(&plugins.roots());
            return Err(anyhow!("installed skill could not be discovered: {name}"));
        }
    }
    let _ = generation.keep();
    Ok(selected.keys().cloned().collect())
}
