use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap,
};
use ratatui::Frame;

use super::{
    next_cron_preview, App, Overlay, TranscriptItem, HOOK_EVENTS, PROVIDER_PRESETS,
    REASONING_EFFORTS, SCHEDULE_MODES, SCHEDULE_PRESETS,
};

// 1:1 with Ajelix Design System `.app-dark` (src/assets/tokens.css), WCAG AA/AAA verified.
const BRAND: Color = Color::Rgb(109, 40, 217); // --ws-primary (light) #6d28d9 — active selection fill with white text
const BRAND_TINT: Color = Color::Rgb(46, 16, 101); // --ws-primary-light #2e1065 — velvet violet pill fill
const BRAND_SOFT: Color = Color::Rgb(167, 139, 250); // --ws-primary (dark) #a78bfa — 7.1:1 AAA accent
const INLINE_CODE_FG: Color = Color::Rgb(196, 181, 253); // violet-200 #c4b5fd — 10.4:1 AAA crisp inline code & section headings
const UI_TEXT: Color = Color::Rgb(236, 236, 240); // --ws-ink #ececf0 — crisp UI labels & user prompts
const TEXT: Color = Color::Rgb(216, 218, 226); // warm alabaster prose — 13.2:1 AAA while letting pure #ffffff bold pop
const MUTED: Color = Color::Rgb(154, 155, 164); // --ws-muted #9a9ba4 — 6.9:1 AA+ secondary
const DIM: Color = Color::Rgb(126, 131, 144); // --ws-faint lifted to 4.9:1 AA metadata & hints
const HAIRLINE: Color = Color::Rgb(56, 58, 66); // --ws-border zinc hairline
const COMPOSER_BORDER: Color = Color::Rgb(66, 69, 80); // elevated composer idle frame
const OK: Color = Color::Rgb(52, 211, 153); // --ws-success #34d399 — 10.2:1 AAA
const WARN: Color = Color::Rgb(251, 191, 36); // amber 400 — 11.2:1 AAA
const ERR: Color = Color::Rgb(248, 113, 113); // --ws-error #f87171 — 7.6:1 AAA
const CODE_BG: Color = Color::Rgb(23, 24, 28); // --ws-surface #17181c
const USER_BG: Color = Color::Rgb(31, 32, 36); // --ws-surface-100 #1f2024 (1:1 with UserRow.vue)

// Real Ajelix open-bottom apex logo mark with subtle Ajelix violet gradient.
const AJELIX_LOGO: &[(&str, Color)] = &[
    ("    ▄█▄    ", Color::Rgb(221, 214, 254)),
    ("   ▄█▀█▄   ", Color::Rgb(196, 181, 253)),
    ("  ▄█▀ ▀█▄  ", Color::Rgb(167, 139, 250)),
    (" ▄█▀ ▄▄▄█▄ ", Color::Rgb(139, 92, 246)),
    (" ▀▀  ▀▀▀▀▀ ", Color::Rgb(109, 40, 217)),
];

const MAX_CONTENT_WIDTH: u16 = 104;

/// Caches rendered `Line`s for the immutable prefix of a conversation transcript
/// so resuming or typing in a 5,000+ message chat does O(1) markdown work per
/// frame and slices only the ~40 visible viewport rows.
#[derive(Default)]
pub struct TranscriptCache {
    content_width: usize,
    expand_tools: bool,
    expand_reasoning: bool,
    rev: u64,
    cached_visible_count: usize,
    prefix_lines: Vec<Line<'static>>,
}

pub fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    let col = centered_column(area, MAX_CONTENT_WIDTH);

    let has_active_todos = !app.todos.is_empty()
        && app.todos.iter().any(|t| t.status != "completed");
    let dock_height = if let Some(pq) = &app.pending_question {
        if let Some(q) = pq.items.get(pq.current_idx) {
            let prompt_w = col.width.saturating_sub(6).max(16) as usize;
            let prompt_rows = wrap_plain_str(&q.prompt, prompt_w).len().clamp(1, 3) as u16;
            let opt_rows = (q.options.len().min(7) as u16) + 1; // +1 for custom "Other…" row
            prompt_rows + opt_rows + 2 // +2 for rounded top/bottom border
        } else {
            4
        }
    } else if app.pending_approval.is_some() {
        3
    } else if has_active_todos {
        let max_items = (area.height as usize / 3).clamp(1, 8);
        if area.height < 16 {
            1
        } else {
            let shown = app.todos.len().min(max_items);
            let overflow = usize::from(app.todos.len() > max_items);
            (1 + shown + overflow) as u16
        }
    } else {
        0
    };
    let composer_text_w = col.width.saturating_sub(5).max(1) as usize;
    let (wrapped_input, _, _) = wrap_composer_input(&app.input, app.cursor, composer_text_w);
    let input_lines = wrapped_input.len().clamp(1, 6) as u16;
    let composer_height = input_lines + 2;

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),               // 0: 1-row Elevated Ajelix Luxury Topnav Capsule
            Constraint::Min(4),                  // 1: iris gradient hairline + calm scrollable transcript
            Constraint::Length(dock_height),     // 2: approval, question, or 1-row task dock
            Constraint::Length(composer_height), // 3: elevated surface composer frame
            Constraint::Length(1),               // 4: quiet bottom status bar
        ])
        .split(col);

    draw_header(f, app, chunks[0]);
    draw_transcript(f, app, chunks[1]);
    if dock_height > 0 {
        if app.pending_question.is_some() {
            draw_question(f, app, chunks[2]);
        } else if app.pending_approval.is_some() {
            draw_approval(f, app, chunks[2]);
        } else {
            draw_todo_dock(f, app, chunks[2]);
        }
    }
    draw_composer(f, app, chunks[3]);
    draw_status_bar(f, app, chunks[4]);

    if !matches!(app.overlay, Overlay::None) {
        draw_overlay(f, app, chunks[1]);
    }
}

fn centered_column(area: Rect, max_w: u16) -> Rect {
    if area.width <= max_w {
        return area;
    }
    let pad = (area.width - max_w) / 2;
    Rect {
        x: area.x + pad,
        y: area.y,
        width: max_w,
        height: area.height,
    }
}

/// Renders the 24-bit TrueColor living iris-gradient Ajelix Wordmark Capsule
/// (` ajelix ` + velvet ` CODE ` badge) — pure Ajelix typography with zero
/// generic geometric triangles or caret symbols.
fn render_brand_jewel_spans(phase: f32) -> Vec<Span<'static>> {
    let label = " ajelix ";
    let chars: Vec<char> = label.chars().collect();
    let last = chars.len().saturating_sub(1).max(1) as f32;
    let mut spans = Vec::with_capacity(chars.len() + 1);
    for (i, ch) in chars.into_iter().enumerate() {
        let u = (i as f32) / last;
        // Signature Ajelix violet-iris horizontal gradient (#8442f5 -> #5b20bc) with subtle living gleam
        let wave = (u * 2.4 - phase * 0.85).cos().max(0.0).powf(2.2) * 0.22;
        let r = (132.0 + (91.0 - 132.0) * u + 42.0 * wave).clamp(0.0, 255.0) as u8;
        let g = (66.0 + (32.0 - 66.0) * u + 44.0 * wave).clamp(0.0, 255.0) as u8;
        let b = (245.0 + (188.0 - 245.0) * u + 32.0 * wave).clamp(0.0, 255.0) as u8;
        spans.push(Span::styled(
            ch.to_string(),
            Style::default()
                .fg(Color::White)
                .bg(Color::Rgb(r, g, b))
                .add_modifier(Modifier::BOLD),
        ));
    }
    spans.push(Span::styled(
        " CODE ",
        Style::default()
            .fg(INLINE_CODE_FG)
            .bg(BRAND_TINT)
            .add_modifier(Modifier::BOLD),
    ));
    spans
}

/// 24-bit TrueColor tapered iris gradient divider rule (`─`).
fn gradient_rule_line(width: usize, phase: f32, active: bool) -> Line<'static> {
    let w = width.max(1);
    let focus = if active {
        ((phase * 0.45).sin() * 0.5 + 0.5) * 0.72 + 0.10
    } else {
        0.10
    };
    let mut spans = Vec::with_capacity(w);
    for i in 0..w {
        let u = (i as f32) / (w.saturating_sub(1).max(1) as f32);
        // Taper gently at outer 6% edges into canvas, glow subtly under the Ajelix jewel capsule
        let edge = (u * 15.0).min((1.0 - u) * 15.0).clamp(0.18, 1.0);
        let dist = ((u - focus) / 0.24).abs();
        let iris = (1.0 - dist).max(0.0).powf(2.0) * if active { 0.80 } else { 0.52 };
        let r = ((44.0 + 82.0 * iris) * edge) as u8;
        let g = ((46.0 + 40.0 * iris) * edge) as u8;
        let b = ((54.0 + 162.0 * iris) * edge) as u8;
        spans.push(Span::styled("─", Style::default().fg(Color::Rgb(r, g, b))));
    }
    Line::from(spans)
}

fn render_billing_spans(badge: &str) -> Vec<Span<'static>> {
    let parts: Vec<&str> = badge.split(" · ").collect();
    let mut out = Vec::with_capacity(parts.len() * 2);
    for (i, part) in parts.into_iter().enumerate() {
        if i > 0 {
            out.push(Span::styled(" · ", Style::default().fg(HAIRLINE).bg(CODE_BG)));
        }
        let color = if i == 0 {
            match part {
                "Past due" | "Canceled" => ERR,
                "No plan" => WARN,
                _ => INLINE_CODE_FG,
            }
        } else if let Some(num_str) = part.strip_suffix('%') {
            match num_str.parse::<u32>().unwrap_or(0) {
                p if p >= 95 => ERR,
                p if p >= 80 => WARN,
                _ => MUTED,
            }
        } else {
            MUTED
        };
        out.push(Span::styled(
            part.to_string(),
            Style::default().fg(color).bg(CODE_BG),
        ));
    }
    out
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    if area.height == 0 || area.width < 20 {
        return;
    }
    // Paint unified `--ws-surface` (#17181c) elevated topnav bar across full width
    f.render_widget(Block::default().style(Style::default().bg(CODE_BG)), area);

    // Build right telemetry cluster first so layout fits its exact width without clipping or dead gaps
    let max_model_w = if area.width >= 84 { 26 } else { 18 };
    let (model_clipped, _) = clip_str_to_width(&app.active_model_label(), max_model_w);
    let mut right_spans: Vec<Span<'static>> = Vec::with_capacity(10);
    right_spans.push(Span::styled(
        app.active_agent_name.clone(),
        Style::default().fg(MUTED).bg(CODE_BG),
    ));
    if let Some(eff) = &app.reasoning_effort {
        right_spans.push(Span::styled(" · ", Style::default().fg(HAIRLINE).bg(CODE_BG)));
        right_spans.push(Span::styled(
            eff.clone(),
            Style::default().fg(BRAND_SOFT).bg(CODE_BG),
        ));
    }
    right_spans.push(Span::styled("  ", Style::default().bg(CODE_BG)));
    right_spans.push(Span::styled(
        format!(" {model_clipped} "),
        Style::default()
            .fg(UI_TEXT)
            .bg(USER_BG)
            .add_modifier(Modifier::BOLD),
    ));

    if area.width >= 68 {
        right_spans.push(Span::styled("  ", Style::default().bg(CODE_BG)));
        if !app.billing_badge.is_empty() {
            right_spans.extend(render_billing_spans(&app.billing_badge));
            right_spans.push(Span::styled(" ", Style::default().bg(CODE_BG)));
        } else if !app.account_label.is_empty() {
            let (short_acc, _) = clip_str_to_width(&app.account_label, 16);
            right_spans.push(Span::styled(
                format!("{short_acc} "),
                Style::default().fg(DIM).bg(CODE_BG),
            ));
        } else {
            right_spans.push(Span::styled(
                "/login ",
                Style::default().fg(DIM).bg(CODE_BG),
            ));
        }
    } else {
        right_spans.push(Span::styled(" ", Style::default().bg(CODE_BG)));
    }

    let right_line = Line::from(right_spans);
    let right_w = (right_line.width() as u16)
        .saturating_add(1)
        .min(area.width.saturating_sub(24));

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(20), Constraint::Length(right_w)])
        .split(area);

    // Build left identity + workspace + live telemetry cluster
    let mut left_spans = render_brand_jewel_spans(app.shader_phase);
    left_spans.push(Span::styled("  ", Style::default().bg(CODE_BG)));
    left_spans.push(Span::styled(
        app.project.name.clone(),
        Style::default()
            .fg(UI_TEXT)
            .bg(CODE_BG)
            .add_modifier(Modifier::BOLD),
    ));
    if let Some(branch) = &app.git_branch {
        left_spans.push(Span::styled(" · ", Style::default().fg(HAIRLINE).bg(CODE_BG)));
        left_spans.push(Span::styled(
            branch.clone(),
            Style::default().fg(BRAND_SOFT).bg(CODE_BG),
        ));
    }
    if let Some(ver) = &app.update_available {
        left_spans.push(Span::styled("  ", Style::default().bg(CODE_BG)));
        left_spans.push(Span::styled(
            format!("↑ v{ver}"),
            Style::default()
                .fg(WARN)
                .bg(CODE_BG)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let used_left: usize = left_spans.iter().map(Span::width).sum();
    let avail_extra = (cols[0].width as usize).saturating_sub(used_left + 4);
    let has_named_topic = !app.chat.topic.trim().is_empty()
        && !matches!(
            app.chat.topic.trim(),
            "New chat" | "New session" | "New conversation" | "Chat" | "Untitled"
        );
    if (app.is_running || app.is_compacting) && avail_extra >= 12 {
        let elapsed = if app.is_compacting {
            app.compact_started_at
                .or(app.run_started_at)
                .map(|t| format!(" {:.1}s", t.elapsed().as_secs_f32()))
                .unwrap_or_default()
        } else {
            app.run_started_at
                .map(|t| format!(" {:.1}s", t.elapsed().as_secs_f32()))
                .unwrap_or_default()
        };
        let active_tool = app.items.iter().rev().find_map(|it| match it {
            TranscriptItem::Tool { name, running: true, .. } => Some(compact_tool_name(name)),
            _ => None,
        });
        let phase_label = if app.is_compacting {
            "Compacting context".to_string()
        } else if let Some(retry) = &app.retry_status {
            format_retry_phase(retry, false)
        } else if let Some(t) = active_tool {
            format!("Running {t}")
        } else if is_writing_phase(app) {
            "Writing".to_string()
        } else {
            "Thinking".to_string()
        };
        let phase_budget = avail_extra.saturating_sub(elapsed.len() + 9).max(6);
        let (clipped_phase, phase_w) = clip_str_to_width(&phase_label, phase_budget);
        let live_cluster_w = 5 + 3 + 1 + phase_w + elapsed.len();
        let topic_budget = avail_extra.saturating_sub(live_cluster_w + 5);
        if has_named_topic && topic_budget >= 14 {
            let (topic_clipped, _) = clip_str_to_width(app.chat.topic.trim(), topic_budget.min(34));
            left_spans.push(Span::styled("  ·  ", Style::default().fg(HAIRLINE).bg(CODE_BG)));
            left_spans.push(Span::styled(
                topic_clipped,
                Style::default().fg(DIM).bg(CODE_BG),
            ));
        }
        left_spans.push(Span::styled("  ·  ", Style::default().fg(HAIRLINE).bg(CODE_BG)));
        left_spans.extend(pixel_wave_spans(app.shader_phase, Some(CODE_BG)));
        left_spans.push(Span::styled(" ", Style::default().bg(CODE_BG)));
        for sp in shimmer_spans(&clipped_phase, app.shader_phase) {
            left_spans.push(Span::styled(sp.content, sp.style.bg(CODE_BG)));
        }
        left_spans.push(Span::styled(elapsed, Style::default().fg(DIM).bg(CODE_BG)));
    } else if !app.is_running && !app.is_compacting && avail_extra >= 14 && has_named_topic {
        let (topic_clipped, _) = clip_str_to_width(app.chat.topic.trim(), avail_extra);
        left_spans.push(Span::styled("  ·  ", Style::default().fg(HAIRLINE).bg(CODE_BG)));
        left_spans.push(Span::styled(
            topic_clipped,
            Style::default().fg(DIM).bg(CODE_BG),
        ));
    }

    f.render_widget(Paragraph::new(Line::from(left_spans)), cols[0]);
    f.render_widget(
        Paragraph::new(right_line).alignment(Alignment::Right),
        cols[1],
    );
}

fn compact_tool_name(raw: &str) -> &str {
    match raw {
        "read_file" => "read",
        "write_file" => "write",
        "edit_file" | "replace_in_file" => "edit",
        "list_dir" | "list_directory" => "ls",
        "grep_search" => "grep",
        "glob_search" | "find_by_name" => "glob",
        "web_search" => "search",
        "fetch_url" | "read_url" => "fetch",
        "subagent" => "agent",
        "todo_write" => "tasks",
        "git_commit" => "commit",
        "git_review" => "review",
        "job_start" => "job",
        "job_output" => "job-log",
        "job_kill" => "job-stop",
        other => other,
    }
}

fn draw_transcript(f: &mut Frame, app: &App, area: Rect) {
    if area.height == 0 {
        return;
    }
    let rule_area = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: 1,
    };
    f.render_widget(
        Paragraph::new(gradient_rule_line(
            area.width as usize,
            app.shader_phase,
            app.is_running || app.is_compacting,
        )),
        rule_area,
    );
    let inner = Rect {
        x: area.x,
        y: area.y.saturating_add(1),
        width: area.width,
        height: area.height.saturating_sub(1),
    };

    if app.items.is_empty() && !app.is_compacting {
        app.last_max_scroll.set(0);
        draw_welcome(f, app, inner);
        return;
    }

    let live_dot = breathing_dot_color(app.shader_phase);
    let content_width = inner.width.max(24) as usize;
    let raw_len = app.items.len();

    // Filter out silent intermediate collapsed-reasoning items so consecutive
    // tool calls snap together into one crisp, unbroken timeline.
    let visible: Vec<(usize, &TranscriptItem)> = app
        .items
        .iter()
        .enumerate()
        .filter(|(idx, it)| match it {
            TranscriptItem::Assistant { reasoning, content } => {
                if !content.trim().is_empty() || app.expand_reasoning {
                    true
                } else {
                    // Only show collapsed empty-content thought if it is actively
                    // streaming at the tail of an in-progress turn.
                    app.is_running && *idx + 1 == raw_len && !reasoning.trim().is_empty()
                }
            }
            _ => true,
        })
        .collect();

    let vis_len = visible.len();
    let first_running = visible
        .iter()
        .position(|(_, it)| matches!(it, TranscriptItem::Tool { running: true, .. }))
        .unwrap_or(vis_len);
    // Cache every visible item before the first running tool and before the last
    // 2 items so tree joints (`next_step`) and live streaming/spinner rows never
    // go stale while long histories render in O(1) per frame.
    let static_prefix_len = first_running.min(vis_len.saturating_sub(2));

    let mut cache = app.transcript_cache.borrow_mut();
    let cache_invalid = cache.content_width != content_width
        || cache.expand_tools != app.expand_tools
        || cache.expand_reasoning != app.expand_reasoning
        || cache.rev != app.transcript_rev
        || cache.cached_visible_count > static_prefix_len;
    if cache_invalid {
        cache.prefix_lines.clear();
        cache.content_width = content_width;
        cache.expand_tools = app.expand_tools;
        cache.expand_reasoning = app.expand_reasoning;
        cache.rev = app.transcript_rev;
        cache.cached_visible_count = 0;
    }
    for v_idx in cache.cached_visible_count..static_prefix_len {
        render_visible_item(
            app,
            &visible,
            v_idx,
            raw_len,
            content_width,
            live_dot,
            &mut cache.prefix_lines,
        );
    }
    cache.cached_visible_count = static_prefix_len;

    let mut tail_lines: Vec<Line<'static>> = Vec::new();
    if static_prefix_len < vis_len
        && cache.prefix_lines.last().is_some_and(|l| l.width() > 0)
        && matches!(
            visible[static_prefix_len].1,
            TranscriptItem::User { .. } | TranscriptItem::Checkpoint { .. }
        )
    {
        tail_lines.push(Line::from(""));
    }
    for v_idx in static_prefix_len..vis_len {
        render_visible_item(
            app,
            &visible,
            v_idx,
            raw_len,
            content_width,
            live_dot,
            &mut tail_lines,
        );
    }

    if (app.is_running || app.is_compacting)
        && app.pending_approval.is_none()
        && app.pending_question.is_none()
    {
        let elapsed = if app.is_compacting {
            app.compact_started_at
                .or(app.run_started_at)
                .map(|t| format!(" {:.1}s", t.elapsed().as_secs_f32()))
                .unwrap_or_default()
        } else {
            app.run_started_at
                .map(|t| format!(" {:.1}s", t.elapsed().as_secs_f32()))
                .unwrap_or_default()
        };
        let active_tool = app.items.iter().rev().find_map(|it| match it {
            TranscriptItem::Tool { name, running: true, .. } => Some(compact_tool_name(name)),
            _ => None,
        });
        let phase = if app.is_compacting {
            if app.compact_before_tokens > 0 {
                format!(
                    "Compacting context ({} tokens)",
                    super::format_token_count(app.compact_before_tokens)
                )
            } else {
                "Compacting context".to_string()
            }
        } else if let Some(retry) = &app.retry_status {
            format_retry_phase(retry, true)
        } else if let Some(tool) = active_tool {
            format!("Running {tool}")
        } else if is_writing_phase(app) {
            "Writing".to_string()
        } else {
            "Thinking".to_string()
        };
        let mut status_row = vec![Span::raw("  ")];
        status_row.extend(pixel_wave_spans(app.shader_phase, None));
        status_row.push(Span::raw("  "));
        status_row.extend(shimmer_spans(&phase, app.shader_phase));
        status_row.push(Span::styled(elapsed, Style::default().fg(DIM)));
        tail_lines.push(Line::from(status_row));
    }

    // Every line in `prefix_lines` + `tail_lines` is already pre-wrapped strictly
    // to `<= content_width` display columns, so row count is exact in O(1) and we
    // only copy the ~visible_rows slice into ratatui's Paragraph.
    let prefix_len = cache.prefix_lines.len();
    let total_rows = prefix_len + tail_lines.len();
    let visible_rows = inner.height as usize;
    let max_scroll = total_rows
        .saturating_sub(visible_rows)
        .min(u16::MAX as usize) as u16;
    app.last_max_scroll.set(max_scroll);
    let clamped_from_bottom = app.scroll_from_bottom.min(max_scroll);
    let scroll_y = max_scroll.saturating_sub(clamped_from_bottom) as usize;
    let end_y = (scroll_y + visible_rows).min(total_rows);

    let mut viewport_lines: Vec<Line<'static>> =
        Vec::with_capacity(end_y.saturating_sub(scroll_y));
    if scroll_y < prefix_len {
        let p_end = end_y.min(prefix_len);
        viewport_lines.extend_from_slice(&cache.prefix_lines[scroll_y..p_end]);
    }
    if end_y > prefix_len {
        let t_start = scroll_y.saturating_sub(prefix_len);
        let t_end = end_y - prefix_len;
        viewport_lines.extend_from_slice(&tail_lines[t_start..t_end]);
    }
    drop(cache);

    f.render_widget(Paragraph::new(viewport_lines), inner);
}

fn render_visible_item(
    app: &App,
    visible: &[(usize, &TranscriptItem)],
    v_idx: usize,
    raw_len: usize,
    content_width: usize,
    live_dot: Color,
    lines: &mut Vec<Line<'static>>,
) {
    let is_tree_step = |(_, it): &(usize, &TranscriptItem)| -> bool {
        match it {
            TranscriptItem::Tool { .. } => true,
            TranscriptItem::Assistant { reasoning, content } => {
                !reasoning.is_empty() && content.trim().is_empty() && !app.expand_reasoning
            }
            _ => false,
        }
    };

    let vis_len = visible.len();
    let (orig_idx, item) = visible[v_idx];
    let prev_step = v_idx > 0 && is_tree_step(&visible[v_idx - 1]);
    let next_step = v_idx + 1 < vis_len && is_tree_step(&visible[v_idx + 1]);
    let tree_joint = match (prev_step, next_step) {
        (false, false) => "  ── ",
        (false, true) => "  ╭─ ",
        (true, true) => "  ├─ ",
        (true, false) => "  ╰─ ",
    };

    match item {
        TranscriptItem::User { text } => {
            push_blank_once(lines);
            // 1:1 with Ajelix `UserRow.vue`: borderless `--ws-surface-100` (#1f2024)
            // matte card with `--ws-ink` (#ececee) text, hug-width up to 85%, and
            // half-row `▄` / `▀` vertical cushion (~9px top/bottom, 16px left/right)
            // with zero colored side stripe and clean mouse text selection.
            let max_text_w = ((content_width.saturating_sub(8)) * 85 / 100)
                .max(20)
                .min(content_width.saturating_sub(6));
            let mut wrapped_rows: Vec<String> = Vec::new();
            for raw_line in text.lines() {
                wrapped_rows.extend(wrap_plain_str(raw_line, max_text_w));
            }
            if wrapped_rows.is_empty() {
                wrapped_rows.push(String::new());
            }
            let body_w = wrapped_rows
                .iter()
                .map(|r| str_width(r))
                .max()
                .unwrap_or(1)
                .max(1);
            let pill_w = body_w + 4;
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("▄".repeat(pill_w), Style::default().fg(USER_BG)),
            ]));
            for chunk in wrapped_rows {
                let cw = str_width(&chunk);
                let pad = body_w.saturating_sub(cw);
                lines.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(
                        format!("  {chunk}{}  ", " ".repeat(pad)),
                        Style::default().fg(UI_TEXT).bg(USER_BG),
                    ),
                ]));
            }
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("▀".repeat(pill_w), Style::default().fg(USER_BG)),
            ]));
            push_blank_once(lines);
        }
        TranscriptItem::Assistant { reasoning, content } => {
            if !reasoning.is_empty() {
                if app.expand_reasoning {
                    lines.push(Line::from(Span::styled(
                        "  Thinking",
                        Style::default().fg(DIM).add_modifier(Modifier::ITALIC),
                    )));
                    let r_avail = content_width.saturating_sub(6).max(12);
                    for r_line in reasoning.lines() {
                        for chunk in wrap_plain_str(r_line, r_avail) {
                            lines.push(Line::from(vec![
                                Span::styled("    │ ", Style::default().fg(HAIRLINE)),
                                Span::styled(
                                    chunk,
                                    Style::default().fg(DIM).add_modifier(Modifier::ITALIC),
                                ),
                            ]));
                        }
                    }
                    if !content.trim().is_empty() {
                        lines.push(Line::from(""));
                    }
                } else if content.trim().is_empty()
                    && app.is_running
                    && orig_idx + 1 == raw_len
                {
                    let preview = reasoning
                        .lines()
                        .rev()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("")
                        .trim();
                    let avail = content_width.saturating_sub(7).max(12);
                    let (short, _) = clip_str_to_width(preview, avail);
                    lines.push(Line::from(vec![
                        Span::styled(tree_joint, Style::default().fg(HAIRLINE)),
                        Span::styled("▪ ", Style::default().fg(live_dot)),
                        Span::styled(
                            short,
                            Style::default().fg(DIM).add_modifier(Modifier::ITALIC),
                        ),
                    ]));
                }
            }
            if !content.trim().is_empty() {
                if prev_step {
                    push_blank_once(lines);
                }
                render_markdown_lines(content, content_width, lines);
                push_blank_once(lines);
            }
        }
        TranscriptItem::Tool {
            name,
            summary,
            output,
            added,
            removed,
            started_at,
            duration_ms,
            running,
            is_error,
            ..
        } => {
            let (glyph, color) = if *running {
                ("▪", live_dot)
            } else if *is_error {
                ("×", ERR)
            } else {
                ("▪", OK)
            };
            let verb = compact_tool_name(name).to_string();
            let verb_color = if *running { INLINE_CODE_FG } else { MUTED };

            // Build right-side metadata first so we know exact remaining width for summary.
            let mut meta_spans: Vec<Span<'static>> = Vec::new();
            let mut meta_w = 0usize;
            if let Some(a) = added.filter(|v| *v > 0) {
                let s = format!("  +{a}");
                meta_w += str_width(&s);
                meta_spans.push(Span::styled(s, Style::default().fg(OK)));
            }
            if let Some(r) = removed.filter(|v| *v > 0) {
                let sp = if meta_spans.is_empty() { "  " } else { " " };
                let s = format!("{sp}-{r}");
                meta_w += str_width(&s);
                meta_spans.push(Span::styled(s, Style::default().fg(ERR)));
            }
            if *running {
                let secs = started_at.elapsed().as_secs_f32();
                if secs >= 0.2 {
                    let s = format!("  {secs:.1}s");
                    meta_w += str_width(&s);
                    meta_spans.push(Span::styled(s, Style::default().fg(BRAND_SOFT)));
                }
            } else if let Some(ms) = duration_ms.filter(|v| *v >= 150) {
                let s = format!("  {:.1}s", (ms as f32) / 1000.0);
                meta_w += str_width(&s);
                meta_spans.push(Span::styled(s, Style::default().fg(DIM)));
            }

            // Prefix: tree_joint (5) + glyph (1) + " " (1) + verb
            let prefix_w = 7 + str_width(&verb);
            let mut spans = vec![
                Span::styled(tree_joint, Style::default().fg(HAIRLINE)),
                Span::styled(glyph, Style::default().fg(color)),
                Span::raw(" "),
                Span::styled(verb, Style::default().fg(verb_color)),
            ];
            if !summary.is_empty() {
                let avail = content_width.saturating_sub(prefix_w + meta_w + 2);
                if avail >= 6 {
                    let (clipped, _) = clip_str_to_width(summary, avail);
                    spans.push(Span::styled(
                        format!("  {clipped}"),
                        Style::default().fg(DIM),
                    ));
                }
            }
            spans.extend(meta_spans);
            lines.push(Line::from(spans));

            if app.expand_tools && !output.is_empty() {
                let cont_rail = if next_step { "  │   " } else { "      " };
                let out_avail = content_width.saturating_sub(6).max(12);
                for out_line in output.lines().take(18) {
                    let clean_out = out_line.replace('\t', "    ");
                    let (clipped_out, _) = clip_str_to_width(&clean_out, out_avail);
                    let style = if clean_out.starts_with('+') && !clean_out.starts_with("+++") {
                        Style::default().fg(OK)
                    } else if clean_out.starts_with('-') && !clean_out.starts_with("---") {
                        Style::default().fg(ERR)
                    } else if clean_out.starts_with("@@") {
                        Style::default().fg(BRAND_SOFT)
                    } else {
                        Style::default().fg(DIM)
                    };
                    lines.push(Line::from(vec![
                        Span::styled(cont_rail, Style::default().fg(HAIRLINE)),
                        Span::styled(clipped_out, style),
                    ]));
                }
                let total = output.lines().count();
                if total > 18 {
                    lines.push(Line::from(Span::styled(
                        format!("{cont_rail}… {} more lines", total - 18),
                        Style::default().fg(DIM),
                    )));
                }
            }
        }
        TranscriptItem::Receipt {
            elapsed_secs,
            tool_count,
            added,
            removed,
            ..
        } => {
            let mut spans = vec![Span::styled(
                format!("  {elapsed_secs:.1}s"),
                Style::default().fg(DIM),
            )];
            if *tool_count > 0 {
                let noun = if *tool_count == 1 { "step" } else { "steps" };
                spans.push(Span::styled(
                    format!(" · {tool_count} {noun}"),
                    Style::default().fg(DIM),
                ));
            }
            if *added > 0 || *removed > 0 {
                spans.push(Span::styled(" · ", Style::default().fg(DIM)));
                if *added > 0 {
                    spans.push(Span::styled(format!("+{added}"), Style::default().fg(OK)));
                    if *removed > 0 {
                        spans.push(Span::raw(" "));
                    }
                }
                if *removed > 0 {
                    spans.push(Span::styled(format!("-{removed}"), Style::default().fg(ERR)));
                }
            }
            lines.push(Line::from(spans));
            push_blank_once(lines);
        }
        TranscriptItem::Checkpoint { label, summary } => {
            push_blank_once(lines);
            let inner_w = content_width.saturating_sub(4).max(20);
            let max_label_w = inner_w.saturating_sub(12).max(12);
            let (clipped_label, lw) = clip_str_to_width(label, max_label_w);
            let badge_w = 4 + lw + 2; // "  ▪ " + label + "  "
            let side_total = inner_w.saturating_sub(badge_w);
            let left_w = side_total / 2;
            let right_w = side_total.saturating_sub(left_w);
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("─".repeat(left_w), Style::default().fg(HAIRLINE)),
                Span::styled("  ▪ ", Style::default().fg(BRAND_SOFT)),
                Span::styled(format!("{clipped_label}  "), Style::default().fg(MUTED)),
                Span::styled("─".repeat(right_w), Style::default().fg(HAIRLINE)),
            ]));
            if app.expand_tools && !summary.trim().is_empty() {
                let s_avail = content_width.saturating_sub(8).max(16);
                for s_line in summary.lines().take(10) {
                    for chunk in wrap_plain_str(s_line, s_avail) {
                        lines.push(Line::from(vec![
                            Span::styled("    │ ", Style::default().fg(HAIRLINE)),
                            Span::styled(chunk, Style::default().fg(DIM)),
                        ]));
                    }
                }
            }
            push_blank_once(lines);
        }
        TranscriptItem::System { text, is_error } => {
            let color = if *is_error { ERR } else { MUTED };
            let prefix = if *is_error { "  × " } else { "  · " };
            let avail = content_width.saturating_sub(4).max(12);
            for (i, chunk) in wrap_plain_str(text, avail).into_iter().enumerate() {
                let p = if i == 0 { prefix } else { "    " };
                lines.push(Line::from(Span::styled(
                    format!("{p}{chunk}"),
                    Style::default().fg(color),
                )));
            }
            push_blank_once(lines);
        }
    }
}

fn shimmer_spans(label: &str, phase: f32) -> Vec<Span<'static>> {
    label
        .chars()
        .enumerate()
        .map(|(i, c)| {
            let wave = ((i as f32) * 0.42 - phase * 1.9).cos();
            let t = wave.max(0.0).powf(2.4);
            // Smoothly interpolate from MUTED (154,155,164) -> luminous lavender-white (234,224,255)
            let r = (154.0 + (234.0 - 154.0) * t) as u8;
            let g = (155.0 + (224.0 - 155.0) * t) as u8;
            let b = (164.0 + (255.0 - 164.0) * t) as u8;
            Span::styled(c.to_string(), Style::default().fg(Color::Rgb(r, g, b)))
        })
        .collect()
}

/// Renders a 3-pixel (`▪▪▪`) 24-bit TrueColor micro-LED shader ribbon driven by
/// the exact same lavender-white -> electric iris -> deep violet gleam curve
/// as the Ajelix Hero Delta logo.
fn pixel_wave_spans(phase: f32, bg: Option<Color>) -> Vec<Span<'static>> {
    (0..3)
        .map(|i| {
            let wave = ((i as f32) * 0.95 - phase * 2.1).cos();
            let t = (wave * 0.5 + 0.5).powf(1.85);
            // Deep Ajelix violet (78, 38, 168) -> electric iris -> luminous lavender-white (244, 238, 255)
            let r = (78.0 + (244.0 - 78.0) * t) as u8;
            let g = (38.0 + (238.0 - 38.0) * t) as u8;
            let b = (168.0 + (255.0 - 168.0) * t) as u8;
            let mut st = Style::default().fg(Color::Rgb(r, g, b));
            if let Some(bg_col) = bg {
                st = st.bg(bg_col);
            }
            Span::styled("▪", st)
        })
        .collect()
}

fn breathing_dot_color(phase: f32) -> Color {
    // Smooth 24-bit TrueColor breath between deep Ajelix violet (118,62,232) and luminous lavender (221,214,254)
    let t = ((phase * 0.9).sin() * 0.5 + 0.5).clamp(0.0, 1.0);
    let r = (118.0 + (221.0 - 118.0) * t) as u8;
    let g = (62.0 + (214.0 - 62.0) * t) as u8;
    let b = (232.0 + (254.0 - 232.0) * t) as u8;
    Color::Rgb(r, g, b)
}

fn breathing_border_color(phase: f32) -> Color {
    // Calm 2.8s cosine breath between zinc HAIRLINE (56,58,66) and Ajelix iris (139,92,246)
    let t = ((phase * 0.35).sin() * 0.5 + 0.5).clamp(0.0, 1.0);
    let r = (56.0 + (139.0 - 56.0) * t) as u8;
    let g = (58.0 + (92.0 - 58.0) * t) as u8;
    let b = (66.0 + (246.0 - 66.0) * t) as u8;
    Color::Rgb(r, g, b)
}

const LOGO_W: usize = 21;
const LOGO_ROWS: usize = 10; // 20 vertical TrueColor half-block sub-rows

fn is_ajelix_delta_px(x: usize, y: usize) -> bool {
    if y == 0 || x >= LOGO_W {
        return false;
    }
    let hw = (y - 1) / 2;
    if x < 10usize.saturating_sub(hw) || x > 10 + hw {
        return false;
    }
    if y >= 9 {
        let ihw = (y - 9) / 2;
        if x >= 10usize.saturating_sub(ihw) && x <= 10 + ihw {
            if y >= 17 {
                let bar_left = 10usize.saturating_sub((y - 16) / 2);
                return x >= bar_left;
            }
            return false;
        }
    }
    true
}

fn render_ajelix_logo_lines(phase: f32) -> Vec<Line<'static>> {
    let mut out = Vec::with_capacity(LOGO_ROWS);

    let shade_px = |x: usize, y: usize| -> Option<(u8, u8, u8)> {
        if !is_ajelix_delta_px(x, y) {
            return None;
        }
        let v = ((y as f32 - 1.0) / 18.0).clamp(0.0, 1.0);
        // Signature Ajelix vertical gradient: luminous lavender apex -> electric iris -> deep violet base
        let base_r = 204.0 + (102.0 - 204.0) * v;
        let base_g = 188.0 + (44.0 - 188.0) * v;
        let base_b = 255.0 + (222.0 - 255.0) * v;

        // Continuous living iris gleam + gentle ambient breath across the Ajelix Delta facets
        let facet = ((10.0 - x as f32) * 0.014).clamp(-0.12, 0.14);
        let wave = ((x as f32) * 0.22 - (y as f32) * 0.17 - phase).cos();
        let gleam = wave.max(0.0).powf(2.6) * 0.36;
        let breath = (phase * 0.5).sin() * 0.06;
        let lift = (facet + gleam + breath).max(-0.12);

        let r = (base_r + 120.0 * lift).clamp(0.0, 255.0) as u8;
        let g = (base_g + 128.0 * lift).clamp(0.0, 255.0) as u8;
        let b = (base_b + 80.0 * lift).clamp(0.0, 255.0) as u8;
        Some((r, g, b))
    };

    for row in 0..LOGO_ROWS {
        let y_top = row * 2;
        let y_bot = y_top + 1;
        let mut spans: Vec<Span<'static>> = Vec::with_capacity(LOGO_W + 2);
        spans.push(Span::raw("  "));
        for x in 0..LOGO_W {
            match (shade_px(x, y_top), shade_px(x, y_bot)) {
                (None, None) => spans.push(Span::raw(" ")),
                (Some((tr, tg, tb)), None) => {
                    spans.push(Span::styled(
                        "▀",
                        Style::default().fg(Color::Rgb(tr, tg, tb)),
                    ));
                }
                (None, Some((br, bg, bb))) => {
                    spans.push(Span::styled(
                        "▄",
                        Style::default().fg(Color::Rgb(br, bg, bb)),
                    ));
                }
                (Some((tr, tg, tb)), Some((br, bg, bb))) => {
                    spans.push(Span::styled(
                        "▀",
                        Style::default()
                            .fg(Color::Rgb(tr, tg, tb))
                            .bg(Color::Rgb(br, bg, bb)),
                    ));
                }
            }
        }
        out.push(Line::from(spans));
    }
    out
}

fn draw_welcome(f: &mut Frame, app: &App, inner: Rect) {
    let hour = chrono::Timelike::hour(&chrono::Local::now());
    let salutation = if hour < 5 {
        "Working late"
    } else if hour < 12 {
        "Good morning"
    } else if hour < 18 {
        "Good afternoon"
    } else {
        "Good evening"
    };
    let greeting = if app.signed_in && !app.account_label.is_empty() {
        let first = app
            .account_label
            .split(|c| c == '@' || c == ' ' || c == '.')
            .next()
            .unwrap_or("")
            .trim();
        if !first.is_empty() {
            let mut chars = first.chars();
            let cap = match chars.next() {
                Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
                None => String::new(),
            };
            format!("{salutation}, {cap}")
        } else {
            salutation.to_string()
        }
    } else {
        salutation.to_string()
    };

    let workspace_line = if let Some(b) = &app.git_branch {
        format!("{} · {b}", app.project.name)
    } else {
        app.project.name.clone()
    };
    let model_line = app.active_model_label();
    let account_line = if app.signed_in {
        if !app.billing_badge.is_empty() {
            app.billing_badge.clone()
        } else {
            app.account_label.clone()
        }
    } else {
        "/login".to_string()
    };

    // Calm, centered 10-row Ajelix Brand Lockup — zero cheat-sheet clutter
    let hero_rows = LOGO_ROWS as u16;
    if inner.width >= 60 && inner.height >= hero_rows + 2 {
        let vpad = inner.height.saturating_sub(hero_rows) / 2;
        let lockup_w = inner.width.min(68);
        let hpad = (inner.width.saturating_sub(lockup_w)) / 2;
        let stage = Rect {
            x: inner.x + hpad,
            y: inner.y + vpad,
            width: lockup_w,
            height: hero_rows,
        };
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length((LOGO_W + 5) as u16),
                Constraint::Min(30),
            ])
            .split(stage);

        let mut ws_spans = vec![Span::styled(app.project.name.clone(), Style::default().fg(MUTED))];
        if let Some(b) = &app.git_branch {
            ws_spans.push(Span::styled(" · ", Style::default().fg(HAIRLINE)));
            ws_spans.push(Span::styled(b.clone(), Style::default().fg(BRAND_SOFT)));
        }

        let mut meta_spans = vec![Span::styled(model_line.clone(), Style::default().fg(DIM))];
        if !account_line.is_empty() {
            meta_spans.push(Span::styled(" · ", Style::default().fg(HAIRLINE)));
            meta_spans.push(Span::styled(account_line, Style::default().fg(DIM)));
        }

        let right_lines = vec![
            Line::from(""),
            Line::from(""),
            Line::from(vec![
                Span::styled(
                    "ajelix ",
                    Style::default().fg(UI_TEXT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " CODE ",
                    Style::default()
                        .fg(INLINE_CODE_FG)
                        .bg(BRAND_TINT)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(""),
            Line::from(Span::styled(
                greeting,
                Style::default().fg(UI_TEXT).add_modifier(Modifier::BOLD),
            )),
            Line::from(ws_spans),
            Line::from(meta_spans),
        ];

        f.render_widget(
            Paragraph::new(render_ajelix_logo_lines(app.shader_phase)),
            cols[0],
        );
        f.render_widget(Paragraph::new(right_lines), cols[1]);
        return;
    }

    // Compact fallback for narrow split panes
    let top_pad = inner.height.saturating_sub(7) / 2;
    let mut lines = Vec::new();
    for _ in 0..top_pad {
        lines.push(Line::from(""));
    }
    let side_info: [Vec<Span<'static>>; 5] = [
        vec![
            Span::styled("ajelix ", Style::default().fg(UI_TEXT).add_modifier(Modifier::BOLD)),
            Span::styled(" CODE ", Style::default().fg(INLINE_CODE_FG).bg(BRAND_TINT).add_modifier(Modifier::BOLD)),
        ],
        vec![Span::styled(
            greeting,
            Style::default().fg(UI_TEXT).add_modifier(Modifier::BOLD),
        )],
        vec![Span::styled(workspace_line, Style::default().fg(MUTED))],
        vec![Span::styled(model_line, Style::default().fg(DIM))],
        vec![Span::styled(account_line, Style::default().fg(DIM))],
    ];
    for (idx, (art, color)) in AJELIX_LOGO.iter().enumerate() {
        let mut row = vec![
            Span::raw("  "),
            Span::styled(*art, Style::default().fg(*color)),
            Span::raw("   "),
        ];
        if let Some(info) = side_info.get(idx) {
            row.extend(info.clone());
        }
        lines.push(Line::from(row));
    }

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn push_blank_once(out: &mut Vec<Line<'static>>) {
    if let Some(last) = out.last() {
        if last.width() > 0 {
            out.push(Line::from(""));
        }
    }
}

fn str_width(s: &str) -> usize {
    Span::raw(s).width()
}

fn clip_str_to_width(s: &str, max_cols: usize) -> (String, usize) {
    if max_cols == 0 {
        return (String::new(), 0);
    }
    let full_w = str_width(s);
    if full_w <= max_cols {
        return (s.to_string(), full_w);
    }
    if max_cols == 1 {
        return ("…".to_string(), 1);
    }
    let limit = max_cols - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let mut tmp = [0u8; 4];
        let cw = str_width(ch.encode_utf8(&mut tmp));
        if used + cw > limit {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    (out, used + 1)
}

fn wrap_plain_str(s: &str, max_cols: usize) -> Vec<String> {
    let max_cols = max_cols.max(4);
    if s.trim().is_empty() {
        return vec![String::new()];
    }
    let mut rows = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;

    for word in s.split_whitespace() {
        let ww = str_width(word);
        if ww > max_cols {
            if !cur.is_empty() {
                rows.push(std::mem::take(&mut cur));
                cur_w = 0;
            }
            let mut chunk = String::new();
            let mut chunk_w = 0usize;
            for ch in word.chars() {
                let mut tmp = [0u8; 4];
                let cw = str_width(ch.encode_utf8(&mut tmp));
                if chunk_w + cw > max_cols && !chunk.is_empty() {
                    rows.push(std::mem::take(&mut chunk));
                    chunk_w = 0;
                }
                chunk.push(ch);
                chunk_w += cw;
            }
            if !chunk.is_empty() {
                cur = chunk;
                cur_w = chunk_w;
            }
            continue;
        }
        let sep = if cur.is_empty() { 0 } else { 1 };
        if cur_w + sep + ww > max_cols && !cur.is_empty() {
            rows.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        if !cur.is_empty() {
            cur.push(' ');
            cur_w += 1;
        }
        cur.push_str(word);
        cur_w += ww;
    }
    if !cur.is_empty() {
        rows.push(cur);
    }
    if rows.is_empty() {
        rows.push(String::new());
    }
    rows
}

#[derive(Clone)]
struct InlinePiece {
    text: String,
    style: Style,
    is_code: bool,
}

fn parse_inline_pieces(line: &str, base_style: Style) -> Vec<InlinePiece> {
    let mut pieces = Vec::new();
    let mut buf = String::new();
    let mut chars = line.chars().peekable();

    let flush_buf = |buf: &mut String, out: &mut Vec<InlinePiece>| {
        if !buf.is_empty() {
            out.push(InlinePiece {
                text: std::mem::take(buf),
                style: base_style,
                is_code: false,
            });
        }
    };

    while let Some(c) = chars.next() {
        if c == '`' {
            flush_buf(&mut buf, &mut pieces);
            let mut code = String::new();
            for next in chars.by_ref() {
                if next == '`' {
                    break;
                }
                code.push(next);
            }
            if !code.is_empty() {
                pieces.push(InlinePiece {
                    text: code,
                    style: Style::default().fg(INLINE_CODE_FG).bg(CODE_BG),
                    is_code: true,
                });
            }
        } else if c == '*' && chars.peek() == Some(&'*') {
            chars.next();
            flush_buf(&mut buf, &mut pieces);
            let mut bold = String::new();
            while let Some(next) = chars.next() {
                if next == '*' && chars.peek() == Some(&'*') {
                    chars.next();
                    break;
                }
                bold.push(next);
            }
            if !bold.is_empty() {
                // Support nested inline code inside **bold `code` text**
                for mut sub in parse_inline_pieces(
                    &bold,
                    base_style.fg(Color::White).add_modifier(Modifier::BOLD),
                ) {
                    if sub.is_code {
                        sub.style = sub.style.add_modifier(Modifier::BOLD);
                    }
                    pieces.push(sub);
                }
            }
        } else if c == '*' && chars.peek().is_some_and(|n| !n.is_whitespace()) {
            flush_buf(&mut buf, &mut pieces);
            let mut ital = String::new();
            let mut closed = false;
            for next in chars.by_ref() {
                if next == '*' {
                    closed = true;
                    break;
                }
                ital.push(next);
            }
            if closed && !ital.is_empty() {
                pieces.push(InlinePiece {
                    text: ital,
                    style: base_style.add_modifier(Modifier::ITALIC),
                    is_code: false,
                });
            } else {
                buf.push('*');
                buf.push_str(&ital);
            }
        } else if c == '[' {
            // Markdown `[label](url)` link -> crisp lavender underlined label
            let clone_it = chars.clone();
            let rest_str: String = clone_it.collect();
            if let Some(close_b) = rest_str.find("](") {
                let after_open_p = &rest_str[close_b + 2..];
                if let Some(close_p) = after_open_p.find(')') {
                    let label = &rest_str[..close_b];
                    let skip_chars = rest_str[..close_b + 2 + close_p + 1].chars().count();
                    for _ in 0..skip_chars {
                        chars.next();
                    }
                    if !label.is_empty() {
                        flush_buf(&mut buf, &mut pieces);
                        pieces.push(InlinePiece {
                            text: label.to_string(),
                            style: base_style
                                .fg(BRAND_SOFT)
                                .add_modifier(Modifier::UNDERLINED),
                            is_code: false,
                        });
                        continue;
                    }
                }
            }
            buf.push(c);
        } else {
            buf.push(c);
        }
    }
    flush_buf(&mut buf, &mut pieces);
    pieces
}

fn push_wrapped_markdown(
    text: &str,
    base_style: Style,
    first_prefix: Vec<Span<'static>>,
    cont_prefix: Vec<Span<'static>>,
    max_width: usize,
    out: &mut Vec<Line<'static>>,
) {
    if text.trim().is_empty() {
        push_blank_once(out);
        return;
    }

    let first_pw: usize = first_prefix.iter().map(Span::width).sum();
    let cont_pw: usize = cont_prefix.iter().map(Span::width).sum();

    // Tokenize inline pieces into atomic word / whitespace tokens so styling
    // (`**bold**`, `*italic*`, `` `code` ``) survives across line breaks and
    // punctuation right after `` `code` `` (like `` `sqlite3`, ``) stays glued
    // to the code badge instead of wrapping alone onto the next line!
    #[derive(Clone)]
    struct WordGroup {
        spans: Vec<(String, Style)>,
        width: usize,
    }

    let pieces = parse_inline_pieces(text, base_style);
    let mut groups: Vec<WordGroup> = Vec::new();
    let mut current_group: Vec<(String, Style)> = Vec::new();
    let mut current_w = 0usize;

    let flush_group = |grp: &mut Vec<(String, Style)>, gw: &mut usize, out_g: &mut Vec<WordGroup>| {
        if !grp.is_empty() {
            out_g.push(WordGroup {
                spans: std::mem::take(grp),
                width: *gw,
            });
            *gw = 0;
        }
    };

    for piece in pieces {
        if piece.is_code && str_width(&piece.text) <= 28 {
            // Keep compact inline-code badges intact and attached to adjacent punctuation (`foo`,)
            let w = str_width(&piece.text);
            current_group.push((piece.text, piece.style));
            current_w += w;
        } else {
            let mut token = String::new();
            for ch in piece.text.chars() {
                if ch.is_whitespace() {
                    if !token.is_empty() {
                        let tw = str_width(&token);
                        current_group.push((std::mem::take(&mut token), piece.style));
                        current_w += tw;
                    }
                    flush_group(&mut current_group, &mut current_w, &mut groups);
                } else {
                    token.push(ch);
                }
            }
            if !token.is_empty() {
                let tw = str_width(&token);
                current_group.push((token, piece.style));
                current_w += tw;
            }
        }
    }
    flush_group(&mut current_group, &mut current_w, &mut groups);

    if groups.is_empty() {
        push_blank_once(out);
        return;
    }

    let mut line_idx = 0usize;
    let mut line_spans: Vec<Span<'static>> = first_prefix.clone();
    let mut used_w = first_pw;
    let mut line_has_words = false;

    for grp in groups {
        let max_avail = max_width
            .saturating_sub(if line_idx == 0 { first_pw } else { cont_pw })
            .max(10);

        // Hard-break single giant tokens (e.g. 140-char URLs) so nothing can ever exceed `max_width`.
        if grp.width > max_avail {
            if line_has_words {
                out.push(Line::from(std::mem::take(&mut line_spans)));
                line_idx += 1;
                line_spans = cont_prefix.clone();
                used_w = cont_pw;
                line_has_words = false;
            }
            for (seg_text, seg_style) in grp.spans {
                let mut buf = String::new();
                for ch in seg_text.chars() {
                    let mut tmp = [0u8; 4];
                    let cw = str_width(ch.encode_utf8(&mut tmp));
                    if used_w + cw > max_width && !buf.is_empty() {
                        line_spans.push(Span::styled(std::mem::take(&mut buf), seg_style));
                        out.push(Line::from(std::mem::take(&mut line_spans)));
                        line_idx += 1;
                        line_spans = cont_prefix.clone();
                        used_w = cont_pw;
                    }
                    buf.push(ch);
                    used_w += cw;
                    line_has_words = true;
                }
                if !buf.is_empty() {
                    line_spans.push(Span::styled(buf, seg_style));
                }
            }
            continue;
        }

        let space_w = if line_has_words { 1 } else { 0 };
        if line_has_words && used_w + space_w + grp.width > max_width {
            out.push(Line::from(std::mem::take(&mut line_spans)));
            line_idx += 1;
            line_spans = cont_prefix.clone();
            used_w = cont_pw;
            line_has_words = false;
        }

        if line_has_words {
            line_spans.push(Span::styled(" ", base_style));
            used_w += 1;
        }
        for (seg_text, seg_style) in grp.spans {
            line_spans.push(Span::styled(seg_text, seg_style));
        }
        used_w += grp.width;
        line_has_words = true;
    }

    if line_has_words {
        out.push(Line::from(line_spans));
    }
}

fn is_table_row(s: &str) -> bool {
    let t = s.trim();
    t.starts_with('|') && t.ends_with('|') && t.len() >= 3
}

fn is_table_separator(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells.iter().all(|c| {
            let t = c.trim();
            !t.is_empty() && t.chars().all(|ch| ch == '-' || ch == ':' || ch == ' ')
        })
}

fn plain_text_of_inline(s: &str) -> String {
    parse_inline_pieces(s, Style::default())
        .into_iter()
        .map(|p| p.text)
        .collect()
}

fn render_markdown_table(raw_rows: &[&str], max_width: usize, out: &mut Vec<Line<'static>>) {
    let mut parsed_rows: Vec<(bool, Vec<String>)> = Vec::new();
    let mut saw_sep = false;
    for raw in raw_rows {
        let inner = raw.trim().trim_start_matches('|').trim_end_matches('|');
        let cells: Vec<String> = inner.split('|').map(|c| c.trim().to_string()).collect();
        if is_table_separator(&cells) {
            saw_sep = true;
            if let Some(first) = parsed_rows.first_mut() {
                first.0 = true;
            }
            continue;
        }
        parsed_rows.push((false, cells));
    }
    if parsed_rows.is_empty() {
        return;
    }
    if !saw_sep && parsed_rows.len() > 1 {
        parsed_rows[0].0 = true;
    }

    let col_count = parsed_rows.iter().map(|(_, r)| r.len()).max().unwrap_or(1).max(1);
    let mut col_widths = vec![3usize; col_count];
    for (_, row) in &parsed_rows {
        for (ci, cell) in row.iter().enumerate() {
            let w = str_width(&plain_text_of_inline(cell));
            col_widths[ci] = col_widths[ci].max(w);
        }
    }

    // Total width = 2 (left margin) + 1 (left border) + sum(col_w + 2 spaces) + (col_count - 1) separators + 1 (right border)
    let overhead = 4 + col_count * 2 + col_count.saturating_sub(1);
    let budget = max_width.saturating_sub(overhead).max(col_count * 3);
    let total_natural: usize = col_widths.iter().sum();
    if total_natural > budget {
        for w in &mut col_widths {
            *w = ((*w * budget) / total_natural).max(3);
        }
        while col_widths.iter().sum::<usize>() > budget {
            if let Some(max_c) = col_widths.iter_mut().max() {
                if *max_c > 3 {
                    *max_c -= 1;
                } else {
                    break;
                }
            }
        }
    }

    let draw_rule = |left: &str, mid: &str, right: &str| -> Line<'static> {
        let segs: Vec<String> = col_widths.iter().map(|w| "─".repeat(*w + 2)).collect();
        Line::from(Span::styled(
            format!("  {left}{}{right}", segs.join(mid)),
            Style::default().fg(HAIRLINE),
        ))
    };

    out.push(draw_rule("╭", "┬", "╮"));
    for (ri, (is_hdr, row)) in parsed_rows.iter().enumerate() {
        let mut spans = vec![Span::styled("  │", Style::default().fg(HAIRLINE))];
        for (ci, &cw) in col_widths.iter().enumerate() {
            let raw_cell = row.get(ci).map(String::as_str).unwrap_or("");
            let plain = plain_text_of_inline(raw_cell);
            let (clipped, used) = clip_str_to_width(&plain, cw);
            let pad = cw.saturating_sub(used);
            let cell_style = if *is_hdr {
                Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(TEXT)
            };
            spans.push(Span::styled(
                format!(" {clipped}{} ", " ".repeat(pad)),
                cell_style,
            ));
            spans.push(Span::styled("│", Style::default().fg(HAIRLINE)));
        }
        out.push(Line::from(spans));
        if *is_hdr && ri + 1 < parsed_rows.len() {
            out.push(draw_rule("├", "┼", "┤"));
        }
    }
    out.push(draw_rule("╰", "┴", "╯"));
}

fn parse_standalone_bold_heading(trimmed: &str) -> Option<&str> {
    let t = trimmed.trim_end();
    let inner = if let Some(rest) = t.strip_prefix("**").and_then(|s| s.strip_suffix("**:")) {
        rest.trim_end_matches(':').trim()
    } else if let Some(rest) = t.strip_prefix("**").and_then(|s| s.strip_suffix("**")) {
        rest.trim_end_matches(':').trim()
    } else {
        return None;
    };
    if inner.is_empty() || inner.len() > 76 || inner.contains("**") {
        return None;
    }
    Some(inner)
}

fn parse_numbered_item(s: &str) -> Option<(&str, &str)> {
    let dot_idx = s.find(". ")?;
    if dot_idx == 0 || dot_idx > 4 {
        return None;
    }
    let num = &s[..dot_idx];
    if num.chars().all(|c| c.is_ascii_digit()) {
        Some((&s[..dot_idx + 1], &s[dot_idx + 2..]))
    } else {
        None
    }
}

fn render_markdown_lines(
    text: &str,
    max_width: usize,
    out: &mut Vec<Line<'static>>,
) {
    let mut in_code = false;
    // Borderless `--ws-surface` (#17181c) code card with `--ws-surface-100` (#1f2024)
    // header bar and `▀` half-row bottom bevel — zero `│` side pipes so dragging
    // the mouse across code lines copies 100% pure, compilable code!
    let card_w = max_width.saturating_sub(4).max(20);
    let card_inner_w = card_w.saturating_sub(4).max(16);
    let raw_lines: Vec<&str> = text.lines().collect();
    let mut idx = 0usize;

    while idx < raw_lines.len() {
        let raw = raw_lines[idx];
        let trimmed = raw.trim_start();

        if trimmed.starts_with("```") {
            in_code = !in_code;
            let lang = trimmed.trim_start_matches('`').trim();
            if in_code {
                let label = if lang.is_empty() { "code" } else { lang };
                let (clipped_lang, lw) = clip_str_to_width(label, card_inner_w.max(6));
                let tail_pad = card_w.saturating_sub(2 + lw);
                out.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(
                        format!("  {clipped_lang}"),
                        Style::default()
                            .fg(BRAND_SOFT)
                            .bg(USER_BG)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" ".repeat(tail_pad), Style::default().bg(USER_BG)),
                ]));
            } else {
                out.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled("▀".repeat(card_w), Style::default().fg(CODE_BG)),
                ]));
            }
            idx += 1;
            continue;
        }

        if in_code {
            let clean = raw.replace('\t', "    ");
            let (clipped, used_w) = clip_str_to_width(&clean, card_inner_w);
            let padded = format!(
                "  {clipped}{}  ",
                " ".repeat(card_inner_w.saturating_sub(used_w))
            );
            out.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(padded, Style::default().fg(TEXT).bg(CODE_BG)),
            ]));
            idx += 1;
            continue;
        }

        // Consecutive pipe rows -> formatted box-drawn table
        if is_table_row(trimmed) {
            let start = idx;
            while idx < raw_lines.len() && is_table_row(raw_lines[idx]) {
                idx += 1;
            }
            render_markdown_table(&raw_lines[start..idx], max_width, out);
            continue;
        }

        // Horizontal rules (`---`, `***`, `___`)
        let rule_trim = trimmed.trim_end();
        if rule_trim.len() >= 3
            && (rule_trim.chars().all(|c| c == '-')
                || rule_trim.chars().all(|c| c == '*')
                || rule_trim.chars().all(|c| c == '_'))
        {
            let rw = max_width.saturating_sub(4).min(52);
            let mut spans = vec![Span::raw("  ")];
            spans.extend(gradient_rule_line(rw, 0.0, false).spans);
            out.push(Line::from(spans));
            idx += 1;
            continue;
        }

        // Headings (including standalone `**Section Title**` lines emitted by LLMs)
        if let Some(h) = trimmed
            .strip_prefix("#### ")
            .or_else(|| trimmed.strip_prefix("### "))
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| parse_standalone_bold_heading(trimmed))
        {
            push_blank_once(out);
            push_wrapped_markdown(
                h,
                Style::default()
                    .fg(INLINE_CODE_FG)
                    .add_modifier(Modifier::BOLD),
                vec![Span::raw("  ")],
                vec![Span::raw("  ")],
                max_width,
                out,
            );
        } else if let Some(h) = trimmed.strip_prefix("# ") {
            push_blank_once(out);
            push_wrapped_markdown(
                h,
                Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
                vec![Span::raw("  ")],
                vec![Span::raw("  ")],
                max_width,
                out,
            );
        } else if let Some(quote) = trimmed.strip_prefix("> ").or_else(|| trimmed.strip_prefix(">")) {
            push_wrapped_markdown(
                quote.trim_start(),
                Style::default().fg(MUTED).add_modifier(Modifier::ITALIC),
                vec![Span::styled("  │ ", Style::default().fg(HAIRLINE))],
                vec![Span::styled("  │ ", Style::default().fg(HAIRLINE))],
                max_width,
                out,
            );
        } else if let Some(done_item) = trimmed
            .strip_prefix("- [x] ")
            .or_else(|| trimmed.strip_prefix("- [X] "))
            .or_else(|| trimmed.strip_prefix("* [x] "))
        {
            push_wrapped_markdown(
                done_item,
                Style::default().fg(TEXT),
                vec![Span::styled("  ▪ ", Style::default().fg(OK))],
                vec![Span::raw("    ")],
                max_width,
                out,
            );
        } else if let Some(todo_item) = trimmed
            .strip_prefix("- [ ] ")
            .or_else(|| trimmed.strip_prefix("* [ ] "))
        {
            push_wrapped_markdown(
                todo_item,
                Style::default().fg(TEXT),
                vec![Span::styled("  ▫ ", Style::default().fg(DIM))],
                vec![Span::raw("    ")],
                max_width,
                out,
            );
        } else if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            let indent_spaces = raw.len().saturating_sub(trimmed.len());
            let nested = indent_spaces >= 2;
            let (first_p, cont_p) = if nested {
                (
                    vec![Span::styled("    ▫ ", Style::default().fg(MUTED))],
                    vec![Span::raw("      ")],
                )
            } else {
                (
                    vec![Span::styled("  ▪ ", Style::default().fg(BRAND_SOFT))],
                    vec![Span::raw("    ")],
                )
            };
            push_wrapped_markdown(
                item,
                Style::default().fg(TEXT),
                first_p,
                cont_p,
                max_width,
                out,
            );
        } else if let Some((num_label, item)) = parse_numbered_item(trimmed) {
            let prefix = format!("  {num_label} ");
            let cont = " ".repeat(prefix.len());
            push_wrapped_markdown(
                item,
                Style::default().fg(TEXT),
                vec![Span::styled(prefix, Style::default().fg(BRAND_SOFT))],
                vec![Span::raw(cont)],
                max_width,
                out,
            );
        } else {
            push_wrapped_markdown(
                raw,
                Style::default().fg(TEXT),
                vec![Span::raw("  ")],
                vec![Span::raw("  ")],
                max_width,
                out,
            );
        }
        idx += 1;
    }
    if in_code {
        out.push(Line::from(vec![
            Span::raw("  "),
            Span::styled("▀".repeat(card_w), Style::default().fg(CODE_BG)),
        ]));
    }
}

fn draw_question(f: &mut Frame, app: &App, area: Rect) {
    let Some(pq) = &app.pending_question else {
        return;
    };
    let Some(q) = pq.items.get(pq.current_idx) else {
        return;
    };

    let title_text = if q.header.trim().is_empty() {
        " Question ".to_string()
    } else {
        format!(" {} ", q.header.trim())
    };
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(CODE_BG))
        .border_style(Style::default().fg(BRAND_SOFT))
        .title(Span::styled(
            title_text,
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    if pq.items.len() > 1 {
        block = block.title_top(
            Line::from(Span::styled(
                format!(" {}/{} ", pq.current_idx + 1, pq.items.len()),
                Style::default().fg(DIM),
            ))
            .alignment(Alignment::Right),
        );
    }
    let inner = block.inner(area);
    f.render_widget(block, area);

    let avail = inner.width.saturating_sub(4).max(16) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    for pl in wrap_plain_str(&q.prompt, avail).into_iter().take(3) {
        lines.push(Line::from(vec![
            Span::styled("  ", Style::default().bg(CODE_BG)),
            Span::styled(
                pl,
                Style::default()
                    .fg(UI_TEXT)
                    .bg(CODE_BG)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
    }

    let picks = pq
        .selections
        .get(pq.current_idx)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let custom = pq
        .custom_text
        .get(pq.current_idx)
        .map(String::as_str)
        .unwrap_or("");

    let max_vis = 7usize;
    let total_opts = q.options.len();
    let start_idx = if total_opts > max_vis && pq.cursor_opt < total_opts {
        pq.cursor_opt
            .saturating_sub(max_vis / 2)
            .min(total_opts - max_vis)
    } else if total_opts > max_vis {
        total_opts - max_vis
    } else {
        0
    };
    let end_idx = (start_idx + max_vis).min(total_opts);

    for (i, opt) in q.options[start_idx..end_idx]
        .iter()
        .enumerate()
        .map(|(off, o)| (start_idx + off, o))
    {
        let is_cur = i == pq.cursor_opt;
        let is_checked = picks.iter().any(|s| s == &opt.label);
        let marker = if is_cur { " › " } else { "   " };
        let mut row = vec![Span::styled(
            marker,
            Style::default()
                .fg(BRAND_SOFT)
                .bg(CODE_BG)
                .add_modifier(Modifier::BOLD),
        )];
        if q.multiple {
            let (box_glyph, box_color) = if is_checked { ("▪ ", OK) } else { ("▫ ", DIM) };
            row.push(Span::styled(
                box_glyph,
                Style::default().fg(box_color).bg(CODE_BG),
            ));
        }
        let label_style = if is_cur {
            Style::default()
                .fg(Color::White)
                .bg(BRAND)
                .add_modifier(Modifier::BOLD)
        } else if is_checked {
            Style::default()
                .fg(INLINE_CODE_FG)
                .bg(BRAND_TINT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(TEXT).bg(CODE_BG)
        };
        row.push(Span::styled(format!(" {} ", opt.label), label_style));
        if !opt.description.is_empty() {
            let used: usize = row.iter().map(Span::width).sum();
            let desc_avail = (inner.width as usize).saturating_sub(used + 3);
            if desc_avail >= 8 {
                let (clipped_desc, _) = clip_str_to_width(&opt.description, desc_avail);
                row.push(Span::styled(
                    format!("  {clipped_desc}"),
                    Style::default().fg(DIM).bg(CODE_BG),
                ));
            }
        }
        lines.push(Line::from(row));
    }

    // Inline custom free-text option ("Other…")
    let is_other_cur = pq.cursor_opt == total_opts;
    let marker = if is_other_cur { " › " } else { "   " };
    let mut other_row = vec![Span::styled(
        marker,
        Style::default()
            .fg(BRAND_SOFT)
            .bg(CODE_BG)
            .add_modifier(Modifier::BOLD),
    )];
    if q.multiple {
        let (box_glyph, box_color) = if !custom.trim().is_empty() {
            ("▪ ", OK)
        } else {
            ("▫ ", DIM)
        };
        other_row.push(Span::styled(
            box_glyph,
            Style::default().fg(box_color).bg(CODE_BG),
        ));
    }
    let other_display = if custom.is_empty() {
        "Other…".to_string()
    } else {
        custom.to_string()
    };
    let other_style = if is_other_cur {
        Style::default()
            .fg(Color::White)
            .bg(BRAND)
            .add_modifier(Modifier::BOLD)
    } else if !custom.is_empty() {
        Style::default().fg(UI_TEXT).bg(BRAND_TINT)
    } else {
        Style::default().fg(DIM).bg(CODE_BG)
    };
    other_row.push(Span::styled(format!(" {other_display} "), other_style));
    lines.push(Line::from(other_row));

    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_todo_dock(f: &mut Frame, app: &App, area: Rect) {
    let total = app.todos.len();
    if total == 0 {
        return;
    }
    let done = app
        .todos
        .iter()
        .filter(|t| t.status == "completed")
        .count();
    let active = app
        .todos
        .iter()
        .find(|t| t.status == "in_progress")
        .or_else(|| app.todos.iter().find(|t| t.status != "completed"));
    let label = active
        .map(|t| {
            t.active_form
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&t.content)
        })
        .unwrap_or("All tasks completed");
    let bar_cells = total.min(8);
    let done_cells = ((done * bar_cells) + (total / 2)) / total.max(1);
    let done_cells = done_cells.min(bar_cells);
    let has_in_progress = active.is_some() && done_cells < bar_cells;
    let avail = (area.width as usize).saturating_sub(28).max(12);
    let (clipped, _) = clip_str_to_width(label, avail);
    let mut row_spans = vec![Span::raw("  ")];
    if done_cells > 0 {
        row_spans.push(Span::styled("▪".repeat(done_cells), Style::default().fg(OK)));
    }
    if has_in_progress {
        row_spans.push(Span::styled(
            "▪",
            Style::default().fg(breathing_dot_color(app.shader_phase)),
        ));
    }
    let rem = bar_cells
        .saturating_sub(done_cells)
        .saturating_sub(usize::from(has_in_progress));
    if rem > 0 {
        row_spans.push(Span::styled(
            "▫".repeat(rem),
            Style::default().fg(COMPOSER_BORDER),
        ));
    }
    row_spans.push(Span::styled(
        format!("  {done}/{total}"),
        Style::default().fg(MUTED),
    ));

    if area.height <= 1 {
        row_spans.push(Span::styled("  ·  ", Style::default().fg(HAIRLINE)));
        row_spans.push(Span::styled(clipped, Style::default().fg(DIM)));
        f.render_widget(Paragraph::new(Line::from(row_spans)), area);
        return;
    }

    row_spans.push(Span::styled("  ·  ", Style::default().fg(HAIRLINE)));
    row_spans.push(Span::styled("Tasks", Style::default().fg(DIM)));

    let mut lines = Vec::with_capacity(area.height as usize);
    lines.push(Line::from(row_spans));

    let item_slots = (area.height as usize).saturating_sub(1);
    let overflow = total > item_slots;
    let show_count = if overflow {
        item_slots.saturating_sub(1)
    } else {
        total
    };
    let text_avail = (area.width as usize).saturating_sub(8).max(12);
    let live_dot = breathing_dot_color(app.shader_phase);

    for todo in app.todos.iter().take(show_count) {
        let (glyph, glyph_style, text, text_style) = match todo.status.as_str() {
            "completed" => (
                "✓ ",
                Style::default().fg(OK),
                todo.content.as_str(),
                Style::default().fg(DIM),
            ),
            "in_progress" => {
                let active_txt = todo
                    .active_form
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(todo.content.as_str());
                (
                    "▪ ",
                    Style::default().fg(live_dot),
                    active_txt,
                    Style::default().fg(UI_TEXT),
                )
            }
            _ => (
                "▫ ",
                Style::default().fg(COMPOSER_BORDER),
                todo.content.as_str(),
                Style::default().fg(MUTED),
            ),
        };
        let (clipped_task, _) = clip_str_to_width(text.trim(), text_avail);
        lines.push(Line::from(vec![
            Span::raw("    "),
            Span::styled(glyph, glyph_style),
            Span::styled(clipped_task, text_style),
        ]));
    }
    if overflow {
        let hidden = total.saturating_sub(show_count);
        lines.push(Line::from(Span::styled(
            format!("    … +{hidden} more"),
            Style::default().fg(DIM),
        )));
    }
    f.render_widget(Paragraph::new(lines), area);
}

fn draw_approval(f: &mut Frame, app: &App, area: Rect) {
    let Some(pending) = &app.pending_approval else {
        return;
    };
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(WARN));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let lines = vec![
        Line::from(vec![
            Span::styled("  ▪ ", Style::default().fg(WARN)),
            Span::styled(
                format!("{}: ", pending.tool),
                Style::default().fg(WARN).add_modifier(Modifier::BOLD),
            ),
            Span::raw(pending.prompt.clone()),
        ]),
        Line::from(vec![
            Span::raw("    "),
            Span::styled("[y]", Style::default().fg(OK).add_modifier(Modifier::BOLD)),
            Span::styled(" allow   ", Style::default().fg(MUTED)),
            Span::styled("[a]", Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD)),
            Span::styled(" always   ", Style::default().fg(MUTED)),
            Span::styled("[n]", Style::default().fg(ERR).add_modifier(Modifier::BOLD)),
            Span::styled(" deny", Style::default().fg(MUTED)),
        ]),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_composer(f: &mut Frame, app: &App, area: Rect) {
    let border_color = if app.is_running || app.is_compacting {
        breathing_border_color(app.shader_phase)
    } else if app.mode == "plan" {
        WARN
    } else if app.input.is_empty() {
        COMPOSER_BORDER
    } else {
        BRAND_SOFT
    };
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(CODE_BG))
        .border_style(Style::default().fg(border_color));
    if !app.pending_attachments.is_empty() {
        let names: Vec<&str> = app
            .pending_attachments
            .iter()
            .take(2)
            .map(|a| a.label.as_str())
            .collect();
        let extra = if app.pending_attachments.len() > 2 {
            format!(" +{}", app.pending_attachments.len() - 2)
        } else {
            String::new()
        };
        block = block.title_top(
            Line::from(Span::styled(
                format!(" + {}{extra} ", names.join(", ")),
                Style::default().fg(BRAND_SOFT),
            ))
            .alignment(Alignment::Left),
        );
    }
    if app.scroll_from_bottom > 0 {
        block = block.title_top(
            Line::from(Span::styled(
                format!(" ↑ {} ", app.scroll_from_bottom),
                Style::default().fg(BRAND_SOFT),
            ))
            .alignment(Alignment::Right),
        );
    }
    let inner = block.inner(area);
    f.render_widget(block, area);

    let prompt_col = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(3), Constraint::Min(1)])
        .split(inner);

    let chevron_color = if app.is_running || app.is_compacting {
        MUTED
    } else {
        BRAND_SOFT
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            " › ",
            Style::default()
                .fg(chevron_color)
                .bg(CODE_BG)
                .add_modifier(Modifier::BOLD),
        )),
        prompt_col[0],
    );

    let text_width = prompt_col[1].width.max(1) as usize;
    let (wrapped_lines, cursor_row, cursor_col) =
        wrap_composer_input(&app.input, app.cursor, text_width);
    let visible_h = prompt_col[1].height.max(1);
    let scroll_y = cursor_row.saturating_sub(visible_h.saturating_sub(1));

    if app.input.is_empty() {
        let placeholder = if app.is_compacting && !app.is_running {
            "Compacting context…"
        } else if app.is_running {
            "Add a follow-up…"
        } else {
            "Ask anything…"
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                placeholder,
                Style::default().fg(DIM).bg(CODE_BG),
            )),
            prompt_col[1],
        );
    } else {
        let input_lines: Vec<Line<'_>> = wrapped_lines
            .into_iter()
            .map(|line| Line::from(Span::styled(line, Style::default().fg(UI_TEXT).bg(CODE_BG))))
            .collect();
        f.render_widget(
            Paragraph::new(input_lines).scroll((scroll_y, 0)),
            prompt_col[1],
        );
    }

    // Show the steady bar cursor whenever the composer is focused — including on
    // startup when the box is empty — so the user can always see where typing lands.
    let show_composer_cursor = app.pending_approval.is_none()
        && app.pending_question.is_none()
        && matches!(
            app.overlay,
            Overlay::None | Overlay::SlashCommands { .. } | Overlay::FilePicker { .. }
        );
    if show_composer_cursor {
        let visible_row = cursor_row.saturating_sub(scroll_y);
        let cx = prompt_col[1]
            .x
            .saturating_add(cursor_col)
            .min(prompt_col[1].x + prompt_col[1].width.saturating_sub(1));
        let cy = prompt_col[1]
            .y
            .saturating_add(visible_row)
            .min(prompt_col[1].y + prompt_col[1].height.saturating_sub(1));
        f.set_cursor_position((cx, cy));
    }
}

/// Formats an active model/network retry into a live status label, e.g.
/// `Retrying 1/12 in 3s · 503 Service Unavailable`.
fn format_retry_phase(retry: &super::RetryStatus, include_reason: bool) -> String {
    let count = if retry.max_attempts > 0 {
        format!("Retrying {}/{}", retry.attempt, retry.max_attempts)
    } else {
        format!("Retrying #{}", retry.attempt)
    };
    let elapsed_ms = retry.started_at.elapsed().as_millis() as u64;
    let rem_ms = retry.delay_ms.saturating_sub(elapsed_ms);
    let with_countdown = if rem_ms >= 500 {
        let secs = rem_ms.div_ceil(1000);
        format!("{count} in {secs}s")
    } else {
        count
    };
    if include_reason && !retry.reason.is_empty() {
        let one_line = retry
            .reason
            .lines()
            .next()
            .unwrap_or("")
            .trim();
        if !one_line.is_empty() {
            let (clipped, _) = clip_str_to_width(one_line, 56);
            return format!("{with_countdown} · {clipped}");
        }
    }
    with_countdown
}

/// True once the current assistant step has started emitting prose (either still
/// buffered in `pending_content` or already flushed into the trailing assistant
/// message). Prevents the status indicator from flickering back to "Thinking"
/// between SSE chunks after `drain_smooth_stream` empties `pending_content`.
fn is_writing_phase(app: &App) -> bool {
    if !app.pending_content.is_empty() {
        return true;
    }
    matches!(
        app.items.last(),
        Some(TranscriptItem::Assistant { content, .. }) if !content.is_empty()
    )
}

/// Wraps composer text into visual rows of at most `max_width` display columns
/// and returns `(visual_lines, cursor_visual_row, cursor_visual_col)`.
/// Keeping wrapping and cursor math in one function guarantees the composer box
/// expands for long single-line input and scrolls to keep the caret in view.
fn wrap_composer_input(input: &str, cursor_char_idx: usize, max_width: usize) -> (Vec<String>, u16, u16) {
    let max_w = max_width.max(1);
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_w: usize = 0;
    let mut cursor_row: usize = 0;
    let mut cursor_col: usize = 0;
    let mut cursor_set = false;

    for (idx, ch) in input.chars().enumerate() {
        if idx == cursor_char_idx {
            cursor_row = lines.len();
            cursor_col = cur_w;
            cursor_set = true;
        }
        if ch == '\n' {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0;
            continue;
        }
        let mut buf = [0u8; 4];
        let ch_str = ch.encode_utf8(&mut buf);
        let cw = str_width(ch_str).max(1);
        if cur_w > 0 && cur_w + cw > max_w {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0;
            if idx == cursor_char_idx {
                cursor_row = lines.len();
                cursor_col = 0;
            }
        }
        cur.push(ch);
        cur_w += cw;
    }

    if !cursor_set {
        if cur_w >= max_w {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        cursor_row = lines.len();
        cursor_col = cur_w;
    }
    lines.push(cur);

    (lines, cursor_row as u16, cursor_col as u16)
}

fn draw_status_bar(f: &mut Frame, app: &App, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(50)])
        .split(area);

    let mode_pill = if app.mode == "plan" {
        Span::styled(
            " plan ",
            Style::default()
                .fg(Color::Rgb(18, 18, 22))
                .bg(WARN)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            " code ",
            Style::default()
                .fg(BRAND_SOFT)
                .bg(BRAND_TINT)
                .add_modifier(Modifier::BOLD),
        )
    };
    let mut left = vec![mode_pill];

    if let Some(pct) = app.context_pct() {
        let txt_color = if pct >= 90 {
            ERR
        } else if pct >= 70 {
            WARN
        } else {
            DIM
        };
        let filled = (((pct as usize) * 5 + 50) / 100).clamp(1, 5);
        left.push(Span::raw("  "));
        for i in 0..filled {
            let cell_color = if pct >= 90 {
                ERR
            } else if pct >= 70 {
                WARN
            } else {
                // Smooth Ajelix violet -> luminous lavender ramp across lit pixel cells
                let u = (i as f32) / 4.0;
                Color::Rgb(
                    (139.0 + (208.0 - 139.0) * u) as u8,
                    (92.0 + (192.0 - 92.0) * u) as u8,
                    (246.0 + (255.0 - 246.0) * u) as u8,
                )
            };
            left.push(Span::styled("▪", Style::default().fg(cell_color)));
        }
        let empty = 5usize.saturating_sub(filled);
        if empty > 0 {
            left.push(Span::styled(
                "▫".repeat(empty),
                Style::default().fg(COMPOSER_BORDER),
            ));
        }
        left.push(Span::styled(
            format!(" {pct}%"),
            Style::default().fg(txt_color),
        ));
    }

    if let Some(notice) = &app.status_notice {
        left.push(Span::styled("  ·  ", Style::default().fg(HAIRLINE)));
        left.push(Span::styled(notice.clone(), Style::default().fg(BRAND_SOFT)));
    }
    f.render_widget(Paragraph::new(Line::from(left)), cols[0]);

    if app.is_running {
        f.render_widget(
            Paragraph::new(Span::styled("Esc stop", Style::default().fg(DIM)))
                .alignment(Alignment::Right),
            cols[1],
        );
    }
}

fn draw_overlay(f: &mut Frame, app: &App, transcript_area: Rect) {
    let (title, rows, selected): (&str, Vec<(String, String)>, usize) = match &app.overlay {
        Overlay::SlashCommands { selected } => (
            " Commands ",
            app.filtered_slash_commands(),
            *selected,
        ),
        Overlay::FilePicker {
            at_char_idx,
            selected,
        } => (
            " Files ",
            app.filtered_workspace_files(*at_char_idx)
                .into_iter()
                .map(|p| (p, String::new()))
                .collect(),
            *selected,
        ),
        Overlay::ModelPicker { selected } => (
            " Models ",
            app.models
                .iter()
                .map(|m| {
                    let label = m.name.clone().unwrap_or_else(|| m.id.clone());
                    (label, String::new())
                })
                .collect(),
            *selected,
        ),
        Overlay::AgentPicker { selected } => {
            let default_label = app
                .workspace_default_model
                .as_deref()
                .map(|id| app.model_label_for(id))
                .unwrap_or_default();
            let mut list = vec![
                ("+ New agent…".to_string(), String::new()),
                ("General".to_string(), default_label),
            ];
            for a in &app.agents {
                let model_meta = a
                    .model
                    .as_deref()
                    .filter(|m| !m.trim().is_empty())
                    .map(|id| app.model_label_for(id))
                    .unwrap_or_default();
                let meta = match (model_meta.is_empty(), a.description.trim().is_empty()) {
                    (false, false) => format!("{model_meta} · {}", a.description.trim()),
                    (false, true) => model_meta,
                    (true, false) => a.description.trim().to_string(),
                    (true, true) => String::new(),
                };
                list.push((a.name.clone(), meta));
            }
            (" Agents ", list, *selected)
        }
        Overlay::AgentEdit {
            editing_id,
            field,
            name,
            description,
            model_idx,
            custom_prompt,
            temperature,
            top_p,
            instructions,
        } => {
            let model_label = if *model_idx == 0 {
                "Workspace default".to_string()
            } else {
                app.models
                    .get(*model_idx - 1)
                    .map(|m| m.name.clone().unwrap_or_else(|| m.id.clone()))
                    .unwrap_or_else(|| "Workspace default".to_string())
            };
            let title = if editing_id.is_some() {
                " Edit Agent "
            } else {
                " New Agent "
            };
            draw_agent_edit_overlay(
                f,
                transcript_area,
                title,
                *field,
                name,
                description,
                &model_label,
                *custom_prompt,
                temperature,
                top_p,
                instructions,
            );
            return;
        }
        Overlay::Settings {
            field,
            model_idx,
            effort_idx,
            is_plan,
            auto_compact_pct,
            git_co_author,
            expand_tools,
            expand_reasoning,
        } => {
            let model_label = app
                .models
                .get(*model_idx)
                .map(|m| m.name.clone().unwrap_or_else(|| m.id.clone()))
                .unwrap_or_else(|| "default".to_string());
            let effort_label = REASONING_EFFORTS
                .get(*effort_idx)
                .map(|(l, _)| *l)
                .unwrap_or("Default");
            draw_settings_overlay(
                f,
                transcript_area,
                *field,
                &model_label,
                effort_label,
                *is_plan,
                *auto_compact_pct,
                *git_co_author,
                *expand_tools,
                *expand_reasoning,
            );
            return;
        }
        Overlay::ProviderManager { selected } => {
            let mut list = vec![("+ Add provider…".to_string(), String::new())];
            for p in &app.providers {
                let st = if p.enabled { "on" } else { "off" };
                list.push((p.name.clone(), format!("{} · {st}", p.base_url)));
            }
            (" Providers ", list, *selected)
        }
        Overlay::ProviderAdd {
            preset_idx,
            field,
            name,
            url,
            api_key,
        } => {
            draw_provider_add_overlay(f, transcript_area, *preset_idx, *field, name, url, api_key);
            return;
        }
        Overlay::PlaybooksPicker { selected } => {
            let mut list = vec![("+ New playbook…".to_string(), String::new())];
            for p in &app.playbooks {
                let sched = match p.schedule.as_ref() {
                    Some(s) if !s.cron.trim().is_empty() => {
                        let marker = if s.enabled { "▪" } else { "▫" };
                        format!("{marker} {}", s.cron)
                    }
                    _ => String::new(),
                };
                list.push((p.name.clone(), sched));
            }
            let title_owned = if app.daemon_service_active {
                " Playbooks · Background on ".to_string()
            } else {
                " Playbooks ".to_string()
            };
            draw_list_overlay(f, transcript_area, &title_owned, list, *selected);
            return;
        }
        Overlay::PlaybookCreate {
            field,
            name,
            description,
            content,
        } => {
            draw_three_field_form(
                f,
                transcript_area,
                " New Playbook ",
                *field,
                ("Name", name),
                ("Summary", description),
                ("Prompt", content),
            );
            return;
        }
        Overlay::PlaybookSchedule {
            playbook_name,
            preset_idx,
            field,
            cron,
            mode_idx,
            script,
            enabled,
            ..
        } => {
            draw_playbook_schedule_overlay(
                f,
                transcript_area,
                playbook_name,
                *preset_idx,
                *field,
                cron,
                *mode_idx,
                script,
                *enabled,
            );
            return;
        }
        Overlay::PlaybookRuns {
            playbook_name,
            selected,
            ..
        } => {
            let list: Vec<(String, String)> = app
                .playbook_runs
                .iter()
                .map(|r| {
                    let glyph = if r.status == "succeeded" { "▪" } else { "×" };
                    let ts: String = r.started_at.chars().take(16).collect();
                    let dur = format!("{:.1}s", (r.duration_ms as f32) / 1000.0);
                    (format!("{glyph} {ts}"), format!("{dur} · {}", r.summary))
                })
                .collect();
            let title_owned = format!(" {playbook_name} ");
            draw_list_overlay(f, transcript_area, &title_owned, list, *selected);
            return;
        }
        Overlay::SkillsPicker { selected } => {
            let mut list = vec![
                ("+ New skill…".to_string(), String::new()),
                ("+ Import from GitHub…".to_string(), String::new()),
            ];
            for s in &app.skills {
                let st = if s.enabled { "on" } else { "off" };
                list.push((s.name.clone(), st.to_string()));
            }
            (" Skills ", list, *selected)
        }
        Overlay::SkillImportGitHub { field, url, name } => {
            draw_two_field_form(
                f,
                transcript_area,
                " Import Skill ",
                *field,
                ("GitHub URL", url, "https://github.com/..."),
                ("Name", name, ""),
            );
            return;
        }
        Overlay::SkillCreate {
            field,
            name,
            description,
            content,
        } => {
            draw_three_field_form(
                f,
                transcript_area,
                " New Skill ",
                *field,
                ("Name", name),
                ("Summary", description),
                ("Prompt", content),
            );
            return;
        }
        Overlay::McpManager { selected } => {
            let mut list = vec![("+ Add custom server…".to_string(), String::new())];
            for m in &app.mcp_servers {
                let detail = match m.transport {
                    ajelix_desktop_lib::models::McpTransport::StreamableHttp => {
                        m.url.clone().unwrap_or_default()
                    }
                    ajelix_desktop_lib::models::McpTransport::Stdio => {
                        let cmd = m.command.clone().unwrap_or_default();
                        if m.args.is_empty() {
                            format!("local · {cmd}")
                        } else {
                            format!("local · {cmd} {}", m.args.join(" "))
                        }
                    }
                };
                list.push((m.name.clone(), detail));
            }
            for d in app.discovered_mcps.iter().filter(|d| !d.already_added) {
                let badge = match d.status.as_str() {
                    "running" => "running · Enter to connect".to_string(),
                    "imported" => format!("from {} · Enter to import", d.source),
                    "installed" => "installed · Enter to connect".to_string(),
                    _ => format!("{} · Enter to connect", d.source.to_ascii_lowercase()),
                };
                list.push((format!("+ {}", d.name), badge));
            }
            (" MCP · Enter: connect · Del: remove ", list, *selected)
        }
        Overlay::McpAdd {
            is_http,
            field,
            name,
            target,
            auth_token,
        } => {
            draw_mcp_add_overlay(f, transcript_area, *is_http, *field, name, target, auth_token);
            return;
        }
        Overlay::PluginsManager { selected } => {
            let mut list = vec![("+ Browse catalog…".to_string(), String::new())];
            for p in &app.plugins {
                let st = if p.enabled { "on" } else { "off" };
                list.push((p.name.clone(), format!("v{} · {st}", p.version)));
            }
            (" Plugins ", list, *selected)
        }
        Overlay::PluginCatalog { selected } => {
            let list: Vec<(String, String)> = app
                .plugin_catalog
                .iter()
                .map(|c| {
                    let installed = app.plugins.iter().any(|p| p.name == c.name);
                    let badge = if installed { "installed" } else { "" };
                    (c.name.clone(), badge.to_string())
                })
                .collect();
            (" Catalog ", list, *selected)
        }
        Overlay::HooksManager { selected } => {
            let mut list = vec![("+ Add check…".to_string(), String::new())];
            for (phase, _, rule) in app.flattened_hooks() {
                let label = match phase {
                    "PreToolUse" => "Before",
                    "PostToolUse" => "After",
                    _ => "Finish",
                };
                list.push((format!("{label} · {}", rule.matcher), rule.command));
            }
            let title_owned = if app.hooks_trusted {
                " Hooks · Active ".to_string()
            } else {
                " Hooks ".to_string()
            };
            draw_list_overlay(f, transcript_area, &title_owned, list, *selected);
            return;
        }
        Overlay::HookAdd {
            event_idx,
            field,
            matcher,
            command,
        } => {
            let ev_label = format!("‹ {} ›", HOOK_EVENTS[*event_idx % HOOK_EVENTS.len()]);
            draw_three_field_form(
                f,
                transcript_area,
                " Add Check ",
                *field,
                ("When", &ev_label),
                ("Filter", matcher),
                ("Command", command),
            );
            return;
        }
        Overlay::WorktreeManager { selected } => {
            let mut list = vec![("+ New branch…".to_string(), String::new())];
            for wt in &app.worktrees {
                let marker = if wt.is_current { "▪ " } else { "  " };
                list.push((format!("{marker}{}", wt.branch), wt.head_short.clone()));
            }
            (" Branches ", list, *selected)
        }
        Overlay::WorktreeCreate { name } => {
            let preview = if name.trim().is_empty() {
                String::new()
            } else {
                format!("ajelix/{}", name.trim())
            };
            draw_two_field_form(
                f,
                transcript_area,
                " New Branch ",
                0,
                ("Name", name, ""),
                ("Branch", &preview, ""),
            );
            return;
        }
        Overlay::DeviceLogin {
            verification_uri,
            user_code,
        } => {
            draw_device_login_overlay(f, transcript_area, verification_uri, user_code);
            return;
        }
        Overlay::RenameChat { title, .. } => {
            draw_rename_chat_overlay(f, transcript_area, title);
            return;
        }
        Overlay::ResumePicker {
            selected,
            query,
            all_projects,
        } => {
            let list: Vec<(String, String)> = app
                .recent_chats
                .iter()
                .map(|c| {
                    let date: String = c.updated_at.chars().take(10).collect();
                    let detail = if let Some(snip) = c.match_snippet.as_deref() {
                        let one_line = snip.replace(['\r', '\n'], " ");
                        let (clipped, _) = clip_str_to_width(one_line.trim(), 44);
                        clipped
                    } else if *all_projects {
                        if let Some(proj) = app.project_names.get(&c.project_id) {
                            let (clipped_proj, _) = clip_str_to_width(proj, 20);
                            format!("{clipped_proj} · {date}")
                        } else {
                            date
                        }
                    } else {
                        date
                    };
                    (c.topic.clone(), detail)
                })
                .collect();
            let scope_hint = if *all_projects {
                "All folders · Tab: this folder"
            } else {
                "This folder · Tab: all folders"
            };
            let title_owned = if query.is_empty() {
                format!(" Conversations · {scope_hint} ")
            } else {
                format!(" {query} · {scope_hint} ")
            };
            draw_list_overlay(f, transcript_area, &title_owned, list, *selected);
            return;
        }
        Overlay::None => return,
    };

    draw_list_overlay(f, transcript_area, title, rows, selected);
}

fn draw_list_overlay(
    f: &mut Frame,
    transcript_area: Rect,
    title: &str,
    rows: Vec<(String, String)>,
    selected: usize,
) {
    let total = rows.len();
    let height = (total.clamp(1, 11) as u16) + 2;
    let width = transcript_area.width.min(78);
    let rect = Rect {
        x: transcript_area.x.saturating_add(1),
        y: transcript_area
            .y
            .saturating_add(transcript_area.height.saturating_sub(height)),
        width,
        height: height.min(transcript_area.height),
    };

    f.render_widget(Clear, rect);
    let inner_w = width.saturating_sub(2) as usize;
    let rows_empty = rows.is_empty();
    let items: Vec<ListItem> = if rows_empty {
        vec![ListItem::new(Span::styled(
            "   (no matches)",
            Style::default().fg(DIM).bg(CODE_BG),
        ))]
    } else {
        rows.into_iter()
            .enumerate()
            .map(|(i, (left, right))| {
                let is_sel = i == selected;
                let row_bg = if is_sel { BRAND_TINT } else { CODE_BG };
                let marker = if is_sel {
                    Span::styled(
                        " › ",
                        Style::default()
                            .fg(BRAND_SOFT)
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::styled("   ", Style::default().bg(row_bg))
                };
                let left_style = if is_sel {
                    Style::default()
                        .fg(Color::White)
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(TEXT).bg(row_bg)
                };
                let right_style = if is_sel {
                    Style::default().fg(INLINE_CODE_FG).bg(row_bg)
                } else {
                    Style::default().fg(DIM).bg(row_bg)
                };

                if right.is_empty() {
                    let (cl, lw) = clip_str_to_width(&left, inner_w.saturating_sub(4));
                    let pad = inner_w.saturating_sub(3 + lw);
                    ListItem::new(Line::from(vec![
                        marker,
                        Span::styled(cl, left_style),
                        Span::styled(" ".repeat(pad), Style::default().bg(row_bg)),
                    ]))
                } else {
                    let left_col_w = 22usize.min(inner_w / 2);
                    let (cl, lw) = clip_str_to_width(&left, left_col_w);
                    let left_pad = left_col_w.saturating_sub(lw) + 2;
                    let right_avail = inner_w.saturating_sub(3 + lw + left_pad + 1);
                    let (cr, rw) = clip_str_to_width(&right, right_avail);
                    let tail_pad = inner_w.saturating_sub(3 + lw + left_pad + rw);
                    ListItem::new(Line::from(vec![
                        marker,
                        Span::styled(cl, left_style),
                        Span::styled(" ".repeat(left_pad), Style::default().bg(row_bg)),
                        Span::styled(cr, right_style),
                        Span::styled(" ".repeat(tail_pad), Style::default().bg(row_bg)),
                    ]))
                }
            })
            .collect()
    };

    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(CODE_BG))
        .border_style(Style::default().fg(BRAND_SOFT))
        .title(Span::styled(
            title,
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    if total > 1 {
        block = block.title_top(
            Line::from(Span::styled(
                format!(" {}/{} ", selected.min(total - 1) + 1, total),
                Style::default().fg(DIM),
            ))
            .alignment(Alignment::Right),
        );
    }
    let list = List::new(items).block(block);
    let mut state = ListState::default();
    if !rows_empty {
        state.select(Some(selected));
    }
    f.render_stateful_widget(list, rect, &mut state);
}

fn draw_provider_add_overlay(
    f: &mut Frame,
    transcript_area: Rect,
    preset_idx: usize,
    field: usize,
    name: &str,
    url: &str,
    api_key: &str,
) {
    let height = 7u16.min(transcript_area.height);
    let width = transcript_area.width.min(64);
    let rect = Rect {
        x: transcript_area.x.saturating_add(1),
        y: transcript_area
            .y
            .saturating_add(transcript_area.height.saturating_sub(height)),
        width,
        height,
    };
    f.render_widget(Clear, rect);

    let (_, preset_label, _) = PROVIDER_PRESETS[preset_idx % PROVIDER_PRESETS.len()];
    let masked_key = "••••••••"
        .chars()
        .take(api_key.chars().count().min(20))
        .collect::<String>();

    let row = |idx: usize, label: &str, value: String| {
        let active = idx == field;
        let marker = if active { " › " } else { "   " };
        let val_style = if active {
            Style::default().fg(Color::White).bg(BRAND)
        } else {
            Style::default().fg(TEXT)
        };
        Line::from(vec![
            Span::styled(marker, Style::default().fg(BRAND_SOFT)),
            Span::styled(format!("{label:<10}"), Style::default().fg(MUTED)),
            Span::styled(format!(" {value} "), val_style),
        ])
    };

    let lines = vec![
        Line::from(""),
        row(0, "Preset", format!("‹ {preset_label} ›")),
        row(1, "Name", name.to_string()),
        row(2, "URL", url.to_string()),
        row(3, "Key", masked_key),
    ];

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(CODE_BG))
        .border_style(Style::default().fg(BRAND_SOFT))
        .title(Span::styled(
            " New Provider ",
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(Paragraph::new(lines).block(block), rect);
}

fn draw_mcp_add_overlay(
    f: &mut Frame,
    transcript_area: Rect,
    is_http: bool,
    field: usize,
    name: &str,
    target: &str,
    auth_token: &str,
) {
    let height = (if is_http { 7u16 } else { 6u16 }).min(transcript_area.height);
    let width = transcript_area.width.min(68);
    let rect = Rect {
        x: transcript_area.x.saturating_add(1),
        y: transcript_area
            .y
            .saturating_add(transcript_area.height.saturating_sub(height)),
        width,
        height,
    };
    f.render_widget(Clear, rect);

    let transport_label = if is_http { "HTTP" } else { "Command" };
    let target_label = if is_http { "URL" } else { "Command" };

    let row = |idx: usize, label: &str, value: String| {
        let active = idx == field;
        let marker = if active { " › " } else { "   " };
        let val_style = if active {
            Style::default().fg(Color::White).bg(BRAND)
        } else {
            Style::default().fg(TEXT)
        };
        Line::from(vec![
            Span::styled(marker, Style::default().fg(BRAND_SOFT)),
            Span::styled(format!("{label:<10}"), Style::default().fg(MUTED)),
            Span::styled(format!(" {value} "), val_style),
        ])
    };

    let mut lines = vec![
        Line::from(""),
        row(0, "Type", format!("‹ {transport_label} ›")),
        row(1, "Name", name.to_string()),
        row(2, target_label, target.to_string()),
    ];
    if is_http {
        let masked = "•".repeat(auth_token.chars().count().min(24));
        lines.push(row(3, "Token", masked));
    }

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(CODE_BG))
        .border_style(Style::default().fg(BRAND_SOFT))
        .title(Span::styled(
            " New Server ",
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(Paragraph::new(lines).block(block), rect);
}

fn draw_device_login_overlay(
    f: &mut Frame,
    transcript_area: Rect,
    verification_uri: &str,
    user_code: &str,
) {
    let height = 7u16.min(transcript_area.height);
    let width = transcript_area.width.min(62);
    let rect = Rect {
        x: transcript_area.x.saturating_add(1),
        y: transcript_area
            .y
            .saturating_add(transcript_area.height.saturating_sub(height)),
        width,
        height,
    };
    f.render_widget(Clear, rect);

    let full_link = format!("{verification_uri}?code={user_code}");
    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("  "),
            Span::styled(
                full_link,
                Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Code   ", Style::default().fg(MUTED)),
            Span::styled(
                format!(" {user_code} "),
                Style::default()
                    .fg(Color::White)
                    .bg(BRAND)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
    ];

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(CODE_BG))
        .border_style(Style::default().fg(BRAND_SOFT))
        .title(Span::styled(
            " Sign in ",
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(Paragraph::new(lines).block(block), rect);
}

fn draw_rename_chat_overlay(f: &mut Frame, transcript_area: Rect, current_title: &str) {
    let height = 5u16.min(transcript_area.height);
    let width = transcript_area.width.min(64);
    let rect = Rect {
        x: transcript_area.x.saturating_add(1),
        y: transcript_area
            .y
            .saturating_add(transcript_area.height.saturating_sub(height)),
        width,
        height,
    };
    f.render_widget(Clear, rect);

    let max_vis = width.saturating_sub(16) as usize;
    let count = current_title.chars().count();
    let display = if count > max_vis && max_vis > 4 {
        let tail: String = current_title.chars().skip(count - (max_vis - 1)).collect();
        format!("…{tail}")
    } else {
        current_title.to_string()
    };

    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled(" › ", Style::default().fg(BRAND_SOFT)),
            Span::styled("Title    ", Style::default().fg(MUTED)),
            Span::styled(
                format!(" {display} "),
                Style::default().fg(Color::White).bg(BRAND),
            ),
        ]),
    ];

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(CODE_BG))
        .border_style(Style::default().fg(BRAND_SOFT))
        .title(Span::styled(
            " Rename Conversation ",
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(Paragraph::new(lines).block(block), rect);
}

#[allow(clippy::too_many_arguments)]
fn draw_agent_edit_overlay(
    f: &mut Frame,
    transcript_area: Rect,
    title: &str,
    field: usize,
    name: &str,
    description: &str,
    model_label: &str,
    custom_prompt: bool,
    temperature: &str,
    top_p: &str,
    instructions: &str,
) {
    let height = 11u16.min(transcript_area.height);
    let width = transcript_area.width.min(72);
    let rect = Rect {
        x: transcript_area.x.saturating_add(1),
        y: transcript_area
            .y
            .saturating_add(transcript_area.height.saturating_sub(height)),
        width,
        height,
    };
    f.render_widget(Clear, rect);

    let row = |idx: usize, label: &str, val: &str, placeholder: &str| {
        let active = idx == field;
        let marker = if active { " › " } else { "   " };
        let val_style = if active {
            Style::default().fg(Color::White).bg(BRAND)
        } else if val.is_empty() {
            Style::default().fg(DIM)
        } else {
            Style::default().fg(TEXT)
        };
        let display = if val.is_empty() && !active {
            placeholder.to_string()
        } else {
            let max_vis = width.saturating_sub(22) as usize;
            let count = val.chars().count();
            if count > max_vis && max_vis > 4 {
                let tail: String = val.chars().skip(count - (max_vis - 1)).collect();
                format!("…{tail}")
            } else {
                val.to_string()
            }
        };
        Line::from(vec![
            Span::styled(marker, Style::default().fg(BRAND_SOFT)),
            Span::styled(format!("{label:<13}"), Style::default().fg(MUTED)),
            Span::styled(format!(" {display} "), val_style),
        ])
    };

    let prompt_mode_label = if custom_prompt {
        "‹ Replace ›"
    } else {
        "‹ Extend ›"
    };

    let lines = vec![
        Line::from(""),
        row(0, "Name", name, ""),
        row(1, "Summary", description, ""),
        row(2, "Model", &format!("‹ {model_label} ›"), ""),
        row(3, "Prompt mode", prompt_mode_label, ""),
        row(4, "Temperature", temperature, "Auto"),
        row(5, "Top-P", top_p, "Auto"),
        row(6, "Prompt", instructions, ""),
    ];
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(CODE_BG))
        .border_style(Style::default().fg(BRAND_SOFT))
        .title(Span::styled(
            title,
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(Paragraph::new(lines).block(block), rect);
}

#[allow(clippy::too_many_arguments)]
fn draw_settings_overlay(
    f: &mut Frame,
    transcript_area: Rect,
    field: usize,
    model_label: &str,
    effort_label: &str,
    is_plan: bool,
    auto_compact_pct: usize,
    git_co_author: bool,
    expand_tools: bool,
    expand_reasoning: bool,
) {
    let height = 11u16.min(transcript_area.height);
    let width = transcript_area.width.min(68);
    let rect = Rect {
        x: transcript_area.x.saturating_add(1),
        y: transcript_area
            .y
            .saturating_add(transcript_area.height.saturating_sub(height)),
        width,
        height,
    };
    f.render_widget(Clear, rect);

    let row = |idx: usize, label: &str, val: String| {
        let active = idx == field;
        let marker = if active { " › " } else { "   " };
        let val_style = if active {
            Style::default().fg(Color::White).bg(BRAND)
        } else {
            Style::default().fg(TEXT)
        };
        Line::from(vec![
            Span::styled(marker, Style::default().fg(BRAND_SOFT)),
            Span::styled(format!("{label:<16}"), Style::default().fg(MUTED)),
            Span::styled(format!(" ‹ {val} › "), val_style),
        ])
    };

    let lines = vec![
        Line::from(""),
        row(0, "Model", model_label.to_string()),
        row(1, "Reasoning", effort_label.to_string()),
        row(2, "Mode", if is_plan { "Plan".into() } else { "Code".into() }),
        row(3, "Auto-summarize", format!("{auto_compact_pct}%")),
        row(4, "Git co-author", if git_co_author { "On".into() } else { "Off".into() }),
        row(5, "Tool output", if expand_tools { "Shown".into() } else { "Hidden".into() }),
        row(6, "Thinking", if expand_reasoning { "Shown".into() } else { "Hidden".into() }),
    ];

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(CODE_BG))
        .border_style(Style::default().fg(BRAND_SOFT))
        .title(Span::styled(
            " Settings ",
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(Paragraph::new(lines).block(block), rect);
}

fn draw_two_field_form(
    f: &mut Frame,
    transcript_area: Rect,
    title: &str,
    field: usize,
    f0: (&str, &str, &str),
    f1: (&str, &str, &str),
) {
    let height = 6u16.min(transcript_area.height);
    let width = transcript_area.width.min(68);
    let rect = Rect {
        x: transcript_area.x.saturating_add(1),
        y: transcript_area
            .y
            .saturating_add(transcript_area.height.saturating_sub(height)),
        width,
        height,
    };
    f.render_widget(Clear, rect);

    let row = |idx: usize, label: &str, val: &str, placeholder: &str| {
        let active = idx == field;
        let marker = if active { " › " } else { "   " };
        let val_style = if active {
            Style::default().fg(Color::White).bg(BRAND)
        } else if val.is_empty() {
            Style::default().fg(DIM)
        } else {
            Style::default().fg(TEXT)
        };
        let display = if val.is_empty() && !active {
            placeholder.to_string()
        } else {
            let max_vis = width.saturating_sub(18) as usize;
            let count = val.chars().count();
            if count > max_vis && max_vis > 4 {
                let tail: String = val.chars().skip(count - (max_vis - 1)).collect();
                format!("…{tail}")
            } else {
                val.to_string()
            }
        };
        Line::from(vec![
            Span::styled(marker, Style::default().fg(BRAND_SOFT)),
            Span::styled(format!("{label:<11}"), Style::default().fg(MUTED)),
            Span::styled(format!(" {display} "), val_style),
        ])
    };

    let lines = vec![
        Line::from(""),
        row(0, f0.0, f0.1, f0.2),
        row(1, f1.0, f1.1, f1.2),
    ];
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(CODE_BG))
        .border_style(Style::default().fg(BRAND_SOFT))
        .title(Span::styled(
            title,
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(Paragraph::new(lines).block(block), rect);
}

fn draw_three_field_form(
    f: &mut Frame,
    transcript_area: Rect,
    title: &str,
    field: usize,
    f0: (&str, &str),
    f1: (&str, &str),
    f2: (&str, &str),
) {
    let height = 7u16.min(transcript_area.height);
    let width = transcript_area.width.min(68);
    let rect = Rect {
        x: transcript_area.x.saturating_add(1),
        y: transcript_area
            .y
            .saturating_add(transcript_area.height.saturating_sub(height)),
        width,
        height,
    };
    f.render_widget(Clear, rect);

    let row = |idx: usize, label: &str, val: &str| {
        let active = idx == field;
        let marker = if active { " › " } else { "   " };
        let val_style = if active {
            Style::default().fg(Color::White).bg(BRAND)
        } else {
            Style::default().fg(TEXT)
        };
        Line::from(vec![
            Span::styled(marker, Style::default().fg(BRAND_SOFT)),
            Span::styled(format!("{label:<9}"), Style::default().fg(MUTED)),
            Span::styled(format!(" {val} "), val_style),
        ])
    };

    let lines = vec![
        Line::from(""),
        row(0, f0.0, f0.1),
        row(1, f1.0, f1.1),
        row(2, f2.0, f2.1),
    ];
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(CODE_BG))
        .border_style(Style::default().fg(BRAND_SOFT))
        .title(Span::styled(
            title,
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(Paragraph::new(lines).block(block), rect);
}

#[allow(clippy::too_many_arguments)]
fn draw_playbook_schedule_overlay(
    f: &mut Frame,
    transcript_area: Rect,
    playbook_name: &str,
    preset_idx: usize,
    field: usize,
    cron: &str,
    mode_idx: usize,
    script: &str,
    enabled: bool,
) {
    let height = 9u16.min(transcript_area.height);
    let width = transcript_area.width.min(68);
    let rect = Rect {
        x: transcript_area.x.saturating_add(1),
        y: transcript_area
            .y
            .saturating_add(transcript_area.height.saturating_sub(height)),
        width,
        height,
    };
    f.render_widget(Clear, rect);

    let (preset_label, _) = SCHEDULE_PRESETS[preset_idx % SCHEDULE_PRESETS.len()];
    let mode_label = SCHEDULE_MODES[mode_idx % SCHEDULE_MODES.len()];
    let next_preview = match next_cron_preview(cron) {
        Some(t) => Span::styled(format!("  {t}"), Style::default().fg(OK)),
        None => Span::styled("  invalid", Style::default().fg(ERR)),
    };

    let row = |idx: usize, label: &str, value: String, extra: Option<Span<'static>>| {
        let active = idx == field;
        let marker = if active { " › " } else { "   " };
        let val_style = if active {
            Style::default().fg(Color::White).bg(BRAND)
        } else {
            Style::default().fg(TEXT)
        };
        let mut spans = vec![
            Span::styled(marker, Style::default().fg(BRAND_SOFT)),
            Span::styled(format!("{label:<10}"), Style::default().fg(MUTED)),
            Span::styled(format!(" {value} "), val_style),
        ];
        if let Some(ex) = extra {
            spans.push(ex);
        }
        Line::from(spans)
    };

    let lines = vec![
        Line::from(""),
        row(0, "Repeat", format!("‹ {preset_label} ›"), None),
        row(1, "Schedule", cron.to_string(), Some(next_preview)),
        row(2, "Mode", format!("‹ {mode_label} ›"), None),
        row(3, "Script", script.to_string(), None),
        row(
            4,
            "Active",
            if enabled { "‹ On ›".to_string() } else { "‹ Off ›".to_string() },
            None,
        ),
    ];

    let title = format!(" {playbook_name} ");
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(CODE_BG))
        .border_style(Style::default().fg(BRAND_SOFT))
        .title(Span::styled(
            title,
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(Paragraph::new(lines).block(block), rect);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_never_overflows_or_orphans_column_zero() {
        let sample = "\
### Installed and verified working
- Python 3.14.4 — full stdlib verified (`sqlite3`, `http.server`, `json`, `csv`, `asyncio`, `unittest`, `zipfile`, `tomllib`, …). No pip, so no third-party packages unless I vendor them by hand.

I can also write frontend HTML/CSS/JS files — but with no Node toolchain I can't build, bundle, typecheck, or npm-install anything. Plain static pages open fine; a React/Vite project would be authored blind. Same story for Go/Rust/Java: I can write and review the code, but I can't compile or test it here, so I'd be shipping unverified.

Two honest caveats: I don't install system packages on my own initiative, and network is up, so if you want Node/Rust/pip-based tooling I can tell you the exact install commands for you to run — just say the word.

| Runtime | Status | Notes |
| --- | --- | --- |
| `python3` | Ready | Full stdlib verified including `sqlite3` |
| `node` / `cargo` | Missing | Installable on request |

```rust
fn main() {
    println!(\"hello from a very long rust line that exceeds narrow split panes easily without overflowing\");
}
```
";

        for width in [60usize, 80, 99, 100, 104] {
            let mut out = Vec::new();
            render_markdown_lines(sample, width, &mut out);
            assert!(!out.is_empty());
            for (idx, line) in out.iter().enumerate() {
                assert!(
                    line.width() <= width,
                    "width={width} line #{idx} exceeded max width ({} > {width}): {line:?}",
                    line.width()
                );
                if line.width() > 0 {
                    let first_span = line.spans.first().map(|s| s.content.as_ref()).unwrap_or("");
                    assert!(
                        first_span.starts_with("  "),
                        "width={width} line #{idx} lost left margin indent: {line:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn standalone_bold_lines_promote_to_section_headings() {
        assert_eq!(
            parse_standalone_bold_heading("**Code & files**"),
            Some("Code & files")
        );
        assert_eq!(
            parse_standalone_bold_heading("**Memory & automation:**"),
            Some("Memory & automation")
        );
        assert_eq!(
            parse_standalone_bold_heading("**Read, write** and **patch**"),
            None
        );
        assert_eq!(
            parse_standalone_bold_heading("**Note:** inline text follows"),
            None
        );
    }

    #[test]
    fn wrap_composer_input_tracks_caret_from_empty_through_long_wrapped_lines() {
        // Empty input: caret sits at (0, 0) so the steady bar cursor shows on startup.
        let (lines, row, col) = wrap_composer_input("", 0, 20);
        assert_eq!(lines, vec![""]);
        assert_eq!((row, col), (0, 0));

        // Long single-line input without '\n' wraps into multiple visual rows and keeps caret at end.
        let long = "a".repeat(55);
        let (lines, row, col) = wrap_composer_input(&long, 55, 20);
        assert_eq!(lines.len(), 3);
        assert_eq!((row, col), (2, 15));

        // Exact width boundary wraps caret onto the start of the next visual row.
        let exact = "b".repeat(20);
        let (lines, row, col) = wrap_composer_input(&exact, 20, 20);
        assert_eq!(lines.len(), 2);
        assert_eq!((row, col), (1, 0));

        // Mid-string cursor and explicit newlines map to the right visual row/col.
        let multi = "hello world\nsecond line here";
        let (lines, row, col) = wrap_composer_input(multi, 14, 10);
        // "hello worl" (0..10), "d" (10..11), '\n', "second lin" (12..22), "e here"
        // char 14 is 'c' -> row 2, col 2
        assert_eq!(lines.len(), 4);
        assert_eq!((row, col), (2, 2));
    }
}
