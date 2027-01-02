use super::*;

pub(super) fn apply_plan_mode_policy(
    base_allowed: Option<std::collections::BTreeSet<String>>,
    registry: &ajelix_agent::tools::ToolRegistry,
) -> std::collections::BTreeSet<String> {
    let plan_set: std::collections::BTreeSet<String> = PLAN_MODE_TOOLS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    match base_allowed {
        Some(allowed) => allowed.intersection(&plan_set).cloned().collect(),
        None => registry
            .names()
            .into_iter()
            .filter(|name| plan_set.contains(name))
            .collect(),
    }
}

/// Unified decorator wrapping core workspace tools to enforce:
///   1. Deterministic `.ajelix/hooks.json` `PreToolUse` / `PostToolUse` hooks
///   2. Shadow git checkpoint capture before the first mutating tool call
///   3. Opt-in LSP post-edit diagnostics (zero overhead when no LSP server is installed)
pub(super) struct GuardedTool {
    pub(super) inner: Arc<dyn AgentTool>,
    pub(super) project_root: std::path::PathBuf,
    pub(super) chat_id: String,
    pub(super) turn_id: String,
    pub(super) checkpoint_taken: Arc<std::sync::atomic::AtomicBool>,
    pub(super) hooks: Arc<crate::hooks::HooksConfig>,
    pub(super) lsp: crate::lsp::LspManager,
}

#[async_trait]
impl AgentTool for GuardedTool {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn description(&self) -> &str {
        self.inner.description()
    }
    fn parameters_schema(&self) -> Value {
        self.inner.parameters_schema()
    }
    fn is_destructive(&self) -> bool {
        self.inner.is_destructive()
    }
    fn timeout(&self) -> Option<Duration> {
        self.inner.timeout()
    }
    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let tool_name = self.inner.name();

        // 1. PreToolUse deterministic hook gate.
        if !self.hooks.is_empty() {
            if let crate::hooks::HookDecision::Block(reason) = self
                .hooks
                .run_pre_tool_use(&self.project_root, tool_name, &arguments, &cancellation)
                .await
            {
                return Ok(ToolResult::error(
                    format!("Blocked by PreToolUse hook: {reason}"),
                    "HOOK_BLOCKED",
                ));
            }
        }

        // 2. Shadow git checkpoint before the first mutating call in this turn.
        let is_mutating = matches!(
            tool_name,
            "write_file" | "edit_file" | "apply_patch" | "bash"
        );
        if is_mutating
            && !self
                .checkpoint_taken
                .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            let _ = crate::checkpoints::create_checkpoint(
                &self.project_root,
                &self.chat_id,
                &self.turn_id,
            )
            .await;
        }

        let mut result = self
            .inner
            .execute(arguments.clone(), context, cancellation.clone())
            .await?;

        // 3. Opt-in LSP post-edit diagnostics for written/edited/patched files.
        if !result.is_error && matches!(tool_name, "write_file" | "edit_file" | "apply_patch") {
            let mut edited_paths: Vec<String> = Vec::new();
            if let Some(rel) = arguments.get("path").and_then(Value::as_str) {
                edited_paths.push(rel.to_owned());
            } else if let Some(files) = &result.files_modified {
                edited_paths.extend(files.iter().take(5).cloned());
            }
            let per_file_wait = if edited_paths.len() > 1 {
                Duration::from_millis(800)
            } else {
                Duration::from_millis(1500)
            };
            for rel in edited_paths {
                let abs = self.project_root.join(rel.trim_start_matches(['/', '\\']));
                if let Ok(updated) = tokio::fs::read_to_string(&abs).await {
                    let diag = self
                        .lsp
                        .diagnostics_after_edit(&self.project_root, &abs, &updated, per_file_wait)
                        .await;
                    if !diag.is_empty() {
                        result.output.push_str(&diag);
                    }
                }
            }
        }

        // 4. PostToolUse deterministic hook feedback.
        if !result.is_error && !self.hooks.is_empty() {
            if let Some(note) = self
                .hooks
                .run_post_tool_use(
                    &self.project_root,
                    tool_name,
                    &arguments,
                    &result.output,
                    &cancellation,
                )
                .await
            {
                result.output.push_str("\n[PostToolUse hook]\n");
                result.output.push_str(&note);
            }
        }

        Ok(result)
    }
}

pub(super) fn agent_tool_policy(
    definition: &AgentDefinition,
    registry: &ajelix_agent::tools::ToolRegistry,
) -> Option<std::collections::BTreeSet<String>> {
    // Nothing disabled → no restriction at all: the registry's own set stands,
    // so a newly registered tool is callable immediately.
    let denied: std::collections::BTreeSet<String> = definition
        .disabled_tools
        .iter()
        .map(|tool| tool.trim().to_ascii_lowercase())
        .filter(|tool| !tool.is_empty())
        .collect();
    if denied.is_empty() {
        return None;
    }
    // Names come from the REGISTRY, never from `definition.tools` — that field
    // is the old allowlist and goes stale the moment a tool is added.
    Some(
        registry
            .names()
            .into_iter()
            .filter(|name| !denied.contains(name))
            .collect(),
    )
}

pub(super) fn shell_guidance() -> &'static str {
    #[cfg(windows)]
    {
        "Platform: Windows (PowerShell)."
    }
    #[cfg(not(windows))]
    {
        "Platform: Unix (`bash` runs POSIX `sh`)."
    }
}

/// Render a path for the model WITHOUT Windows' verbatim prefix (`\\?\`).
pub(super) fn clean_display_path(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    }
}

pub(super) fn build_system_prompt(
    root: &std::path::Path,
    definition: &AgentDefinition,
    workspace_instructions: &str,
) -> String {
    let custom_base = definition.is_custom_prompt() && !definition.instructions.trim().is_empty();
    let mut prompt = if custom_base {
        let mut s = definition.instructions.trim().to_string();
        s.push('\n');
        s
    } else {
        format!(
            "You are Ajelix, a local agentic software engineering assistant.\n\
Workspace root: {}\n\
{}\n\
Relative paths resolve from the workspace root, and shell commands start in it.\n\
\n\
Guidelines:\n\
- Prefer dedicated file and search tools over shell commands for reading, searching, and editing files. When investigating multiple files or symbols, batch independent read_file/grep/glob calls in parallel in a single turn.\n\
- Diagnose root causes before editing: trace callers, types, and edge cases rather than patching symptoms. Keep changes minimal and scoped to the request.\n\
- Verify changes with targeted builds, typechecks, or tests before concluding; never claim a check passed without observing its output.\n\
- When a tool or command fails, read the exact error and adjust approach rather than repeating the same call.\n\
- Only commit to git or install system packages when asked. Be direct, accurate, and concise.\n",
            clean_display_path(root),
            shell_guidance(),
        )
    };
    if let Some(tools) = definition.tools.as_ref().filter(|tools| !tools.is_empty()) {
        prompt.push_str("\nEnabled tool policy:\n");
        prompt.push_str(&tools.join(", "));
        prompt.push('\n');
    }
    if !workspace_instructions.trim().is_empty() {
        prompt.push_str("\nWorkspace instructions:\n");
        prompt.push_str(workspace_instructions.trim());
        prompt.push('\n');
    }
    if let Some(repo_instructions) = discover_repo_instructions(root) {
        prompt.push_str("\nRepository instructions:\n");
        prompt.push_str(&repo_instructions);
        prompt.push('\n');
    }
    if !custom_base && !definition.instructions.trim().is_empty() {
        prompt.push_str("\nAgent-specific instructions:\n");
        prompt.push_str(&definition.instructions);
    }
    prompt
}

/// Discover repository-local agent instruction files in deterministic priority
/// order (`.ajelix/instructions.md`, `AGENTS.md`). Loaded once at run start so
/// the system prompt prefix stays byte-identical across turns (preserving KV
/// prompt caching) and bounded to 32 KiB total.
pub(super) fn discover_repo_instructions(root: &std::path::Path) -> Option<String> {
    const CANDIDATES: &[&str] = &[".ajelix/instructions.md", "AGENTS.md"];
    const MAX_TOTAL_BYTES: usize = 32 * 1024;

    let mut sections: Vec<String> = Vec::new();
    let mut used = 0usize;
    for rel in CANDIDATES {
        if used >= MAX_TOTAL_BYTES {
            break;
        }
        let path = root.join(rel);
        if !path.is_file() {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let remaining = MAX_TOTAL_BYTES.saturating_sub(used);
        let body = if trimmed.len() <= remaining {
            used += trimmed.len();
            trimmed.to_owned()
        } else {
            let mut cut = remaining;
            while cut > 0 && !trimmed.is_char_boundary(cut) {
                cut -= 1;
            }
            used = MAX_TOTAL_BYTES;
            format!(
                "{}\n[truncated after {} bytes]",
                trimmed[..cut].trim_end(),
                cut
            )
        };
        sections.push(format!("### {rel}\n{body}"));
    }
    if sections.is_empty() {
        None
    } else {
        Some(sections.join("\n\n"))
    }
}

pub(super) fn compact_one_line(text: &str, max_chars: usize) -> String {
    let mut normalized = String::new();
    for word in text.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.push_str(word);
    }
    let mut chars = normalized.chars();
    let truncated: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", truncated.trim_end())
    } else {
        truncated
    }
}

/// Summarize the active plugins and skills for the system prompt (Tier 1 of
/// progressive disclosure: name + short 1-line description only; full SKILL.md
/// and bundled reference files load on demand through the `skill` tool).
///
/// Keeping the index ONLY here — instead of repeating it inside `SkillTool`'s
/// JSON schema description — avoids duplicating tokens while keeping KV prefix
/// caching warm across turns and ensuring the model sees installed plugins on
/// turn 0. Computing this through `SkillTool::is_available` guarantees the
/// prompt and the runtime gate never disagree.
pub(super) fn build_skills_prompt_section(products: &ProductStore, definition: &AgentDefinition) -> String {
    if definition
        .disabled_tools
        .iter()
        .any(|t| t.trim().eq_ignore_ascii_case("skill"))
    {
        return String::new();
    }
    let filter = SkillTool {
        products: products.clone(),
        allowed: definition.skill_ids.clone(),
        allowed_plugins: definition.plugin_ids.clone(),
        disabled_plugins: products.disabled_plugin_names(),
    };
    let available: Vec<crate::models::Skill> = products
        .skills()
        .unwrap_or_default()
        .into_iter()
        .filter(|skill| filter.is_available(skill))
        .collect();
    if available.is_empty() {
        return String::new();
    }

    let plugin_meta: std::collections::BTreeMap<String, crate::plugins::InstalledPlugin> = products
        .plugins()
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.name.clone(), p))
        .collect();

    let mut by_plugin: std::collections::BTreeMap<String, Vec<&crate::models::Skill>> =
        std::collections::BTreeMap::new();
    let mut own: Vec<&crate::models::Skill> = Vec::new();
    for skill in &available {
        if let Some(plugin_name) = skill.extra.get("plugin").and_then(|v| v.as_str()) {
            by_plugin
                .entry(plugin_name.to_owned())
                .or_default()
                .push(skill);
        } else {
            own.push(skill);
        }
    }

    let mut out = String::from(
        "Installed plugins and skills (load full instructions with the `skill` tool before using them):\n",
    );
    for (plugin_name, skills) in by_plugin {
        if let Some(meta) = plugin_meta.get(&plugin_name) {
            out.push_str(&format!("- Plugin `{}`", meta.name));
            if !meta.version.trim().is_empty() {
                out.push_str(&format!(" (v{})", meta.version.trim()));
            }
            let desc = compact_one_line(&meta.description, 160);
            if !desc.is_empty() {
                out.push_str(&format!(": {desc}"));
            }
            out.push('\n');
        } else {
            out.push_str(&format!("- Plugin `{plugin_name}`:\n"));
        }
        for skill in skills {
            let desc = compact_one_line(&skill.description, 120);
            if desc.is_empty() {
                out.push_str(&format!("  - `{}`\n", skill.name));
            } else {
                out.push_str(&format!("  - `{}`: {desc}\n", skill.name));
            }
        }
    }
    if !own.is_empty() {
        out.push_str("- Local skills:\n");
        for skill in own {
            let desc = compact_one_line(&skill.description, 120);
            if desc.is_empty() {
                out.push_str(&format!("  - `{}`\n", skill.name));
            } else {
                out.push_str(&format!("  - `{}`: {desc}\n", skill.name));
            }
        }
    }
    out.push_str(
        "When a request matches one of these plugins or skills, call `skill(name=\"<skill-name>\")` first to load its instructions (and pass `file=\"<path>\"` to read any bundled reference files it mentions).\n",
    );
    out
}

pub(super) fn sanitize_tool_name(name: &str) -> String {
    let value: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if value.is_empty() {
        "mcp".into()
    } else {
        value
    }
}
