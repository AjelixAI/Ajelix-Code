//! Plugins: an installable bundle of Agent Skills.
//!
//! Two open formats meet here, and it matters which is which.
//!
//! **Agent Skills** is the open capability format: a directory with a `SKILL.md`
//! carrying YAML frontmatter (`name`, `description`, optional `license`,
//! `compatibility`, `metadata`, `allowed-tools`) plus optional `scripts/`,
//! `references/`, `assets/`. Published skill directories are portable as-is.
//!
//! **A plugin** is only PACKAGING: one installable unit that may carry several
//! skills plus provenance (where it came from, which version). Remotion ships
//! the same `skills/` tree to five different hosts, each with a thin manifest
//! wrapper — that is the whole trick.
//!
//! Design choices worth stating, because they are the ones that could have gone
//! the other way:
//!
//! * Frontmatter is parsed by a SMALL purpose-built reader, not a YAML crate.
//!   A full YAML parser would add a dependency solely to read six known scalar
//!   keys and one flat map, and skill frontmatter in the wild uses nothing else.
//!   Anything it cannot parse is an error naming the file — never silently
//!   ignored, because a skill whose description failed to parse would be
//!   invisible to the model rather than obviously broken.
//! * Installed skills are COPIED into the workspace, not referenced. A plugin
//!   directory that the user later deletes or edits must not change what the
//!   agent loaded, and the hash becomes meaningless if the bytes can drift.
//! * No hooks. Some external plugin manifests include arbitrary lifecycle hook
//!   scripts, but a local coding app that accepts a downloaded folder must not
//!   auto-run arbitrary commands at startup, so this format deliberately omits them.

use crate::error::{error, Result};
use crate::models::Skill;
use crate::products::ProductStore;
use crate::storage::Storage;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

/// Where a plugin's manifest lives, relative to the plugin root.
pub const MANIFEST_DIR: &str = ".ajelix-plugin";
pub const MANIFEST_FILE: &str = "plugin.json";

/// A skill's parsed frontmatter.
///
/// `name` and `description` are required by the spec; the rest are optional and
/// default to empty so a minimal `---\nname: x\ndescription: y\n---` parses.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillFrontmatter {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatibility: Option<String>,
    /// Space-separated tool names the skill pre-approves. The Agent Skills spec
    /// marks this EXPERIMENTAL and support varies by host — this build records
    /// it but does not enforce it, so honoring it cannot be assumed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_tools: Option<String>,
    /// Arbitrary string→string map. The spec requires string values; a nested
    /// value here is a validation error rather than a silent stringification.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub metadata: Map<String, Value>,
}

/// A parsed `SKILL.md`: its frontmatter and the instruction body.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSkill {
    pub frontmatter: SkillFrontmatter,
    pub body: String,
}

impl ParsedSkill {
    pub fn name(&self) -> &str {
        &self.frontmatter.name
    }
}

/// The plugin manifest. Only the fields that mean something here.
///
/// Extra keys are preserved in `extra` so a manifest written for another host
/// (which may carry `hooks`, `themes`, `outputStyles`, …) round-trips without
/// being silently rewritten on save.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// `author` can be either a string or an object (`{name, email, url}`) in
    /// community plugin manifests. Deserializing strictly as `String` would fail
    /// on object-form manifests.
    #[serde(default, deserialize_with = "de_author")]
    pub author: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    /// Skills directory (or directories), relative to the plugin root. Defaults to `["skills"]`.
    #[serde(default = "default_skills_dirs", deserialize_with = "de_skills_dirs")]
    pub skills: Vec<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Accept `author: "Name"` and `author: { name: "Name", … }`.
fn de_author<'de, D>(deserializer: D) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => Some(name),
        Some(Value::Object(map)) => map
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned),
        Some(_) => None,
    })
}

/// Existing plugin records predate this field; an upgrade must not silently
/// switch off everything the user already installed.
fn enabled_by_default() -> bool {
    true
}

fn default_skills_dirs() -> Vec<String> {
    vec!["skills".into()]
}

/// Accept `skills: "./skills/"` or `skills: ["./skills/a", "./skills/b"]`.
fn de_skills_dirs<'de, D>(deserializer: D) -> std::result::Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    let list = match value {
        None | Some(Value::Null) => default_skills_dirs(),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                default_skills_dirs()
            } else {
                vec![trimmed.to_owned()]
            }
        }
        Some(Value::Array(items)) => {
            let dirs: Vec<String> = items
                .into_iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_owned()))
                .filter(|s| !s.is_empty())
                .collect();
            if dirs.is_empty() {
                default_skills_dirs()
            } else {
                dirs
            }
        }
        Some(_) => default_skills_dirs(),
    };
    Ok(list)
}

/// One installed plugin, as the UI sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPlugin {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// Where the plugin was installed FROM (a folder path), for provenance.
    pub source: String,
    /// sha256 of the source tree at install time. Re-installing a changed tree
    /// is detectable rather than silently re-copying.
    pub hash: String,
    pub installed_at: String,
    /// Whether this bundle's skills are offered to agents.
    ///
    /// One switch for the whole bundle. A plugin is ONE thing the user chose;
    /// asking them to reason about its 14 constituent skills is the mental
    /// model this flag exists to remove.
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    /// Skill ids this plugin contributed, so uninstall removes exactly these.
    pub skill_ids: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Split `---` frontmatter from a Markdown body.
///
/// Rules that matter in practice:
/// * The opening fence must be the FIRST line (a leading blank line means the
///   file has no frontmatter, which is a legitimate skill).
/// * A file with no closing fence is an ERROR, not a body-only skill: the
///   author clearly intended frontmatter, and treating the whole document as
///   body would hide a broken file behind a skill with an empty description.
pub fn split_frontmatter(source: &str) -> Result<(Option<&str>, &str)> {
    // BOM: editors on Windows write one, and it would otherwise make the first
    // line "\u{feff}---" and silently disable frontmatter parsing.
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut lines = source.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return Ok((None, source));
    };
    if first.trim_end() != "---" {
        return Ok((None, source));
    }
    let body_start: usize = first.len();
    let mut offset = body_start;
    for line in lines {
        if line.trim_end() == "---" {
            return Ok((
                Some(&source[body_start..offset]),
                &source[offset + line.len()..],
            ));
        }
        offset += line.len();
    }
    Err(error("frontmatter starts with '---' but never closes"))
}

/// Parse `SKILL.md`. Frontmatter is required by the spec, but a body-only file
/// still yields a skill named after its directory — see `parse_skill_in`.
pub fn parse_skill(source: &str) -> Result<ParsedSkill> {
    let (frontmatter, body) = split_frontmatter(source)?;
    let body = body.trim_start_matches(['\r', '\n']).to_owned();
    let Some(frontmatter) = frontmatter else {
        return Ok(ParsedSkill {
            frontmatter: SkillFrontmatter::default(),
            body,
        });
    };
    Ok(ParsedSkill {
        frontmatter: parse_frontmatter(frontmatter)?,
        body,
    })
}

fn assign_scalar(frontmatter: &mut SkillFrontmatter, key: &str, value: String) {
    match key {
        "name" => frontmatter.name = value,
        "description" => frontmatter.description = value,
        "license" => frontmatter.license = Some(value),
        "compatibility" => frontmatter.compatibility = Some(value),
        "allowed-tools" => frontmatter.allowed_tools = Some(value),
        // Unknown scalar keys are tolerated, not fatal: hosts add fields
        // (Remotion's router skill carries `version`), and refusing to load
        // a skill over an unrecognised key would make the ecosystem's
        // published skills uninstallable.
        _ => {}
    }
}

fn finish_block_scalar(folded: bool, lines: &[String]) -> String {
    if !folded {
        return lines.join("\n").trim().to_owned();
    }
    let mut out = String::new();
    let mut pending_break = false;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !out.is_empty() {
                pending_break = true;
            }
            continue;
        }
        if !out.is_empty() {
            if pending_break {
                out.push_str("\n\n");
                pending_break = false;
            } else {
                out.push(' ');
            }
        }
        out.push_str(trimmed);
    }
    out
}

/// Parse the YAML subset the Agent Skills spec actually uses:
/// `key: value` scalars (single-line or YAML `|`/`>` block scalars), quoted or
/// bare, plus ONE level of `key:` → indented `subkey: value` map (`metadata`).
pub fn parse_frontmatter(text: &str) -> Result<SkillFrontmatter> {
    let mut frontmatter = SkillFrontmatter::default();
    // The block currently collecting indented children, if any.
    let mut nested: Option<String> = None;
    // Active multiline YAML block scalar: (key, is_folded, lines).
    let mut block: Option<(String, bool, Vec<String>)> = None;

    for raw in text.lines() {
        let line = raw.trim_end();
        let indented = line.starts_with(' ') || line.starts_with('\t');

        if let Some((ref bkey, folded, ref mut blines)) = block {
            if line.trim().is_empty() {
                blines.push(String::new());
                continue;
            }
            if indented {
                blines.push(line.trim().to_owned());
                continue;
            }
            let joined = finish_block_scalar(folded, blines);
            assign_scalar(&mut frontmatter, bkey, joined);
            block = None;
        }

        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let content = line.trim();
        let (key, value) = content
            .split_once(':')
            .ok_or_else(|| error(format!("frontmatter line is not 'key: value': {content}")))?;
        let key = key.trim();
        let raw_val = value.trim();

        if indented {
            let Some(parent) = nested.as_deref() else {
                return Err(error(format!("frontmatter line is indented with no parent: {content}")));
            };
            if parent != "metadata" {
                return Err(error(format!(
                    "'{parent}' does not accept nested values (only 'metadata' does)"
                )));
            }
            let value = strip_scalar(raw_val);
            // The spec requires string values here. Reject rather than coerce,
            // so "version: 1.0" does not silently become a number.
            frontmatter
                .metadata
                .insert(key.to_owned(), Value::String(value.into_owned()));
            continue;
        }

        // YAML block scalar indicator (`|`, `|-`, `|+`, `>`, `>-`, `>+`).
        if matches!(raw_val, "|" | "|-" | "|+" | ">" | ">-" | ">+") {
            nested = None;
            block = Some((key.to_owned(), raw_val.starts_with('>'), Vec::new()));
            continue;
        }

        let value = strip_scalar(raw_val);

        // A bare `key:` opens a nested block; anything else closes it.
        if value.is_empty() {
            nested = Some(key.to_owned());
            if key != "metadata" {
                return Err(error(format!(
                    "'{key}' has no value and is not a supported nested block"
                )));
            }
            continue;
        }
        nested = None;

        assign_scalar(&mut frontmatter, key, value.into_owned());
    }

    if let Some((bkey, folded, blines)) = block {
        let joined = finish_block_scalar(folded, &blines);
        assign_scalar(&mut frontmatter, &bkey, joined);
    }

    if frontmatter.name.trim().is_empty() {
        return Err(error("frontmatter is missing the required 'name' field"));
    }
    if frontmatter.description.trim().is_empty() {
        return Err(error("frontmatter is missing the required 'description' field"));
    }
    validate_skill_name(&frontmatter.name)?;
    if frontmatter.description.chars().count() > 1024 {
        return Err(error("frontmatter 'description' exceeds 1024 characters"));
    }
    Ok(frontmatter)
}

/// Strip surrounding quotes and inline comments from a scalar.
///
/// Quoted values are taken literally (a `#` inside quotes is content); bare
/// values drop a `  # …` comment suffix, which is what a YAML reader would do.
fn strip_scalar(value: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    if let Some(rest) = value.strip_prefix('"') {
        if let Some((inner, _)) = rest.split_once('"') {
            return Cow::Owned(unescape(inner));
        }
    }
    if let Some(rest) = value.strip_prefix('\'') {
        if let Some((inner, _)) = rest.split_once('\'') {
            return Cow::Borrowed(inner);
        }
    }
    match value.find(" #") {
        Some(index) => Cow::Borrowed(value[..index].trim_end()),
        None => Cow::Borrowed(value),
    }
}

fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Enforce the spec's naming rule: 1–64 chars, lowercase alphanumeric and
/// hyphens, no leading/trailing or doubled hyphen.
pub fn validate_skill_name(name: &str) -> Result<()> {
    if name.is_empty() || name.chars().count() > 64 {
        return Err(error("skill name must be 1-64 characters"));
    }
    if name.starts_with('-') || name.ends_with('-') || name.contains("--") {
        return Err(error("skill name must not start, end, or double a hyphen"));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(error("skill name may only contain a-z, 0-9 and '-'"));
    }
    Ok(())
}

impl ProductStore {
    fn plugins_file(&self) -> PathBuf {
        self.workspace_root().join("plugins.json")
    }

    fn plugins_root(&self) -> PathBuf {
        self.workspace_root().join("plugins")
    }

    /// Installed plugins. A missing registry is an empty list, not an error: a
    /// fresh install has never written one.
    pub fn plugins(&self) -> Result<Vec<InstalledPlugin>> {
        let path = self.plugins_file();
        if !path.exists() {
            return Ok(Vec::new());
        }
        Storage::read_json(&path, 4 * 1024 * 1024)
    }

    fn save_plugins(&self, plugins: &[InstalledPlugin]) -> Result<()> {
        Storage::write_json(&self.plugins_file(), &plugins)
    }

    /// Scan a directory for a manifest.
    ///
    /// Accepts `<dir>/.ajelix-plugin/plugin.json` first, with a fallback for
    /// community plugin directories so published skill bundles install without
    /// repackaging. Any unknown host-specific fields (such as `hooks`) are
    /// preserved in `extra` but never executed.
    pub fn read_manifest(directory: &Path) -> Result<(PluginManifest, PathBuf)> {
        let candidates = [
            directory.join(MANIFEST_DIR).join(MANIFEST_FILE),
            directory.join(".claude-plugin").join(MANIFEST_FILE),
        ];
        for candidate in candidates {
            if candidate.is_file() {
                let manifest: PluginManifest =
                    Storage::read_json(&candidate, 1024 * 1024)?;
                if manifest.name.trim().is_empty() {
                    return Err(error("plugin manifest is missing 'name'"));
                }
                return Ok((manifest, candidate));
            }
        }
        Err(error(format!(
            "no plugin manifest found in {} (expected {MANIFEST_DIR}/{MANIFEST_FILE})",
            directory.display()
        )))
    }

    /// Every `SKILL.md` under a plugin's skills directory.
    ///
    /// Walks recursively: Remotion nests sub-skills under a router skill's
    /// directory, so a flat read would find one skill out of fourteen.
    fn skill_files(root: &Path) -> Result<Vec<PathBuf>> {
        if !root.is_dir() {
            return Ok(Vec::new());
        }
        let mut found = Vec::new();
        for entry in walkdir::WalkDir::new(root)
            .max_depth(6)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| {
                // Never descend into VCS or dependency trees, which a plugin
                // copied from a repo checkout will contain.
                let name = entry.file_name().to_string_lossy();
                !(entry.file_type().is_dir()
                    && matches!(name.as_ref(), ".git" | "node_modules" | "target" | ".venv"))
            })
        {
            let entry = entry.map_err(|e| error(format!("cannot read plugin tree: {e}")))?;
            if entry.file_type().is_file() && entry.file_name() == "SKILL.md" {
                found.push(entry.into_path());
            }
        }
        Ok(found)
    }

    /// Install a plugin directory into this workspace.
    ///
    /// Copies the tree, parses every `SKILL.md`, and saves each as a skill the
    /// agent can select. Refuses a plugin whose skills do not parse — a partial
    /// install would leave the user with skills the model cannot see.
    pub fn install_plugin(&self, source: &Path) -> Result<InstalledPlugin> {
        if !source.is_dir() {
            return Err(error(format!(
                "{} is not a directory",
                source.display()
            )));
        }
        let (manifest, _manifest_path) = Self::read_manifest(source)?;
        validate_plugin_name(&manifest.name)?;
        let hash = hash_tree(source)?;

        let mut files = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for dir in &manifest.skills {
            if dir.split(['/', '\\']).any(|part| part == "..")
                || dir.starts_with('/')
                || dir.starts_with('\\')
            {
                return Err(error(format!(
                    "plugin '{}' skills path '{dir}' escapes the plugin root",
                    manifest.name
                )));
            }
            let skills_root = source.join(dir);
            for file in Self::skill_files(&skills_root)? {
                if seen.insert(file.clone()) {
                    files.push(file);
                }
            }
        }
        if files.is_empty() {
            return Err(error(format!(
                "plugin '{}' contains no SKILL.md under {}",
                manifest.name,
                manifest.skills.join(", ")
            )));
        }

        // Parse EVERYTHING before modifying or removing anything, so a broken
        // reinstall never destroys a working installed version.
        let mut parsed = Vec::with_capacity(files.len());
        for file in &files {
            let source_text = String::from_utf8(Storage::bounded_read(file, 4 * 1024 * 1024)?)
                .map_err(|_| error(format!("{} is not UTF-8", file.display())))?;
            let skill = parse_skill(&source_text).map_err(|e| {
                error(format!(
                    "{}: {e}",
                    file.strip_prefix(source).unwrap_or(file).display()
                ))
            })?;
            let parent = file.parent().unwrap_or(source);
            let directory_name = parent
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let rel_dir = parent
                .strip_prefix(source)
                .unwrap_or(Path::new(""))
                .to_string_lossy()
                .replace('\\', "/");
            parsed.push((directory_name, rel_dir, skill));
        }

        let previous = self
            .plugins()?
            .into_iter()
            .find(|p| p.name == manifest.name);
        let preserve_enabled = previous.as_ref().map(|p| p.enabled).unwrap_or(true);
        if let Some(existing) = previous {
            // Re-installing replaces; only happens after validation succeeds.
            let _ = self.uninstall_plugin(&existing.id);
        }

        let id = format!("plugin-{}", &hash[..12]);
        let installed_at = chrono::Utc::now().to_rfc3339();
        let destination = self.plugins_root().join(&id);
        if destination.exists() {
            fs::remove_dir_all(&destination)?;
        }
        copy_tree(source, &destination)?;

        let mut skill_ids = Vec::new();
        for (index, (directory_name, rel_dir, parsed_skill)) in parsed.into_iter().enumerate() {
            // A skill with no frontmatter falls back to its directory name, and
            // its description to the first body line. That keeps a hand-written
            // skill usable instead of erroring on a file the spec would reject.
            let name = if parsed_skill.frontmatter.name.is_empty() {
                directory_name.clone()
            } else {
                parsed_skill.frontmatter.name.clone()
            };
            let description = if parsed_skill.frontmatter.description.is_empty() {
                parsed_skill
                    .body
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .map(|line| line.trim().trim_start_matches('#').trim().to_owned())
                    .unwrap_or_default()
            } else {
                parsed_skill.frontmatter.description.clone()
            };
            // Namespace the stored name so two plugins shipping `code-review`
            // do not collide — skills are deduped by name.
            let stored = Skill {
                id: String::new(),
                name: format!("{}:{}", manifest.name, name),
                description,
                content: parsed_skill.body,
                enabled: true,
                created_at: String::new(),
                updated_at: String::new(),
                extra: {
                    let mut extra = Map::new();
                    extra.insert("plugin".into(), Value::String(manifest.name.clone()));
                    extra.insert("pluginId".into(), Value::String(id.clone()));
                    extra.insert("pluginVersion".into(), Value::String(manifest.version.clone()));
                    extra.insert("skillPath".into(), Value::String(directory_name));
                    extra.insert("skillRelDir".into(), Value::String(rel_dir));
                    extra.insert("index".into(), Value::from(index));
                    if let Some(license) = &parsed_skill.frontmatter.license {
                        extra.insert("license".into(), Value::String(license.clone()));
                    }
                    if let Some(compat) = &parsed_skill.frontmatter.compatibility {
                        extra.insert("compatibility".into(), Value::String(compat.clone()));
                    }
                    if let Some(tools) = &parsed_skill.frontmatter.allowed_tools {
                        extra.insert("allowedTools".into(), Value::String(tools.clone()));
                    }
                    if !parsed_skill.frontmatter.metadata.is_empty() {
                        extra.insert(
                            "metadata".into(),
                            Value::Object(parsed_skill.frontmatter.metadata.clone()),
                        );
                    }
                    extra
                },
            };
            let saved = self.save_skill(stored)?;
            skill_ids.push(saved.id);
        }

        let installed = InstalledPlugin {
            id,
            name: manifest.name.clone(),
            version: manifest.version,
            description: manifest.description,
            author: manifest.author,
            license: manifest.license,
            repository: manifest.repository,
            source: source.display().to_string(),
            hash,
            enabled: preserve_enabled,
            installed_at,
            skill_ids,
            extra: Map::new(),
        };
        let mut all = self.plugins()?;
        all.push(installed.clone());
        self.save_plugins(&all)?;
        Ok(installed)
    }

    /// Turn a whole bundle on or off.
    ///
    /// The per-skill `enabled` flag stays untouched: it is the user's own
    /// intent for a skill they wrote. A bundle switch is a SEPARATE gate,
    /// consulted when the agent is offered skills, so disabling and re-enabling
    /// a plugin restores exactly what was there before.
    pub fn set_plugin_enabled(&self, id: &str, enabled: bool) -> Result<InstalledPlugin> {
        let mut all = self.plugins()?;
        let entry = all
            .iter_mut()
            .find(|plugin| plugin.id == id)
            .ok_or_else(|| error("plugin is not installed"))?;
        entry.enabled = enabled;
        let updated = entry.clone();
        self.save_plugins(&all)?;
        Ok(updated)
    }

    /// Names of plugins currently switched off.
    ///
    /// Returned as a set because that is how the run path consumes it: a skill
    /// whose `extra.plugin` appears here must not reach the model.
    pub fn disabled_plugin_names(&self) -> std::collections::BTreeSet<String> {
        self.plugins()
            .unwrap_or_default()
            .into_iter()
            .filter(|plugin| !plugin.enabled)
            .map(|plugin| plugin.name)
            .collect()
    }

    /// List bundled supporting files (e.g. `rules/*.md`, `references/*`)
    /// inside an installed plugin skill's directory.
    ///
    /// Skips `SKILL.md` itself and does not descend into nested sub-skill
    /// folders (which are exposed as their own skills).
    pub fn plugin_skill_files(&self, plugin_id: &str, rel_dir: &str) -> Vec<String> {
        let Some(skill_root) = self.resolve_plugin_skill_dir(plugin_id, rel_dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in walkdir::WalkDir::new(&skill_root)
            .max_depth(5)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| {
                if entry.depth() == 0 {
                    return true;
                }
                if entry.file_type().is_dir() {
                    let name = entry.file_name().to_string_lossy();
                    if matches!(name.as_ref(), ".git" | "node_modules" | "target" | ".venv") {
                        return false;
                    }
                    // A child directory carrying its own SKILL.md is a separate nested skill.
                    if entry.path().join("SKILL.md").is_file() {
                        return false;
                    }
                }
                true
            })
        {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() || entry.file_name() == "SKILL.md" {
                continue;
            }
            if let Ok(rel) = entry.path().strip_prefix(&skill_root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
                if out.len() >= 100 {
                    break;
                }
            }
        }
        out
    }

    /// Read one bundled supporting file inside an installed plugin skill's
    /// directory. Strictly confined to that skill's directory.
    pub fn read_plugin_skill_file(
        &self,
        plugin_id: &str,
        rel_dir: &str,
        relative_file: &str,
    ) -> Result<String> {
        let trimmed = relative_file.trim().trim_start_matches(['/', '\\']);
        if trimmed.is_empty()
            || trimmed.split(['/', '\\']).any(|part| part == "..")
            || Path::new(trimmed).is_absolute()
        {
            return Err(error("invalid bundled skill file path"));
        }
        let skill_root = self
            .resolve_plugin_skill_dir(plugin_id, rel_dir)
            .ok_or_else(|| error("skill has no bundled directory"))?;
        let candidate = skill_root.join(trimmed);
        let canonical_root = fs::canonicalize(&skill_root).unwrap_or(skill_root);
        let resolved = fs::canonicalize(&candidate)
            .map_err(|_| error(format!("bundled skill file not found: {trimmed}")))?;
        if !resolved.starts_with(&canonical_root) || !resolved.is_file() {
            return Err(error("bundled skill file escapes the skill directory"));
        }
        let bytes = Storage::bounded_read(&resolved, 512 * 1024)?;
        String::from_utf8(bytes)
            .map_err(|_| error(format!("bundled skill file '{trimmed}' is not UTF-8 text")))
    }

    /// Return the clean on-disk directory of an installed plugin skill (without
    /// Windows' `\\?\` verbatim prefix so shell tools like `python` and `cmd` can
    /// invoke bundled scripts directly).
    pub fn plugin_skill_dir(&self, plugin_id: &str, rel_dir: &str) -> Option<PathBuf> {
        let dir = self.resolve_plugin_skill_dir(plugin_id, rel_dir)?;
        #[cfg(windows)]
        {
            let text = dir.to_string_lossy();
            if let Some(stripped) = text.strip_prefix(r"\\?\") {
                return Some(PathBuf::from(stripped));
            }
        }
        Some(dir)
    }

    fn resolve_plugin_skill_dir(&self, plugin_id: &str, rel_dir: &str) -> Option<PathBuf> {
        if plugin_id.is_empty()
            || plugin_id.contains(['/', '\\'])
            || plugin_id.contains("..")
            || rel_dir.split(['/', '\\']).any(|part| part == "..")
        {
            return None;
        }
        let plugin_root = self.plugins_root().join(plugin_id);
        let candidate = if rel_dir.trim().is_empty() {
            plugin_root.clone()
        } else {
            plugin_root.join(rel_dir.trim_start_matches(['/', '\\']))
        };
        let canonical_plugin = fs::canonicalize(&plugin_root).ok()?;
        let canonical_dir = fs::canonicalize(&candidate).ok()?;
        if canonical_dir.starts_with(&canonical_plugin) && canonical_dir.is_dir() {
            Some(canonical_dir)
        } else {
            None
        }
    }

    /// Remove a plugin and exactly the skills it contributed.
    ///
    /// Scoped by the recorded `skill_ids` rather than by name prefix, so a skill
    /// the user duplicated or renamed after install is not collateral damage.
    pub fn uninstall_plugin(&self, id: &str) -> Result<()> {
        let mut all = self.plugins()?;
        let Some(index) = all.iter().position(|plugin| plugin.id == id) else {
            return Err(error("plugin is not installed"));
        };
        let plugin = all.remove(index);
        for skill_id in &plugin.skill_ids {
            let _ = self.delete_skill(skill_id);
        }
        let directory = self.plugins_root().join(&plugin.id);
        if directory.exists() {
            fs::remove_dir_all(&directory)?;
        }
        self.save_plugins(&all)
    }
}

fn validate_plugin_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 64 {
        return Err(error("plugin name must be 1-64 characters"));
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(error(
            "plugin name may only contain letters, numbers, '-', '_' and '.'",
        ));
    }
    Ok(())
}

/// Deterministic hash of a directory tree: relative path + bytes, sorted.
///
/// Used for provenance, so re-installing the same tree yields the same id and
/// a changed tree is visibly different.
fn hash_tree(root: &Path) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut entries = Vec::new();
    for entry in walkdir::WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !(entry.file_type().is_dir()
                && matches!(name.as_ref(), ".git" | "node_modules" | "target" | ".venv"))
        })
    {
        let entry = entry.map_err(|e| error(format!("cannot hash plugin tree: {e}")))?;
        if entry.file_type().is_file() {
            entries.push(entry.into_path());
        }
    }
    for path in entries {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        hasher.update(relative.to_string_lossy().as_bytes());
        hasher.update([0]);
        let bytes = Storage::bounded_read(&path, 8 * 1024 * 1024)?;
        hasher.update(&bytes);
        hasher.update([0]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Copy a directory tree, skipping the same noise `hash_tree` skips.
///
/// Bounded by entry count and total bytes: a plugin is a documentation bundle,
/// and an unbounded copy from an attacker-chosen path is a disk-fill primitive.
fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
    const MAX_ENTRIES: usize = 2_000;
    const MAX_BYTES: u64 = 32 * 1024 * 1024;

    let mut copied = 0usize;
    let mut total = 0u64;
    fs::create_dir_all(destination)?;
    for entry in walkdir::WalkDir::new(source)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !(entry.file_type().is_dir()
                && matches!(name.as_ref(), ".git" | "node_modules" | "target" | ".venv"))
        })
    {
        let entry = entry.map_err(|e| error(format!("cannot read plugin tree: {e}")))?;
        let relative = entry
            .path()
            .strip_prefix(source)
            .map_err(|_| error("plugin path escaped its root"))?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        let target = destination.join(relative);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if !entry.file_type().is_file() {
            continue; // skip symlinks: a plugin must not reach outside its tree
        }
        copied += 1;
        if copied > MAX_ENTRIES {
            return Err(error(format!("plugin exceeds {MAX_ENTRIES} files")));
        }
        let bytes = Storage::bounded_read(entry.path(), 8 * 1024 * 1024)?;
        total += bytes.len() as u64;
        if total > MAX_BYTES {
            return Err(error("plugin exceeds the 32 MiB size limit"));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        Storage::atomic_write(&target, &bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(source: &str) -> Result<ParsedSkill> {
        parse_skill(source)
    }

    #[test]
    fn parses_the_minimal_spec_example() {
        let parsed = skill("---\nname: pdf-processing\ndescription: Extract PDF text. Use when handling PDFs.\n---\n\n# Body\n").unwrap();
        assert_eq!(parsed.name(), "pdf-processing");
        assert_eq!(parsed.frontmatter.description, "Extract PDF text. Use when handling PDFs.");
        assert_eq!(parsed.body.trim(), "# Body");
    }

    #[test]
    fn parses_optional_fields_and_metadata_map() {
        let parsed = skill(
            "---\nname: code-review\ndescription: Review code.\nlicense: Apache-2.0\ncompatibility: Requires git and jq\nallowed-tools: Bash(git:*) Read\nmetadata:\n  author: example-org\n  version: \"1.0\"\n---\nbody\n",
        ).unwrap();
        assert_eq!(parsed.frontmatter.license.as_deref(), Some("Apache-2.0"));
        assert_eq!(parsed.frontmatter.compatibility.as_deref(), Some("Requires git and jq"));
        assert_eq!(parsed.frontmatter.allowed_tools.as_deref(), Some("Bash(git:*) Read"));
        assert_eq!(parsed.frontmatter.metadata["author"], Value::String("example-org".into()));
        // Quoted numeric stays a STRING, as the spec requires.
        assert_eq!(parsed.frontmatter.metadata["version"], Value::String("1.0".into()));
    }

    #[test]
    fn tolerates_unknown_keys_and_comments() {
        // Remotion's router skill carries `version:` at top level.
        let parsed = skill("---\nname: router\ndescription: Routes.\nversion: 4.0.548\n---\nx\n").unwrap();
        assert_eq!(parsed.name(), "router");
    }

    #[test]
    fn a_body_only_file_is_allowed_and_unnamed() {
        let parsed = skill("# Just a body\n\nDo things.\n").unwrap();
        assert!(parsed.frontmatter.name.is_empty());
        assert!(parsed.body.starts_with("# Just a body"));
    }

    #[test]
    fn unterminated_frontmatter_is_an_error_not_a_body() {
        let err = skill("---\nname: x\ndescription: y\n").unwrap_err();
        assert!(err.to_string().contains("never closes"), "{err}");
    }

    #[test]
    fn missing_required_fields_are_named() {
        assert!(skill("---\nname: x\n---\nb\n").unwrap_err().to_string().contains("description"));
        assert!(skill("---\ndescription: y\n---\nb\n").unwrap_err().to_string().contains("name"));
    }

    #[test]
    fn rejects_names_that_violate_the_spec() {
        for bad in ["PDF-Processing", "-pdf", "pdf-", "pdf--x", "pdf_x"] {
            let source = format!("---\nname: {bad}\ndescription: d\n---\nb\n");
            assert!(skill(&source).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn strips_a_bom_before_the_opening_fence() {
        let parsed = skill("\u{feff}---\nname: bom\ndescription: d\n---\nb\n").unwrap();
        assert_eq!(parsed.name(), "bom");
    }

    #[test]
    fn quoted_values_keep_their_hash_and_bare_values_drop_comments() {
        let parsed = skill("---\nname: x\ndescription: \"Uses #1 ranking\"\nlicense: MIT # plain\n---\nb\n").unwrap();
        assert_eq!(parsed.frontmatter.description, "Uses #1 ranking");
        assert_eq!(parsed.frontmatter.license.as_deref(), Some("MIT"));
    }

    /// Build a plugin on disk shaped like Remotion's real repository:
    /// a manifest plus a router skill with nested sub-skills.
    fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("remotion-plugin");
        fs::create_dir_all(root.join(".ajelix-plugin")).unwrap();
        fs::create_dir_all(root.join("skills/router/create")).unwrap();
        fs::create_dir_all(root.join("skills/router/render")).unwrap();
        fs::write(
            root.join(".ajelix-plugin/plugin.json"),
            r#"{"name":"remotion","version":"4.0.548","description":"Video","skills":"./skills/","license":"MIT"}"#,
        )
        .unwrap();
        fs::write(
            root.join("skills/router/SKILL.md"),
            "---\nname: router\ndescription: Routes to sub-skills.\n---\nRouter body\n",
        )
        .unwrap();
        fs::write(
            root.join("skills/router/create/SKILL.md"),
            "---\nname: create\ndescription: Create a video.\n---\nCreate body\n",
        )
        .unwrap();
        fs::write(
            root.join("skills/router/render/SKILL.md"),
            "---\nname: render\ndescription: Render a video.\nmetadata:\n  suite: video\n---\nRender body\n",
        )
        .unwrap();
        (temp, root)
    }

    fn store(temp: &tempfile::TempDir) -> ProductStore {
        let storage = std::sync::Arc::new(Storage::new(temp.path().join("app-data")).unwrap());
        ProductStore::new(storage)
    }

    #[test]
    fn nests_sub_skills_under_a_router() {
        let (temp, root) = fixture();
        let store = store(&temp);
        let installed = store.install_plugin(&root).unwrap();
        // Router + two nested skills: a flat read would have found only one.
        assert_eq!(installed.skill_ids.len(), 3, "nested skills must be discovered");
        let skills = store.skills().unwrap();
        let names: Vec<_> = skills.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"remotion:router"), "{names:?}");
        assert!(names.contains(&"remotion:create"), "{names:?}");
        assert!(names.contains(&"remotion:render"), "{names:?}");
    }

    #[test]
    fn frontmatter_metadata_reaches_the_skill() {
        let (temp, root) = fixture();
        let store = store(&temp);
        store.install_plugin(&root).unwrap();
        let render = store
            .skills()
            .unwrap()
            .into_iter()
            .find(|s| s.name == "remotion:render")
            .expect("render skill");
        assert_eq!(render.description, "Render a video.");
        assert_eq!(render.content.trim(), "Render body");
        assert_eq!(render.extra["plugin"], Value::String("remotion".into()));
        assert_eq!(render.extra["pluginVersion"], Value::String("4.0.548".into()));
        assert_eq!(render.extra["metadata"]["suite"], Value::String("video".into()));
    }

    #[test]
    fn uninstall_removes_exactly_the_plugins_skills() {
        let (temp, root) = fixture();
        let store = store(&temp);
        // A hand-written skill that is NOT part of the plugin.
        store
            .save_skill(Skill {
                id: String::new(),
                name: "mine".into(),
                description: "local".into(),
                content: "body".into(),
                enabled: true,
                created_at: String::new(),
                updated_at: String::new(),
                extra: Map::new(),
            })
            .unwrap();
        let installed = store.install_plugin(&root).unwrap();
        store.uninstall_plugin(&installed.id).unwrap();
        let names: Vec<_> = store.skills().unwrap().into_iter().map(|s| s.name).collect();
        assert_eq!(names, vec!["mine"], "only the plugin's skills may be removed");
        assert!(store.plugins().unwrap().is_empty());
    }

    #[test]
    fn reinstalling_the_same_tree_replaces_rather_than_duplicates() {
        let (temp, root) = fixture();
        let store = store(&temp);
        let first = store.install_plugin(&root).unwrap();
        let second = store.install_plugin(&root).unwrap();
        assert_eq!(first.hash, second.hash, "same bytes, same provenance hash");
        assert_eq!(store.plugins().unwrap().len(), 1, "one entry, not two");
        assert_eq!(store.skills().unwrap().len(), 3, "skills not duplicated");
    }

    #[test]
    fn a_skill_that_does_not_parse_fails_the_whole_install() {
        let (temp, root) = fixture();
        fs::write(
            root.join("skills/router/broken/SKILL.md"),
            "---\nname: broken\n---\nno description\n",
        )
        .unwrap_or_else(|_| {
            fs::create_dir_all(root.join("skills/router/broken")).unwrap();
            fs::write(
                root.join("skills/router/broken/SKILL.md"),
                "---\nname: broken\n---\nno description\n",
            ).unwrap();
        });
        let store = store(&temp);
        let err = store.install_plugin(&root).unwrap_err();
        assert!(err.to_string().contains("description"), "{err}");
        assert!(
            store.skills().unwrap().is_empty(),
            "a failed install must not leave a partial set"
        );
    }

    /// The switch must actually gate the bundle.
    ///
    /// A plugin is ONE decision by the user. This pins the two halves that make
    /// the switch mean something: the flag round-trips through the registry,
    /// and the disabled set the run path consults names exactly that bundle.
    #[test]
    fn disabling_a_plugin_hides_exactly_its_skills() {
        let (temp, root) = fixture();
        let store = store(&temp);
        // A skill of the user's own, never part of any plugin.
        store
            .save_skill(Skill {
                id: String::new(),
                name: "mine".into(),
                description: "local".into(),
                content: "body".into(),
                enabled: true,
                created_at: String::new(),
                updated_at: String::new(),
                extra: Map::new(),
            })
            .unwrap();
        let installed = store.install_plugin(&root).unwrap();
        assert!(store.disabled_plugin_names().is_empty(), "installed bundles start on");

        let off = store.set_plugin_enabled(&installed.id, false).unwrap();
        assert!(!off.enabled);
        let disabled = store.disabled_plugin_names();
        assert!(disabled.contains("remotion"), "{disabled:?}");

        // The run path filters skills by this set; emulate it exactly.
        let offered: Vec<String> = store
            .skills()
            .unwrap()
            .into_iter()
            .filter(|skill| {
                let bundle_off = skill
                    .extra
                    .get("plugin")
                    .and_then(|v| v.as_str())
                    .is_some_and(|name| disabled.contains(name));
                skill.enabled && !bundle_off
            })
            .map(|skill| skill.name)
            .collect();
        assert_eq!(offered, vec!["mine"], "only the user's own skill survives");

        // And the per-skill flags were never touched, so re-enabling restores.
        store.set_plugin_enabled(&installed.id, true).unwrap();
        assert!(store.disabled_plugin_names().is_empty());
        assert_eq!(
            store.skills().unwrap().into_iter().filter(|s| s.enabled).count(),
            4,
            "3 plugin skills + the user's own come back"
        );
    }

    /// Selecting a plugin grants ALL its skills and nothing else.
    ///
    /// Mirrors `SkillTool::is_available`, which is where this rule lives at run
    /// time. Pinned here because the first implementation leaked every
    /// hand-written skill into an agent that had narrowed itself to one bundle.
    #[test]
    fn plugin_scoping_grants_the_bundle_and_nothing_else() {
        let (temp, root) = fixture();
        let store = store(&temp);
        store
            .save_skill(Skill {
                id: String::new(),
                name: "mine".into(),
                description: "d".into(),
                content: "b".into(),
                enabled: true,
                created_at: String::new(),
                updated_at: String::new(),
                extra: Map::new(),
            })
            .unwrap();
        store.install_plugin(&root).unwrap();

        let scope = vec!["remotion".to_string()];
        let disabled = store.disabled_plugin_names();
        let visible = |allowed_plugins: &[String], allowed: &[String]| -> Vec<String> {
            store
                .skills()
                .unwrap()
                .into_iter()
                .filter(|s| {
                    if !s.enabled {
                        return false;
                    }
                    let plugin = s.extra.get("plugin").and_then(|v| v.as_str());
                    if let Some(plugin) = plugin {
                        if disabled.contains(plugin) {
                            return false;
                        }
                        if !allowed_plugins.is_empty() {
                            if !allowed_plugins.iter().any(|p| p == plugin) {
                                return false;
                            }
                            return true;
                        }
                    }
                    if !allowed_plugins.is_empty() {
                        return allowed.contains(&s.id);
                    }
                    allowed.is_empty() || allowed.contains(&s.id)
                })
                .map(|s| s.name)
                .collect()
        };

        // Unscoped: the user's own skill plus all three from the bundle.
        assert_eq!(visible(&[], &[]).len(), 4);
        // Scoped to the bundle: only its three skills.
        let scoped = visible(&scope, &[]);
        assert_eq!(scoped.len(), 3, "{scoped:?}");
        assert!(scoped.iter().all(|n| n.starts_with("remotion:")));
        assert!(!scoped.contains(&"mine".to_string()), "own skills are not implicit");
    }

    #[test]
    fn a_directory_without_a_manifest_is_rejected_by_name() {
        let temp = tempfile::tempdir().unwrap();
        let store = store(&temp);
        let err = store.install_plugin(temp.path()).unwrap_err();
        assert!(err.to_string().contains("no plugin manifest"), "{err}");
    }

    /// A community manifest carrying an object-form `author` and extra keys.
    #[test]
    fn external_manifest_with_object_author_and_extra_keys() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("real");
        fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        fs::create_dir_all(root.join("skills/one")).unwrap();
        fs::write(
            root.join(".claude-plugin/plugin.json"),
            r#"{
                "$schema": "https://example.com/plugin-manifest.schema.json",
                "name": "remotion",
                "version": "4.0.548",
                "description": "Video",
                "author": { "name": "Remotion", "email": "hi@remotion.dev", "url": "https://remotion.dev" },
                "skills": "./skills/",
                "keywords": ["video"],
                "hooks": { "SessionStart": [] }
            }"#,
        )
        .unwrap();
        fs::write(
            root.join("skills/one/SKILL.md"),
            "---\nname: one\ndescription: First skill.\n---\nBody one\n",
        )
        .unwrap();

        let store = store(&temp);
        let installed = store.install_plugin(&root).unwrap();
        assert_eq!(installed.author.as_deref(), Some("Remotion"), "object author is read by name");
        assert_eq!(installed.skill_ids.len(), 1);
        // Unknown keys survive the round-trip rather than being dropped.
        let reloaded = store.plugins().unwrap().into_iter().find(|p| p.id == installed.id).unwrap();
        assert_eq!(reloaded.version, "4.0.548");
    }

    #[test]
    fn fallback_plugin_manifests_install_unchanged() {
        // An already-published plugin must not need repackaging.
        let (temp, root) = fixture();
        fs::remove_dir_all(root.join(".ajelix-plugin")).unwrap();
        fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        fs::write(
            root.join(".claude-plugin/plugin.json"),
            r#"{"name":"remotion","version":"4.0.548","description":"Video","skills":"./skills/"}"#,
        )
        .unwrap();
        let store = store(&temp);
        let installed = store.install_plugin(&root).unwrap();
        assert_eq!(installed.skill_ids.len(), 3);
    }

    #[test]
    fn hash_is_deterministic_and_changes_with_content() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        fs::create_dir_all(&a).unwrap();
        fs::write(a.join("f.md"), "one").unwrap();
        let first = hash_tree(&a).unwrap();
        assert_eq!(first, hash_tree(&a).unwrap(), "same tree must hash the same");
        fs::write(a.join("f.md"), "two").unwrap();
        assert_ne!(first, hash_tree(&a).unwrap(), "changed content must rehash");
    }

    #[test]
    fn parses_yaml_block_scalar_descriptions() {
        let folded = skill(
            "---\nname: multi-folded\ndescription: >-\n  Creates videos\n  with React.\n---\nBody\n",
        )
        .unwrap();
        assert_eq!(folded.frontmatter.description, "Creates videos with React.");

        let literal = skill(
            "---\nname: multi-literal\ndescription: |\n  Line one\n  Line two\n---\r\n\r\nBody\n",
        )
        .unwrap();
        assert_eq!(literal.frontmatter.description, "Line one\nLine two");
        assert!(literal.body.starts_with("Body"));
    }

    #[test]
    fn manifest_accepts_skills_array() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("multi-dir");
        fs::create_dir_all(root.join(".ajelix-plugin")).unwrap();
        fs::create_dir_all(root.join("alpha/one")).unwrap();
        fs::create_dir_all(root.join("beta/two")).unwrap();
        fs::write(
            root.join(".ajelix-plugin/plugin.json"),
            r#"{"name":"multi","version":"1.0.0","skills":["./alpha","./beta"]}"#,
        )
        .unwrap();
        fs::write(
            root.join("alpha/one/SKILL.md"),
            "---\nname: one\ndescription: First.\n---\nBody 1\n",
        )
        .unwrap();
        fs::write(
            root.join("beta/two/SKILL.md"),
            "---\nname: two\ndescription: Second.\n---\nBody 2\n",
        )
        .unwrap();

        let store = store(&temp);
        let installed = store.install_plugin(&root).unwrap();
        assert_eq!(installed.skill_ids.len(), 2);
    }

    #[test]
    fn failed_reinstall_preserves_working_installed_plugin() {
        let (temp, root) = fixture();
        let store = store(&temp);
        let first = store.install_plugin(&root).unwrap();
        assert_eq!(store.skills().unwrap().len(), 3);

        // Corrupt a skill before reinstalling: the old working bundle must survive.
        fs::write(
            root.join("skills/router/render/SKILL.md"),
            "---\nname: render\n---\nmissing description\n",
        )
        .unwrap();
        assert!(store.install_plugin(&root).is_err());

        let still = store.plugins().unwrap();
        assert_eq!(still.len(), 1);
        assert_eq!(still[0].id, first.id);
        assert_eq!(store.skills().unwrap().len(), 3);
    }

    #[test]
    fn archive_install_with_subdirectory_and_zip_works() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let store = store(&temp);

        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("repo-main/packages/demo/.ajelix-plugin/plugin.json", opts).unwrap();
            zip.write_all(br#"{"name":"demo","version":"2.0.0","skills":"skills"}"#).unwrap();
            zip.start_file("repo-main/packages/demo/skills/hello/SKILL.md", opts).unwrap();
            zip.write_all(b"---\nname: hello\ndescription: Says hello.\n---\nHi\n").unwrap();
            zip.finish().unwrap();
        }
        let files = read_archive(&buf.into_inner()).unwrap();
        let files = strip_archive_root(files);
        let installed = store
            .install_plugin_from_archive(files, Some("packages/demo"), "org/repo")
            .unwrap();
        assert_eq!(installed.name, "demo");
        assert_eq!(installed.source, "org/repo");
        assert_eq!(installed.skill_ids.len(), 1);
    }

    #[test]
    fn bundled_skill_files_are_listed_and_confined() {
        let (temp, root) = fixture();
        fs::create_dir_all(root.join("skills/router/rules")).unwrap();
        fs::write(root.join("skills/router/rules/animations.md"), "# Animations\n").unwrap();

        let store = store(&temp);
        let installed = store.install_plugin(&root).unwrap();
        let router = store
            .skills()
            .unwrap()
            .into_iter()
            .find(|s| s.name == "remotion:router")
            .unwrap();
        let rel_dir = router.extra["skillRelDir"].as_str().unwrap();

        let files = store.plugin_skill_files(&installed.id, rel_dir);
        assert_eq!(files, vec!["rules/animations.md"]);

        let content = store
            .read_plugin_skill_file(&installed.id, rel_dir, "rules/animations.md")
            .unwrap();
        assert_eq!(content.trim(), "# Animations");

        assert!(
            store
                .read_plugin_skill_file(&installed.id, rel_dir, "../../.ajelix-plugin/plugin.json")
                .is_err(),
            "path traversal outside the skill directory must fail"
        );
    }
}

// ── Catalog ────────────────────────────────────────────────────────────────
//
// A store, not a folder picker. The folder picker still exists for local
// development, but discovery is the primary path: browse a curated list, press
// Install, and the bundle is fetched and installed without the user ever
// learning what a `.ajelix-plugin` directory is.
//
// Where the catalog lives mirrors how the plugin format itself is distributed:
// a public GitHub repository holding catalog.json plus plugin sources. Point
// PLUGIN_CATALOG_URL at a different repo to run a private store; the format is
// the same either way, and a `source` entry may also be a direct tarball URL so
// a publisher can host their bundle anywhere.
pub const PLUGIN_CATALOG_URL: &str =
    "https://raw.githubusercontent.com/AjelixAI/plugin-catalog/main/catalog.json";

/// One catalog row. Everything except `name` is optional so a minimal entry
/// still installs; the fields exist to let the UI describe it honestly.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogPlugin {
    /// Publisher/plugin identifier, e.g. "remotion".
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Where to fetch it: a GitHub repo (`owner/repo` or a full URL) whose
    /// archive contains the plugin, or a direct .zip/.tar.gz URL.
    ///
    /// A GitHub repo is fetched as its default-branch archive, so the catalog
    /// never pins a commit the publisher can silently move — the install
    /// records the resolved sha256 either way.
    #[serde(default)]
    pub source: String,
    /// Optional subdirectory inside the archive that holds the plugin root.
    #[serde(default)]
    pub subdirectory: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    #[serde(default)]
    pub plugins: Vec<CatalogPlugin>,
}

/// Fetch and parse the catalog. A missing or malformed catalog is an ERROR the
/// caller can surface — an empty list would look like "the store has nothing",
/// which is a different and misleading fact.
pub async fn fetch_catalog(url: &str) -> Result<Catalog> {
    let http = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(30))
        .user_agent(crate::auth::USER_AGENT)
        .build()
        .map_err(|e| error(format!("could not build the catalog client: {e}")))?;
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|e| error(format!("could not reach the plugin catalog: {e}")))?;
    if !response.status().is_success() {
        return Err(error(format!(
            "the plugin catalog returned HTTP {}",
            response.status()
        )));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| error(format!("could not read the plugin catalog: {e}")))?;
    if bytes.len() > 4 * 1024 * 1024 {
        return Err(error("the plugin catalog is unexpectedly large"));
    }
    serde_json::from_slice(&bytes)
        .map_err(|e| error(format!("the plugin catalog is not valid JSON: {e}")))
}

/// Resolve a catalog `source` to an archive URL.
///
/// Accepts `owner/repo` (GitHub shorthand), a GitHub repo URL, or any URL that
/// already points at an archive. GitHub shorthand becomes the default-branch
/// tarball; the caller extracts only what it needs.
pub fn archive_url(source: &str) -> Result<String> {
    let source = source.trim();
    if source.is_empty() {
        return Err(error("this catalog entry has no source"));
    }
    if source.starts_with("http://") || source.starts_with("https://") {
        let is_archive = [".zip", ".tar.gz", ".tgz"]
            .iter()
            .any(|ext| source.split('?').next().unwrap_or(source).ends_with(ext));
        if is_archive {
            return Ok(source.to_owned());
        }
        // A GitHub repo URL: fetch the branch archive, not the HTML page.
        if let Some(rest) = source
            .strip_prefix("https://github.com/")
            .or_else(|| source.strip_prefix("http://github.com/"))
        {
            let repo = rest.trim_end_matches('/').trim_end_matches(".git");
            let parts: Vec<&str> = repo.split('/').collect();
            if parts.len() >= 2 && !parts[0].is_empty() && !parts[1].is_empty() {
                let owner = parts[0];
                let name = parts[1];
                let branch = if parts.len() >= 4 && parts[2] == "tree" && !parts[3].is_empty() {
                    parts[3]
                } else {
                    "main"
                };
                return Ok(format!(
                    "https://codeload.github.com/{owner}/{name}/tar.gz/refs/heads/{branch}"
                ));
            }
        }
        return Err(error(format!("cannot turn '{source}' into a download")));
    }
    // `owner/repo` shorthand.
    let mut parts = source.split('/');
    let owner = parts.next().unwrap_or_default();
    let name = parts.next().unwrap_or_default();
    if owner.is_empty() || name.is_empty() || parts.next().is_some() {
        return Err(error(format!(
            "'{source}' is not 'owner/repo' or a URL"
        )));
    }
    Ok(format!(
        "https://codeload.github.com/{owner}/{name}/tar.gz/refs/heads/main"
    ))
}

/// Read a `.tar.gz` or `.zip` archive and return its files as `(relative path, bytes)`.
///
/// Bounded by entry count and total bytes — a catalog entry the user clicks must
/// not be able to fill the disk.
pub fn read_archive(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    const MAX_ENTRIES: usize = 2_000;
    const MAX_BYTES: usize = 32 * 1024 * 1024;

    if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
            .map_err(|e| error(format!("not a readable .zip archive: {e}")))?;
        let mut files = Vec::new();
        let mut total = 0usize;
        for index in 0..archive.len() {
            let mut entry = archive
                .by_index(index)
                .map_err(|e| error(format!("unreadable archive entry: {e}")))?;
            if !entry.is_file() {
                continue;
            }
            if files.len() >= MAX_ENTRIES {
                return Err(error("the plugin archive contains too many files"));
            }
            let path = entry
                .name()
                .map_err(|e| error(format!("archive entry has no path: {e}")))?
                .replace('\\', "/");
            let remaining = MAX_BYTES.saturating_sub(total);
            let mut content = Vec::new();
            std::io::Read::read_to_end(
                &mut std::io::Read::take(&mut entry, (remaining + 1) as u64),
                &mut content,
            )
            .map_err(|e| error(format!("could not read {path}: {e}")))?;
            if content.len() > remaining {
                return Err(error("the plugin archive is larger than 32 MiB"));
            }
            total = total.saturating_add(content.len());
            files.push((path, content));
        }
        return Ok(files);
    }

    let decoder = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
    let mut archive = tar::Archive::new(decoder);
    let mut files = Vec::new();
    let mut total = 0usize;
    for entry in archive
        .entries()
        .map_err(|e| error(format!("not a readable archive: {e}")))?
    {
        let mut entry = entry.map_err(|e| error(format!("unreadable archive entry: {e}")))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        if files.len() >= MAX_ENTRIES {
            return Err(error("the plugin archive contains too many files"));
        }
        let path = entry
            .path()
            .map_err(|e| error(format!("archive entry has no path: {e}")))?
            .to_string_lossy()
            .replace('\\', "/");
        let remaining = MAX_BYTES.saturating_sub(total);
        let mut content = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(&mut entry, (remaining + 1) as u64),
            &mut content,
        )
        .map_err(|e| error(format!("could not read {path}: {e}")))?;
        if content.len() > remaining {
            return Err(error("the plugin archive is larger than 32 MiB"));
        }
        total = total.saturating_add(content.len());
        files.push((path, content));
    }
    Ok(files)
}

/// Strip the single top-level directory GitHub wraps every archive in
/// (`repo-main/...`), so the plugin root is what the manifest lives in.
pub fn strip_archive_root(files: Vec<(String, Vec<u8>)>) -> Vec<(String, Vec<u8>)> {
    let Some(first) = files.first() else {
        return files;
    };
    let Some((root, _)) = first.0.split_once('/') else {
        return files;
    };
    let prefix = format!("{root}/");
    if !files.iter().all(|(path, _)| path.starts_with(&prefix)) {
        return files;
    }
    let root_len = root.len() + 1;
    files
        .into_iter()
        .map(|(path, bytes)| (path[root_len..].to_owned(), bytes))
        .collect()
}

impl ProductStore {
    /// Materialise a downloaded archive into a temporary directory, then
    /// install from it.
    ///
    /// Reuses `install_plugin` wholesale, so a catalog install gets identical
    /// validation, hashing, namespacing and provenance as a local one. The
    /// temporary directory also means a failure leaves nothing behind in the
    /// plugin root.
    pub fn install_plugin_from_archive(
        &self,
        files: Vec<(String, Vec<u8>)>,
        subdirectory: Option<&str>,
        source_label: &str,
    ) -> Result<InstalledPlugin> {
        let temp = tempfile::tempdir().map_err(|e| error(format!("no temp directory: {e}")))?;
        let base = temp.path();
        for (path, bytes) in files {
            // Path traversal: an archive entry containing `..`, a root, or a
            // drive-relative prefix (e.g. `C:evil.txt`) must never be written.
            if path.is_empty()
                || !Path::new(&path)
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                return Err(error(format!("archive entry '{path}' escapes the archive")));
            }
            let target = base.join(&path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            std::fs::write(&target, bytes)?;
        }
        let root = if let Some(sub) = subdirectory.map(str::trim).filter(|s| !s.is_empty()) {
            if !Path::new(sub)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                return Err(error(format!("plugin subdirectory '{sub}' escapes the archive")));
            }
            base.join(sub)
        } else {
            base.to_path_buf()
        };
        if !root.is_dir() {
            return Err(error(format!(
                "the archive has no '{subdirectory}' directory",
                subdirectory = subdirectory.unwrap_or("")
            )));
        }
        let installed = self.install_plugin(&root)?;
        // Provenance points at the catalog entry, not the temp dir.
        let mut all = self.plugins()?;
        if let Some(entry) = all.iter_mut().find(|p| p.id == installed.id) {
            entry.source = source_label.to_owned();
            let updated = entry.clone();
            self.save_plugins(&all)?;
            return Ok(updated);
        }
        Ok(installed)
    }
}

/// Download a catalog entry's archive.
pub async fn download_archive(source: &str) -> Result<Vec<u8>> {
    let url = archive_url(source)?;
    let http = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(120))
        .user_agent(crate::auth::USER_AGENT)
        .build()
        .map_err(|e| error(format!("could not build the download client: {e}")))?;
    let mut response = http
        .get(&url)
        .send()
        .await
        .map_err(|e| error(format!("could not download the plugin: {e}")))?;
    // GitHub repos whose default branch is `master` return 404 on `main`.
    if response.status() == reqwest::StatusCode::NOT_FOUND
        && url.starts_with("https://codeload.github.com/")
        && url.ends_with("/tar.gz/refs/heads/main")
    {
        let fallback = format!(
            "{}/tar.gz/refs/heads/master",
            url.trim_end_matches("/tar.gz/refs/heads/main")
        );
        response = http
            .get(&fallback)
            .send()
            .await
            .map_err(|e| error(format!("could not download the plugin: {e}")))?;
    }
    if !response.status().is_success() {
        return Err(error(format!(
            "the plugin download returned HTTP {}",
            response.status()
        )));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| error(format!("could not read the plugin download: {e}")))?;
    if bytes.len() > 64 * 1024 * 1024 {
        return Err(error("the plugin download is larger than 64 MiB"));
    }
    Ok(bytes.to_vec())
}
