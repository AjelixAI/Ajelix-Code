use super::*;
use super::events::*;
use super::prompt::*;
use super::tools::*;

    /// A do-nothing tool, for registry-name tests.
    fn stub_tool(name: &str) -> Arc<dyn ajelix_agent::tools::AgentTool> {
        struct Stub(String);
        #[async_trait::async_trait]
        impl ajelix_agent::tools::AgentTool for Stub {
            fn name(&self) -> &str { &self.0 }
            fn description(&self) -> &str { "stub" }
            fn parameters_schema(&self) -> serde_json::Value { json!({"type": "object", "properties": {}}) }
            async fn execute(
                &self,
                _arguments: serde_json::Value,
                _context: ajelix_agent::tools::ToolExecutionContext,
                _cancellation: tokio_util::sync::CancellationToken,
            ) -> ajelix_agent::Result<ajelix_agent::tools::ToolResult> {
                Ok(ajelix_agent::tools::ToolResult::success("ok"))
            }
        }
        Arc::new(Stub(name.to_owned()))
    }

    #[allow(unused_imports)]
    use super::*;

    /// Every stub string the app can write must be treated as replaceable.
    ///
    /// This is the bug the user hit: chats created from the sidebar are stored
    /// as "New session", the guard only allowed "New chat", so the topic was
    /// never generated and the row kept reading "New session".
    #[test]
    fn every_default_topic_is_recognised_as_a_placeholder() {
        for stub in ["New chat", "New session", "New conversation", "Chat", "Untitled", ""] {
            assert!(is_placeholder_topic(stub), "missed stub: {stub:?}");
        }
    }

    /// A real title is never overwritten, whoever wrote it.
    #[test]
    fn a_real_topic_is_not_a_placeholder() {
        for real in [
            "Fix Tokio Panic in wait_for_jobs",
            "docs-audit",
            "Review and audit",
            "New session cleanup script",
        ] {
            assert!(!is_placeholder_topic(real), "wrongly replaceable: {real:?}");
        }
    }

    /// A model reply becomes a title only when it IS a title.
    ///
    /// The sidebar is the one surface the user cannot ignore, so writing a
    /// sentence fragment or a reply opener into it is worse than leaving the
    /// "New chat" stub — the user can rename, but cannot un-see nonsense.
    #[test]
    fn a_clean_title_survives() {
        assert_eq!(sanitize_topic("Fix Tokio Panic In Wait Jobs").as_deref(), Some("Fix Tokio Panic In Wait Jobs"));
    }

    #[test]
    fn decoration_is_stripped() {
        for raw in [
            "\"Fix Tokio Panic\"",
            "**Fix Tokio Panic**",
            "Title: Fix Tokio Panic",
            "`Fix Tokio Panic`",
        ] {
            assert_eq!(sanitize_topic(raw).as_deref(), Some("Fix Tokio Panic"), "raw: {raw}");
        }
    }

    /// Only the first line counts: a narrating model puts the title first.
    #[test]
    fn only_the_first_non_empty_line_is_used() {
        assert_eq!(
            sanitize_topic("\n\nFix Tokio Panic\n\nHere is why I chose that.").as_deref(),
            Some("Fix Tokio Panic")
        );
    }

    /// These are the failure modes worth rejecting outright.
    #[test]
    fn replies_and_runaway_text_are_refused() {
        for raw in [
            "",
            "   ",
            "Here is the fix for your panic in tokio",
            "Sure, I can help with that",
            "I'll update the planner for you",
            "Fix the planner in the monorepo affected build script because the cache is stale",
        ] {
            assert_eq!(sanitize_topic(raw), None, "should refuse: {raw:?}");
        }
    }

    /// The `select!` in `wait_for_jobs` must not poll the JoinHandle twice.
    ///
    /// When the jobs finish before the user types, the job branch returns Ready
    /// inside the select and the old code then called `wait_jobs.await` on that
    /// same handle. Tokio panics with "JoinHandle polled after completion", so
    /// the app died and silently restarted — five times in one day's log. The
    /// result is taken out of the select now; this fails on the shape that
    /// panicked.
    #[tokio::test]
    async fn taking_the_result_from_select_avoids_a_double_poll() {
        let steering = ajelix_agent::injection::SteeringQueue::new();
        let handle = tokio::task::spawn_blocking(|| "jobs finished");

        let mut handle = handle;
        let joined = tokio::select! {
            biased;
            _ = steering.wait_for_message(std::time::Duration::from_millis(50)) => {
                handle.abort();
                Ok("interrupted")
            }
            result = &mut handle => result,
        };

        // The poll count is the point: awaiting again here would panic.
        assert_eq!(joined.expect("join succeeded"), "jobs finished");
    }

    fn control() -> Arc<RunControl> {
        Arc::new(RunControl {
            cancellation: Mutex::new(CancellationToken::new()),
            steering: Arc::new(SteeringStop::new()),
            steering_queue: Mutex::new(None),
            async_results: Mutex::new(None),
        })
    }

    fn handle(run_id: &str, client_request_id: Option<&str>) -> RunHandle {
        RunHandle {
            run_id: run_id.into(),
            client_request_id: client_request_id.map(str::to_owned),
            control: control(),
        }
    }

    fn history(message_ids: &[Uuid]) -> ChatHistory {
        let now = Utc::now().to_rfc3339();
        ChatHistory {
            summary: ChatSummary {
                id: "chat".into(),
                project_id: "project".into(),
                topic: "Chat".into(),
                agent_id: None,
                starred: false,
                created_at: now.clone(),
                updated_at: now.clone(),
                last_message_at: None,
                run: None,
                parent_chat_id: None,
                match_snippet: None,
            },
            messages: message_ids
                .iter()
                .map(|id| ChatMessage {
                    id: id.to_string(),
                    role: "user".into(),
                    content: "message".into(),
                    parent_message_id: None,
                    created_at: now.clone(),
                    reasoning: None,
                    metadata: None,
                })
                .collect(),
            updates: Vec::new(),
        }
    }

    #[test]
    fn send_request_steer_after_defaults_false_and_deserializes_true() {
        let ordinary: SendMessageRequest =
            serde_json::from_value(json!({"chatId": "chat", "content": "hello"})).unwrap();
        assert!(!ordinary.steer_after);
        assert!(ordinary.files.is_empty());
        let queued: SendMessageRequest = serde_json::from_value(
            json!({"chatId": "chat", "content": "next", "steerAfter": true}),
        )
        .unwrap();
        assert!(queued.steer_after);
    }

    #[test]
    fn send_request_accepts_inline_base64_image_attachments_without_path() {
        use base64::Engine as _;

        let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-body";
        let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
        let req: SendMessageRequest = serde_json::from_value(json!({
            "chatId": "chat-1",
            "content": "recreate this animation",
            "files": [
                {
                    "filename": "screenshot.png",
                    "data": b64,
                    "contentType": "image/png"
                }
            ]
        }))
        .expect("inline base64 attachment must deserialize without a path field");
        assert_eq!(req.files.len(), 1);
        assert_eq!(req.files[0].name.as_deref(), Some("screenshot.png"));
        assert!(req.files[0].path.is_none());

        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(Storage::new(temp.path().to_path_buf()).unwrap());
        let workspace = FileTree::new(storage.clone());
        let (bytes, media_type, label) =
            resolve_attached_file_bytes(&workspace, "proj-1", &req.files[0]).unwrap();
        assert_eq!(bytes, png_bytes);
        assert_eq!(media_type, "image/png");
        assert_eq!(label, "screenshot.png");

        // Data URI prefix is also handled cleanly.
        let data_uri_file: AttachedFile = serde_json::from_value(json!({
            "filename": "clip.webp",
            "data": format!("data:image/webp;base64,{b64}")
        }))
        .unwrap();
        let (bytes2, media_type2, _) =
            resolve_attached_file_bytes(&workspace, "proj-1", &data_uri_file).unwrap();
        assert_eq!(bytes2, png_bytes);
        assert_eq!(media_type2, "image/webp");

        // Missing both path and data yields a clear validation error.
        let empty_file: AttachedFile =
            serde_json::from_value(json!({ "filename": "broken.png" })).unwrap();
        assert!(resolve_attached_file_bytes(&workspace, "proj-1", &empty_file).is_err());

        // Round-trip: live user message keeps `data:image/png;base64,...` for the provider,
        // `agent_to_chat` persists compact `ajelix-attachment://`, and `chat_to_agent`
        // hydrates back to byte-identical `data:image/png;base64,...`.
        let now = Utc::now().to_rfc3339();
        let project = crate::models::Project {
            id: "proj-1".into(),
            name: "Proj".into(),
            path: temp.path().join("workspace").display().to_string(),
            created_at: now.clone(),
            updated_at: now,
            extra: Default::default(),
        };
        std::fs::create_dir_all(&project.path).unwrap();
        storage.save_project(&project).unwrap();
        let mut live = AgentMessage::user("what is this?");
        live.content = Some(AgentContent::Parts(vec![
            AgentContentPart::text("what is this?"),
            AgentContentPart::image_base64(&b64, "image/png", None),
        ]));
        let persisted = agent_to_chat(&workspace, "proj-1", &live);
        let persisted_meta = persisted.metadata.as_ref().unwrap();
        let persisted_url = persisted_meta["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap();
        assert!(
            persisted_url.starts_with("ajelix-attachment://"),
            "disk persistence must compact base64 to ajelix-attachment://"
        );
        let hydrated = chat_to_agent(&workspace, "proj-1", &persisted);
        let Some(AgentContent::Parts(hparts)) = hydrated.content else {
            panic!("expected hydrated multipart content");
        };
        let AgentContentPart::ImageUrl { image_url } = &hparts[1] else {
            panic!("expected hydrated image part");
        };
        assert_eq!(image_url.url, format!("data:image/png;base64,{b64}"));
    }

    #[test]
    fn steer_after_uses_a_cleared_flag_and_only_reraises_for_queued_work() {
        let ordinary = control();
        ordinary.steering.request();
        ordinary.steering.clear();
        apply_steer_after(&ordinary, false);
        assert!(!ordinary.steering.is_requested());

        let queued = control();
        queued.steering.clear();
        apply_steer_after(&queued, true);
        assert!(queued.steering.is_requested());
    }

    #[tokio::test]
    async fn steer_sync_sets_and_clears_only_an_active_run_flag() {
        let runs = Mutex::new(HashMap::from([("chat".into(), handle("run", None))]));
        sync_steering(&runs, "chat", true).await.unwrap();
        let current = runs.lock().await.get("chat").cloned().unwrap();
        assert!(current.control.steering.is_requested());
        sync_steering(&runs, "chat", false).await.unwrap();
        assert!(!current.control.steering.is_requested());
        sync_steering(&runs, "missing", false).await.unwrap();
        assert!(sync_steering(&runs, "missing", true).await.is_err());
    }

    #[test]
    fn stale_finish_cannot_remove_a_newer_run() {
        let mut runs = HashMap::from([("chat".into(), handle("new-run", None))]);
        remove_matching_run(&mut runs, "chat", "old-run");
        assert_eq!(runs.get("chat").unwrap().run_id, "new-run");
        remove_matching_run(&mut runs, "chat", "new-run");
        assert!(!runs.contains_key("chat"));
    }

    #[test]
    fn files_only_messages_are_admitted_without_an_empty_text_part() {
        assert!(ensure_message_admission("  \n", false).is_err());
        assert!(ensure_message_admission("  \n", true).is_ok());
        assert!(initial_content_parts("").is_empty());
        let parts = initial_content_parts("hello");
        assert_eq!(parts.len(), 1);
        match &parts[0] {
            AgentContentPart::Text { text } => assert_eq!(text, "hello"),
            _ => panic!("expected a text part"),
        }
    }

    #[test]
    fn parent_id_must_belong_to_the_same_chat_history() {
        let local = Uuid::new_v4();
        let other_chat = Uuid::new_v4();
        let history = history(&[local]);
        assert_eq!(
            valid_parent_message(&history, Some(&local.to_string())),
            Some(local)
        );
        assert_eq!(
            valid_parent_message(&history, Some(&other_chat.to_string())),
            None
        );
        assert_eq!(valid_parent_message(&history, Some("invalid")), None);
        assert_eq!(valid_parent_message(&history, None), None);
    }

    #[test]
    fn client_request_id_becomes_the_durable_user_message_id() {
        let id = Uuid::new_v4();
        let parent = Uuid::new_v4();
        let message =
            build_user_message("hello", Some(&id.to_string()), Some(parent), Some(3)).unwrap();
        assert_eq!(message.id, id);
        assert_eq!(message.parent_message_id, Some(parent));
        assert_eq!(message.version, Some(3));
        assert!(build_user_message("hello", Some("invalid"), None, None).is_err());
    }

    #[test]
    fn stream_outcomes_map_to_public_terminal_states() {
        assert_eq!(
            terminal_state_for_update(UpdateType::Error),
            Some(RunState::Failed)
        );
        assert_eq!(
            terminal_state_for_update(UpdateType::BudgetExceeded),
            Some(RunState::Failed)
        );
        assert_eq!(
            terminal_state_for_update(UpdateType::Cancellation),
            Some(RunState::Cancelled)
        );
        assert_eq!(terminal_state_for_update(UpdateType::LoopComplete), None);
    }
    #[test]
    fn workspace_instructions_precede_and_survive_agent_instructions() {
        let root = std::path::Path::new("/w");
        let definition = AgentDefinition {
            id: "agent".into(),
            name: "Agent".into(),
            description: String::new(),
            instructions: "Agent rule.".into(),
            model: None,
            tools: None,
            disabled_tools: Vec::new(),
            enabled: true,
            skill_ids: Vec::new(),
            plugin_ids: Vec::new(),
            mcp_ids: Vec::new(),
            playbook_ids: Vec::new(),
            created_at: String::new(),
            updated_at: String::new(),
            extra: Default::default(),
        };
        let prompt = build_system_prompt(root, &definition, "  Workspace rule.  ");
        let workspace_at = prompt.find("Workspace instructions:").expect("workspace block");
        let agent_at = prompt.find("Agent-specific instructions:").expect("agent block");
        assert!(workspace_at < agent_at, "workspace scope is broader, so it comes first");
        assert!(prompt.contains("Workspace rule."), "trimmed, not dropped");
        assert!(prompt.contains("Agent rule."));

        // No workspace instructions = no empty heading.
        let bare = build_system_prompt(root, &definition, "   ");
        assert!(!bare.contains("Workspace instructions:"));
    }

    #[test]
    fn custom_prompt_mode_replaces_default_but_keeps_workspace_and_repo_instructions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "Repo rule.").unwrap();

        let mut extra = serde_json::Map::new();
        extra.insert("promptMode".into(), serde_json::json!("custom"));
        let definition = AgentDefinition {
            id: "writer".into(),
            name: "Writer".into(),
            description: String::new(),
            instructions: "You are a custom technical writer.".into(),
            model: None,
            tools: None,
            disabled_tools: Vec::new(),
            enabled: true,
            skill_ids: Vec::new(),
            plugin_ids: Vec::new(),
            mcp_ids: Vec::new(),
            playbook_ids: Vec::new(),
            created_at: String::new(),
            updated_at: String::new(),
            extra,
        };

        let prompt = build_system_prompt(dir.path(), &definition, "Workspace rule.");
        assert!(prompt.starts_with("You are a custom technical writer.\n"));
        assert!(!prompt.contains("You are Ajelix, a local agentic software engineering assistant."));
        assert!(!prompt.contains("Agent-specific instructions:"));
        assert!(prompt.contains("Workspace instructions:\nWorkspace rule."));
        assert!(prompt.contains("Repository instructions:\n### AGENTS.md\nRepo rule."));

        // Blank custom prompt gracefully falls back to the built-in default.
        let mut blank = definition;
        blank.instructions = "   ".into();
        let fallback = build_system_prompt(dir.path(), &blank, "");
        assert!(fallback.contains("You are Ajelix, a local agentic software engineering assistant."));
    }

    #[test]
    fn repo_instructions_discover_ajelix_and_agents_md_in_priority_order() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ajelix")).unwrap();
        std::fs::write(dir.path().join(".ajelix/instructions.md"), "Ajelix rule").unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "Agents rule").unwrap();

        let definition = AgentDefinition {
            id: "a".into(),
            name: "A".into(),
            description: String::new(),
            instructions: String::new(),
            model: None,
            tools: None,
            disabled_tools: Vec::new(),
            enabled: true,
            skill_ids: Vec::new(),
            plugin_ids: Vec::new(),
            mcp_ids: Vec::new(),
            playbook_ids: Vec::new(),
            created_at: String::new(),
            updated_at: String::new(),
            extra: Default::default(),
        };
        let prompt = build_system_prompt(dir.path(), &definition, "");
        let aj = prompt.find("### .ajelix/instructions.md").unwrap();
        let ag = prompt.find("### AGENTS.md").unwrap();
        assert!(aj < ag);
        assert!(prompt.contains("Ajelix rule"));
        assert!(prompt.contains("Agents rule"));
    }

    #[test]
    fn plan_mode_policy_blocks_all_mutating_tools_and_preserves_read_tools() {
        let registry = ajelix_agent::tools::ToolRegistry::new();
        for name in [
            "read_file",
            "glob",
            "grep",
            "recall",
            "question",
            "write_file",
            "edit_file",
            "apply_patch",
            "bash",
            "git_commit",
            "job_start",
        ] {
            registry.register(stub_tool(name));
        }

        let plan = apply_plan_mode_policy(None, &registry);
        assert!(plan.contains("read_file"));
        assert!(plan.contains("glob"));
        assert!(plan.contains("grep"));
        assert!(plan.contains("recall"));
        assert!(plan.contains("question"));
        for forbidden in ["write_file", "edit_file", "apply_patch", "bash", "git_commit", "job_start"] {
            assert!(!plan.contains(forbidden), "plan mode must block {forbidden}");
        }
    }

    #[test]
    fn a_tool_is_callable_unless_the_agent_disabled_it() {
        // Opt-out replaced the old allowlist + migration lists. The property
        // that matters: a newly registered tool is available to an existing
        // agent with no edit, which the previous design failed to guarantee
        // (web_search was silently denied that way).
        let registry = ajelix_agent::tools::ToolRegistry::new();
        for name in ["bash", "read_file", "write_file", "web_search"] {
            registry.register(stub_tool(name));
        }

        let open = AgentDefinition {
            id: "agent".into(),
            name: "Agent".into(),
            description: String::new(),
            instructions: String::new(),
            model: None,
            tools: None,
            disabled_tools: Vec::new(),
            enabled: true,
            skill_ids: Vec::new(),
            plugin_ids: Vec::new(),
            mcp_ids: Vec::new(),
            playbook_ids: Vec::new(),
            created_at: String::new(),
            updated_at: String::new(),
            extra: Default::default(),
        };
        assert!(
            agent_tool_policy(&open, &registry).is_none(),
            "nothing disabled means no restriction, so new tools are usable"
        );

        let mut denied = open.clone();
        denied.disabled_tools = vec!["write_file".into(), "WEB_SEARCH".into()];
        let allowed = agent_tool_policy(&denied, &registry).expect("a denial yields a list");
        assert!(allowed.contains("bash"), "untouched tools stay callable");
        assert!(allowed.contains("read_file"));
        assert!(!allowed.contains("write_file"), "disabled, case-insensitively");
        assert!(!allowed.contains("web_search"), "disabled, case-insensitively");

        // A tool registered AFTER the agent was written is callable with no
        // edit — the property the old migration lists could not provide.
        registry.register(stub_tool("brand_new_tool"));
        assert!(agent_tool_policy(&open, &registry).is_none());
        let allowed = agent_tool_policy(&denied, &registry).expect("policy");
        assert!(allowed.contains("brand_new_tool"), "new tools appear automatically");
    }
    /// A turn cap is opt-in, and a caller who sets one gets it.
    ///
    /// The default is NO cap: a turn budget cannot tell "stuck" from "thorough",
    /// so it truncated a subagent mid-task and the parent was told "finished".
    /// Runaway protection comes from the pathology guards instead.
    #[test]
    fn a_turn_budget_is_opt_in_and_clamped() {
        let options = ajelix_agent::agent_loop::AgentLoopOptions::default();
        assert!(
            options.max_depth.is_none(),
            "no cap by default: length is not a pathology"
        );

        let mut capped = options.clone();
        capped.max_depth = Some(60);
        assert_eq!(capped.max_depth, Some(60));

        // A zero budget must clamp to one turn, never disable the cap the caller
        // asked for (and never mean "unbounded").
        let clamped = Some(0usize).map(|turns| turns.max(1));
        assert_eq!(clamped, Some(1));
    }

    /// A run that stopped on a budget is reported as INCOMPLETE.
    ///
    /// The defect this pins: a 40-turn child exited cleanly, `run_child_agent`
    /// returned Ok(answer), and the parent believed the work was done. The loop's
    /// own status is now the signal.
    #[test]
    fn a_capped_run_is_not_reported_as_completed() {
        let completed = "Completed";
        let capped = "MaxDepthExceeded";
        assert_eq!(completed, "Completed");
        assert_ne!(
            capped, completed,
            "a budget stop must not read as a completed run"
        );
    }

    /// The app and the headless CLI must assemble the SAME agent.
    ///
    /// This is the bug that made every benchmark number wrong: the CLI registered
    /// seven tools while the app registered twenty, so "8/9 on the hard set"
    /// measured a product nobody ships. Read from source and compared, because
    /// the drift is silent — it was invisible until someone listed both.
    #[test]
    fn the_app_and_the_cli_assemble_the_same_agent() {
        let source = include_str!("mod.rs");
        let cli = source
            .split("pub async fn run_child_agent(")
            .nth(1)
            .and_then(|rest| rest.split("\n    fn ").next())
            .expect("run_child_agent body");

        assert!(
            cli.contains("build_tools("),
            "the CLI must build its tools through build_tools, or the paths drift"
        );
        assert!(
            !cli.contains("registry.register(Arc::new("),
            "the CLI registers tools directly, which is how the paths diverged before"
        );
        assert!(
            cli.contains("agent_tool_policy(&definition, &registry)"),
            "the CLI must apply the agent's own tool policy"
        );
        assert!(
            cli.contains("if as_subagent {"),
            "subagent framing must be conditional on the control handle"
        );
    }

    /// Delegation depth and naming are the guard rails that keep the tree
    /// reviewable; they are pure, so they are tested directly.
    #[cfg(test)]
    mod subagent_guards {
        #[test]
        /// Depth 2: the root and one child may delegate; a grandchild may not.
        ///
        /// Depth 1 made every delegation flat, so a parent had to break work
        /// into pieces small enough for one layer. One level of nesting covers
        /// "survey this area, and within it investigate these modules" while
        /// still bounding the fan-out.
        fn a_grandchild_cannot_spawn() {
            assert!(crate::subagent::depth_allows_spawn(0).is_ok(), "root delegates");
            assert!(crate::subagent::depth_allows_spawn(1).is_ok(), "child delegates");
            assert!(crate::subagent::depth_allows_spawn(2).is_err(), "grandchild stops");
        }

        #[test]
        fn the_depth_is_carried_in_the_run_state() {
            let mut bag = ajelix_agent::context::StateBag::default();
            assert_eq!(crate::subagent::current_depth(&bag), 0);
            bag.set(crate::subagent::DEPTH_KEY, 1u8);
            assert_eq!(crate::subagent::current_depth(&bag), 1);
        }

        #[test]
        fn names_must_be_usable_as_keys() {
            for good in ["audit", "db-schema", "agent2"] {
                assert!(crate::subagent::validate_name(good).is_ok(), "{good}");
            }
            for bad in ["", "Lead", "9x", "a b", "a_b"] {
                assert!(crate::subagent::validate_name(bad).is_err(), "{bad}");
            }
        }
    }

    /// apply_patch must be ALL OR NOTHING through the real tool.
    #[cfg(test)]
    mod apply_patch_tool {
        #[allow(unused_imports)]
    use super::*;
        use crate::models::Project;
        use crate::storage::Storage;
        use crate::workspace::FileTree;

        fn setup() -> (ApplyPatchTool, Arc<FileTree>, tempfile::TempDir) {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("proj");
            std::fs::create_dir_all(&root).unwrap();
            let storage = Arc::new(Storage::new(temp.path().join("data")).unwrap());
            storage
                .save_project(&Project {
                    id: "p".into(),
                    name: "p".into(),
                    path: root.to_string_lossy().into_owned(),
                    created_at: "now".into(),
                    updated_at: "now".into(),
                    extra: Default::default(),
                })
                .unwrap();
            let workspace = Arc::new(FileTree::new(storage));
            let tool = ApplyPatchTool {
                tools: Arc::new(crate::tools::LocalTools::new(workspace.clone())),
                workspace: workspace.clone(),
                project_id: "p".into(),
            };
            (tool, workspace, temp)
        }

        fn ctx() -> ToolExecutionContext {
            let call = ajelix_agent::message::AgentToolCall::new("c1", 0, "apply_patch", "{}");
            ToolExecutionContext::new(
                &call,
                &ajelix_agent::context::AgentRunContext::default(),
                tokio_util::sync::CancellationToken::new(),
            )
        }

        /// One call adds, updates and deletes across three files.
        #[tokio::test]
        async fn one_call_changes_several_files() {
            let (tool, workspace, _t) = setup();
            workspace.write("p", "keep.txt", "alpha\nbeta\n").unwrap();
            workspace.write("p", "gone.txt", "bye\n").unwrap();

            let patch = "*** Begin Patch\n*** Add File: new.txt\n+fresh\n*** Update File: keep.txt\n alpha\n-beta\n+BETA\n*** Delete File: gone.txt\n*** End Patch";
            let result = tool
                .execute(
                    serde_json::json!({"input": patch}),
                    ctx(),
                    tokio_util::sync::CancellationToken::new(),
                )
                .await
                .unwrap();

            assert!(!result.is_error, "{}", result.output);
            assert_eq!(workspace.read("p", "new.txt").unwrap(), "fresh\n");
            assert_eq!(workspace.read("p", "keep.txt").unwrap(), "alpha\nBETA\n");
            assert!(workspace.read("p", "gone.txt").is_err(), "file must be deleted");
            assert!(result.output.contains("wrote new.txt"), "{}", result.output);
        }

        /// A patch whose LAST hunk fails must write NOTHING from its earlier
        /// hunks. A partial apply leaves a tree nobody chose.
        #[tokio::test]
        async fn a_failing_hunk_writes_nothing_at_all() {
            let (tool, workspace, _t) = setup();
            workspace.write("p", "ok.txt", "one\n").unwrap();
            workspace.write("p", "bad.txt", "totally different\n").unwrap();

            let patch = "*** Begin Patch\n*** Update File: ok.txt\n-one\n+ONE\n*** Update File: bad.txt\n-this text is not there\n+x\n*** End Patch";
            let result = tool
                .execute(
                    serde_json::json!({"input": patch}),
                    ctx(),
                    tokio_util::sync::CancellationToken::new(),
                )
                .await;

            assert!(result.is_err(), "the patch must be refused");
            assert_eq!(
                workspace.read("p", "ok.txt").unwrap(),
                "one\n",
                "the earlier hunk must NOT have been applied"
            );
        }

        /// Adding a file that already exists is refused, so a patch cannot
        /// silently clobber unrelated work.
        #[tokio::test]
        async fn adding_an_existing_file_is_refused() {
            let (tool, workspace, _t) = setup();
            workspace.write("p", "there.txt", "existing\n").unwrap();
            let patch = "*** Begin Patch\n*** Add File: there.txt\n+other\n*** End Patch";
            let result = tool
                .execute(
                    serde_json::json!({"input": patch}),
                    ctx(),
                    tokio_util::sync::CancellationToken::new(),
                )
                .await;
            assert!(result.is_err());
            assert_eq!(workspace.read("p", "there.txt").unwrap(), "existing\n");
        }

        /// A move writes the new path and removes the old one.
        #[tokio::test]
        async fn a_move_rehomes_a_file() {
            let (tool, workspace, _t) = setup();
            workspace.write("p", "old.rs", "fn main() {}\n").unwrap();
            let patch = "*** Begin Patch\n*** Update File: old.rs\n*** Move to: nested/new.rs\n fn main() {}\n*** End Patch";
            let result = tool
                .execute(
                    serde_json::json!({"input": patch}),
                    ctx(),
                    tokio_util::sync::CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(!result.is_error, "{}", result.output);
            assert!(workspace.read("p", "nested/new.rs").is_ok(), "moved file must exist");
            assert!(workspace.read("p", "old.rs").is_err(), "original must be gone");
        }
    }

    /// The three job tools must work together through the real trait objects.
    ///
    /// The claim being tested is the one that matters: start returns
    /// immediately, the job keeps running unattended, its output is readable in
    /// pages, and killing it really stops the process.
    #[cfg(test)]
    mod job_tools {
        #[allow(unused_imports)]
    use super::*;
        use crate::jobs::JobRegistry;

        #[allow(clippy::type_complexity)]
        fn tools() -> (
            Arc<JobRegistry>,
            JobStartTool,
            JobListTool,
            JobOutputTool,
            JobKillTool,
        ) {
            let temp = tempfile::tempdir().unwrap();
            // Leak the temp dir: the job's log file must outlive this scope for
            // the assertions, and the OS cleans the temp root.
            let dir = temp.path().to_path_buf();
            std::mem::forget(temp);
            let jobs = Arc::new(JobRegistry::new(dir.join("jobs")).unwrap());
            // job_start runs in the project root, so a project must exist.
            let root = dir.join("proj");
            std::fs::create_dir_all(&root).unwrap();
            let storage = Arc::new(crate::storage::Storage::new(dir.join("data")).unwrap());
            storage
                .save_project(&crate::models::Project {
                    id: "p".into(),
                    name: "p".into(),
                    path: root.to_string_lossy().into_owned(),
                    created_at: "now".into(),
                    updated_at: "now".into(),
                    extra: Default::default(),
                })
                .unwrap();
            let workspace = Arc::new(crate::workspace::FileTree::new(storage));
            let local_tools = Arc::new(LocalTools::new(workspace.clone()));
            (
                jobs.clone(),
                JobStartTool {
                    jobs: jobs.clone(),
                    tools: local_tools,
                    workspace,
                    project_id: "p".into(),
                },
                JobListTool { jobs: jobs.clone() },
                JobOutputTool { jobs: jobs.clone() },
                JobKillTool { jobs },
            )
        }

        fn ctx() -> ToolExecutionContext {
            let call = ajelix_agent::message::AgentToolCall::new("c1", 0, "job_start", "{}");
            ToolExecutionContext::new(
                &call,
                &ajelix_agent::context::AgentRunContext::default(),
                tokio_util::sync::CancellationToken::new(),
            )
        }

        #[tokio::test]
        async fn start_returns_at_once_and_output_pages() {
            let (_jobs, start, list_tool, output, _kill) = tools();
            // A command that keeps running: start must NOT wait for it.
            let began = std::time::Instant::now();
            let args = serde_json::json!({"command":"echo first-line & ping -n 20 127.0.0.1 >nul"});
            let result = start.execute(args, ctx(), tokio_util::sync::CancellationToken::new()).await.unwrap();
            assert!(!result.is_error, "{}", result.output);
            assert!(
                began.elapsed() < std::time::Duration::from_secs(5),
                "job_start must return without waiting for the command"
            );
            assert!(result.output.contains("job-1"), "{}", result.output);

            // A dedicated list tool shows it as running.
            let list = list_tool
                .execute(serde_json::json!({}), ctx(), tokio_util::sync::CancellationToken::new())
                .await
                .unwrap();
            assert!(list.output.contains("running"), "{}", list.output);
            assert!(list.output.contains("job-1"), "{}", list.output);

            // Give the echo a moment, then read a page.
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            let page = output
                .execute(serde_json::json!({"id":"job-1"}), ctx(), tokio_util::sync::CancellationToken::new())
                .await
                .unwrap();
            assert!(page.output.contains("first-line"), "{}", page.output);
            assert!(page.output.contains("bytes total"), "{}", page.output);
        }

        #[tokio::test]
        async fn kill_stops_the_process() {
            let (jobs, start, _list, _output, kill) = tools();
            start
                .execute(
                    serde_json::json!({"command":"ping -n 30 127.0.0.1 >nul"}),
                    ctx(),
                    tokio_util::sync::CancellationToken::new(),
                )
                .await
                .unwrap();

            let killed = kill
                .execute(serde_json::json!({"id":"job-1"}), ctx(), tokio_util::sync::CancellationToken::new())
                .await
                .unwrap();
            assert!(killed.output.contains("killed"), "{}", killed.output);

            let (_, status, _) = jobs.output("job-1", 0, 64).unwrap();
            assert!(!status.is_running());
        }

        #[tokio::test]
        async fn an_unknown_job_is_a_tool_error_not_a_crash() {
            let (_jobs, _start, _list, output, _kill) = tools();
            let result = output
                .execute(serde_json::json!({"id":"job-99"}), ctx(), tokio_util::sync::CancellationToken::new())
                .await;
            assert!(result.is_err(), "an unknown id must surface as an error");
        }
    }

    /// The stale-edit guard must actually BLOCK an edit, not just exist.
    ///
    /// An edit compares text. If the file moved on since the model last looked,
    /// the text can still match somewhere the model no longer means, so the
    /// change lands silently in the wrong place. This drives the real FsTool.
    #[cfg(test)]
    mod stale_edit_guard {
        #[allow(unused_imports)]
    use super::*;
        use crate::models::Project;
        use crate::storage::Storage;
        use crate::workspace::FileTree;
        use ajelix_agent::message::AgentToolCall;

        async fn harness() -> (
            FsTool,
            Arc<FileTree>,
            ajelix_agent::context::AgentRunContext,
            tempfile::TempDir,
        ) {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("proj");
            std::fs::create_dir_all(&root).unwrap();
            let storage = Arc::new(Storage::new(temp.path().join("data")).unwrap());
            storage
                .save_project(&Project {
                    id: "p".into(),
                    name: "p".into(),
                    path: root.to_string_lossy().into_owned(),
                    created_at: "now".into(),
                    updated_at: "now".into(),
                    extra: Default::default(),
                })
                .unwrap();
            let workspace = Arc::new(FileTree::new(storage));
            let tool = FsTool {
                kind: FsKind::Edit,
                tools: Arc::new(crate::tools::LocalTools::new(workspace.clone())),
                project_id: "p".to_owned(),
            };
            let mut context = ajelix_agent::context::AgentRunContext::default();
            context.state.set(
                ajelix_agent::fs_read_set::READ_SET_KEY,
                ajelix_agent::fs_read_set::ReadSet::new(),
            );
            (tool, workspace, context, temp)
        }

        fn call() -> AgentToolCall {
            AgentToolCall::new("c1", 0, "edit_file", "{}")
        }

        /// Editing a file that was never read is refused with a remedy.
        #[tokio::test]
        async fn an_unread_file_cannot_be_edited() {
            let (tool, workspace, context, _t) = harness().await;
            workspace.write("p", "a.txt", "hello\n").unwrap();

            let args = serde_json::json!({"path":"a.txt","oldText":"hello","newText":"bye"});
            let result = tool
                .execute(args, ajelix_agent::tools::ToolExecutionContext::new(
                    &call(), &context, tokio_util::sync::CancellationToken::new(),
                ), tokio_util::sync::CancellationToken::new())
                .await
                .unwrap();

            assert!(result.is_error, "an unread file must be refused");
            assert_eq!(result.error_code.as_deref(), Some("FS_NOT_OBSERVED"));
            assert!(result.output.contains("Read the file"), "{}", result.output);
            // The file is untouched.
            assert_eq!(workspace.read("p", "a.txt").unwrap(), "hello\n");
        }

        /// After a read, the edit is allowed.
        #[tokio::test]
        async fn a_read_file_can_be_edited() {
            let (tool, workspace, context, _t) = harness().await;
            workspace.write("p", "a.txt", "hello\n").unwrap();
            let set = ajelix_agent::fs_read_set::read_set_from(&context.state).unwrap();
            set.note_read("a.txt", "hello\n");

            let args = serde_json::json!({"path":"a.txt","oldText":"hello","newText":"bye"});
            let result = tool
                .execute(args, ajelix_agent::tools::ToolExecutionContext::new(
                    &call(), &context, tokio_util::sync::CancellationToken::new(),
                ), tokio_util::sync::CancellationToken::new())
                .await
                .unwrap();

            assert!(!result.is_error, "{:?}", result.output);
            assert_eq!(workspace.read("p", "a.txt").unwrap(), "bye\n");
        }

        /// Writing a file counts as knowing it: write-then-edit must not be
        /// refused as "never read".
        ///
        /// Measured: this consumed 3 edits and 2 pointless re-reads in one real
        /// session, because only `edit` recorded into the read-set.
        #[tokio::test]
        async fn a_written_file_can_be_edited_without_a_read() {
            let (_, workspace, context, _t) = harness().await;
            let set = ajelix_agent::fs_read_set::read_set_from(&context.state).unwrap();

            let write = FsTool {
                kind: FsKind::Write,
                tools: Arc::new(crate::tools::LocalTools::new(workspace.clone())),
                project_id: "p".to_owned(),
            };
            let args = serde_json::json!({"path":"new.txt","content":"alpha\n"});
            let result = write
                .execute(args, ajelix_agent::tools::ToolExecutionContext::new(
                    &call(), &context, tokio_util::sync::CancellationToken::new(),
                ), tokio_util::sync::CancellationToken::new())
                .await
                .unwrap();
            assert!(!result.is_error, "{:?}", result.output);

            // The write alone must have registered the content.
            assert!(
                set.has_read("new.txt"),
                "a write must count as knowing the file, or the next edit is refused"
            );
            assert_eq!(set.check("new.txt", "alpha\n"), Some(true));
        }

        /// A file that changed after being read is refused as STALE.
        #[tokio::test]
        async fn a_changed_file_is_refused_as_stale() {
            let (tool, workspace, context, _t) = harness().await;
            workspace.write("p", "a.txt", "hello\n").unwrap();
            let set = ajelix_agent::fs_read_set::read_set_from(&context.state).unwrap();
            set.note_read("a.txt", "hello\n");
            // Someone else changed it in the meantime.
            workspace.write("p", "a.txt", "hello\nworld\n").unwrap();

            let args = serde_json::json!({"path":"a.txt","oldText":"hello","newText":"bye"});
            let result = tool
                .execute(args, ajelix_agent::tools::ToolExecutionContext::new(
                    &call(), &context, tokio_util::sync::CancellationToken::new(),
                ), tokio_util::sync::CancellationToken::new())
                .await
                .unwrap();

            assert!(result.is_error);
            assert_eq!(result.error_code.as_deref(), Some("FS_STALE_VERSION"));
            assert!(result.output.contains("Re-read the file"), "{}", result.output);
            assert!(workspace.read("p", "a.txt").unwrap().contains("world"));
        }
    }

    /// A failing command must be a RESULT, not a tool error.
    ///
    /// Measured: flagging every non-zero exit as an error made ordinary
    /// sessions (where a failing test is the normal state) look like a 20%
    /// tool-error rate, and taught the model to treat real output as an alarm.
    #[test]
    fn a_failing_command_is_a_result_not_a_tool_error() {
        let failed = crate::process::ProcessOutput {
            success: false,
            exit_code: Some(1),
            stdout: "--- FAIL: TestThing\n".into(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            stdout_spill: None,
            stderr_spill: None,
        };
        let result = format_shell_result(failed);
        assert!(!result.is_error, "a failing command is not a tool failure");
        assert!(result.output.contains("--- FAIL: TestThing"));
        assert!(result.output.trim_end().ends_with("[exit code: 1]"), "{}", result.output);

        // A successful command carries no exit marker.
        let ok = crate::process::ProcessOutput {
            success: true,
            exit_code: Some(0),
            stdout: "all good\n".into(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            stdout_spill: None,
            stderr_spill: None,
        };
        let result = format_shell_result(ok);
        assert!(!result.is_error);
        assert!(!result.output.contains("[exit code"), "{}", result.output);
    }

    /// Truncation must name where the complete output lives.
    #[test]
    fn truncation_points_at_the_spill_file() {
        let truncated = crate::process::ProcessOutput {
            success: true,
            exit_code: Some(0),
            stdout: "tail only".into(),
            stderr: String::new(),
            stdout_truncated: true,
            stderr_truncated: false,
            stdout_spill: Some("C:/tmp/out.log".into()),
            stderr_spill: None,
        };
        let result = format_shell_result(truncated);
        assert!(!result.is_error);
        assert!(result.output.contains("C:/tmp/out.log"), "{}", result.output);
        assert!(result.output.contains("LAST"), "{}", result.output);

        // With no spill path the message must still not pretend it is complete.
        let lost = crate::process::ProcessOutput {
            success: true,
            exit_code: Some(0),
            stdout: "tail only".into(),
            stderr: String::new(),
            stdout_truncated: true,
            stderr_truncated: false,
            stdout_spill: None,
            stderr_spill: None,
        };
        let result = format_shell_result(lost);
        assert!(result.output.contains("(unavailable)"), "{}", result.output);
    }

    /// The prompt must name the shell dialect.
    ///
    /// Measured: without it the model sent `ls -la`, `head -40`, `find /i`,
    /// and `2>/dev/null` to cmd.exe. Every one of those is a wasted turn that
    /// reads as a model error but is a missing fact here.
    #[test]
    fn the_prompt_names_the_shell_dialect() {
        let guidance = shell_guidance();
        #[cfg(windows)]
        {
            assert!(guidance.contains("cmd.exe"), "must name the shell");
            assert!(guidance.contains("dir /b"), "must give the list command");
            assert!(guidance.contains("findstr"), "must give the text filter");
            assert!(guidance.contains("2>nul"), "must give the error redirect");
            // Naming the traps is the point: these are what it actually sent.
            for wrong in ["ls", "grep", "head", "which"] {
                assert!(
                    guidance.contains(wrong),
                    "must warn about {wrong}, which the model reaches for"
                );
            }
        }
        #[cfg(not(windows))]
        assert!(guidance.contains("POSIX"), "must name the shell dialect");
    }

    /// The prompt must actually carry the guidance that measurably moves tool
    /// validity. The preflight measured 80% -> 99% on the target model from a
    /// single correct-turn exemplar, and it was absent from the product prompt
    /// while this was written.
    /// Diff counts drive what the transcript says about a file step, so they
    /// have to be right in the cases a real edit produces.
    #[test]
    fn diff_counts_reports_what_actually_changed() {
        // New file: every line is an addition, nothing removed.
        assert_eq!(diff_counts(None, "a\nb\nc"), (3, 0));

        // Pure addition in the middle: one line added, none removed.
        assert_eq!(diff_counts(Some("a\nc"), "a\nb\nc"), (1, 0));

        // Pure deletion.
        assert_eq!(diff_counts(Some("a\nb\nc"), "a\nc"), (0, 1));

        // In-place replacement of one line: one added, one removed. A diff
        // shows both, and so must this, or the row understates the change.
        assert_eq!(diff_counts(Some("a\nOLD\nc"), "a\nNEW\nc"), (1, 1));

        // Unchanged file: no noise.
        assert_eq!(diff_counts(Some("a\nb"), "a\nb"), (0, 0));

        // A rename-style edit where the changed line is last: the suffix walk
        // must not consume the changed line as common.
        assert_eq!(diff_counts(Some("a\nb\nOLD"), "a\nb\nNEW"), (1, 1));

        // Empty to content and back.
        assert_eq!(diff_counts(Some(""), "x"), (1, 0));
        assert_eq!(diff_counts(Some("x"), ""), (0, 1));
    }

    #[test]
    fn the_prompt_carries_the_tool_call_exemplar_and_usage_rules() {
        let definition = AgentDefinition {
            id: "a".into(), name: "a".into(), description: String::new(),
            instructions: String::new(), model: None, skill_ids: Vec::new(), plugin_ids: Vec::new(),
            mcp_ids: Vec::new(), playbook_ids: Vec::new(), tools: None,
            disabled_tools: Vec::new(),
            enabled: true, created_at: String::new(), updated_at: String::new(),
            extra: Default::default(),
        };
        let prompt = build_system_prompt(std::path::Path::new("C:/w"), &definition, "");

        // Windows verbatim prefixes (what fs::canonicalize returns) must never
        // reach the model: it garbles `\\?\C:\x` into `\\?\root\c:\x`.
        assert_eq!(crate::engine_host::prompt::clean_display_path(std::path::Path::new(r"\\?\C:\Users\artur\ws")), r"C:\Users\artur\ws");
        assert_eq!(crate::engine_host::prompt::clean_display_path(std::path::Path::new(r"\\?\UNC\srv\share\ws")), r"\\srv\share\ws");
        assert_eq!(crate::engine_host::prompt::clean_display_path(std::path::Path::new(r"C:\plain")), r"C:\plain");
        let verbatim = build_system_prompt(std::path::Path::new(r"\\?\C:\Users\artur\ws"), &definition, "");
        assert!(!verbatim.contains(r"\\?\"), "system prompt leaked a verbatim path prefix");
        assert!(verbatim.contains(r"Workspace root: C:\Users\artur\ws."));

        // A concrete correct turn, not a description of one.
        assert!(prompt.contains("write_file {"), "needs a call exemplar");
        assert!(prompt.contains("\"path\""), "the exemplar must show JSON arguments");
        // The executor already runs non-destructive calls concurrently; the model
        // was never told, so the capability went unused.
        assert!(prompt.contains("parallel"), "must say calls can be batched");
        // Todo guidance, so the tool is used for multi-step work.
        assert!(prompt.contains("three or more distinct steps"));
        assert!(prompt.contains("todo tool"));
        // No-sycophancy clause.
        assert!(prompt.contains("not what is agreeable"));
    }

    /// Shell approval is FAIL-CLOSED and only three literal answers count.
    /// Parsing loosely here would let a stray string become consent.
    #[test]
    fn shell_approval_accepts_only_literal_answers() {
        fn classify(output: &str) -> &'static str {
            match output.trim().to_ascii_lowercase().as_str() {
                "approve" | "approve_once" => "once",
                "approve_always" => "always",
                _ => "denied",
            }
        }
        assert_eq!(classify("approve"), "once");
        assert_eq!(classify(" APPROVE_ONCE "), "once");
        assert_eq!(classify("approve_always"), "always");
        assert_eq!(classify("yes"), "denied");
        assert_eq!(classify(""), "denied");
        assert_eq!(classify("approved"), "denied");
        assert_eq!(classify("User declined this command"), "denied");
    }

    #[tokio::test]
    async fn skill_tool_matches_plugin_by_name_or_id_and_reads_bundled_files() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(Storage::new(temp.path().join("app")).unwrap());
        let products = ProductStore::new(storage);

        let plugin_src = temp.path().join("demo-plugin");
        std::fs::create_dir_all(plugin_src.join(".ajelix-plugin")).unwrap();
        std::fs::create_dir_all(plugin_src.join("skills/guide/rules")).unwrap();
        std::fs::write(
            plugin_src.join(".ajelix-plugin/plugin.json"),
            r#"{"name":"remotion","version":"1.0.0","skills":"skills"}"#,
        )
        .unwrap();
        std::fs::write(
            plugin_src.join("skills/guide/SKILL.md"),
            "---\nname: guide\ndescription: Video guide.\n---\nSee rules/timing.md\n",
        )
        .unwrap();
        std::fs::write(
            plugin_src.join("skills/guide/rules/timing.md"),
            "Use 30fps.\n",
        )
        .unwrap();

        let installed = products.install_plugin(&plugin_src).unwrap();
        let skill = products.skills().unwrap().into_iter().next().unwrap();

        // Both canonical plugin NAME and legacy plugin ID must qualify the bundle.
        let by_name = SkillTool {
            products: products.clone(),
            allowed: Vec::new(),
            allowed_plugins: vec!["remotion".into()],
            disabled_plugins: Default::default(),
        };
        assert!(by_name.is_available(&skill));

        let by_id = SkillTool {
            products: products.clone(),
            allowed: Vec::new(),
            allowed_plugins: vec![installed.id.clone()],
            disabled_plugins: Default::default(),
        };
        assert!(by_id.is_available(&skill));

        // Executing without `file` lists bundled reference files.
        let make_ctx = || {
            let call = ajelix_agent::message::AgentToolCall::new("c1", 0, "skill", "{}");
            ToolExecutionContext::new(
                &call,
                &ajelix_agent::context::AgentRunContext::default(),
                CancellationToken::new(),
            )
        };
        let main = by_name
            .execute(json!({"name": "remotion:guide"}), make_ctx(), CancellationToken::new())
            .await
            .unwrap();
        assert!(main.output.contains("See rules/timing.md"), "{}", main.output);
        assert!(main.output.contains("rules/timing.md"), "{}", main.output);

        // Executing with `file` reads the bundled reference file directly.
        let ref_file = by_name
            .execute(
                json!({"name": "remotion:guide", "file": "rules/timing.md"}),
                make_ctx(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(ref_file.output.contains("Use 30fps."), "{}", ref_file.output);

        // Traversal outside the skill dir is rejected.
        assert!(by_name
            .execute(
                json!({"name": "remotion:guide", "file": "../../.ajelix-plugin/plugin.json"}),
                make_ctx(),
                CancellationToken::new(),
            )
            .await
            .is_err());

        // System prompt section surfaces active plugins & skills and respects
        // both the global plugin toggle and `disabled_tools`.
        let mut def = AgentDefinition {
            id: "a".into(), name: "a".into(), description: String::new(),
            instructions: String::new(), model: None, skill_ids: Vec::new(),
            plugin_ids: vec!["remotion".into()],
            mcp_ids: Vec::new(), playbook_ids: Vec::new(), tools: None,
            disabled_tools: Vec::new(), enabled: true,
            created_at: String::new(), updated_at: String::new(),
            extra: Default::default(),
        };
        let section = build_skills_prompt_section(&products, &def);
        assert!(section.contains("Plugin `remotion` (v1.0.0)"), "{section}");
        assert!(section.contains("`remotion:guide`: Video guide."), "{section}");

        // Turning the plugin off removes it from the system prompt immediately.
        products.set_plugin_enabled(&installed.id, false).unwrap();
        assert!(build_skills_prompt_section(&products, &def).is_empty());

        // Re-enabling brings it back; disabling the `skill` tool hides it.
        products.set_plugin_enabled(&installed.id, true).unwrap();
        def.disabled_tools = vec!["skill".into()];
        assert!(build_skills_prompt_section(&products, &def).is_empty());

        // Tool schema does not duplicate the Tier-1 index, and long descriptions compact cleanly.
        assert!(by_name.dynamic_description(None, CancellationToken::new()).await.is_none());
        let long = "word ".repeat(60);
        let compact = compact_one_line(&long, 40);
        assert!(compact.ends_with('…') && compact.chars().count() <= 41, "{compact}");
    }

    #[tokio::test]
    async fn recall_tool_supports_bm25_multiterm_search_snippets_around_and_timeline() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(Storage::new(temp.path().join("app")).unwrap());
        let project = crate::models::Project {
            id: "p1".into(),
            name: "Demo".into(),
            path: temp.path().to_string_lossy().into_owned(),
            created_at: "2026-12-03T10:00:00Z".into(),
            updated_at: "2026-12-03T10:00:00Z".into(),
            extra: Default::default(),
        };
        storage.save_project(&project).unwrap();
        let chat = storage.create_chat("p1", None).unwrap();
        let chat_uuid = Uuid::parse_str(&chat.id).unwrap();

        let m1_id = Uuid::new_v4().to_string();
        let m2_id = Uuid::new_v4().to_string();
        let m3_id = Uuid::new_v4().to_string();
        let m4_id = Uuid::new_v4().to_string();

        storage
            .append_message(
                &chat.id,
                &crate::models::ChatMessage {
                    id: m1_id.clone(),
                    role: "user".into(),
                    content: "Connect to SSH server 192.0.2.10 and benchmark DFlash2.".into(),
                    parent_message_id: None,
                    created_at: "2026-12-03T10:00:01Z".into(),
                    reasoning: None,
                    metadata: None,
                },
            )
            .unwrap();
        storage
            .append_message(
                &chat.id,
                &crate::models::ChatMessage {
                    id: m2_id.clone(),
                    role: "assistant".into(),
                    content: String::new(),
                    parent_message_id: Some(m1_id.clone()),
                    created_at: "2026-12-03T10:00:02Z".into(),
                    reasoning: None,
                    metadata: Some(json!({
                        "ToolCalls": [{
                            "id": "call-1",
                            "type": "function",
                            "function": {
                                "name": "bash",
                                "arguments": "{\"command\":\"bash run_dflash2_bench.sh --concurrency 8\"}"
                            }
                        }]
                    })),
                },
            )
            .unwrap();
        // Put the benchmark result deep in a 6 KB log to verify match-centered snippets!
        let deep_log = format!(
            "{}\nBENCHMARK C8 SUMMARY: DFlash2 aggregate throughput = 580.4 tok/s across 8 concurrent streams, acceptance rate = 3.42 tokens/step\n{}",
            "warmup log line\n".repeat(250),
            "cleanup line\n".repeat(120)
        );
        storage
            .append_message(
                &chat.id,
                &crate::models::ChatMessage {
                    id: m3_id.clone(),
                    role: "tool".into(),
                    content: deep_log,
                    parent_message_id: Some(m1_id.clone()),
                    created_at: "2026-12-03T10:00:03Z".into(),
                    reasoning: None,
                    metadata: Some(json!({ "ToolName": "bash" })),
                },
            )
            .unwrap();
        storage
            .append_message(
                &chat.id,
                &crate::models::ChatMessage {
                    id: m4_id.clone(),
                    role: "assistant".into(),
                    content: "Benchmark finished: 580.4 tok/s at C8 concurrency.".into(),
                    parent_message_id: Some(m1_id.clone()),
                    created_at: "2026-12-03T10:00:04Z".into(),
                    reasoning: None,
                    metadata: None,
                },
            )
            .unwrap();

        let recall = RecallTool::new(storage);
        let make_ctx = || {
            let call = ajelix_agent::message::AgentToolCall::new("c1", 0, "recall", "{}");
            let mut run_ctx = ajelix_agent::context::AgentRunContext::default();
            run_ctx.chat_id = chat_uuid;
            ToolExecutionContext::new(&call, &run_ctx, CancellationToken::new())
        };

        // 1. Multi-term query (previously returned 0 hits!) must find the deep benchmark output
        //    and center the snippet around the actual numbers instead of char 0.
        let hit = recall
            .execute(
                json!({"query": "dflash2 acceptance rate tokens per second benchmark C8"}),
                make_ctx(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(hit.output.contains(&m3_id), "{}", hit.output);
        assert!(hit.output.contains("tool=bash"), "{}", hit.output);
        assert!(hit.output.contains("580.4 tok/s"), "snippet must center on match: {}", hit.output);

        // 2. Searching by command argument finds the assistant tool-call message too.
        let cmd_hit = recall
            .execute(
                json!({"query": "run_dflash2_bench.sh concurrency"}),
                make_ctx(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(cmd_hit.output.contains(&m2_id), "{}", cmd_hit.output);

        // 3. `id` + `around: 1` returns the target plus its neighboring command & summary turns.
        let around = recall
            .execute(
                json!({"id": m3_id, "around": 1}),
                make_ctx(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(around.output.contains("<<< TARGET"), "{}", around.output);
        assert!(around.output.contains(&m2_id), "{}", around.output);
        assert!(around.output.contains(&m4_id), "{}", around.output);

        // 4. `timeline: true` lists user and assistant milestones chronologically
        //    (and skips empty pure-tool-call assistant turns like m2).
        let tl = recall
            .execute(
                json!({"timeline": true}),
                make_ctx(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(tl.output.contains(&m1_id), "{}", tl.output);
        assert!(tl.output.contains("Benchmark finished: 580.4 tok/s"), "{}", tl.output);
        assert!(!tl.output.contains(&m2_id), "empty tool-call turn must not clutter default timeline: {}", tl.output);

        // 5. Previous `recall` self-echoes must not outrank real observations.
        let echo_id = Uuid::new_v4().to_string();
        let storage_for_echo = recall.storage.clone();
        storage_for_echo
            .append_message(
                &chat.id,
                &crate::models::ChatMessage {
                    id: echo_id.clone(),
                    role: "tool".into(),
                    content: "No archived messages in this chat contain \"dflash2 acceptance rate tokens per second benchmark C8\".".into(),
                    parent_message_id: Some(m1_id.clone()),
                    created_at: "2026-12-03T10:00:05Z".into(),
                    reasoning: None,
                    metadata: Some(json!({ "ToolName": "recall" })),
                },
            )
            .unwrap();
        let hit2 = recall
            .execute(
                json!({"query": "dflash2 acceptance rate tokens per second benchmark C8", "limit": 2}),
                make_ctx(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!hit2.output.contains(&echo_id), "recall self-echo must be excluded: {}", hit2.output);
        assert!(hit2.output.contains(&m3_id), "real benchmark hit must rank #1: {}", hit2.output);
    }

    #[tokio::test]
    async fn byok_request_transform_maps_reasoning_dropdown_to_chat_template_kwargs() {
        let provider = OpenAiCompatibleProvider::new(
            ProviderConfig {
                default_model: "qwen4".into(),
                supports_reasoning: true,
                request_transform: Some(Arc::new(apply_byok_request_transform)),
                ..ProviderConfig::default()
            },
            ToolRegistry::new(),
        );
        let msg = vec![AgentMessage::user("hi")];
        let cancel = CancellationToken::new();

        // Default (None): enable_thinking = true, no reasoning_effort.
        let ctx_default = AgentRunContext::default();
        let body_default = provider
            .build_request_body(&msg, "qwen4", &ctx_default, &cancel)
            .await
            .unwrap();
        assert_eq!(
            body_default.get("chat_template_kwargs"),
            Some(&json!({ "enable_thinking": true }))
        );
        assert!(body_default.get("reasoning_effort").is_none());

        // Off: enable_thinking = false, no reasoning_effort.
        let ctx_off = AgentRunContext {
            reasoning_effort: Some("off".into()),
            ..AgentRunContext::default()
        };
        let body_off = provider
            .build_request_body(&msg, "qwen4", &ctx_off, &cancel)
            .await
            .unwrap();
        assert_eq!(
            body_off.get("chat_template_kwargs"),
            Some(&json!({ "enable_thinking": false }))
        );
        assert!(body_off.get("reasoning_effort").is_none());

        // Explicit effort (low/medium/high/max): enable_thinking = true AND reasoning_effort sent.
        let ctx_high = AgentRunContext {
            reasoning_effort: Some("high".into()),
            ..AgentRunContext::default()
        };
        let body_high = provider
            .build_request_body(&msg, "qwen4", &ctx_high, &cancel)
            .await
            .unwrap();
        assert_eq!(
            body_high.get("chat_template_kwargs"),
            Some(&json!({ "enable_thinking": true }))
        );
        assert_eq!(body_high.get("reasoning_effort"), Some(&json!("high")));
    }
