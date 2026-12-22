use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use super::{App, Overlay, TranscriptItem, PROVIDER_PRESETS};

// Calm, low-fatigue Ajelix terminal palette.
const BRAND: Color = Color::Rgb(110, 24, 245);
const BRAND_SOFT: Color = Color::Rgb(167, 139, 250);
const MUTED: Color = Color::Rgb(128, 136, 150);
const DIM: Color = Color::Rgb(86, 92, 106);
const HAIRLINE: Color = Color::Rgb(54, 60, 72);
const OK: Color = Color::Rgb(52, 211, 153);
const WARN: Color = Color::Rgb(245, 158, 11);
const ERR: Color = Color::Rgb(248, 113, 113);
const CODE_BG: Color = Color::Rgb(28, 32, 40);
const USER_BG: Color = Color::Rgb(32, 30, 44);

const PULSE: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const MAX_CONTENT_WIDTH: u16 = 98;

pub fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    let col = centered_column(area, MAX_CONTENT_WIDTH);

    let dock_height = if let Some(q) = &app.pending_question {
        (q.options.len().clamp(1, 6) as u16) + 3
    } else if app.pending_approval.is_some() {
        3
    } else {
        0
    };
    let input_lines = app.input.lines().count().max(1).min(5) as u16;
    let composer_height = input_lines + 2;

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),               // 0: slim top bar
            Constraint::Min(4),                  // 1: calm scrollable transcript
            Constraint::Length(dock_height),     // 2: approval or question dock
            Constraint::Length(composer_height), // 3: hairline composer
            Constraint::Length(1),               // 4: quiet bottom status bar
        ])
        .split(col);

    draw_header(f, app, chunks[0]);
    draw_transcript(f, app, chunks[1]);
    if dock_height > 0 {
        if app.pending_question.is_some() {
            draw_question(f, app, chunks[2]);
        } else {
            draw_approval(f, app, chunks[2]);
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

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(36)])
        .split(area);

    let mut left = vec![
        Span::styled("◆ ", Style::default().fg(BRAND).add_modifier(Modifier::BOLD)),
        Span::styled("ajelix", Style::default().add_modifier(Modifier::BOLD)),
        Span::styled("  ", Style::default()),
        Span::styled(app.project.name.clone(), Style::default().fg(MUTED)),
    ];
    if let Some(branch) = &app.git_branch {
        left.push(Span::styled(" · ", Style::default().fg(DIM)));
        left.push(Span::styled(branch.clone(), Style::default().fg(BRAND_SOFT)));
    }
    if let Some(ver) = &app.update_available {
        left.push(Span::styled("  ", Style::default()));
        left.push(Span::styled(
            format!("↑ v{ver}"),
            Style::default().fg(WARN).add_modifier(Modifier::BOLD),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(left)), cols[0]);

    let right = Line::from(vec![
        Span::styled(app.active_agent_name.clone(), Style::default().fg(DIM)),
        Span::styled(" · ", Style::default().fg(DIM)),
        Span::styled(app.active_model_label(), Style::default().fg(MUTED)),
    ]);
    f.render_widget(Paragraph::new(right).alignment(Alignment::Right), cols[1]);
}

fn draw_transcript(f: &mut Frame, app: &App, area: Rect) {
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(HAIRLINE));
    let inner = block.inner(area);
    f.render_widget(block, area);

    if app.items.is_empty() {
        draw_welcome(f, app, inner);
        return;
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    let pulse = PULSE[app.spinner_tick % PULSE.len()];

    for item in &app.items {
        match item {
            TranscriptItem::User { text } => {
                lines.push(Line::from(""));
                for (idx, line) in text.lines().enumerate() {
                    let prefix = if idx == 0 { " › " } else { "   " };
                    lines.push(Line::from(vec![
                        Span::styled(
                            prefix,
                            Style::default()
                                .fg(BRAND_SOFT)
                                .bg(USER_BG)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("{line} "),
                            Style::default().bg(USER_BG).add_modifier(Modifier::BOLD),
                        ),
                    ]));
                }
                lines.push(Line::from(""));
            }
            TranscriptItem::Assistant { reasoning, content } => {
                if !reasoning.is_empty() {
                    if app.expand_reasoning {
                        let header = if content.is_empty() && app.is_running {
                            format!("  {pulse} reasoning (Ctrl+T to collapse)")
                        } else {
                            format!(
                                "  ◇ reasoning · {} chars (Ctrl+T to collapse)",
                                reasoning.chars().count()
                            )
                        };
                        lines.push(Line::from(Span::styled(
                            header,
                            Style::default().fg(DIM).add_modifier(Modifier::ITALIC),
                        )));
                        for r_line in reasoning.lines() {
                            lines.push(Line::from(Span::styled(
                                format!("    │ {r_line}"),
                                Style::default().fg(DIM).add_modifier(Modifier::ITALIC),
                            )));
                        }
                        if !content.is_empty() {
                            lines.push(Line::from(""));
                        }
                    } else {
                        let preview = reasoning
                            .lines()
                            .rev()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("")
                            .trim();
                        let label = if content.is_empty() && app.is_running {
                            let short: String = preview.chars().take(68).collect();
                            format!("  {pulse} {short}")
                        } else {
                            format!(
                                "  ◇ reasoned · {} chars (Ctrl+T)",
                                reasoning.chars().count()
                            )
                        };
                        lines.push(Line::from(Span::styled(
                            label,
                            Style::default().fg(DIM).add_modifier(Modifier::ITALIC),
                        )));
                    }
                }
                if !content.is_empty() {
                    render_markdown_lines(content, &mut lines);
                    lines.push(Line::from(""));
                }
            }
            TranscriptItem::Tool {
                name,
                summary,
                output,
                added,
                removed,
                running,
                is_error,
                ..
            } => {
                let (glyph, color) = if *running {
                    (pulse, BRAND_SOFT)
                } else if *is_error {
                    ("✗", ERR)
                } else {
                    ("✓", OK)
                };
                let mut spans = vec![
                    Span::raw("  "),
                    Span::styled(glyph, Style::default().fg(color)),
                    Span::raw(" "),
                    Span::styled(name.clone(), Style::default().fg(MUTED)),
                ];
                if !summary.is_empty() {
                    spans.push(Span::styled(
                        format!("  {summary}"),
                        Style::default().fg(DIM),
                    ));
                }
                if let Some(a) = added {
                    if *a > 0 {
                        spans.push(Span::styled(format!("  +{a}"), Style::default().fg(OK)));
                    }
                }
                if let Some(r) = removed {
                    if *r > 0 {
                        spans.push(Span::styled(format!(" -{r}"), Style::default().fg(ERR)));
                    }
                }
                lines.push(Line::from(spans));

                if app.expand_tools && !output.is_empty() {
                    for out_line in output.lines().take(18) {
                        let style = if out_line.starts_with('+') && !out_line.starts_with("+++") {
                            Style::default().fg(OK)
                        } else if out_line.starts_with('-') && !out_line.starts_with("---") {
                            Style::default().fg(ERR)
                        } else if out_line.starts_with("@@") {
                            Style::default().fg(BRAND_SOFT)
                        } else {
                            Style::default().fg(DIM)
                        };
                        lines.push(Line::from(vec![
                            Span::styled("    │ ", Style::default().fg(DIM)),
                            Span::styled(out_line.to_string(), style),
                        ]));
                    }
                    let total = output.lines().count();
                    if total > 18 {
                        lines.push(Line::from(Span::styled(
                            format!("    │ … {} more lines", total - 18),
                            Style::default().fg(DIM),
                        )));
                    }
                }
            }
            TranscriptItem::System { text, is_error } => {
                let color = if *is_error { ERR } else { MUTED };
                let prefix = if *is_error { "  ! " } else { "  · " };
                lines.push(Line::from(Span::styled(
                    format!("{prefix}{text}"),
                    Style::default().fg(color),
                )));
                lines.push(Line::from(""));
            }
        }
    }

    if app.is_running && app.pending_approval.is_none() && app.pending_question.is_none() {
        let elapsed = app
            .run_started_at
            .map(|t| format!(" {:.1}s", t.elapsed().as_secs_f32()))
            .unwrap_or_default();
        lines.push(Line::from(vec![
            Span::styled(format!("  {pulse} "), Style::default().fg(BRAND_SOFT)),
            Span::styled(format!("working{elapsed}"), Style::default().fg(DIM)),
        ]));
    }

    let width = inner.width.max(1) as usize;
    let total_rows: usize = lines
        .iter()
        .map(|l| {
            let len = l.width();
            if len == 0 { 1 } else { len.div_ceil(width) }
        })
        .sum();
    let visible = inner.height as usize;
    let max_scroll = total_rows.saturating_sub(visible) as u16;
    let scroll_y = max_scroll.saturating_sub(app.scroll_from_bottom.min(max_scroll));

    let para = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll_y, 0));
    f.render_widget(para, inner);
}

fn draw_welcome(f: &mut Frame, app: &App, inner: Rect) {
    let top_pad = inner.height.saturating_sub(7) / 3;
    let mut lines = Vec::new();
    for _ in 0..top_pad {
        lines.push(Line::from(""));
    }
    lines.push(Line::from(vec![
        Span::styled("  ◆ ", Style::default().fg(BRAND).add_modifier(Modifier::BOLD)),
        Span::styled("AjelixCode", Style::default().add_modifier(Modifier::BOLD)),
        Span::styled(
            format!("  v{}", env!("CARGO_PKG_VERSION")),
            Style::default().fg(DIM),
        ),
    ]));
    lines.push(Line::from(Span::styled(
        format!("    {}", app.project.path),
        Style::default().fg(DIM),
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("    @file", Style::default().fg(BRAND_SOFT)),
        Span::styled(" reference file   ", Style::default().fg(DIM)),
        Span::styled("/model", Style::default().fg(BRAND_SOFT)),
        Span::styled(" switch model   ", Style::default().fg(DIM)),
        Span::styled("/resume", Style::default().fg(BRAND_SOFT)),
        Span::styled(" continue   ", Style::default().fg(DIM)),
        Span::styled("Shift+Tab", Style::default().fg(BRAND_SOFT)),
        Span::styled(" code / plan", Style::default().fg(DIM)),
    ]));

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_markdown_lines(text: &str, out: &mut Vec<Line<'static>>) {
    let mut in_code = false;
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            let lang = trimmed.trim_start_matches('`').trim();
            if in_code {
                out.push(Line::from(Span::styled(
                    if lang.is_empty() {
                        "  ┌──".to_string()
                    } else {
                        format!("  ┌── {lang}")
                    },
                    Style::default().fg(DIM),
                )));
            } else {
                out.push(Line::from(Span::styled(
                    "  └──",
                    Style::default().fg(DIM),
                )));
            }
            continue;
        }
        if in_code {
            out.push(Line::from(vec![
                Span::styled("  │ ", Style::default().fg(DIM)),
                Span::styled(raw.to_string(), Style::default().bg(CODE_BG)),
            ]));
        } else if let Some(h) = trimmed.strip_prefix("### ") {
            out.push(Line::from(Span::styled(
                format!("  {h}"),
                Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
            )));
        } else if let Some(h) = trimmed.strip_prefix("## ") {
            out.push(Line::from(Span::styled(
                format!("  {h}"),
                Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
            )));
        } else if let Some(h) = trimmed.strip_prefix("# ") {
            out.push(Line::from(Span::styled(
                format!("  {h}"),
                Style::default().add_modifier(Modifier::BOLD),
            )));
        } else if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            let mut spans = vec![Span::styled("  • ", Style::default().fg(BRAND_SOFT))];
            spans.extend(parse_inline_spans_no_indent(item));
            out.push(Line::from(spans));
        } else {
            let mut spans = vec![Span::raw("  ")];
            spans.extend(parse_inline_spans_no_indent(raw));
            out.push(Line::from(spans));
        }
    }
}

fn parse_inline_spans_no_indent(line: &str) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '`' {
            if !buf.is_empty() {
                spans.push(Span::raw(std::mem::take(&mut buf)));
            }
            let mut code = String::new();
            for next in chars.by_ref() {
                if next == '`' {
                    break;
                }
                code.push(next);
            }
            spans.push(Span::styled(
                format!(" {code} "),
                Style::default().fg(BRAND_SOFT).bg(CODE_BG),
            ));
        } else if c == '*' && chars.peek() == Some(&'*') {
            chars.next();
            if !buf.is_empty() {
                spans.push(Span::raw(std::mem::take(&mut buf)));
            }
            let mut bold = String::new();
            while let Some(next) = chars.next() {
                if next == '*' && chars.peek() == Some(&'*') {
                    chars.next();
                    break;
                }
                bold.push(next);
            }
            spans.push(Span::styled(
                bold,
                Style::default().add_modifier(Modifier::BOLD),
            ));
        } else {
            buf.push(c);
        }
    }
    if !buf.is_empty() {
        spans.push(Span::raw(buf));
    }
    spans
}

fn draw_question(f: &mut Frame, app: &App, area: Rect) {
    let Some(q) = &app.pending_question else {
        return;
    };
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(BRAND_SOFT));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let mut lines = vec![Line::from(vec![
        Span::styled("  ? ", Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD)),
        Span::styled(q.prompt.clone(), Style::default().add_modifier(Modifier::BOLD)),
    ])];
    for (i, opt) in q.options.iter().take(6).enumerate() {
        let is_sel = i == q.selected;
        let marker = if is_sel { "  ▸ " } else { "    " };
        let label_style = if is_sel {
            Style::default()
                .fg(Color::White)
                .bg(BRAND)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let mut row = vec![
            Span::styled(marker, Style::default().fg(BRAND_SOFT)),
            Span::styled(format!(" {} ", opt.label), label_style),
        ];
        if !opt.description.is_empty() {
            row.push(Span::styled(
                format!("  {}", opt.description),
                Style::default().fg(DIM),
            ));
        }
        lines.push(Line::from(row));
    }
    lines.push(Line::from(Span::styled(
        "    ↑/↓ choose · Enter submit · Esc cancel",
        Style::default().fg(DIM),
    )));
    f.render_widget(Paragraph::new(lines), inner);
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
            Span::styled("  ● ", Style::default().fg(WARN)),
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
    let line_color = if app.is_running { HAIRLINE } else { BRAND };
    let block = Block::default()
        .borders(Borders::TOP | Borders::BOTTOM)
        .border_style(Style::default().fg(line_color));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let prompt_col = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(3), Constraint::Min(1)])
        .split(inner);

    let chevron = if app.is_running { " ↳ " } else { " › " };
    let chevron_color = if app.is_running { MUTED } else { BRAND_SOFT };
    f.render_widget(
        Paragraph::new(Span::styled(
            chevron,
            Style::default().fg(chevron_color).add_modifier(Modifier::BOLD),
        )),
        prompt_col[0],
    );

    if app.input.is_empty() {
        let placeholder = if app.is_running {
            "Type to steer mid-run, or press Esc to stop"
        } else {
            "Ask anything, @file to reference, or / for commands"
        };
        f.render_widget(
            Paragraph::new(Span::styled(placeholder, Style::default().fg(DIM))),
            prompt_col[1],
        );
    } else {
        f.render_widget(
            Paragraph::new(app.input.as_str()).wrap(Wrap { trim: false }),
            prompt_col[1],
        );
    }

    // Show steady hardware cursor whenever composer is interactive (including typing a steer!).
    let composer_interactive = app.pending_approval.is_none()
        && app.pending_question.is_none()
        && (!app.is_running || !app.input.is_empty())
        && matches!(
            app.overlay,
            Overlay::None | Overlay::SlashCommands { .. } | Overlay::FilePicker { .. }
        );
    if composer_interactive {
        let before: String = app.input.chars().take(app.cursor).collect();
        let row = before.matches('\n').count() as u16;
        let col = before
            .rsplit('\n')
            .next()
            .map(|l| l.chars().count())
            .unwrap_or(0) as u16;
        let cx = prompt_col[1]
            .x
            .saturating_add(col)
            .min(prompt_col[1].x + prompt_col[1].width.saturating_sub(1));
        let cy = prompt_col[1]
            .y
            .saturating_add(row)
            .min(prompt_col[1].y + prompt_col[1].height.saturating_sub(1));
        f.set_cursor_position((cx, cy));
    }
}

fn draw_status_bar(f: &mut Frame, app: &App, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(44)])
        .split(area);

    let mode_color = if app.mode == "plan" { WARN } else { BRAND_SOFT };
    let mut left = vec![Span::styled(
        format!(" {} ", app.mode),
        Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
    )];

    if let Some(pct) = app.context_pct() {
        let ctx_color = if pct >= 90 {
            ERR
        } else if pct >= 70 {
            WARN
        } else {
            DIM
        };
        left.push(Span::styled("· ", Style::default().fg(DIM)));
        left.push(Span::styled(format!("ctx {pct}%"), Style::default().fg(ctx_color)));
    }

    if !app.billing_badge.is_empty() {
        left.push(Span::styled("  ·  ", Style::default().fg(DIM)));
        left.push(Span::styled(app.billing_badge.clone(), Style::default().fg(MUTED)));
    } else if !app.account_label.is_empty() {
        left.push(Span::styled("  ·  ", Style::default().fg(DIM)));
        left.push(Span::styled(app.account_label.clone(), Style::default().fg(DIM)));
    }

    if let Some(notice) = &app.status_notice {
        left.push(Span::styled("  ·  ", Style::default().fg(DIM)));
        left.push(Span::styled(notice.clone(), Style::default().fg(BRAND_SOFT)));
    }
    f.render_widget(Paragraph::new(Line::from(left)), cols[0]);

    let hint = if app.is_running {
        "Esc stop · Ctrl+T reasoning · Ctrl+O tools"
    } else {
        "Shift+Tab mode · / commands · Ctrl+C quit"
    };
    f.render_widget(
        Paragraph::new(Span::styled(hint, Style::default().fg(DIM))).alignment(Alignment::Right),
        cols[1],
    );
}

fn draw_overlay(f: &mut Frame, app: &App, transcript_area: Rect) {
    let (title, rows, selected): (&str, Vec<(String, String)>, usize) = match &app.overlay {
        Overlay::SlashCommands { selected } => (
            " Commands ",
            app.filtered_slash_commands()
                .into_iter()
                .map(|(c, d)| (c.to_string(), d.to_string()))
                .collect(),
            *selected,
        ),
        Overlay::FilePicker {
            at_char_idx,
            selected,
        } => (
            " Files (@) ",
            app.filtered_workspace_files(*at_char_idx)
                .into_iter()
                .map(|p| (p, String::new()))
                .collect(),
            *selected,
        ),
        Overlay::ModelPicker { selected } => (
            " Model ",
            app.models
                .iter()
                .map(|m| {
                    let label = m.name.clone().unwrap_or_else(|| m.id.clone());
                    (label, m.id.clone())
                })
                .collect(),
            *selected,
        ),
        Overlay::AgentPicker { selected } => {
            let mut list = vec![("General".to_string(), "Default agent".to_string())];
            for a in &app.agents {
                list.push((a.name.clone(), a.description.clone()));
            }
            (" Agent ", list, *selected)
        }
        Overlay::ProviderManager { selected } => {
            let mut list = vec![(
                "+ Add provider…".to_string(),
                "Ollama, LM Studio, vLLM, Custom".to_string(),
            )];
            for p in &app.providers {
                let st = if p.enabled { "on" } else { "off" };
                list.push((
                    p.name.clone(),
                    format!("{} · {} [{}]", p.preset, p.base_url, st),
                ));
            }
            (
                " Providers  (Enter toggle · t test · d remove · Esc close) ",
                list,
                *selected,
            )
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
        Overlay::PlaybooksPicker { selected } => (
            " Playbooks  (Enter run · s toggle schedule · Esc close) ",
            app.playbooks
                .iter()
                .map(|p| {
                    let sched = p
                        .schedule
                        .as_ref()
                        .map(|s| format!(" [{} {}]", s.cron, if s.enabled { "on" } else { "off" }))
                        .unwrap_or_default();
                    (p.name.clone(), format!("{}{}", p.description, sched))
                })
                .collect(),
            *selected,
        ),
        Overlay::SkillsPicker { selected } => (
            " Skills  (Enter use · Space toggle · Esc close) ",
            app.skills
                .iter()
                .map(|s| {
                    let st = if s.enabled { "on" } else { "off" };
                    (s.name.clone(), format!("{} [{}]", s.description, st))
                })
                .collect(),
            *selected,
        ),
        Overlay::McpManager { selected } => {
            let mut list = vec![(
                "+ Add MCP server…".to_string(),
                "Streamable HTTP or Stdio command".to_string(),
            )];
            for m in &app.mcp_servers {
                let detail = match m.transport {
                    ajelix_desktop_lib::models::McpTransport::StreamableHttp => {
                        format!("http · {}", m.url.as_deref().unwrap_or(""))
                    }
                    ajelix_desktop_lib::models::McpTransport::Stdio => {
                        format!("stdio · {}", m.command.as_deref().unwrap_or(""))
                    }
                };
                list.push((m.name.clone(), detail));
            }
            (" MCP Servers  (Enter add · d remove · Esc close) ", list, *selected)
        }
        Overlay::McpAdd {
            is_http,
            field,
            name,
            target,
        } => {
            draw_mcp_add_overlay(f, transcript_area, *is_http, *field, name, target);
            return;
        }
        Overlay::PluginsManager { selected } => (
            " Plugins  (Enter/Space toggle · d uninstall · Esc close) ",
            app.plugins
                .iter()
                .map(|p| {
                    let st = if p.enabled { "on" } else { "off" };
                    (
                        p.name.clone(),
                        format!("v{} · {} skill(s) [{}]", p.version, p.skill_ids.len(), st),
                    )
                })
                .collect(),
            *selected,
        ),
        Overlay::DeviceLogin {
            verification_uri,
            user_code,
        } => {
            draw_device_login_overlay(f, transcript_area, verification_uri, user_code);
            return;
        }
        Overlay::Login {
            url,
            pasted,
            headless,
        } => {
            draw_login_overlay(f, transcript_area, url, pasted, *headless);
            return;
        }
        Overlay::ResumePicker { selected } => (
            " Resume ",
            app.recent_chats
                .iter()
                .map(|c| (c.topic.clone(), c.updated_at.chars().take(10).collect()))
                .collect(),
            *selected,
        ),
        Overlay::None => return,
    };

    let height = (rows.len().clamp(1, 10) as u16) + 2;
    let width = transcript_area.width.min(66);
    let rect = Rect {
        x: transcript_area.x.saturating_add(1),
        y: transcript_area
            .y
            .saturating_add(transcript_area.height.saturating_sub(height)),
        width,
        height: height.min(transcript_area.height),
    };

    f.render_widget(Clear, rect);
    let rows_empty = rows.is_empty();
    let items: Vec<ListItem> = if rows_empty {
        vec![ListItem::new(Span::styled("  (no matches)", Style::default().fg(DIM)))]
    } else {
        rows.into_iter()
            .enumerate()
            .map(|(i, (left, right))| {
                let is_sel = i == selected;
                let style = if is_sel {
                    Style::default()
                        .fg(Color::White)
                        .bg(BRAND)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                let right_style = if is_sel {
                    Style::default().fg(Color::White).bg(BRAND)
                } else {
                    Style::default().fg(DIM)
                };
                if right.is_empty() {
                    ListItem::new(Line::from(Span::styled(format!(" {left} "), style)))
                } else {
                    ListItem::new(Line::from(vec![
                        Span::styled(format!(" {left:<22} "), style),
                        Span::styled(right, right_style),
                    ]))
                }
            })
            .collect()
    };

    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(HAIRLINE))
            .title(Span::styled(
                title,
                Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
            )),
    );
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

    let (_, preset_label, _) = PROVIDER_PRESETS[preset_idx % PROVIDER_PRESETS.len()];
    let masked_key = if api_key.is_empty() {
        "(optional)".to_string()
    } else {
        "•".repeat(api_key.chars().count().min(24))
    };

    let row = |idx: usize, label: &str, value: String| {
        let active = idx == field;
        let marker = if active { " ▸ " } else { "   " };
        let val_style = if active {
            Style::default().fg(Color::White).bg(BRAND)
        } else {
            Style::default()
        };
        Line::from(vec![
            Span::styled(marker, Style::default().fg(BRAND_SOFT)),
            Span::styled(format!("{label:<10}"), Style::default().fg(MUTED)),
            Span::styled(format!(" {value} "), val_style),
        ])
    };

    let lines = vec![
        Line::from(""),
        row(0, "Preset", format!("◀ {preset_label} ▶")),
        row(1, "Name", name.to_string()),
        row(2, "Base URL", url.to_string()),
        row(3, "API Key", masked_key),
        Line::from(""),
        Line::from(Span::styled(
            "   ←/→ preset · Tab next field · Enter save · Esc back",
            Style::default().fg(DIM),
        )),
    ];

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BRAND))
        .title(Span::styled(
            " Add Provider ",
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
) {
    let height = 8u16.min(transcript_area.height);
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

    let transport_label = if is_http { "Streamable HTTP" } else { "Stdio command" };
    let target_label = if is_http { "URL" } else { "Command" };

    let row = |idx: usize, label: &str, value: String| {
        let active = idx == field;
        let marker = if active { " ▸ " } else { "   " };
        let val_style = if active {
            Style::default().fg(Color::White).bg(BRAND)
        } else {
            Style::default()
        };
        Line::from(vec![
            Span::styled(marker, Style::default().fg(BRAND_SOFT)),
            Span::styled(format!("{label:<10}"), Style::default().fg(MUTED)),
            Span::styled(format!(" {value} "), val_style),
        ])
    };

    let lines = vec![
        Line::from(""),
        row(0, "Type", format!("◀ {transport_label} ▶")),
        row(1, "Name", name.to_string()),
        row(2, target_label, target.to_string()),
        Line::from(""),
        Line::from(Span::styled(
            "   ←/→ type · Tab next field · Enter save · Esc back",
            Style::default().fg(DIM),
        )),
    ];

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BRAND))
        .title(Span::styled(
            " Add MCP Server ",
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(Paragraph::new(lines).block(block), rect);
}

fn draw_login_overlay(
    f: &mut Frame,
    transcript_area: Rect,
    url: &str,
    pasted: &str,
    headless: bool,
) {
    let height = 10u16.min(transcript_area.height);
    let width = transcript_area.width.min(78);
    let rect = Rect {
        x: transcript_area.x.saturating_add(1),
        y: transcript_area
            .y
            .saturating_add(transcript_area.height.saturating_sub(height)),
        width,
        height,
    };
    f.render_widget(Clear, rect);

    let intro = if headless {
        "SSH / headless session: open the URL below in your local browser,"
    } else {
        "Complete sign-in in your browser (or paste the redirected URL below):"
    };

    let pasted_display = if pasted.is_empty() {
        "paste http://127.0.0.1:45871/callback?code=... and press Enter".to_string()
    } else {
        let max_vis = width.saturating_sub(18) as usize;
        let count = pasted.chars().count();
        if count > max_vis && max_vis > 4 {
            let tail: String = pasted.chars().skip(count - (max_vis - 1)).collect();
            format!("…{tail}")
        } else {
            pasted.to_string()
        }
    };

    let pasted_style = if pasted.is_empty() {
        Style::default().fg(DIM)
    } else {
        Style::default().fg(Color::White).bg(BRAND)
    };

    let url_short = if url.chars().count() > (width.saturating_sub(6) as usize) {
        let take = width.saturating_sub(8) as usize;
        format!("{}…", url.chars().take(take).collect::<String>())
    } else {
        url.to_string()
    };

    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(format!("  {intro}"), Style::default().fg(MUTED))),
        Line::from(Span::styled(
            "  then paste the redirected http://127.0.0.1:45871/callback?... URL:",
            Style::default().fg(MUTED),
        )),
        Line::from(Span::styled(
            format!("  {url_short}"),
            Style::default().fg(BRAND_SOFT),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("  ▸ Callback: ", Style::default().fg(BRAND_SOFT)),
            Span::styled(format!(" {pasted_display} "), pasted_style),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "  Enter submit · Esc cancel · Tip: `ajelix login` prints full URL",
            Style::default().fg(DIM),
        )),
    ];

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BRAND))
        .title(Span::styled(
            " Sign in to Ajelix Cloud ",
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
    let height = 9u16.min(transcript_area.height);
    let width = transcript_area.width.min(66);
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
            Span::styled("  1. Open:  ", Style::default().fg(MUTED)),
            Span::styled(
                full_link,
                Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled("  2. Code:  ", Style::default().fg(MUTED)),
            Span::styled(
                format!(" {user_code} "),
                Style::default()
                    .fg(Color::White)
                    .bg(BRAND)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "  Waiting for approval in your browser…   (Esc to cancel)",
            Style::default().fg(DIM),
        )),
    ];

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BRAND))
        .title(Span::styled(
            " Sign in to Ajelix Cloud ",
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(Paragraph::new(lines).block(block), rect);
}
