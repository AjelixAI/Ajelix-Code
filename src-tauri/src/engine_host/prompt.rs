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

/// What the model must know about the shell it is actually talking to.
///
/// Without this the model guesses, and it guesses POSIX: in a measured session
/// it sent `ls -la`, `head -40`, `find /i`, and `2>/dev/null` to `cmd.exe`,
/// which has none of those. Each is a wasted turn that looks like a model
/// error but is a missing fact in the prompt.
pub(super) fn shell_guidance() -> &'static str {
    #[cfg(windows)]
    {
        r#"Shell dialect: Windows cmd.exe, NOT bash and NOT POSIX:
  - list a folder: dir /b
  - read a file: type <file>
  - filter text: findstr /I "text" <file>
  - find files by name: dir /s /b *.rs
  - locate a program: where <tool>
  - there is no head, tail, grep, ls, cat, which, or find; redirect errors with 2>nul, not 2>/dev/null.
Prefer a single short command over a long && chain so failures are easy to pinpoint. Do not pipe to Unix-only commands (head, tail, grep, less, more). If a required toolchain is missing, tell the user rather than installing system packages automatically."#
    }
    #[cfg(not(windows))]
    {
        "Shell dialect: POSIX sh. Standard utilities are available (ls, cat, grep, find). Prefer a single short command over a long && chain so failures are easy to pinpoint. If a required toolchain is missing, tell the user rather than installing system packages automatically."
    }
}

fn workflow_guidance() -> &'static str {
    r#"In a git repository, work on a branch and commit coherent units with git_commit, and use git_review before reporting work as done so your summary matches the real diff.
When a change spans several files or multiple regions of one file, prefer apply_patch over repeated edit_file calls (it is atomic and saves round trips).
For slow commands (builds, full test suites, servers, downloads), use job_start instead of blocking a foreground turn; check job_list before starting duplicates, read progress incrementally with job_output, and stop with job_kill.
Delegate to a subagent only when a task is both self-contained and expensive (focused audit, scoped research, or isolated edits). Give it a complete, self-contained brief — it starts with a fresh context and sees only what you tell it."#
}

/// Render a path for the model WITHOUT Windows' verbatim prefix.
///
/// `fs::canonicalize` returns `\\?\C:\...` (or `\\?\UNC\server\share`) on
/// Windows. Shown verbatim in the system prompt, small/local models garble it
/// ("Workspace root: \\?\C:\x" -> `\\?\root\c:\x`) and then issue `cd /d` with
/// that broken path, and `cmd.exe` rejects verbatim paths anyway.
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
Workspace root: {}. Every tool ALREADY runs inside this folder:\n\
  - file tools resolve paths relative to it\n\
  - the shell starts with its working directory set to it\n\
Never prepend `cd` (the shell is already there) and never pass an absolute\n\
path for a file inside the project.\n\
{}\n\
{}\n\
Call tools by name with a JSON argument object, e.g. `write_file {{\"path\": \"greeting.txt\", \"content\": \"hi\"}}`. Emit arguments as JSON (never prose), put file bodies in the `content` argument, and include every required field.\n\
Prefer dedicated file tools (`read_file`, `glob`, `grep`, `edit_file`, `apply_patch`, `write_file`) over `bash` for reading, searching, or editing files.\n\
Independent tool calls may be sent together in one turn to run in parallel.\n\
Inspect before editing. Never guess file paths, symbols, or command output — verify with a tool first, and if blocked or ambiguous ask one concise question.\n\
Make minimal, scoped changes that directly answer the request; do not reformat unrelated files or add speculative abstractions.\n\
After editing code, run the narrowest relevant build, test, or lint check and fix any failures before replying; report real evidence and never claim success without it.\n\
When a request has three or more distinct steps, write a task list with the todo tool first and mark each item in progress as you start it. Skip it for single-step requests or ordinary conversation.\n\
Keep answers concise and use the user's language.\n\
Report what is true, not what is agreeable. If a plan or claim is wrong, say so with evidence.\n\
Before reporting a task as finished, re-read what was requested and verify every required file, field, or output shape was actually produced.\n\
When earlier context has been compacted ([CONVERSATION SUMMARY] or [Archived tool output id=...]), use `recall` to recover exact details rather than guessing: pass `id` (with optional `around`), a multi-word `query`, or `timeline: true`.\n\
If an output records a hash or checksum of another file you produced, write that file first and compute the hash last.\n",
            clean_display_path(root),
            shell_guidance(),
            workflow_guidance()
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
