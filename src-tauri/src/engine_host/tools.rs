use super::*;

async fn request_shell_approval(
    command: &str,
    context: &ToolExecutionContext,
    cancellation: &CancellationToken,
) -> Approval {
    if context
        .run_context
        .state
        .get::<EmitSseEvent>("EmitSSEEvent")
        .is_none()
        || context
            .run_context
            .state
            .get::<ToolRequestRegistry>("ToolRequestRegistry")
            .is_none()
    {
        return Approval::Denied(ToolResult::error(
            "SHELL_NOT_APPROVED: shell commands need an interactive session to approve them.",
            "SHELL_NOT_APPROVED",
        ));
    }
    let answer = execute_proxy_tool(
        "shell_approval",
        json!({ "command": command }),
        context,
        Duration::from_secs(120),
        cancellation.clone(),
    )
    .await;
    if answer.is_error {
        return Approval::Denied(ToolResult::error(
            format!(
                "SHELL_NOT_APPROVED: the user did not approve this command. {}",
                answer.output
            ),
            "SHELL_NOT_APPROVED",
        ));
    }
    // The client answers with one of three literal tokens. Anything else is a
    // refusal — parsing loosely here would let a stray string become consent.
    let answer = answer.output.trim().to_ascii_lowercase();
    match answer.as_str() {
        "approve" | "approve_once" => Approval::Once,
        "approve_always" => Approval::Always,
        _ => Approval::Denied(ToolResult::error(
            "SHELL_NOT_APPROVED: the user declined this command.",
            "SHELL_NOT_APPROVED",
        )),
    }
}

pub(super) struct FsTool {
    pub(super) kind: FsKind,
    pub(super) tools: Arc<LocalTools>,
    pub(super) project_id: String,
}

#[async_trait]
impl AgentTool for FsTool {
    fn name(&self) -> &str {
        match self.kind {
            FsKind::Read => "read_file",
            FsKind::Write => "write_file",
            FsKind::Edit => "edit_file",
            FsKind::Glob => "glob",
            FsKind::Grep => "grep",
            FsKind::Bash => "bash",
        }
    }
    fn description(&self) -> &str {
        match self.kind {
            FsKind::Read => "Read a workspace file (UTF-8 text with optional offset/limit, images as visual attachments, or PDFs via pages/visual).",
            FsKind::Write => "Create or overwrite a UTF-8 text file (parent directories are created automatically).",
            FsKind::Edit => "Replace exact text in a workspace file. Pass oldText/newText for one edit, or edits:[{oldText,newText},...] for multiple atomic edits in one call.",
            FsKind::Glob => "Find workspace files matching a glob pattern (e.g. **/*.rs).",
            FsKind::Grep => "Search workspace file contents by regex or literal query.",
            #[cfg(windows)]
            FsKind::Bash => "Execute a PowerShell command directly in the workspace root (waits up to 2 minutes; longer runs continue in the background).",
            #[cfg(not(windows))]
            FsKind::Bash => "Execute a POSIX sh command in the workspace root (waits up to 2 minutes; longer runs continue in the background).",
        }
    }
    fn parameters_schema(&self) -> Value {
        match self.kind {
            FsKind::Read => {
                json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Workspace-relative path (or granted external absolute path)"},
                        "offset": {"type": "integer", "minimum": 0, "description": "1-based starting line number (default: 1). Use with limit to paginate large files."},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 1000, "description": "Maximum number of lines to return (default: 300, max: 1000; also capped at 32 KiB per read)."},
                        "pages": {"type": "string", "description": "PDF only: 1-based page range such as '1-5' or '1,3,7' (default: first 15 pages for text PDFs, first 5 pages for scanned/visual PDFs)"},
                        "visual": {"type": "boolean", "description": "PDF only: set true to render pages as images instead of extracting text (useful for charts, diagrams, forms, or layout inspection)"}
                    },
                    "required": ["path"]
                })
            }
            FsKind::Write => {
                json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]})
            }
            FsKind::Edit => {
                json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "oldText": {"type": "string"},
                        "newText": {"type": "string"},
                        "edits": {
                            "type": "array",
                            "description": "Optional list of atomic {oldText, newText} replacements applied in one call.",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "oldText": {"type": "string"},
                                    "newText": {"type": "string"}
                                },
                                "required": ["oldText", "newText"]
                            }
                        }
                    },
                    "required": ["path"]
                })
            }
            FsKind::Glob => {
                json!({"type":"object","properties":{
                    "pattern":{"type":"string","description":"Glob pattern, e.g. *.rs, src/*.ts, **/*.json"},
                    "path":{"type":"string","description":"Optional workspace-relative subdirectory to narrow the search"},
                    "limit":{"type":"integer","minimum":1}},"required":["pattern"]})
            }
            FsKind::Grep => {
                json!({"type":"object","properties":{
                    "query":{"type":"string","description":"Regex pattern (falls back to literal if invalid regex)"},
                    "path":{"type":"string","description":"Optional workspace-relative subdirectory or file to narrow the search"},
                    "include":{"type":"string","description":"Optional filename glob filter, e.g. '*.py' or 'src/**/*.ts'"},
                    "case_insensitive":{"type":"boolean","description":"Case-insensitive matching (default: false)"},
                    "regex":{"type":"boolean","description":"Interpret query as regex (default: true; set false for literal)"},
                    "limit":{"type":"integer","minimum":1}},"required":["query"]})
            }
            FsKind::Bash => {
                json!({"type":"object","properties":{"command":{"type":"string"},"timeout_seconds":{"type":"integer","minimum":1,"maximum":600}},"required":["command"]})
            }
        }
    }
    fn is_destructive(&self) -> bool {
        matches!(self.kind, FsKind::Write | FsKind::Edit | FsKind::Bash)
    }
    fn requires_confirmation(&self) -> bool {
        self.is_destructive()
    }
    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_secs(if matches!(self.kind, FsKind::Bash) {
            600
        } else {
            60
        }))
    }

    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let result = match self.kind {
            FsKind::Read => {
                let path = required_string(&arguments, "path")?;
                // An ABSOLUTE path is external: reads outside the project are
                // allowed only when the user granted that directory
                // (`external_directory`). Relative paths stay fully scoped.
                let is_absolute = std::path::Path::new(path).is_absolute()
                    || path.starts_with("~/")
                    || path.starts_with("$HOME/");
                if let Some(media_type) = image_media_type(path) {
                    use base64::Engine as _;
                    const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
                    let raw = if is_absolute {
                        self.tools.read_external_bytes(&self.project_id, path).await
                    } else {
                        self.tools.read_bytes(&self.project_id, path).await
                    };
                    let read_img = raw.and_then(|bytes| {
                        if bytes.len() > MAX_IMAGE_BYTES {
                            return Err(crate::error::error(format!(
                                "{path} is {} bytes; direct image read limit is {MAX_IMAGE_BYTES} bytes",
                                bytes.len()
                            )));
                        }
                        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
                        Ok(ToolResult::image(path, &encoded, media_type))
                    });
                    return read_img.map_err(|error| {
                        ajelix_agent::AgentError::new(
                            ajelix_agent::ErrorKind::Tool,
                            error.to_string(),
                        )
                    });
                }
                if is_pdf_path(path) {
                    let pages = arguments
                        .get("pages")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned);
                    let visual = arguments
                        .get("visual")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let bytes = if is_absolute {
                        self.tools.read_external_bytes(&self.project_id, path).await
                    } else {
                        self.tools.read_bytes(&self.project_id, path).await
                    }
                    .map_err(|error| {
                        ajelix_agent::AgentError::new(
                            ajelix_agent::ErrorKind::Tool,
                            error.to_string(),
                        )
                    })?;
                    let owned_path = path.to_owned();
                    let pdf_result = tokio::task::spawn_blocking(move || {
                        super::pdf::read_pdf_bytes(&owned_path, bytes, pages.as_deref(), visual)
                    })
                    .await
                    .map_err(|err| {
                        ajelix_agent::AgentError::new(
                            ajelix_agent::ErrorKind::Tool,
                            format!("PDF reader task failed: {err}"),
                        )
                    })?
                    .map_err(|err| {
                        ajelix_agent::AgentError::new(ajelix_agent::ErrorKind::Tool, err)
                    })?;
                    return Ok(pdf_result);
                }
                let offset = arguments
                    .get("offset")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize);
                let limit = arguments
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize);
                let read = if is_absolute {
                    self.tools.read_external(&self.project_id, path).await
                } else {
                    self.tools.read(&self.project_id, path).await
                };
                // Record the full underlying bytes so a later edit can tell
                // whether the file moved on since this read.
                match read {
                    Ok(content) => {
                        let total_lines = content.lines().count();
                        let start_line = offset.unwrap_or(1).max(1);
                        let line_limit = limit.unwrap_or(300).clamp(1, 1000);
                        let end_line = start_line
                            .saturating_add(line_limit.saturating_sub(1))
                            .min(total_lines);
                        if let Some(set) =
                            ajelix_agent::fs_read_set::read_set_from(&context.run_context.state)
                        {
                            if total_lines > 40
                                && set.check_and_consume_window(
                                    path,
                                    &content,
                                    start_line,
                                    end_line,
                                )
                            {
                                return Ok(ToolResult::success(format!(
                                    "[Unchanged since earlier read in this run: {path} lines {start_line}..{end_line} of {total_lines} are already in context above. Pass a different offset/limit to view another section, or call read_file again to force a full re-read.]"
                                )));
                            }
                            set.note_read_window(path, &content, start_line, end_line);
                        }
                        Ok(ToolResult::success(format_text_file_window(
                            path, &content, offset, limit,
                        )))
                    }
                    Err(err) => {
                        let mut msg = err.to_string();
                        if !is_absolute {
                            if let Some(stem) = std::path::Path::new(path)
                                .file_name()
                                .and_then(|s| s.to_str())
                                .filter(|s| s.len() >= 2)
                            {
                                if let Ok(matches) = self
                                    .tools
                                    .glob_scoped(
                                        &self.project_id,
                                        &format!("*{stem}*"),
                                        None,
                                        Some(3),
                                        None,
                                    )
                                    .await
                                {
                                    if !matches.is_empty() {
                                        let suggestions: Vec<String> = matches
                                            .into_iter()
                                            .map(|m| format!("- {}", m.path))
                                            .collect();
                                        msg.push_str("\nDid you mean:\n");
                                        msg.push_str(&suggestions.join("\n"));
                                    }
                                }
                            }
                        }
                        Err(crate::error::error(msg))
                    }
                }
            }
            FsKind::Write => {
                let path = required_string(&arguments, "path")?;
                let content = required_string(&arguments, "content")?;
                let is_absolute = std::path::Path::new(path).is_absolute()
                    || path.starts_with("~/")
                    || path.starts_with("$HOME/");
                if is_absolute {
                    // Outside the project: needs a WRITE grant. A read grant is
                    // not enough, which is the whole point of splitting them.
                    let written = self
                        .tools
                        .write_external(&self.project_id, path, content)
                        .await;
                    if let (Ok(()), Some(set)) = (
                        &written,
                        ajelix_agent::fs_read_set::read_set_from(&context.run_context.state),
                    ) {
                        set.note_write(path, content);
                    }
                    return written
                        .map(|_| ToolResult::file_operation(format!("Wrote {path}"), vec![path.into()], None))
                        .map_err(|error| {
                            ajelix_agent::AgentError::new(
                                ajelix_agent::ErrorKind::Tool,
                                error.to_string(),
                            )
                        });
                }
                // Read the previous body BEFORE overwriting, so the row can
                // report a real diff instead of the size of what was written.
                // A missing file is not an error here: it means "created".
                let prior = self.tools.read(&self.project_id, path).await.ok();
                let written = self
                    .tools
                    .write(
                        &context.chat_id.to_string(),
                        &self.project_id,
                        path,
                        content,
                        Some(&cancellation),
                    )
                    .await;
                // A write means the agent KNOWS this file's contents. Recording
                // it prevents the next edit from being refused as "never read"
                // and costing a pointless round trip. Measured: without this,
                // write-then-edit failed 3 times in one session.
                if let (Ok(()), Some(set)) =
                    (&written, ajelix_agent::fs_read_set::read_set_from(&context.run_context.state))
                {
                    set.note_write(path, content);
                }
                written.map(|_| {
                    let (added, removed) = diff_counts(prior.as_deref(), content);
                    // The counts go in the OUTPUT as well as the metadata. The
                    // output is what persists with the tool row, so a reloaded
                    // transcript keeps its diffs without a storage migration.
                    let summary = if prior.is_none() {
                        format!("Wrote {path} (+{added})")
                    } else {
                        format!("Wrote {path} (+{added} \u{2212}{removed})")
                    };
                    let mut metadata = Map::new();
                    metadata.insert("added".into(), serde_json::json!(added));
                    metadata.insert("removed".into(), serde_json::json!(removed));
                    metadata.insert("created".into(), serde_json::json!(prior.is_none()));
                    let mut result = ToolResult::file_operation(summary, vec![path.into()], None);
                    result.metadata = Some(metadata);
                    result
                })
            }
            FsKind::Edit => {
                let path = required_string(&arguments, "path")?;
                let old = arguments
                    .get("oldText")
                    .or_else(|| arguments.get("old_text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let new = arguments
                    .get("newText")
                    .or_else(|| arguments.get("new_text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                // REFUSE a stale edit before touching the file.
                //
                // An edit compares text. If the file moved on since the model
                // last looked, the text may still match — in a place the model
                // no longer means — and the change lands somewhere unintended.
                // Checking first turns a silently wrong edit into one retry.
                if let Some(set) = ajelix_agent::fs_read_set::read_set_from(&context.run_context.state)
                {
                    let is_absolute = std::path::Path::new(path).is_absolute()
                        || path.starts_with("~/")
                        || path.starts_with("$HOME/");
                    let current = if is_absolute {
                        self.tools.read_external(&self.project_id, path).await
                    } else {
                        self.tools.read(&self.project_id, path).await
                    };
                    // A read that fails here is not this guard's business: the
                    // edit will report the real problem.
                    if let Ok(current) = current {
                        // When a small/medium file is unread or stale, include its
                        // numbered contents right in the refusal and record the
                        // observation so the model can retry `edit_file` directly
                        // without burning an extra `read_file` round trip.
                        const INLINE_OBSERVE_MAX_BYTES: usize = 24 * 1024;
                        let inline_snapshot = |set: &ajelix_agent::fs_read_set::ReadSet| -> String {
                            if current.len() <= INLINE_OBSERVE_MAX_BYTES {
                                set.note_read(path, &current);
                                let numbered: String = current
                                    .lines()
                                    .enumerate()
                                    .map(|(i, line)| format!("{:>4} | {line}\n", i + 1))
                                    .collect();
                                format!(
                                    "\n\nCurrent contents of {path} (now observed — retry edit_file directly):\n{numbered}"
                                )
                            } else {
                                String::new()
                            }
                        };
                        match set.check(path, &current) {
                            Some(true) => {}
                            Some(false) => {
                                let extra = inline_snapshot(&set);
                                return Ok(ToolResult::error(
                                    format!(
                                        "FS_STALE_VERSION: this file changed since you read it. \
The text you are replacing may no longer mean what it did. Re-read the file, then retry \
the edit against its current contents.{extra}"
                                    ),
                                    "FS_STALE_VERSION",
                                ));
                            }
                            None => {
                                let extra = inline_snapshot(&set);
                                return Ok(ToolResult::error(
                                    format!(
                                        "FS_NOT_OBSERVED: read this file before editing it. \
An edit must reproduce exact bytes that you have actually seen. Read the file, then retry.{extra}"
                                    ),
                                    "FS_NOT_OBSERVED",
                                ));
                            }
                        }
                    }
                }
                // Multi-hunk atomic edits (`edits: [{oldText, newText}, ...]`)
                if let Some(edits_arr) = arguments.get("edits").and_then(Value::as_array) {
                    if edits_arr.is_empty() {
                        return Err(ajelix_agent::AgentError::new(
                            ajelix_agent::ErrorKind::InvalidInput,
                            "INVALID_ARGS: 'edits' array cannot be empty",
                        ));
                    }
                    let original = self
                        .tools
                        .read(&self.project_id, path)
                        .await
                        .map_err(|e| ajelix_agent::AgentError::new(ajelix_agent::ErrorKind::Tool, e.to_string()))?;
                    let mut updated = original.clone();
                    let mut total_added = 0usize;
                    let mut total_removed = 0usize;
                    for (idx, item) in edits_arr.iter().enumerate() {
                        let old_hunk = item
                            .get("oldText")
                            .or_else(|| item.get("old_text"))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let new_hunk = item
                            .get("newText")
                            .or_else(|| item.get("new_text"))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if old_hunk.is_empty() {
                            return Err(ajelix_agent::AgentError::new(
                                ajelix_agent::ErrorKind::InvalidInput,
                                format!("INVALID_ARGS: edits[{idx}].oldText must be non-empty"),
                            ));
                        }
                        match crate::tools::apply_text_edit(&updated, old_hunk, new_hunk) {
                            Ok(next) => {
                                updated = next;
                            }
                            Err(err) => {
                                let mut msg = format!("edits[{idx}]: {err}");
                                if !msg.contains("matched") {
                                    if let Some(hint) =
                                        nearest_line_hint(path, &updated, old_hunk)
                                    {
                                        msg.push_str(&hint);
                                    }
                                }
                                return Err(ajelix_agent::AgentError::new(
                                    ajelix_agent::ErrorKind::Tool,
                                    msg,
                                ));
                            }
                        }
                        let (a, r) = diff_counts(Some(old_hunk), new_hunk);
                        total_added += a;
                        total_removed += r;
                    }
                    self.tools
                        .write(
                            &context.chat_id.to_string(),
                            &self.project_id,
                            path,
                            &updated,
                            Some(&cancellation),
                        )
                        .await
                        .map_err(|e| ajelix_agent::AgentError::new(ajelix_agent::ErrorKind::Tool, e.to_string()))?;
                    if let Some(set) =
                        ajelix_agent::fs_read_set::read_set_from(&context.run_context.state)
                    {
                        set.note_write(path, &updated);
                    }
                    let mut summary = format!(
                        "Edited {path} ({} hunks, +{total_added} \u{2212}{total_removed})",
                        edits_arr.len()
                    );
                    if let Some(snippet) = format_post_edit_snippet(&original, &updated) {
                        summary.push('\n');
                        summary.push_str(&snippet);
                    }
                    let mut metadata = Map::new();
                    metadata.insert("added".into(), serde_json::json!(total_added));
                    metadata.insert("removed".into(), serde_json::json!(total_removed));
                    metadata.insert("created".into(), serde_json::json!(false));
                    let mut result = ToolResult::file_operation(
                        summary,
                        vec![path.into()],
                        Some(vec![path.into()]),
                    );
                    result.metadata = Some(metadata);
                    return Ok(result);
                }

                let before_edit = self.tools.read(&self.project_id, path).await.ok();
                let edited = self.tools
                    .edit(
                        &context.chat_id.to_string(),
                        &self.project_id,
                        path,
                        old,
                        new,
                        Some(&cancellation),
                    )
                    .await;
                let after_edit = if edited.is_ok() {
                    self.tools.read(&self.project_id, path).await.ok()
                } else {
                    None
                };
                if let (Some(updated), Some(set)) = (
                    after_edit.as_deref(),
                    ajelix_agent::fs_read_set::read_set_from(&context.run_context.state),
                ) {
                    set.note_write(path, updated);
                }
                match edited {
                    Ok(()) => {
                        let (added, removed) = diff_counts(Some(old), new);
                        let mut summary = format!("Edited {path} (+{added} \u{2212}{removed})");
                        if let (Some(before), Some(after)) =
                            (before_edit.as_deref(), after_edit.as_deref())
                        {
                            if let Some(snippet) = format_post_edit_snippet(before, after) {
                                summary.push('\n');
                                summary.push_str(&snippet);
                            }
                        }
                        let mut metadata = Map::new();
                        metadata.insert("added".into(), serde_json::json!(added));
                        metadata.insert("removed".into(), serde_json::json!(removed));
                        metadata.insert("created".into(), serde_json::json!(false));
                        let mut result = ToolResult::file_operation(
                            summary,
                            vec![path.into()],
                            Some(vec![path.into()]),
                        );
                        result.metadata = Some(metadata);
                        Ok(result)
                    }
                    Err(err) => {
                        let mut msg = err.to_string();
                        if let Ok(content) = self.tools.read(&self.project_id, path).await {
                            if let Some(hint) = nearest_line_hint(path, &content, old) {
                                msg.push_str(&hint);
                            }
                        }
                        Err(crate::error::error(msg))
                    }
                }
            }
            FsKind::Glob => {
                // `glob` matches FILE NAMES. It used to share the grep branch
                // below, so `glob("*.rs")` searched every file for the literal
                // text "*.rs" and reported "No matches found" on a full project.
                let pattern = required_string(&arguments, "pattern")?;
                let scope_path = arguments.get("path").and_then(Value::as_str);
                let limit = arguments
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|value| value as usize);
                self.tools
                    .glob_scoped(&self.project_id, pattern, scope_path, limit, Some(cancellation))
                    .await
                    .map(|matches| {
                        let output = if matches.is_empty() {
                            "No files matched.".to_string()
                        } else {
                            matches
                                .into_iter()
                                .map(|m| m.path)
                                .collect::<Vec<_>>()
                                .join("\n")
                        };
                        ToolResult::success(output)
                    })
            }
            FsKind::Grep => {
                let query = required_string(&arguments, "query")?;
                let scope_path = arguments.get("path").and_then(Value::as_str);
                let include = arguments.get("include").and_then(Value::as_str);
                let case_insensitive = arguments
                    .get("case_insensitive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let use_regex = arguments
                    .get("regex")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let limit = arguments
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|value| value as usize);
                let effective_limit = limit.unwrap_or(200).min(500);
                self.tools
                    .search_with_options(
                        &self.project_id,
                        query,
                        scope_path,
                        limit,
                        case_insensitive,
                        include,
                        use_regex,
                        Some(cancellation),
                    )
                    .await
                    .map(|matches| {
                        let hit_cap = matches.len() >= effective_limit;
                        let single_file_scope = scope_path
                            .map(str::trim)
                            .is_some_and(|s| !s.is_empty() && !s.ends_with('/') && !s.ends_with('\\'))
                            && matches
                                .first()
                                .is_some_and(|first| matches.iter().all(|m| m.path == first.path));
                        let mut output = if matches.is_empty() {
                            "No matches found.".into()
                        } else {
                            let mut grouped = String::new();
                            let mut current_path: Option<&str> = None;
                            let mut file_hits: usize = 0;
                            for m in &matches {
                                if current_path != Some(m.path.as_str()) {
                                    if let Some(prev) = current_path {
                                        if !single_file_scope && file_hits >= 15 {
                                            grouped.push_str(&format!(
                                                "  ... (capped at 15 matches in {prev}; pass path=\"{prev}\" for all)\n"
                                            ));
                                        }
                                    }
                                    if !grouped.is_empty() {
                                        grouped.push('\n');
                                    }
                                    grouped.push_str(&m.path);
                                    grouped.push_str(":\n");
                                    current_path = Some(m.path.as_str());
                                    file_hits = 0;
                                }
                                file_hits += 1;
                                grouped.push_str(&format!(
                                    "  {}:{}: {}\n",
                                    m.line_number, m.column, m.line
                                ));
                            }
                            if let Some(prev) = current_path {
                                if !single_file_scope && file_hits >= 15 {
                                    grouped.push_str(&format!(
                                        "  ... (capped at 15 matches in {prev}; pass path=\"{prev}\" for all)\n"
                                    ));
                                }
                            }
                            grouped.trim_end().to_owned()
                        };
                        if hit_cap {
                            output.push_str(&format!(
                                "\n[Results truncated at {effective_limit} matches — narrow with path, include, or a more specific regex.]"
                            ));
                        }
                        ToolResult::success(output)
                    })
            }
            FsKind::Bash => {
                let command = required_string(&arguments, "command")?;
                let seconds = arguments
                    .get("timeout_seconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(120)
                    .clamp(1, 600);
                // A shell command runs with the user's full authority: it can
                // read and write anywhere, whatever path rules we apply to the
                // file tools. No analyser can contain that honestly, so it is
                // gated by APPROVAL instead — the same mechanism `question`
                // uses, which suspends the run until the client answers.
                //
                // A refusal is a normal tool result, not a crash: the model can
                // then propose a project-relative command or ask for what it
                // needs.
                // A saved approval skips the prompt entirely: the whole point of
                // "allow always" is not asking again for the same action.
                //
                // The project's approval MODE decides whether a prompt happens
                // at all. `Auto` is the default: gating every `ls` makes the
                // tool unusable and trains people to click through without
                // reading, which is worse than no gate.
                let mode = self.tools.shell_approval_mode(&self.project_id);
                let pre_approved = mode == crate::workspace::ShellApprovalMode::Auto
                    || self.tools.shell_is_approved(&self.project_id, command).await;
                if !pre_approved {
                    match request_shell_approval(command, &context, &cancellation).await {
                        Approval::Denied(result) => return Ok(result),
                        Approval::Once => {}
                        Approval::Always => {
                            // Best-effort: failing to persist must not run the
                            // command the user approved only once.
                            let _ = self.tools.approve_shell_pattern(&self.project_id, command).await;
                        }
                    }
                }
                self.tools
                    .bash(
                        &context.chat_id.to_string(),
                        &self.project_id,
                        command,
                        Duration::from_secs(seconds),
                        Some(cancellation),
                    )
                    .await
                    .map(format_shell_result)
            }
        };
        result.map_err(|error| {
            // An argument problem is the model's to fix, and it can only fix
            // what it can see. The tool layer reports these with a stable
            // prefix, so echoing the schema turns "missing required string
            // argument: path" into a self-correcting turn rather than a guess.
            let message = error.to_string();
            let is_argument_problem = message.starts_with("missing required")
                || message.starts_with("invalid argument");
            if is_argument_problem {
                ajelix_agent::AgentError::new(
                    ajelix_agent::ErrorKind::InvalidInput,
                    format!(
                        "INVALID_ARGS: {message}. Expected arguments: {}",
                        self.parameters_schema()
                    ),
                )
            } else {
                ajelix_agent::AgentError::new(ajelix_agent::ErrorKind::Tool, message)
            }
        })
    }
}

/// Find the line window in `content` closest to the first non-empty line of
/// `needle` so an `edit_file` target mismatch self-corrects on the next turn.
fn nearest_line_hint(path: &str, content: &str, needle: &str) -> Option<String> {
    let probe = needle
        .lines()
        .map(str::trim)
        .find(|line| line.len() >= 4)?;
    let probe_tokens: Vec<String> = probe
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|t| t.len() >= 2)
        .map(|t| t.to_ascii_lowercase())
        .collect();
    if probe_tokens.is_empty() {
        return None;
    }

    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return None;
    }

    let mut best_idx: Option<usize> = None;
    let mut best_score = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        let low = line.to_ascii_lowercase();
        let score = probe_tokens
            .iter()
            .filter(|tok| low.contains(tok.as_str()))
            .count();
        if score > best_score {
            best_score = score;
            best_idx = Some(idx);
        }
    }

    let center = best_idx.filter(|_| best_score > 0)?;
    let start = center.saturating_sub(4);
    let end = (center + 5).min(lines.len());
    let mut out = format!("\nNearest matching lines in {path}:\n");
    for (idx, line) in lines[start..end].iter().enumerate() {
        let line_no = start + idx + 1;
        out.push_str(&format!("{line_no:>4} | {line}\n"));
    }
    Some(out)
}

fn image_media_type(path: &str) -> Option<&'static str> {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

fn is_pdf_path(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// Format a text file with 1-based line numbers, honoring `offset` / `limit`
/// and bounding every read to `MAX_READ_BYTES` (32 KiB) so large files never
/// blow the prompt context or destroy KV cache reuse.
pub(super) fn format_text_file_window(
    path: &str,
    content: &str,
    offset: Option<usize>,
    limit: Option<usize>,
) -> String {
    const DEFAULT_LIMIT_LINES: usize = 300;
    const MAX_LIMIT_LINES: usize = 1000;
    const MAX_READ_BYTES: usize = 32 * 1024;
    const MAX_LINE_CHARS: usize = 2000;

    if content.is_empty() {
        return format!("[{path} is empty (0 lines)]");
    }

    let lines: Vec<&str> = content.lines().collect();
    let total_lines = lines.len();
    let total_bytes = content.len();

    // Accept both 0-based (0 => line 1) and 1-based (1 => line 1) offsets.
    let start_line_1based = offset.unwrap_or(1).max(1);
    let max_lines = limit
        .unwrap_or(DEFAULT_LIMIT_LINES)
        .clamp(1, MAX_LIMIT_LINES);

    if start_line_1based > total_lines {
        return format!(
            "[offset {start_line_1based} is past end of {path} ({total_lines} lines total)]"
        );
    }

    let start_idx = start_line_1based - 1;
    let end_idx_cap = (start_idx + max_lines).min(total_lines);

    let mut out = String::new();
    let mut last_shown_1based = start_line_1based - 1;
    let mut byte_capped = false;

    for (idx, raw_line) in lines[start_idx..end_idx_cap].iter().enumerate() {
        let line_no = start_line_1based + idx;
        let line_text = if raw_line.chars().count() > MAX_LINE_CHARS {
            let truncated: String = raw_line.chars().take(MAX_LINE_CHARS).collect();
            format!("{truncated} ... [line truncated]")
        } else {
            (*raw_line).to_owned()
        };
        let formatted = format!("{line_no:>5} | {line_text}\n");
        if !out.is_empty() && out.len() + formatted.len() > MAX_READ_BYTES {
            byte_capped = true;
            break;
        }
        out.push_str(&formatted);
        last_shown_1based = line_no;
    }

    let is_partial = start_line_1based > 1 || last_shown_1based < total_lines || byte_capped;
    if is_partial {
        let next_offset = last_shown_1based + 1;
        if last_shown_1based < total_lines {
            let outline = extract_unread_symbol_outline(&lines, last_shown_1based, 25);
            out.push_str(&format!(
                "\n[Showing lines {start_line_1based}-{last_shown_1based} of {total_lines} ({total_bytes} bytes). Use read_file(path=\"{path}\", offset={next_offset}, limit={max_lines}) to read more, or grep to jump directly to a symbol.{}]",
                outline.map(|s| format!("\nSymbols in unread tail: {s}")).unwrap_or_default()
            ));
        } else {
            out.push_str(&format!(
                "\n[Showing lines {start_line_1based}-{last_shown_1based} of {total_lines} ({total_bytes} bytes).]"
            ));
        }
    }

    out
}

/// Cap a single shell stream (`stdout` or `stderr`) for prompt injection using
/// a head+tail window (4 KiB head + 12 KiB tail = 16 KiB max) and spilling the
/// full stream to a temp file when oversized so noisy builds don't blow context.
fn cap_shell_stream(
    stream_name: &str,
    text: &str,
    existing_spill: Option<&str>,
) -> (String, Option<String>) {
    const MAX_PROMPT_BYTES: usize = 16 * 1024;
    const HEAD_BYTES: usize = 4 * 1024;
    const TAIL_BYTES: usize = 12 * 1024;

    if text.len() <= MAX_PROMPT_BYTES {
        return (text.to_owned(), existing_spill.map(str::to_owned));
    }

    let spill_path = if let Some(p) = existing_spill {
        Some(p.to_owned())
    } else {
        let path = std::env::temp_dir().join(format!(
            "ajelix-bash-{stream_name}-{}.log",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, text.as_bytes())
            .ok()
            .map(|_| path.to_string_lossy().into_owned())
    };

    let mut head_end = HEAD_BYTES.min(text.len());
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    if let Some(nl) = text[..head_end].rfind('\n') {
        if nl > HEAD_BYTES / 2 {
            head_end = nl + 1;
        }
    }

    let mut tail_start = text.len().saturating_sub(TAIL_BYTES);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if let Some(nl) = text[tail_start..].find('\n') {
        if nl < TAIL_BYTES / 4 {
            tail_start += nl + 1;
        }
    }

    if tail_start <= head_end {
        return (text.to_owned(), spill_path);
    }

    let omitted_bytes = tail_start - head_end;
    let omitted_lines = text[head_end..tail_start].lines().count();
    let spill_note = spill_path.as_deref().unwrap_or("(unavailable)");
    let combined = format!(
        "{}\n... [{stream_name} middle truncated: {omitted_bytes} bytes ({omitted_lines} lines) omitted; full output: {spill_note}] ...\n{}",
        &text[..head_end],
        &text[tail_start..],
    );
    (combined, spill_path)
}

/// Shape a finished shell run into what the model reads.
///
/// Two rules, both learned from measured sessions:
///
/// 1. A non-zero exit is a RESULT, not a tool failure. The command ran and
///    reported something; a failing `go test` is the normal state of writing
///    code. Only infrastructure problems (spawn failure, timeout,
///    cancellation) are errors. Flagging every failing test as a malfunction
///    made ordinary sessions look like a 20% error rate and taught the model to
///    treat real information as an alarm.
/// 2. Truncation names where the rest is. A bare "truncated" is a dead end:
///    the answer may be in the part the model cannot see.
/// Extract a compact outline of top-level symbols in unread lines so the model
/// can jump straight to the right `offset` in one call instead of linear paging.
fn extract_unread_symbol_outline(
    lines: &[&str],
    start_idx: usize,
    max_symbols: usize,
) -> Option<String> {
    if start_idx >= lines.len() || max_symbols == 0 {
        return None;
    }
    let mut found = Vec::new();
    for (rel_idx, raw) in lines[start_idx..].iter().enumerate() {
        let trimmed = raw.trim_start();
        let indent = raw.len().saturating_sub(trimmed.len());
        if indent > 8 || trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') {
            continue;
        }
        let stripped = trimmed
            .trim_start_matches("pub(crate) ")
            .trim_start_matches("pub(super) ")
            .trim_start_matches("pub ")
            .trim_start_matches("export ")
            .trim_start_matches("default ")
            .trim_start_matches("async ")
            .trim_start_matches("unsafe ");
        let sym = [
            "fn ",
            "struct ",
            "enum ",
            "trait ",
            "impl ",
            "class ",
            "def ",
            "interface ",
            "function ",
        ]
        .iter()
        .find_map(|kw| {
            let rest = stripped.strip_prefix(kw)?;
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':')
                .collect();
            if name.is_empty() {
                None
            } else {
                Some(format!("{}{}(L{})", kw, name, start_idx + rel_idx + 1))
            }
        });
        if let Some(entry) = sym {
            found.push(entry);
            if found.len() >= max_symbols {
                break;
            }
        }
    }
    if found.is_empty() {
        None
    } else {
        Some(found.join(", "))
    }
}

/// Render a compact numbered snippet around the edited region so the model
/// can immediately verify indentation, braces, and resulting line numbers
/// without spending an extra `read_file` turn.
fn format_post_edit_snippet(before: &str, after: &str) -> Option<String> {
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();
    if new_lines.is_empty() {
        return None;
    }
    // Find first differing line from the top.
    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    // Find matching suffix from the bottom without overlapping prefix.
    let mut suffix = 0usize;
    while suffix < old_lines.len().saturating_sub(prefix)
        && suffix < new_lines.len().saturating_sub(prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let changed_start = prefix;
    let changed_end = new_lines.len().saturating_sub(suffix);
    if changed_start == changed_end && old_lines.len() == new_lines.len() {
        return None;
    }
    const CONTEXT: usize = 2;
    const MAX_SNIPPET_LINES: usize = 24;
    let view_start = changed_start.saturating_sub(CONTEXT);
    let view_end = (changed_end + CONTEXT).min(new_lines.len());
    let capped_end = view_end.min(view_start + MAX_SNIPPET_LINES);
    let mut out = String::new();
    for (idx, line) in new_lines[view_start..capped_end].iter().enumerate() {
        let line_no = view_start + idx + 1;
        out.push_str(&format!("{line_no:>4} | {line}\n"));
    }
    if capped_end < view_end {
        out.push_str(&format!(
            " ... ({} more edited lines omitted)\n",
            view_end - capped_end
        ));
    }
    Some(out.trim_end().to_owned())
}

/// Extract high-signal compiler/test error lines (plus immediate assertion or
/// file:line context lines) from large failed shell outputs so verbose warnings
/// do not bury the actual failure.
fn extract_shell_error_digest(stdout: &str, stderr: &str) -> Option<String> {
    if stdout.len() + stderr.len() <= 3_000 {
        return None;
    }
    let mut errors = Vec::new();
    let mut warnings = 0usize;
    let mut follow_context = 0usize;
    for line in stderr.lines().chain(stdout.lines()) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            follow_context = 0;
            continue;
        }
        let low = trimmed.to_ascii_lowercase();
        if low.starts_with("warning:") || low.contains(": warning ") {
            warnings += 1;
            follow_context = 0;
            continue;
        }
        let is_error_head = trimmed.starts_with("error[")
            || low.starts_with("error:")
            || trimmed.contains("error TS")
            || trimmed.contains(": error CS")
            || trimmed.contains("FAILED")
            || trimmed.starts_with("FAIL\t")
            || trimmed.contains("panicked at")
            || trimmed.starts_with("Traceback")
            || trimmed.starts_with("AssertionError")
            || trimmed.starts_with("E   ")
            || low.contains("exception:");
        let is_location_or_diff = trimmed.starts_with("--> ")
            || trimmed.starts_with("left:")
            || trimmed.starts_with("right:")
            || trimmed.starts_with("assertion `");
        if is_error_head {
            if errors.len() < 32 {
                errors.push(trimmed.chars().take(220).collect::<String>());
            }
            follow_context = 3;
        } else if is_location_or_diff || follow_context > 0 {
            if errors.len() < 32 {
                errors.push(trimmed.chars().take(220).collect::<String>());
            }
            follow_context = follow_context.saturating_sub(1);
        }
    }
    if errors.is_empty() {
        return None;
    }
    Some(format!(
        "[ERROR DIGEST — {} error lines highlighted, {} warnings in output]\n{}\n\n",
        errors.len(),
        warnings,
        errors.join("\n")
    ))
}

/// Strip ANSI/VT escape sequences (CSI color/cursor codes and OSC sequences)
/// so shell output is clean for both error extraction and model comprehension.
fn strip_ansi_codes(input: &str) -> std::borrow::Cow<'_, str> {
    if !input.as_bytes().contains(&0x1b) {
        return std::borrow::Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            if i + 1 < bytes.len() && bytes[i + 1] == b'[' {
                // CSI sequence: ESC [ ... final byte in 0x40..=0x7E
                i += 2;
                while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1] == b']' {
                // OSC sequence: ESC ] ... BEL (0x07) or ST (ESC \)
                i += 2;
                while i < bytes.len() {
                    if bytes[i] == 0x07 {
                        i += 1;
                        break;
                    }
                    if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            // Two-byte ESC sequence
            i = (i + 2).min(bytes.len());
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    std::borrow::Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

pub(super) fn format_shell_result(output: crate::process::ProcessOutput) -> ToolResult {
    let clean_stdout = strip_ansi_codes(&output.stdout);
    let clean_stderr = strip_ansi_codes(&output.stderr);
    let error_digest = if !output.success && output.exit_code.is_some() {
        extract_shell_error_digest(&clean_stdout, &clean_stderr)
    } else {
        None
    };
    let (stdout_view, stdout_spill) =
        cap_shell_stream("stdout", &clean_stdout, output.stdout_spill.as_deref());
    let (stderr_view, stderr_spill) =
        cap_shell_stream("stderr", &clean_stderr, output.stderr_spill.as_deref());

    let mut text = if output.exit_code.is_none() && output.success {
        // Adopted into a background job — never pretend it exited 0.
        format!("status: running_in_background\nstdout:\n{stdout_view}\nstderr:\n{stderr_view}")
    } else {
        format!(
            "{}exit_code: {}\nstdout:\n{}\nstderr:\n{}",
            error_digest.unwrap_or_default(),
            output
                .exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "unknown".into()),
            stdout_view,
            stderr_view
        )
    };
    if output.stdout_truncated {
        text.push_str(&format!(
            "\n[stdout truncated: showing the LAST {} bytes only. Full output: {}]",
            crate::process::DEFAULT_PROCESS_OUTPUT_LIMIT,
            stdout_spill.as_deref().unwrap_or("(unavailable)")
        ));
    }
    if output.stderr_truncated {
        text.push_str(&format!(
            "\n[stderr truncated: showing the LAST {} bytes only. Full output: {}]",
            crate::process::DEFAULT_PROCESS_OUTPUT_LIMIT,
            stderr_spill.as_deref().unwrap_or("(unavailable)")
        ));
    }
    // The exit marker goes LAST so it reads as a conclusion, not a preamble.
    match (output.exit_code, output.success) {
        (Some(0), true) => {}
        (None, true) => {}
        (Some(code), _) => text.push_str(&format!("\n[exit code: {code}]")),
        (None, false) => text.push_str("\n[killed by signal]"),
    }
    ToolResult::success(text)
}

/// Retrieves exact archived observations by durable message id. Compaction
/// changes only the active prompt; the JSONL history remains complete.
pub struct RecallTool {
    pub(super) storage: Arc<Storage>,
}

impl RecallTool {
    pub fn new(storage: Arc<Storage>) -> Self {
        Self { storage }
    }

    async fn history(&self, chat_id: Uuid) -> ajelix_agent::Result<crate::models::ChatHistory> {
        let storage = self.storage.clone();
        let chat_id = chat_id.to_string();
        tokio::task::spawn_blocking(move || storage.load_chat(&chat_id))
            .await
            .map_err(|error| {
                ajelix_agent::AgentError::new(ajelix_agent::ErrorKind::Store, error.to_string())
            })?
            .map_err(engine_error)
    }
}

#[async_trait]
impl AgentTool for RecallTool {
    fn name(&self) -> &str {
        "recall"
    }

    fn description(&self) -> &str {
        "Retrieve or search archived conversation history in this chat (including turns before compaction). Supports exact `id` lookup (with optional `around` neighbor turns and `offset`/`max_chars` paging), ranked multi-term `query` search across messages and tool calls, or `timeline: true` to browse chronological user/assistant milestones."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "Message GUID from an archived-output citation, search hit, or timeline entry"},
                "around": {"type": "integer", "minimum": 0, "maximum": 5, "description": "With `id`, also return +/- N neighboring messages for full surrounding context (default 0)"},
                "offset": {"type": "integer", "minimum": 0, "description": "Character offset for `id` retrieval, or entry offset for `timeline` mode"},
                "max_chars": {"type": "integer", "minimum": 200, "maximum": 40000, "description": "Max characters to return for `id` retrieval (default 12000)"},
                "query": {"type": "string", "description": "Keywords or phrase to search across all archived messages and tool call arguments (case-insensitive ranked search)"},
                "role": {"type": "string", "enum": ["user", "assistant", "tool"], "description": "Optional role filter for `query` or `timeline`"},
                "tool": {"type": "string", "description": "Optional tool name filter (e.g. 'bash', 'read_file')"},
                "timeline": {"type": "boolean", "description": "When true, list chronological user and assistant milestones in this chat with their IDs"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 30, "description": "Maximum search or timeline results (default 8 for search, 20 for timeline)"}
            }
        })
    }

    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_secs(15))
    }

    async fn validate_arguments(
        &self,
        arguments: &Value,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<bool> {
        let has_text = ["id", "query"].iter().any(|key| {
            arguments
                .get(*key)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
        });
        let timeline = arguments
            .get("timeline")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(has_text || timeline)
    }

    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let id = arguments
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let query = arguments
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let timeline = arguments
            .get("timeline")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let role_filter = arguments
            .get("role")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let tool_filter = arguments
            .get("tool")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        if let Some(id_text) = id {
            let Ok(id) = Uuid::parse_str(id_text) else {
                return Ok(ToolResult::error(
                    "id must be a valid message GUID.",
                    "RECALL_INVALID_ID",
                ));
            };
            let id_text = id.to_string();
            let around = arguments
                .get("around")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(5) as usize;
            let offset = arguments
                .get("offset")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let max_chars = arguments
                .get("max_chars")
                .and_then(Value::as_u64)
                .unwrap_or(12_000)
                .clamp(200, 40_000) as usize;

            let history = self.history(context.chat_id).await?;
            let messages: Vec<ChatMessage> = history
                .messages
                .into_iter()
                .filter(|m| !chat_message_is_checkpoint(m))
                .collect();
            let Some(pos) = messages.iter().position(|message| message.id == id_text) else {
                return Ok(ToolResult::error(
                    format!("No archived message with id {id} exists in this chat."),
                    "RECALL_NOT_FOUND",
                ));
            };
            if around == 0 {
                let body = recall_searchable_text(&messages[pos], true);
                return Ok(ToolResult::success(slice_chars_with_notice(
                    &body, offset, max_chars,
                )));
            }
            let start = pos.saturating_sub(around);
            let end = (pos + around + 1).min(messages.len());
            let per_msg_cap = (max_chars / (end - start).max(1)).max(800);
            let formatted = (start..end)
                .map(|idx| {
                    let msg = &messages[idx];
                    let marker = if idx == pos { " <<< TARGET" } else { "" };
                    let body = recall_searchable_text(msg, true);
                    let excerpt = if idx == pos {
                        slice_chars_with_notice(&body, offset, max_chars)
                    } else {
                        slice_chars_with_notice(&body, 0, per_msg_cap)
                    };
                    format!(
                        "[#{} id={} role={} tool={} at={}]{marker}\n{excerpt}",
                        idx + 1,
                        msg.id,
                        msg.role,
                        chat_message_tool_name(msg),
                        msg.created_at
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n---\n\n");
            return Ok(ToolResult::success(formatted));
        }

        let history = self.history(context.chat_id).await?;
        let messages: Vec<ChatMessage> = history
            .messages
            .into_iter()
            .filter(|m| !chat_message_is_checkpoint(m))
            .collect();

        if timeline {
            let limit = arguments
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(20)
                .clamp(1, 30) as usize;
            let offset = arguments
                .get("offset")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let filtered: Vec<(usize, &ChatMessage)> = messages
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    if let Some(ref rf) = role_filter {
                        if !m.role.eq_ignore_ascii_case(rf) {
                            return false;
                        }
                    } else {
                        // Default timeline shows substantive conversation milestones:
                        // all user messages + assistant messages with actual prose
                        // (skipping raw tool outputs and empty pure-tool-call turns).
                        if m.role == "tool" {
                            return false;
                        }
                        if m.role == "assistant" && m.content.trim().is_empty() {
                            return false;
                        }
                    }
                    if let Some(ref tf) = tool_filter {
                        if !chat_message_tool_name(m).to_ascii_lowercase().contains(tf) {
                            return false;
                        }
                    }
                    !recall_searchable_text(m, true).trim().is_empty()
                })
                .collect();
            let total = filtered.len();
            if total == 0 {
                return Ok(ToolResult::success(
                    "No matching timeline entries exist in this chat.",
                ));
            }
            let page: Vec<String> = filtered
                .into_iter()
                .skip(offset)
                .take(limit)
                .map(|(idx, m)| {
                    let text = if role_filter.is_none() && !m.content.trim().is_empty() {
                        m.content.clone()
                    } else {
                        recall_searchable_text(m, true)
                    };
                    let preview = compact_one_line(&text, 180);
                    format!(
                        "#{} id={} role={} tool={} at={}\n  {preview}",
                        idx + 1,
                        m.id,
                        m.role,
                        chat_message_tool_name(m),
                        m.created_at
                    )
                })
                .collect();
            return Ok(ToolResult::success(format!(
                "Timeline entries {}-{} of {total} (total non-checkpoint messages: {}):\n\n{}\n\nCall recall with id=<guid> (and optional around=2) to inspect any turn in full.",
                offset + 1,
                (offset + page.len()).min(total),
                messages.len(),
                page.join("\n\n")
            )));
        }

        let Some(query) = query else {
            return Ok(ToolResult::error(
                "Provide id (exact retrieval), query (ranked search), or timeline=true (browse turns).",
                "RECALL_MISSING_ARGUMENT",
            ));
        };
        let limit = arguments
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(8)
            .clamp(1, 20) as usize;

        let ranked = search_archived_messages(
            &messages,
            query,
            role_filter.as_deref(),
            tool_filter.as_deref(),
            limit,
        );
        if ranked.is_empty() {
            return Ok(ToolResult::success(format!(
                "No archived messages in this chat matched {}. Try fewer/broader keywords or call recall(timeline=true) to browse turns.",
                serde_json::to_string(query).unwrap_or_else(|_| format!("\"{query}\""))
            )));
        }
        let results = ranked
            .into_iter()
            .map(|hit| {
                format!(
                    "#{} id={} role={} tool={} score={:.2} matched={}/{}\n{}",
                    hit.index + 1,
                    hit.message.id,
                    hit.message.role,
                    chat_message_tool_name(hit.message),
                    hit.score,
                    hit.matched_terms,
                    hit.total_terms,
                    hit.snippet
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        Ok(ToolResult::success(format!(
            "{results}\n\nCall recall with id=<guid> (optionally around=2) to retrieve the complete original content."
        )))
    }
}

struct RecallHit<'a> {
    index: usize,
    message: &'a ChatMessage,
    score: f64,
    matched_terms: usize,
    total_terms: usize,
    snippet: String,
}

fn recall_tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | ':') {
            current.push(ch.to_ascii_lowercase());
        } else if !current.is_empty() {
            let trimmed = current.trim_matches(|c| matches!(c, '.' | '-' | '/' | ':'));
            if !trimmed.is_empty() {
                tokens.push(trimmed.to_owned());
            }
            current.clear();
        }
    }
    if !current.is_empty() {
        let trimmed = current.trim_matches(|c| matches!(c, '.' | '-' | '/' | ':'));
        if !trimmed.is_empty() {
            tokens.push(trimmed.to_owned());
        }
    }
    // Also index sub-parts split on `/`, `:`, `.`, `-`, `_` so e.g. `tok/s` matches `tok` and `s`.
    let mut expanded = Vec::with_capacity(tokens.len() * 2);
    for tok in tokens {
        if tok.contains(['/', ':', '.', '-', '_']) {
            for part in tok.split(['/', ':', '.', '-', '_']) {
                if part.len() >= 2 || part.chars().all(|c| c.is_ascii_digit()) {
                    expanded.push(part.to_owned());
                }
            }
        }
        expanded.push(tok);
    }
    expanded
}

fn recall_query_terms(query: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "per", "from", "that", "this", "what", "into", "about",
        "was", "were", "have", "has", "did", "does", "are", "how", "why", "can", "you", "your",
    ];
    let raw = recall_tokenize(query);
    let mut unique = Vec::new();
    for tok in &raw {
        if !unique.iter().any(|u| u == tok) {
            unique.push(tok.clone());
        }
    }
    let filtered: Vec<String> = unique
        .iter()
        .filter(|t| {
            (t.len() >= 2 || t.chars().all(|c| c.is_ascii_digit()))
                && !STOP.contains(&t.as_str())
        })
        .cloned()
        .collect();
    if filtered.is_empty() { unique } else { filtered }
}

fn recall_searchable_text(message: &ChatMessage, include_recall_calls: bool) -> String {
    let mut out = message.content.clone();
    if let Some(meta) = &message.metadata {
        let calls = meta
            .get("ToolCalls")
            .or_else(|| meta.get("toolCalls"))
            .and_then(Value::as_array);
        if let Some(calls) = calls {
            for call in calls {
                let func = call.get("function");
                let name = func
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !include_recall_calls && name.eq_ignore_ascii_case("recall") {
                    continue;
                }
                let args = func
                    .and_then(|f| f.get("arguments"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !name.is_empty() || !args.is_empty() {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(&format!("[tool_call {name}] {args}"));
                }
            }
        }
    }
    out
}

fn search_archived_messages<'a>(
    messages: &'a [ChatMessage],
    query: &str,
    role_filter: Option<&str>,
    tool_filter: Option<&str>,
    limit: usize,
) -> Vec<RecallHit<'a>> {
    let query_lower = query.to_ascii_lowercase();
    let terms = recall_query_terms(query);
    if terms.is_empty() {
        return Vec::new();
    }
    let wants_recall_tool = tool_filter.is_some_and(|tf| tf.contains("recall"));

    let docs: Vec<(usize, &ChatMessage, String, String, Vec<String>)> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            if let Some(rf) = role_filter {
                if !m.role.eq_ignore_ascii_case(rf) {
                    return false;
                }
            }
            let tool_name = chat_message_tool_name(m).to_ascii_lowercase();
            // Skip previous `recall` tool results so earlier recall queries/misses
            // never echo back and outrank the original source messages.
            if !wants_recall_tool && m.role == "tool" && tool_name == "recall" {
                return false;
            }
            if let Some(tf) = tool_filter {
                if !tool_name.contains(tf) {
                    return false;
                }
            }
            true
        })
        .map(|(idx, m)| {
            let text = recall_searchable_text(m, wants_recall_tool);
            let lower = text.to_ascii_lowercase();
            let tokens = recall_tokenize(&text);
            (idx, m, text, lower, tokens)
        })
        .filter(|(_, _, text, _, _)| !text.trim().is_empty())
        .collect();

    if docs.is_empty() {
        return Vec::new();
    }

    let n = docs.len() as f64;
    let avg_dl = (docs.iter().map(|d| d.4.len()).sum::<usize>() as f64 / n).max(1.0);

    // Document frequency per query term.
    let mut df: Vec<usize> = vec![0; terms.len()];
    for (_, _, _, lower, tokens) in &docs {
        for (ti, term) in terms.iter().enumerate() {
            if tokens.iter().any(|t| t == term || t.contains(term.as_str()))
                || lower.contains(term.as_str())
            {
                df[ti] += 1;
            }
        }
    }

    const K1: f64 = 1.2;
    const B: f64 = 0.75;
    let mut hits = Vec::new();
    for (idx, msg, text, lower, tokens) in docs {
        let dl = tokens.len().max(1) as f64;
        let mut bm25 = 0.0;
        let mut matched_terms = 0usize;
        for (ti, term) in terms.iter().enumerate() {
            let exact_tf = tokens.iter().filter(|t| *t == term).count();
            let substr_tf = if exact_tf > 0 {
                exact_tf
            } else {
                lower.matches(term.as_str()).count()
            };
            if substr_tf == 0 {
                continue;
            }
            matched_terms += 1;
            let tf = substr_tf as f64;
            let idf = (1.0 + (n - df[ti] as f64 + 0.5) / (df[ti] as f64 + 0.5)).ln();
            let norm = tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * (dl / avg_dl)));
            bm25 += idf * norm;
        }
        if matched_terms == 0 {
            continue;
        }
        let coverage = (matched_terms as f64 / terms.len() as f64).powf(1.5);
        let mut score = bm25 * (0.25 + 0.75 * coverage);
        if lower.contains(&query_lower) {
            score += 4.0;
        }
        // Slight recency tie-breaker.
        score += (idx as f64 / (messages.len().max(1) as f64)) * 0.05;

        let snippet = centered_snippet(&text, &lower, &terms, 550);
        hits.push(RecallHit {
            index: idx,
            message: msg,
            score,
            matched_terms,
            total_terms: terms.len(),
            snippet,
        });
    }

    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.index.cmp(&a.index))
    });
    hits.truncate(limit);
    hits
}

/// Extract a snippet centered around the densest cluster of matching terms.
fn centered_snippet(text: &str, lower: &str, terms: &[String], window_chars: usize) -> String {
    let total_chars = text.chars().count();
    if total_chars <= window_chars {
        return text.to_owned();
    }
    // Collect match char positions across all query terms (capped to stay O(1) on huge logs).
    let mut positions: Vec<usize> = Vec::new();
    for term in terms {
        for (byte_pos, _) in lower.match_indices(term.as_str()).take(32) {
            let char_pos = lower[..byte_pos].chars().count();
            positions.push(char_pos);
        }
    }
    positions.sort_unstable();
    let center = if positions.is_empty() {
        0
    } else {
        // Sliding window to find the span of width `window_chars` containing the most hits.
        let mut best_start = positions[0];
        let mut best_count = 0usize;
        let mut right = 0usize;
        for left in 0..positions.len() {
            while right < positions.len() && positions[right] <= positions[left] + window_chars {
                right += 1;
            }
            if right - left > best_count {
                best_count = right - left;
                best_start = (positions[left] + positions[right - 1]) / 2;
            }
        }
        best_start
    };

    let half = window_chars / 2;
    let start = center.saturating_sub(half);
    let end = (start + window_chars).min(total_chars);
    let start = end.saturating_sub(window_chars);
    let slice: String = text.chars().skip(start).take(end - start).collect();
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.push_str(slice.trim());
    if end < total_chars {
        out.push('…');
    }
    out
}

fn slice_chars_with_notice(text: &str, offset: usize, max_chars: usize) -> String {
    let total = text.chars().count();
    if offset >= total {
        return format!("[Offset {offset} is past end of message ({total} chars).]");
    }
    let slice: String = text.chars().skip(offset).take(max_chars).collect();
    let returned = slice.chars().count();
    if offset + returned < total {
        format!(
            "{slice}\n\n[Showing chars {}-{} of {total}. Call recall with the same id and offset={} to read more.]",
            offset,
            offset + returned,
            offset + returned
        )
    } else {
        slice
    }
}

fn chat_message_is_checkpoint(message: &ChatMessage) -> bool {
    message.metadata.as_ref().is_some_and(|metadata| {
        ["IsCheckpoint", "isCheckpoint", "is_checkpoint"]
            .iter()
            .any(|key| metadata.get(*key).and_then(Value::as_bool).unwrap_or(false))
    })
}

fn chat_message_tool_name(message: &ChatMessage) -> String {
    if let Some(metadata) = message.metadata.as_ref() {
        if let Some(name) = ["ToolName", "toolName", "tool_name", "Name", "name"]
            .iter()
            .find_map(|key| {
                metadata
                    .get(*key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
            })
        {
            return name;
        }
        if let Some(calls) = metadata
            .get("ToolCalls")
            .or_else(|| metadata.get("toolCalls"))
            .and_then(Value::as_array)
        {
            let names: Vec<&str> = calls
                .iter()
                .filter_map(|c| c.get("function")?.get("name")?.as_str())
                .collect();
            if !names.is_empty() {
                return names.join(",");
            }
        }
    }
    "-".into()
}

/// Added/removed line counts between two versions of a file.
///
/// The UI showed "N lines" — the size of the body the model wrote — which is
/// not a diff. "Edited" then read the same whether one identifier changed or
/// the file was rewritten, and a 400-line file gained no signal about how much
/// actually moved. A dev reading the transcript wants `+3 −1`.
///
/// A real LCS is O(n*m) memory and these files reach thousands of lines, so
/// this trims the common prefix/suffix first (the normal case for an edit) and
/// then counts the remainder. Exact for a single contiguous change, which is
/// what `edit_file` produces by construction: it replaces one occurrence.
/// `None` in `before` means the file is new.
pub(super) fn diff_counts(before: Option<&str>, after: &str) -> (usize, usize) {
    let after_lines: Vec<&str> = after.lines().collect();
    let Some(before) = before else {
        return (after_lines.len(), 0);
    };
    let before_lines: Vec<&str> = before.lines().collect();

    let mut prefix = 0;
    while prefix < before_lines.len()
        && prefix < after_lines.len()
        && before_lines[prefix] == after_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < before_lines.len().saturating_sub(prefix)
        && suffix < after_lines.len().saturating_sub(prefix)
        && before_lines[before_lines.len() - 1 - suffix] == after_lines[after_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let removed = before_lines.len() - prefix - suffix;
    let added = after_lines.len() - prefix - suffix;
    // A pure in-place replacement counts as both, which is what a diff shows.
    (added, removed)
}

fn required_string<'a>(arguments: &'a Value, key: &str) -> ajelix_agent::Result<&'a str> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            ajelix_agent::AgentError::new(
                ajelix_agent::ErrorKind::InvalidInput,
                format!("missing required string argument: {key}"),
            )
        })
}

pub(super) struct SkillTool {
    pub(super) products: ProductStore,
    pub(super) allowed: Vec<String>,
    /// Plugin names this agent selected. Empty = no plugin scoping.
    ///
    /// A plugin grants ALL its skills. Resolved at run time from the live
    /// bundle rather than copied into `skill_ids`, so updating or removing a
    /// plugin cannot leave a stale grant behind.
    pub(super) allowed_plugins: Vec<String>,
    /// Plugin names whose whole bundle is switched off.
    ///
    /// Resolved once when the tool is built, not per call: a run's tool set is
    /// a snapshot, and reading the registry on every description build would
    /// let a toggle mid-run change the agent's capabilities halfway through a
    /// task. One run, one consistent set.
    pub(super) disabled_plugins: std::collections::BTreeSet<String>,
}

impl SkillTool {
    /// A skill is offered only if it is enabled AND its bundle is on.
    ///
    /// `skill.enabled` is the user's own intent for a skill they wrote; a
    /// plugin has ONE switch for everything it installed. Without this check a
    /// disabled plugin's skills stayed visible to every agent, which made the
    /// switch meaningless.
    pub(super) fn is_available(&self, skill: &crate::models::Skill) -> bool {
        if !skill.enabled {
            return false;
        }
        let plugin = skill.extra.get("plugin").and_then(|value| value.as_str());
        let plugin_id = skill.extra.get("pluginId").and_then(|value| value.as_str());
        if let Some(plugin) = plugin {
            if self.disabled_plugins.contains(plugin) {
                return false;
            }
            // The agent chose specific plugins: only their skills qualify.
            // Match either plugin NAME (canonical, survives updates) or legacy
            // plugin ID (`plugin-<hash>`) so previously saved agents keep working.
            if !self.allowed_plugins.is_empty() {
                return self
                    .allowed_plugins
                    .iter()
                    .any(|p| p == plugin || plugin_id == Some(p.as_str()));
            }
        }
        // Plugin scoping is a scope: when the agent picked plugins, a skill
        // belonging to no plugin is NOT included by default. Falling through to
        // "everything when the list is empty" silently leaked every
        // hand-written skill into an agent that had narrowed itself to one
        // bundle. It must be named explicitly in `skill_ids` instead.
        if !self.allowed_plugins.is_empty() {
            return self.allowed.contains(&skill.id);
        }
        self.allowed.is_empty() || self.allowed.contains(&skill.id)
    }
}

#[async_trait]
impl AgentTool for SkillTool {
    fn name(&self) -> &str {
        "skill"
    }
    fn description(&self) -> &str {
        "Load full instructions for an installed plugin skill or local skill by name, or read one of its bundled reference files. Available plugins and skills are listed in the system instructions."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "Skill name" },
                "file": { "type": "string", "description": "Optional relative path of a bundled reference file inside the skill (e.g. rules/animations.md)" }
            },
            "required": ["name"]
        })
    }
    async fn dynamic_description(
        &self,
        _context: Option<&AgentRunContext>,
        _cancellation: CancellationToken,
    ) -> Option<String> {
        // The Tier-1 plugin/skill catalog lives in the system prompt
        // (`build_skills_prompt_section`) so it isn't duplicated inside this
        // tool's JSON schema on every turn.
        None
    }
    async fn execute(
        &self,
        arguments: Value,
        _context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let name = required_string(&arguments, "name")?;
        let file = arguments
            .get("file")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let skill = self
            .products
            .skills()
            .map_err(engine_error)?
            .into_iter()
            .find(|skill| skill.name.eq_ignore_ascii_case(name) && self.is_available(skill))
            .ok_or_else(|| {
                ajelix_agent::AgentError::new(
                    ajelix_agent::ErrorKind::ToolNotFound,
                    format!("skill not found: {name}"),
                )
            })?;
        let plugin_id = skill.extra.get("pluginId").and_then(Value::as_str);
        let rel_dir = skill.extra.get("skillRelDir").and_then(Value::as_str);
        if let Some(file_path) = file {
            let body = if let (Some(plugin_id), Some(rel_dir)) = (plugin_id, rel_dir) {
                self.products
                    .read_plugin_skill_file(plugin_id, rel_dir, file_path)
                    .map_err(engine_error)?
            } else {
                self.products
                    .read_skill_bundled_file(&skill.id, file_path)
                    .map_err(engine_error)?
            };
            return Ok(ToolResult::success(format!(
                "# {} — {}\n\n{}",
                skill.name, file_path, body
            )));
        }
        let (skill_dir, bundled) = if let (Some(plugin_id), Some(rel_dir)) = (plugin_id, rel_dir) {
            (
                self.products.plugin_skill_dir(plugin_id, rel_dir),
                self.products.plugin_skill_files(plugin_id, rel_dir),
            )
        } else {
            let files = self.products.skill_bundled_files(&skill.id);
            let dir = if files.is_empty() {
                None
            } else {
                self.products.skill_dir(&skill.id)
            };
            (dir, files)
        };

        let mut out = format!("# {}\n\n", skill.name);
        if !bundled.is_empty() {
            if let Some(dir) = skill_dir {
                out.push_str("> **Skill directory:** `");
                out.push_str(&dir.to_string_lossy());
                out.push_str("`\n> Run bundled scripts directly from this exact path (do not search the filesystem for them).\n");
            }
            out.push_str("> **Bundled files** (read text files via `skill(name=\"");
            out.push_str(&skill.name);
            out.push_str("\", file=\"<path>\")`): ");
            out.push_str(&bundled.join(", "));
            out.push_str("\n\n---\n\n");
        } else {
            out.push_str(
                "> **IMPORTANT:** This skill only contains the markdown instructions below — there are NO scripts or data files installed on disk. Do NOT run `bash`, `dir`, `find`, or `python` to search for or execute scripts mentioned below; apply the rules directly.\n\n---\n\n",
            );
        }
        out.push_str(&skill.content);
        Ok(ToolResult::success(out))
    }
}

#[async_trait]
impl DynamicDescriptionTool for SkillTool {
    async fn get_dynamic_description(
        &self,
        context: Option<&AgentRunContext>,
        cancellation: CancellationToken,
    ) -> String {
        self.dynamic_description(context, cancellation)
            .await
            .unwrap_or_else(|| self.description().into())
    }
}

pub(super) struct PlaybookTool {
    pub(super) products: ProductStore,
    pub(super) allowed: Vec<String>,
    pub(super) project_id: String,
    pub(super) allow_mutations: bool,
    pub(super) on_changed: Option<Arc<dyn Fn(Option<&str>) + Send + Sync>>,
}

#[async_trait]
impl AgentTool for PlaybookTool {
    fn name(&self) -> &str {
        "playbook"
    }
    fn description(&self) -> &str {
        if self.allow_mutations {
            "List, read, create/update, schedule (cron), or delete local playbooks. Use action='save' to create or update a reusable playbook (and optionally attach a recurring cron schedule)."
        } else {
            "Load a local engineering playbook by name and follow its steps."
        }
    }
    fn parameters_schema(&self) -> Value {
        if self.allow_mutations {
            json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list", "read", "save", "delete"],
                        "description": "Operation to perform. Defaults to 'read' when name is given, or 'list' otherwise."
                    },
                    "name": {
                        "type": "string",
                        "description": "Playbook name (required for read, save, delete)."
                    },
                    "description": {
                        "type": "string",
                        "description": "Short 1-line description of what the playbook does (for action='save')."
                    },
                    "content": {
                        "type": "string",
                        "description": "Full Markdown instructions / numbered steps for the playbook (for action='save')."
                    },
                    "tags": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional tags (for action='save')."
                    },
                    "schedule": {
                        "type": "object",
                        "description": "Optional recurring cron schedule (for action='save').",
                        "properties": {
                            "enabled": { "type": "boolean" },
                            "cron": { "type": "string", "description": "5-field local-time cron expression, e.g. '0 * * * *' (hourly) or '0 9 * * 1-5' (weekdays at 9:00)." },
                            "mode": { "type": "string", "enum": ["agent", "script"], "description": "'agent' runs AI playbook directly; 'script' runs scriptCommand first (0 tokens if idle)." },
                            "scriptCommand": { "type": "string", "description": "Shell command to run first when mode='script'." },
                            "escalateToAi": { "type": "boolean", "description": "When mode='script', hand non-empty stdout or non-zero exit to the AI playbook." },
                            "notifyPolicy": { "type": "string", "enum": ["on_significant", "always", "on_error", "never"] },
                            "agentId": { "type": "string", "description": "Optional agent ID/key to run the playbook with (defaults to General agent)." },
                            "model": { "type": "string", "description": "Optional model ID override for scheduled runs." },
                            "runOnMissed": { "type": "boolean" }
                        }
                    }
                }
            })
        } else {
            json!({"type":"object","properties":{"name":{"type":"string"}},"required":["name"]})
        }
    }
    async fn execute(
        &self,
        arguments: Value,
        _context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let name_opt = arguments
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or(if name_opt.is_some() { "read" } else { "list" });

        match action {
            "list" => {
                let items = self.products.playbooks().map_err(engine_error)?;
                let visible: Vec<_> = items
                    .into_iter()
                    .filter(|pb| self.allowed.is_empty() || self.allowed.contains(&pb.id))
                    .map(|pb| {
                        let sched = pb.schedule.as_ref().map(|s| {
                            json!({
                                "enabled": s.enabled,
                                "cron": s.cron,
                                "mode": s.mode,
                                "notifyPolicy": s.notify_policy,
                                "lastStatus": s.last_status,
                            })
                        });
                        json!({
                            "id": pb.id,
                            "name": pb.name,
                            "description": pb.description,
                            "tags": pb.tags,
                            "schedule": sched,
                        })
                    })
                    .collect();
                Ok(ToolResult::success(
                    serde_json::to_string_pretty(&visible).unwrap_or_else(|_| "[]".to_owned()),
                ))
            }
            "read" => {
                let name = required_string(&arguments, "name")?;
                let playbook = self
                    .products
                    .playbooks()
                    .map_err(engine_error)?
                    .into_iter()
                    .find(|playbook| {
                        (playbook.name.eq_ignore_ascii_case(name)
                            || playbook.id.eq_ignore_ascii_case(name))
                            && (self.allowed.is_empty() || self.allowed.contains(&playbook.id))
                    })
                    .ok_or_else(|| {
                        ajelix_agent::AgentError::new(
                            ajelix_agent::ErrorKind::ToolNotFound,
                            format!("playbook not found: {name}"),
                        )
                    })?;
                Ok(ToolResult::success(format!(
                    "# {}\n\n{}",
                    playbook.name, playbook.content
                )))
            }
            "save" => {
                if !self.allow_mutations {
                    return Ok(ToolResult::error(
                        "Creating or editing playbooks is not permitted in this run.",
                        "forbidden",
                    ));
                }
                let name = required_string(&arguments, "name")?;
                let content = required_string(&arguments, "content")?;
                let existing = self
                    .products
                    .playbooks()
                    .map_err(engine_error)?
                    .into_iter()
                    .find(|pb| {
                        pb.name.eq_ignore_ascii_case(name) || pb.id.eq_ignore_ascii_case(name)
                    });

                let description = arguments
                    .get("description")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_else(|| {
                        existing
                            .as_ref()
                            .map(|e| e.description.clone())
                            .unwrap_or_default()
                    });
                let tags = arguments
                    .get("tags")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|s| s.trim().to_owned())
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_else(|| {
                        existing
                            .as_ref()
                            .map(|e| e.tags.clone())
                            .unwrap_or_default()
                    });

                let schedule = if let Some(sched_val) = arguments.get("schedule") {
                    if sched_val.is_null() {
                        None
                    } else {
                        let mut sched: crate::models::PlaybookSchedule =
                            serde_json::from_value(sched_val.clone()).map_err(|e| {
                                engine_error(crate::error::error(format!(
                                    "Invalid schedule object: {e}"
                                )))
                            })?;
                        if sched.project_id.as_deref().unwrap_or("").trim().is_empty()
                            && !self.project_id.trim().is_empty()
                        {
                            sched.project_id = Some(self.project_id.clone());
                        }
                        #[cfg(feature = "desktop")]
                        if sched.enabled || !sched.cron.trim().is_empty() {
                            crate::scheduler::validate_cron_next(&sched.cron)
                                .map_err(engine_error)?;
                        }
                        if sched.mode == "script"
                            && sched.enabled
                            && sched
                                .script_command
                                .as_deref()
                                .map(str::trim)
                                .unwrap_or("")
                                .is_empty()
                        {
                            return Ok(ToolResult::error(
                                "scriptCommand is required when schedule.mode is 'script'.",
                                "invalid_args",
                            ));
                        }
                        if let Some(prev) = existing.as_ref().and_then(|e| e.schedule.as_ref()) {
                            if sched.last_run_at.is_none() {
                                sched.last_run_at = prev.last_run_at.clone();
                            }
                            if sched.last_status.is_none() {
                                sched.last_status = prev.last_status.clone();
                            }
                        }
                        Some(sched)
                    }
                } else {
                    existing.as_ref().and_then(|e| e.schedule.clone())
                };

                let item = crate::models::Playbook {
                    id: existing.as_ref().map(|e| e.id.clone()).unwrap_or_default(),
                    name: name.to_owned(),
                    description,
                    content: content.to_owned(),
                    tags,
                    schedule,
                    created_at: existing
                        .as_ref()
                        .map(|e| e.created_at.clone())
                        .unwrap_or_default(),
                    updated_at: String::new(),
                    extra: existing
                        .as_ref()
                        .map(|e| e.extra.clone())
                        .unwrap_or_default(),
                };
                let saved = self.products.save_playbook(item).map_err(engine_error)?;
                if let Some(cb) = &self.on_changed {
                    cb(Some(&saved.id));
                }
                let sched_note = saved
                    .schedule
                    .as_ref()
                    .filter(|s| s.enabled)
                    .map(|s| format!(" (scheduled: `{}` · mode={})", s.cron, s.mode))
                    .unwrap_or_default();
                Ok(ToolResult::success(format!(
                    "Saved playbook \"{}\" (id: {}){}. It is now visible in the Playbooks panel.",
                    saved.name, saved.id, sched_note
                )))
            }
            "delete" => {
                if !self.allow_mutations {
                    return Ok(ToolResult::error(
                        "Deleting playbooks is not permitted in this run.",
                        "forbidden",
                    ));
                }
                let name = required_string(&arguments, "name")?;
                let existing = self
                    .products
                    .playbooks()
                    .map_err(engine_error)?
                    .into_iter()
                    .find(|pb| {
                        pb.name.eq_ignore_ascii_case(name) || pb.id.eq_ignore_ascii_case(name)
                    })
                    .ok_or_else(|| {
                        ajelix_agent::AgentError::new(
                            ajelix_agent::ErrorKind::ToolNotFound,
                            format!("playbook not found: {name}"),
                        )
                    })?;
                let deleted_id = existing.id.clone();
                self.products
                    .delete_playbook(&deleted_id)
                    .map_err(engine_error)?;
                if let Some(cb) = &self.on_changed {
                    cb(Some(&deleted_id));
                }
                Ok(ToolResult::success(format!(
                    "Deleted playbook \"{}\".",
                    existing.name
                )))
            }
            other => Ok(ToolResult::error(
                format!("Unknown playbook action '{other}'. Use 'list', 'read', 'save', or 'delete'."),
                "invalid_args",
            )),
        }
    }
}

pub(super) struct TodoTool {
    /// The app's data directory. A task list is app state, not a workspace
    /// artifact, so this tool must never write into the user's repository.
    pub(super) app_data: std::path::PathBuf,
    pub(super) chat_id: String,
}

#[async_trait]
impl AgentTool for TodoTool {
    fn name(&self) -> &str {
        "todo_write"
    }
    fn description(&self) -> &str {
        "Replace the task list for this chat with concrete pending, in-progress, and completed work items."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{"todos":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"content":{"type":"string"},"status":{"type":"string","enum":["pending","in_progress","completed"]},"activeForm":{"type":"string"}},"required":["id","content","status"]}}},"required":["todos"]})
    }
    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let todos: Vec<TodoItem> =
            serde_json::from_value(arguments.get("todos").cloned().unwrap_or_else(|| json!([])))?;
        // App data, not the workspace: see `task_path` in commands.rs. The
        // task list is the app's state; a user's repository is not its storage.
        // `atomic_write` creates the parent directory, so this needs no mkdir.
        let path = self.app_data.join("tasks").join(format!("{}.json", self.chat_id));
        Storage::write_json(&path, &todos).map_err(engine_error)?;
        if let Some(emit) = context
            .run_context
            .state
            .get::<EmitSseEvent>("EmitSSEEvent")
            .cloned()
        {
            emit("todo_updated".into(), serde_json::to_value(&todos)?).await?;
        }
        Ok(ToolResult::success(format!(
            "Updated {} task(s).",
            todos.len()
        )))
    }
}

/// Start a long command without waiting for it.
///
/// The reason this exists: a four-minute test suite cost a full turn of sitting
/// idle, and anything past the shell timeout was killed outright — work that was
/// nearly done, thrown away. A job detaches from the turn.
pub(super) struct JobStartTool {
    pub(super) jobs: Arc<crate::jobs::JobRegistry>,
    pub(super) tools: Arc<LocalTools>,
    pub(super) workspace: Arc<crate::workspace::FileTree>,
    pub(super) project_id: String,
}

#[async_trait]
impl AgentTool for JobStartTool {
    fn name(&self) -> &str {
        "job_start"
    }
    fn description(&self) -> &str {
        "Start a long-running shell command in the background and return a job id at once. Use it for builds, full test suites, servers, and anything that may outlive one turn; then read progress with job_output and stop it with job_kill. The command keeps running even if this turn ends."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{"command":{"type":"string","description":"Shell command to run in the background."},"description":{"type":"string","description":"Short active-voice description, 5-10 words, shown in the UI."},"timeout_seconds":{"type":"integer","minimum":1,"maximum":600,"description":"Optional. Seconds to wait before this call is abandoned. Use it when the work is legitimately slow (a build, a test suite, a child finishing)."}},"required":["command"]})
    }
    /// Starting a job changes the machine (a server, a build), so it must not
    /// be batched with other calls as if it were a read.
    fn is_destructive(&self) -> bool {
        true
    }
    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let command = required_string(&arguments, "command")?;
        let cwd = self
            .workspace
            .project_root(&self.project_id)
            .map_err(engine_error)?;
        crate::sandbox::validate_command(
            crate::sandbox::SandboxPolicy::WorkspaceWrite,
            command,
            Some(&cwd),
        )
        .map_err(engine_error)?;
        let mode = self.tools.shell_approval_mode(&self.project_id);
        let pre_approved = mode == crate::workspace::ShellApprovalMode::Auto
            || self.tools.shell_is_approved(&self.project_id, command).await;
        if !pre_approved {
            match request_shell_approval(command, &context, &cancellation).await {
                Approval::Denied(result) => return Ok(result),
                Approval::Once => {}
                Approval::Always => {
                    let _ = self
                        .tools
                        .approve_shell_pattern(&self.project_id, command)
                        .await;
                }
            }
        }
        // The chat id is what makes the completion routable: without it the
        // notice has nowhere to go and the job dies silently with the turn.
        let id = self
            .jobs
            .start_for_chat(&context.chat_id.to_string(), command, &cwd)
            .map_err(engine_error)?;
        Ok(ToolResult::success(format!(
            "started {id}. It runs detached; use job_output to read it and job_kill to stop it."
        )))
    }
}

/// Delegate one self-contained task to a subagent with its own context.
///
/// The parent waits. See `crate::subagent` for why blocking rather than a
/// detached completion notice: the parent asked because it cannot proceed
/// without the answer, and a notice nobody reads is a background job with extra
/// steps.
pub(super) struct SubagentTool {
    pub(super) host: EngineHost,
    pub(super) project_id: String,
    /// The parent's model and provider settings, so the child runs on the same
    /// route rather than needing its own credentials.
    pub(super) model: String,
    pub(super) provider_settings: std::sync::Arc<crate::auth::ProviderSettings>,
    pub(super) account: Account,
    /// The agent definition to run, so a child inherits the parent's tool
    /// policy instead of silently gaining tools the user never granted.
    pub(super) definition: AgentDefinition,
}

#[async_trait]
impl AgentTool for SubagentTool {
    fn name(&self) -> &str {
        "subagent"
    }
    fn description(&self) -> &str {
        "Delegate a self-contained task to a subagent running in its own isolated context. Include all required context and expected deliverables in `prompt`."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{"description":{"type":"string","description":"Short active-voice description of the delegated task, 3-5 words."},"prompt":{"type":"string","description":"The complete, self-contained task. It does not share this conversation's context, so state the goal, the files or area to look at, the constraints, and the exact form of answer you need."},"name":{"type":"string","description":"Optional short name for this subagent (e.g. 'schema-audit'). Used as the child chat's label."},"run_in_background":{"type":"boolean","description":"Optional (default false). Set true to launch the subagent asynchronously and return immediately so you can keep working in parallel while it runs; its full result will be delivered automatically when it finishes. Leave false when you need the answer before your next step."},"isolation":{"type":"string","enum":["shared","worktree"],"description":"Optional workspace mode. Omit or 'shared' for read-only exploration; pass 'worktree' to run the subagent in an isolated git worktree so parallel edits cannot collide with the main working tree."},"timeout_seconds":{"type":"integer","minimum":1,"maximum":600,"description":"Optional. Seconds to wait before this call is abandoned. Use it when the work is legitimately slow (a build, a test suite, a child finishing)."},"max_turns":{"type":"integer","minimum":1,"description":"Optional hard cap on the child's turns. Omit for no cap: a child is bounded by its timeout and by stuck-loop detection, not by length. Do not set this unless an external budget requires it."}},"required":["description","prompt"]})
    }
    /// A child may edit files, so this must never be batched as a read.
    fn is_destructive(&self) -> bool {
        true
    }
    fn timeout(&self) -> Option<Duration> {
        // A child does real work; the default tool timeout would cut it off
        // mid-task and lose the answer the parent is waiting for.
        Some(Duration::from_secs(900))
    }
    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let prompt = required_string(&arguments, "prompt")?;
        let description = arguments
            .get("description")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("delegated task");
        let raw_name = arguments.get("name").and_then(Value::as_str);

        // Depth cap: bound delegation fan-out so trees stay reviewable.
        let depth = crate::subagent::current_depth(&context.run_context.state);
        crate::subagent::depth_allows_spawn(depth).map_err(engine_error)?;

        let parent_chat_id_str = context.chat_id.to_string();
        let topic_label = raw_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(description);
        // A child gets its OWN chat, linked to its parent.
        let chat = self
            .host
            .storage
            .create_child_chat(
                &self.project_id,
                Some(self.definition.id.clone()),
                &parent_chat_id_str,
                topic_label,
            )
            .map_err(engine_error)?;

        let child_message = AgentMessage::user(prompt);

        // The child's own tool loop runs the same registry construction as the
        // parent's, so it can read, edit, search and shell inside the project.
        let mut child_context = context.run_context.clone();
        child_context.chat_id = Uuid::parse_str(&chat.id).unwrap_or(child_context.chat_id);
        child_context.state.set(crate::subagent::DEPTH_KEY, depth + 1);
        // A child must not inherit the parent's proxy-pending state or read-set.
        child_context.state.clear("EmitSSEEvent");
        child_context.state.set(
            ajelix_agent::fs_read_set::READ_SET_KEY,
            ajelix_agent::fs_read_set::ReadSet::new(),
        );

        // Normalize any supplied name (`subagent_test` -> `subagent-test`) and
        // atomically disambiguate active duplicates (`worker`, `worker-2`) so
        // naming quirks or parallel fan-outs never fail the tool call.
        let base_name = crate::subagent::normalize_name(raw_name, &chat.id);
        let control = self
            .host
            .agents
            .register_unique(&base_name, &chat.id, &parent_chat_id_str)
            .map_err(|e| ajelix_agent::AgentError::new(ajelix_agent::ErrorKind::Tool, e))?;
        let agent_name = control.name.clone();

        // RAII guard: guarantees the subagent is marked done, its child token is
        // cancelled, and any ephemeral worktree root is unregistered even if
        // this tool future is dropped by a timeout, cancel, or panic.
        struct SubagentGuard {
            control: Arc<crate::agent_control::AgentControl>,
            child_cancel: CancellationToken,
            workspace: Arc<crate::workspace::FileTree>,
            ephemeral_scope: Option<String>,
        }
        impl Drop for SubagentGuard {
            fn drop(&mut self) {
                self.child_cancel.cancel();
                self.control.mark_done();
                if let Some(scope) = self.ephemeral_scope.take() {
                    self.workspace.unregister_ephemeral_root(&scope);
                }
            }
        }
        let child_cancel = cancellation.child_token();
        let mut guard = SubagentGuard {
            control: control.clone(),
            child_cancel: child_cancel.clone(),
            workspace: self.host.workspace.clone(),
            ephemeral_scope: None,
        };

        // Optional isolated git worktree so parallel subagents never collide on
        // the main working directory.
        let wants_worktree = arguments
            .get("isolation")
            .and_then(Value::as_str)
            .is_some_and(|v| v.eq_ignore_ascii_case("worktree"));
        let mut worktree_cleanup: Option<(String, std::path::PathBuf)> = None;
        if wants_worktree {
            let wt_path = self
                .host
                .workspace
                .create_worktree(&self.project_id, &agent_name)
                .await
                .map_err(engine_error)?;
            let wt_scope = Uuid::new_v4();
            self.host
                .workspace
                .register_ephemeral_root(&wt_scope.to_string(), wt_path.clone());
            guard.ephemeral_scope = Some(wt_scope.to_string());
            child_context.project_id = wt_scope;
            worktree_cleanup = Some((wt_scope.to_string(), wt_path));
        }

        let run_in_background = arguments
            .get("run_in_background")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_turns = arguments
            .get("max_turns")
            .and_then(Value::as_u64)
            .map(|turns| turns as usize);

        if run_in_background {
            // Detach the background child's cancellation token from this tool
            // call so it can continue working while the parent runs (or even
            // outlive an idle parent turn and wake it on completion). It is
            // still cancellable from its own child chat Stop button and during
            // app shutdown via `self.runs`.
            let bg_cancel = CancellationToken::new();
            guard.child_cancel = bg_cancel.clone();
            let host = self.host.clone();
            let project_id = self.project_id.clone();
            let parent_chat_id = context.chat_id.to_string();
            let definition = self.definition.clone();
            let model = self.model.clone();
            let provider_settings = crate::auth::ProviderSettings {
                base_url: self.provider_settings.base_url.clone(),
                model: self.provider_settings.model.clone(),
                access_token: self.provider_settings.access_token.clone(),
            };
            let account = self.account.clone();
            let bg_agent_name = agent_name.clone();
            let bg_description = description.to_owned();
            tokio::spawn(async move {
                let mut guard = guard;
                let answer = tokio::time::timeout(
                    Duration::from_secs(900),
                    host.run_child_agent(
                        child_context,
                        child_message,
                        definition,
                        model,
                        provider_settings,
                        account,
                        bg_cancel,
                        Some(control.clone()),
                        max_turns,
                        None,
                    ),
                )
                .await;
                control.mark_done();

                let mut worktree_note = String::new();
                if let Some((wt_scope, wt_path)) = worktree_cleanup {
                    guard.ephemeral_scope = None;
                    host.workspace.unregister_ephemeral_root(&wt_scope);
                    let diff = host
                        .workspace
                        .worktree_diff(&wt_path)
                        .await
                        .unwrap_or_default();
                    if diff.is_empty() {
                        let _ = host.workspace.remove_worktree(&project_id, &wt_path).await;
                    } else {
                        worktree_note = format!(
                            "\n\n[Isolated worktree changes at {}]\n{}",
                            super::prompt::clean_display_path(&wt_path),
                            diff
                        );
                    }
                }
                let notice = match answer {
                    Ok(Ok(text)) => format!(
                        "[Subagent completed: {bg_agent_name} — {bg_description}]\n\n{text}{worktree_note}"
                    ),
                    Ok(Err(err)) => format!(
                        "[Subagent failed: {bg_agent_name} — {bg_description}]\n\n{err}{worktree_note}"
                    ),
                    Err(_) => format!(
                        "[Subagent timed out after 900s: {bg_agent_name} — {bg_description}]{worktree_note}"
                    ),
                };
                host.deliver_async_completion(
                    &parent_chat_id,
                    &notice,
                    "This background subagent finished while you were idle. Incorporate its findings and update the user.",
                )
                .await;
            });
            return Ok(ToolResult::success(format!(
                "Subagent '{agent_name}' started in the background (chat_id={}). Continue your own work; its full result will be delivered automatically when it finishes.",
                chat.id
            )));
        }

        let answer = self
            .host
            .run_child_agent(
                child_context,
                child_message,
                self.definition.clone(),
                self.model.clone(),
                // ProviderSettings is four plain fields; copy them rather than
                // adding a Clone impl for one call site.
                crate::auth::ProviderSettings {
                    base_url: self.provider_settings.base_url.clone(),
                    model: self.provider_settings.model.clone(),
                    access_token: self.provider_settings.access_token.clone(),
                },
                self.account.clone(),
                child_cancel,
                Some(control.clone()),
                max_turns,
                None,
            )
            .await;
        // Mark done in EVERY outcome, so a failed child does not hold its name
        // hostage and a later send_message gets an honest "already finished".
        control.mark_done();

        let mut worktree_note = String::new();
        if let Some((wt_scope, wt_path)) = worktree_cleanup {
            guard.ephemeral_scope = None;
            self.host.workspace.unregister_ephemeral_root(&wt_scope);
            let diff = self
                .host
                .workspace
                .worktree_diff(&wt_path)
                .await
                .unwrap_or_default();
            if diff.is_empty() {
                let _ = self
                    .host
                    .workspace
                    .remove_worktree(&self.project_id, &wt_path)
                    .await;
            } else {
                worktree_note = format!(
                    "\n\n[Isolated worktree changes at {}]\n{}",
                    super::prompt::clean_display_path(&wt_path),
                    diff
                );
            }
        }
        let answer = answer.map_err(engine_error)?;

        Ok(ToolResult::success(format!(
            "subagent `{agent_name}` finished (chat {}):\n\n{}{}",
            chat.id,
            answer,
            worktree_note
        )))
    }
}

/// Apply a multi-file patch in one call.
///
/// The turn-economy argument: a measured session spent 50 round trips on writes
/// and edits that a patch expresses once, and each round trip is a model call.
///
/// The safety argument is stronger: every operation is applied to an in-memory
/// copy first and written only if the WHOLE patch succeeds. A half-applied patch
/// leaves a tree nobody chose, which is worse than a refused patch.
#[cfg(test)]
pub(super) struct ApplyPatchTool {
    pub(super) tools: Arc<crate::tools::LocalTools>,
    #[allow(dead_code)]
    pub(super) workspace: Arc<crate::workspace::FileTree>,
    pub(super) project_id: String,
}

#[cfg(test)]
#[async_trait]
impl AgentTool for ApplyPatchTool {
    fn name(&self) -> &str {
        "apply_patch"
    }
    fn description(&self) -> &str {
        "Apply one patch that adds, updates, moves or deletes several files at once. Use this instead of many write_file/edit_file calls when a change spans files or separated regions. The patch is all-or-nothing: if any hunk fails to match, nothing is written. Format: `*** Begin Patch`, then `*** Add File: <path>` with `+` lines, `*** Update File: <path>` with ` ` context, `-` removed and `+` added lines (optionally `*** Move to: <path>`), `*** Delete File: <path>`, and finally `*** End Patch`."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{"input":{"type":"string","description":"The patch document, beginning with `*** Begin Patch` and ending with `*** End Patch`."}},"required":["input"]})
    }
    fn is_destructive(&self) -> bool {
        true
    }
    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let input = required_string(&arguments, "input")?;
        let ops = crate::patch::parse(input).map_err(engine_error)?;

        // Stage everything first: read each target, compute its new content, and
        // hold the result. Nothing touches disk until every op has succeeded.
        struct Staged {
            path: String,
            content: Option<String>,
            delete: bool,
            remove_original: Option<String>,
        }
        let mut staged: Vec<Staged> = Vec::new();

        for op in &ops {
            use crate::patch::Op;
            match op {
                Op::Add { path, lines } => {
                    if self.tools.read(&self.project_id, path).await.is_ok() {
                        return Err(engine_error(crate::error::error(format!(
                            "apply_patch: {path} already exists, so it cannot be added. Use an                              Update File section for an existing file."
                        ))));
                    }
                    let mut content = String::new();
                    for line in lines {
                        content.push_str(line);
                        content.push('\n');
                    }
                    staged.push(Staged {
                        path: path.clone(),
                        content: Some(content),
                        delete: false,
                        remove_original: None,
                    });
                }
                Op::Delete { path } => {
                    if self.tools.read(&self.project_id, path).await.is_err() {
                        return Err(engine_error(crate::error::error(format!(
                            "apply_patch: {path} does not exist, so it cannot be deleted."
                        ))));
                    }
                    staged.push(Staged {
                        path: path.clone(),
                        content: None,
                        delete: true,
                        remove_original: None,
                    });
                }
                Op::Update {
                    path,
                    move_to,
                    hunks,
                } => {
                    let current = self
                        .tools
                        .read(&self.project_id, path)
                        .await
                        .map_err(|e| {
                            engine_error(crate::error::error(format!(
                                "apply_patch: cannot read {path} to update it: {e}"
                            )))
                        })?;
                    let updated = crate::patch::apply_to(&current, hunks).map_err(|e| {
                        engine_error(crate::error::error(format!(
                            "apply_patch: {path}: {e}"
                        )))
                    })?;
                    match move_to {
                        Some(destination) => {
                            staged.push(Staged {
                                path: destination.clone(),
                                content: Some(updated),
                                delete: false,
                                remove_original: Some(path.clone()),
                            });
                        }
                        None => staged.push(Staged {
                            path: path.clone(),
                            content: Some(updated),
                            delete: false,
                            remove_original: None,
                        }),
                    }
                }
            }
        }

        // Commit: writes, then deletions. A move writes the new path before
        // removing the old one, so a failure cannot lose the content entirely.
        let mut changed: Vec<String> = Vec::new();
        for item in &staged {
            if item.delete {
                self.tools
                    .delete(&self.project_id, &item.path)
                    .await
                    .map_err(engine_error)?;
                changed.push(format!("deleted {}", item.path));
                continue;
            }
            if let Some(content) = &item.content {
                self.tools
                    .write(
                        &context.chat_id.to_string(),
                        &self.project_id,
                        &item.path,
                        content,
                        None,
                    )
                    .await
                    .map_err(engine_error)?;
                changed.push(format!("wrote {}", item.path));
            }
        }
        for item in &staged {
            if let Some(original) = &item.remove_original {
                self.tools
                    .delete(&self.project_id, original)
                    .await
                    .map_err(engine_error)?;
                changed.push(format!("removed {}", original));
            }
        }

        // The agent now knows every file this patch produced.
        if let Some(set) = ajelix_agent::fs_read_set::read_set_from(&context.run_context.state) {
            for item in &staged {
                if let Some(content) = &item.content {
                    set.note_write(&item.path, content);
                }
            }
        }

        let mut summary = format!("Applied {} operation(s):\n", ops.len());
        for line in &changed {
            summary.push_str(&format!("- {line}\n"));
        }
        let modified_files: Vec<String> = staged
            .iter()
            .filter(|item| item.content.is_some())
            .map(|item| item.path.clone())
            .collect();
        let mut res = ToolResult::success(summary);
        if !modified_files.is_empty() {
            res.files_modified = Some(modified_files);
        }
        Ok(res)
    }
}

/// List background jobs.
///
/// A separate tool rather than an optional argument on `job_output`: the model
/// chooses what to call from the tool list, so a capability that only exists as
/// "omit this parameter" is one the model has to already know about. The same
/// reason DeepSeek ships `job_list` next to `job_output`.
pub(super) struct JobListTool {
    pub(super) jobs: Arc<crate::jobs::JobRegistry>,
}

#[async_trait]
impl AgentTool for JobListTool {
    fn name(&self) -> &str {
        "job_list"
    }
    fn description(&self) -> &str {
        "List background jobs with their id, status, elapsed time and command. Call this before starting new work to see what is already running, and after a turn ends to check what is still going."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{},"required":[]})
    }
    async fn execute(
        &self,
        _arguments: Value,
        _context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let jobs = self.jobs.list();
        if jobs.is_empty() {
            return Ok(ToolResult::success(
                "No background jobs are running or have run in this session.",
            ));
        }
        let running = jobs.iter().filter(|job| job.status == "running").count();
        let mut text = format!(
            "{} job(s), {} running: id | status | elapsed | command\n",
            jobs.len(),
            running
        );
        for job in jobs {
            text.push_str(&format!(
                "{} | {} | {:.1}s | {}\n",
                job.id,
                job.status,
                job.running_for.as_secs_f64(),
                job.command
            ));
        }
        Ok(ToolResult::success(text))
    }
}

/// Block until a background job settles.
///
/// Deliberately takes NO timeout. A caller cannot know how long a build takes,
/// and asking it to guess produces the wrong number in both directions: a small
/// guess kills slow-but-healthy work, a large one wastes the turn. This blocks
/// on the EVENT instead and returns the moment anything changes — usually far
/// sooner than any guess.
///
/// The 10-minute cap below is a safety bound on the WAIT, not a prediction
/// about the work: if it fires, the job keeps running and the model can wait
/// again or do something else.
pub(super) struct WaitJobTool {
    pub(super) jobs: Arc<crate::jobs::JobRegistry>,
}

#[async_trait]
impl AgentTool for WaitJobTool {
    fn name(&self) -> &str {
        "wait_for_jobs"
    }
    fn description(&self) -> &str {
        "Wait for background jobs YOU started in this chat. Returns as soon as one finishes (with its output tail), or after timeout_seconds (default 90) with a progress report for each still-running job: how long it has run and its latest output line. The work keeps running either way. After a progress report, decide: wait again, read more with job_output, or job_kill it if it looks stuck. Pass ids to wait for specific jobs."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{"ids":{"type":"array","items":{"type":"string"},"description":"Job ids to wait for. Omit to wait for any of this chat's running jobs."},"timeout_seconds":{"type":"integer","minimum":1,"maximum":600,"description":"Longest to wait before reporting progress. Default 90."}},"required":[]})
    }
    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let chat_id = context.chat_id.to_string();
        let ids: Vec<String> = arguments
            .get("ids")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let seconds = arguments
            .get("timeout_seconds")
            .and_then(Value::as_u64)
            .unwrap_or(90)
            .clamp(1, 600);
        let cap = Duration::from_secs(seconds);
        let jobs = self.jobs.clone();
        let token = cancellation.clone();

        // Race the wait against STEERING. A message typed while this blocks must
        // not sit in the queue until the cap expires — the user is talking to a
        // tool that cannot hear them. Whichever lands first wins; the jobs keep
        // running either way.
        let steering = context
            .run_context
            .state
            .get::<ajelix_agent::injection::SteeringQueue>(
                ajelix_agent::injection::STEERING_QUEUE_KEY,
            )
            .cloned();
        let wait_jobs = {
            let jobs = jobs.clone();
            let token = token.clone();
            let chat_id = chat_id.clone();
            let ids = ids.clone();
            tokio::task::spawn_blocking(move || {
                jobs.wait_for_settled(&chat_id, &ids, cap, Some(&token))
            })
        };
        // `select!` polls the JoinHandle, so whichever branch wins decides what
        // may still touch it. Awaiting the handle AGAIN after it already
        // returned Ready panics with "JoinHandle polled after completion".
        // Take the result out of the select instead, and await only when
        // nothing has polled it.
        let mut wait_jobs = wait_jobs;
        let joined = match steering {
            Some(queue) => tokio::select! {
                biased;
                _ = queue.wait_for_message(cap) => {
                    // The blocking poll has no cancellation of its own; abort it
                    // rather than leak a thread for up to the cap.
                    wait_jobs.abort();
                    return Ok(ToolResult::success(
                        "Wait interrupted by a new message. The background jobs are still running; \
                         act on the message, then call wait_for_jobs again if you still need them.",
                    ));
                }
                result = &mut wait_jobs => result,
            },
            // Nothing polled the handle, so awaiting it here is the first poll.
            None => wait_jobs.await,
        };
        let report = joined.map_err(|error| {
            ajelix_agent::AgentError::new(ajelix_agent::ErrorKind::Tool, error.to_string())
        })?;

        if report.jobs.is_empty() {
            return Ok(ToolResult::success(
                "No background jobs are running for this chat.",
            ));
        }
        if report.nothing_running {
            let mut text = String::from("Nothing is running. Jobs on record:\n");
            for view in &report.jobs {
                text.push_str(&format!(
                    "{} [{}] {} — ran {}\n",
                    view.id,
                    view.status,
                    view.command.chars().take(80).collect::<String>(),
                    format_elapsed(view.running_for)
                ));
            }
            return Ok(ToolResult::success(text.trim_end().to_owned()));
        }

        let mut text = String::new();
        if report.timed_out {
            text.push_str(&format!(
                "Still running after {seconds}s — nothing finished yet. The work continues.\n"
            ));
        }
        for view in &report.jobs {
            text.push_str(&format!(
                "{} [{}] {} — {}\n",
                view.id,
                view.status,
                view.command.chars().take(80).collect::<String>(),
                format_elapsed(view.running_for)
            ));
            let settled = report.settled.iter().any(|id| *id == view.id);
            if view.status == "running" {
                let idle_secs = view.idle_for.as_secs();
                if !view.last_output.is_empty() {
                    text.push_str(&format!(
                        "  latest output (idle {idle_secs}s): {}\n",
                        view.last_output
                    ));
                } else {
                    text.push_str(&format!("  (no output yet — idle {idle_secs}s)\n"));
                }
                if idle_secs >= 45 {
                    text.push_str(&format!(
                        "  [WARNING: no output for {idle_secs}s — process may be hung, deadlocked, or waiting for stdin. Inspect with job_output or stop with job_kill.]\n"
                    ));
                }
            } else if settled {
                if let Some(tail) = self.jobs.tail_text(&view.id, 1200) {
                    let tail = tail.trim();
                    if !tail.is_empty() {
                        text.push_str("  output tail:\n");
                        for line in tail.lines() {
                            text.push_str("    ");
                            text.push_str(line);
                            text.push('\n');
                        }
                    }
                }
            }
        }
        if report.timed_out {
            text.push_str(
                "Wait again with wait_for_jobs, read more with job_output, or stop one with job_kill if it looks stuck.\n",
            );
        }
        Ok(ToolResult::success(text.trim_end().to_owned()))
    }
    fn timeout(&self) -> Option<Duration> {
        // Slightly above the maximum wait so the tool's own return path wins;
        // the executor must not kill a legitimate block.
        Some(Duration::from_secs(660))
    }
}

/// "1m 12s" / "34s" — how long a job has been running, for status lines.
fn format_elapsed(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    if secs >= 60 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

pub(super) struct JobOutputTool {
    pub(super) jobs: Arc<crate::jobs::JobRegistry>,
}

#[async_trait]
impl AgentTool for JobOutputTool {
    fn name(&self) -> &str {
        "job_output"
    }
    fn description(&self) -> &str {
        "Read one background job's status and output. Pass offset to page through a long log; the reply states the total byte length and where to continue. Use job_list to see which jobs exist."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{"id":{"type":"string","description":"Job id from job_start."},"offset":{"type":"integer","minimum":0,"description":"Byte offset to read from; defaults to 0."},"limit":{"type":"integer","minimum":1,"maximum":65536,"description":"Maximum bytes to return; defaults to 32768."}},"required":["id"]})
    }
    async fn execute(
        &self,
        arguments: Value,
        _context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        // `id` is required by the schema, so there is no ambiguous "list
        // instead" branch here. job_list owns listing.
        let id = required_string(&arguments, "id")?;
        let offset = arguments.get("offset").and_then(Value::as_u64).unwrap_or(0);
        let limit = arguments
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(32_768)
            .clamp(1, 65_536) as usize;
        let (text, status, total) = self
            .jobs
            .output(id, offset, limit)
            .map_err(|e| ajelix_agent::AgentError::new(ajelix_agent::ErrorKind::Tool, e.to_string()))?;

        let mut out = format!("[{id}] {} ({} bytes total)\n", status.label(), total);
        out.push_str(&text);
        if offset as u64 + text.len() as u64 >= total {
            out.push_str(&format!("\n[reached the end of the output]"));
        } else {
            out.push_str(&format!(
                "\n[more output follows; call job_output with offset={}]",
                offset as usize + text.len()
            ));
        }
        Ok(ToolResult::success(out))
    }
}

pub(super) struct JobKillTool {
    pub(super) jobs: Arc<crate::jobs::JobRegistry>,
}

#[async_trait]
impl AgentTool for JobKillTool {
    fn name(&self) -> &str {
        "job_kill"
    }
    fn description(&self) -> &str {
        "Stop a background job and its whole process tree. Use it when a job is no longer needed or is clearly stuck; killing a finished job is harmless."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{"id":{"type":"string","description":"Job id from job_start."}},"required":["id"]})
    }
    fn is_destructive(&self) -> bool {
        true
    }
    async fn execute(
        &self,
        arguments: Value,
        _context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let id = required_string(&arguments, "id")?;
        let status = self
            .jobs
            .kill(id)
            .map_err(|e| ajelix_agent::AgentError::new(ajelix_agent::ErrorKind::Tool, e.to_string()))?;
        Ok(ToolResult::success(format!("{id}: {}", status.label())))
    }
}

/// Consolidated background-job tool (`job`) replacing 5 separate `job_*`
/// schemas with one clean action-dispatched schema, cutting ~900 schema tokens
/// per turn while preserving every capability.
pub(super) struct UnifiedJobTool {
    pub(super) jobs: Arc<crate::jobs::JobRegistry>,
    pub(super) tools: Arc<LocalTools>,
    pub(super) workspace: Arc<FileTree>,
    pub(super) project_id: String,
}

#[async_trait]
impl AgentTool for UnifiedJobTool {
    fn name(&self) -> &str {
        "job"
    }
    fn description(&self) -> &str {
        "Manage background processes: action='start' (launch long-running server/daemon), 'wait' (block until running job settles or reports idle warning), 'output' (read log slice from byte offset), 'list' (show active/recent jobs), or 'kill' (stop a job and its process tree)."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["start", "wait", "output", "list", "kill"],
                    "description": "Operation to perform."
                },
                "command": {
                    "type": "string",
                    "description": "For action='start': shell command to launch in the background."
                },
                "id": {
                    "type": "string",
                    "description": "For action='output' or 'kill': job id (e.g. job-1)."
                },
                "ids": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "For action='wait': optional specific job ids to watch (omit to watch all)."
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "For action='output': byte offset to read from (default 0)."
                },
                "max_bytes": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "For action='output': max bytes to return (default 8192)."
                }
            },
            "required": ["action"]
        })
    }
    fn is_destructive(&self) -> bool {
        true
    }
    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_secs(120))
    }
    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let action = required_string(&arguments, "action")?;
        match action {
            "start" => {
                JobStartTool {
                    jobs: self.jobs.clone(),
                    tools: self.tools.clone(),
                    workspace: self.workspace.clone(),
                    project_id: self.project_id.clone(),
                }
                .execute(arguments, context, cancellation)
                .await
            }
            "list" => {
                JobListTool {
                    jobs: self.jobs.clone(),
                }
                .execute(arguments, context, cancellation)
                .await
            }
            "output" => {
                JobOutputTool {
                    jobs: self.jobs.clone(),
                }
                .execute(arguments, context, cancellation)
                .await
            }
            "wait" => {
                WaitJobTool {
                    jobs: self.jobs.clone(),
                }
                .execute(arguments, context, cancellation)
                .await
            }
            "kill" => {
                JobKillTool {
                    jobs: self.jobs.clone(),
                }
                .execute(arguments, context, cancellation)
                .await
            }
            other => Err(ajelix_agent::AgentError::new(
                ajelix_agent::ErrorKind::Tool,
                format!("unknown job action '{other}'; expected one of: start, wait, output, list, kill"),
            )),
        }
    }
}

pub(super) struct QuestionTool;

#[async_trait]
impl AgentTool for QuestionTool {
    fn name(&self) -> &str {
        "question"
    }
    fn description(&self) -> &str {
        "Ask the user one or more structured questions when their answer changes the implementation. Do not ask for information already available locally."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{"questions":{"type":"array","items":{"type":"object","properties":{"question":{"type":"string"},"header":{"type":"string"},"options":{"type":"array","items":{"type":"object","properties":{"label":{"type":"string"},"description":{"type":"string"}}}},"multiple":{"type":"boolean"}},"required":["question","options"]}}},"required":["questions"]})
    }
    fn is_proxy(&self) -> bool {
        true
    }
    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_secs(300))
    }
    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        Ok(execute_proxy_tool(
            self.name(),
            arguments,
            &context,
            Duration::from_secs(300),
            cancellation,
        )
        .await)
    }
}

pub(super) struct McpTool {
    pub(super) service: McpService,
    pub(super) manifest: McpManifest,
    pub(super) remote_name: String,
    pub(super) display_name: String,
    pub(super) description: String,
    pub(super) schema: Value,
    pub(super) destructive: bool,
}

#[async_trait]
impl AgentTool for McpTool {
    fn name(&self) -> &str {
        &self.display_name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters_schema(&self) -> Value {
        self.schema.clone()
    }
    fn is_destructive(&self) -> bool {
        self.destructive
    }
    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_secs(60))
    }
    async fn execute(
        &self,
        arguments: Value,
        _context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let result = self
            .service
            .call_tool(&self.manifest, &self.remote_name, arguments)
            .await
            .map_err(engine_error)?;
        let text = mcp_result_text(&result);
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if is_error {
            Ok(ToolResult::error(text, "MCP_ERROR"))
        } else {
            Ok(ToolResult::success(text))
        }
    }
}

fn mcp_result_text(result: &Value) -> String {
    if let Some(parts) = result.get("content").and_then(Value::as_array) {
        let text = parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            return text;
        }
    }
    result
        .get("structuredContent")
        .cloned()
        .unwrap_or_else(|| result.clone())
        .to_string()
}

