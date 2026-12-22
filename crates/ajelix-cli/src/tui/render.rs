use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Scrollbar,
    ScrollbarOrientation, ScrollbarState, Wrap,
};
use ratatui::Frame;

use super::statue::{STATUE_H, STATUE_PIXELS, STATUE_W};
use super::{
    next_cron_preview, App, Overlay, TranscriptItem, PROVIDER_PRESETS, REASONING_EFFORTS,
    SCHEDULE_MODES, SCHEDULE_PRESETS,
};

// 1:1 with Ajelix Design System `.app-dark` (src/assets/tokens.css), WCAG AA/AAA verified.
const BRAND: Color = Color::Rgb(109, 40, 217); // --ws-primary (light) #6d28d9 — active selection fill with white text
const BRAND_TINT: Color = Color::Rgb(46, 16, 101); // --ws-primary-light #2e1065 — velvet violet pill fill
const BRAND_SOFT: Color = Color::Rgb(167, 139, 250); // --ws-primary (dark) #a78bfa — 7.1:1 AAA accent
const TEXT: Color = Color::Rgb(236, 236, 238); // --ws-ink #ececee — 15.6:1 AAA warm zinc prose
const MUTED: Color = Color::Rgb(154, 155, 164); // --ws-muted #9a9ba4 — 6.9:1 AA+ secondary
const DIM: Color = Color::Rgb(126, 131, 144); // --ws-faint lifted to 4.9:1 AA metadata & hints
const HAIRLINE: Color = Color::Rgb(56, 58, 66); // --ws-border zinc hairline
const OK: Color = Color::Rgb(52, 211, 153); // --ws-success #34d399 — 10.2:1 AAA
const WARN: Color = Color::Rgb(251, 191, 36); // amber 400 — 11.2:1 AAA
const ERR: Color = Color::Rgb(248, 113, 113); // --ws-error #f87171 — 7.6:1 AAA
const CODE_BG: Color = Color::Rgb(23, 24, 28); // --ws-surface #17181c
const USER_BG: Color = Color::Rgb(31, 32, 36); // --ws-surface-100 #1f2024

// Real Ajelix open-bottom apex logo mark with subtle Ajelix violet gradient.
const AJELIX_LOGO: &[(&str, Color)] = &[
    ("    ▄█▄    ", Color::Rgb(221, 214, 254)),
    ("   ▄█▀█▄   ", Color::Rgb(196, 181, 253)),
    ("  ▄█▀ ▀█▄  ", Color::Rgb(167, 139, 250)),
    (" ▄█▀ ▄▄▄█▄ ", Color::Rgb(139, 92, 246)),
    (" ▀▀  ▀▀▀▀▀ ", Color::Rgb(109, 40, 217)),
];

// Soft breathing wave (replaces harsh braille spinner for calm editorial presence).
const BREATHE: &[&str] = &["• · ·", "· • ·", "· · •", "· • ·"];
const MAX_CONTENT_WIDTH: u16 = 100;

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
            Constraint::Length(1),               // 0: clean 1-row top bar
            Constraint::Min(4),                  // 1: calm scrollable transcript
            Constraint::Length(dock_height),     // 2: approval or question dock
            Constraint::Length(composer_height), // 3: rounded composer frame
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
        .constraints([Constraint::Min(10), Constraint::Length(40)])
        .split(area);

    let mut left = vec![
        Span::styled("ajelix", Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD)),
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
        app.last_max_scroll.set(0);
        draw_welcome(f, app, inner);
        return;
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    let breathe = BREATHE[(app.spinner_tick / 3) % BREATHE.len()];
    let content_width = inner.width.max(24) as usize;
    let total_items = app.items.len();

    let is_tree_step = |it: &TranscriptItem| -> bool {
        match it {
            TranscriptItem::Tool { .. } => true,
            TranscriptItem::Assistant { reasoning, content } => {
                !reasoning.is_empty() && content.is_empty() && !app.expand_reasoning
            }
            _ => false,
        }
    };

    for (idx, item) in app.items.iter().enumerate() {
        let prev_step = idx > 0 && is_tree_step(&app.items[idx - 1]);
        let next_step = idx + 1 < total_items && is_tree_step(&app.items[idx + 1]);
        let tree_joint = match (prev_step, next_step) {
            (false, false) => "  ── ",
            (false, true) => "  ╭─ ",
            (true, true) => "  ├─ ",
            (true, false) => "  ╰─ ",
        };

        match item {
            TranscriptItem::User { text } => {
                lines.push(Line::from(""));
                let text_lines: Vec<&str> = text.lines().collect();
                let max_line_w = text_lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
                // Short user prompts sit in a warm right-aligned bubble (matching AjelixCode Desktop's UserRow);
                // long / multiline prompts align cleanly along the left rail for readability.
                if text_lines.len() == 1 && max_line_w + 8 < content_width {
                    let pad = content_width.saturating_sub(max_line_w + 5);
                    lines.push(Line::from(vec![
                        Span::raw(" ".repeat(pad)),
                        Span::styled("  ", Style::default().bg(USER_BG)),
                        Span::styled(
                            format!("{} ", text_lines[0]),
                            Style::default().fg(TEXT).bg(USER_BG),
                        ),
                        Span::styled("▐", Style::default().fg(BRAND_SOFT).bg(USER_BG)),
                    ]));
                } else {
                    for (l_idx, line) in text_lines.iter().enumerate() {
                        let prefix = if l_idx == 0 { " ▎ " } else { " │ " };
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
                                Style::default().fg(TEXT).bg(USER_BG),
                            ),
                        ]));
                    }
                }
                lines.push(Line::from(""));
            }
            TranscriptItem::Assistant { reasoning, content } => {
                if !reasoning.is_empty() {
                    if app.expand_reasoning {
                        let header = if content.is_empty() && app.is_running {
                            format!("  {breathe}  thinking (Ctrl+T to collapse)")
                        } else {
                            format!(
                                "  ◇ thought · {} chars (Ctrl+T to collapse)",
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
                    } else if content.is_empty() && app.is_running {
                        let preview = reasoning
                            .lines()
                            .rev()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("")
                            .trim();
                        let short: String = preview.chars().take(66).collect();
                        lines.push(Line::from(vec![
                            Span::styled(tree_joint, Style::default().fg(HAIRLINE)),
                            Span::styled("◇ ", Style::default().fg(BRAND_SOFT)),
                            Span::styled(short, Style::default().fg(DIM).add_modifier(Modifier::ITALIC)),
                        ]));
                    } else if content.is_empty() {
                        lines.push(Line::from(vec![
                            Span::styled(tree_joint, Style::default().fg(HAIRLINE)),
                            Span::styled(
                                "◇ thought (Ctrl+T)",
                                Style::default().fg(DIM).add_modifier(Modifier::ITALIC),
                            ),
                        ]));
                    } else {
                        lines.push(Line::from(Span::styled(
                            "  ◇ thought (Ctrl+T)",
                            Style::default().fg(DIM).add_modifier(Modifier::ITALIC),
                        )));
                    }
                }
                if !content.is_empty() {
                    if prev_step {
                        lines.push(Line::from(""));
                    }
                    render_markdown_lines(content, content_width, &mut lines);
                    lines.push(Line::from(""));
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
                    ("●", BRAND_SOFT)
                } else if *is_error {
                    ("✗", ERR)
                } else {
                    ("✓", OK)
                };
                let mut spans = vec![
                    Span::styled(tree_joint, Style::default().fg(HAIRLINE)),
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
                if *running {
                    let secs = started_at.elapsed().as_secs_f32();
                    if secs >= 0.2 {
                        spans.push(Span::styled(
                            format!("  {secs:.1}s"),
                            Style::default().fg(BRAND_SOFT),
                        ));
                    }
                } else if let Some(ms) = duration_ms {
                    if *ms >= 150 {
                        spans.push(Span::styled(
                            format!("  {:.1}s", (*ms as f32) / 1000.0),
                            Style::default().fg(DIM),
                        ));
                    }
                }
                lines.push(Line::from(spans));

                if app.expand_tools && !output.is_empty() {
                    let cont_rail = if next_step { "  │   " } else { "      " };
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
                            Span::styled(cont_rail, Style::default().fg(HAIRLINE)),
                            Span::styled(out_line.to_string(), style),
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
            } => {
                let mut spans = vec![
                    Span::styled("  ✦ ", Style::default().fg(BRAND_SOFT)),
                    Span::styled(format!("{elapsed_secs:.1}s"), Style::default().fg(DIM)),
                ];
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
                        spans.push(Span::styled(format!("+{added} "), Style::default().fg(OK)));
                    }
                    if *removed > 0 {
                        spans.push(Span::styled(format!("-{removed}"), Style::default().fg(ERR)));
                    }
                }
                lines.push(Line::from(spans));
                lines.push(Line::from(""));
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
        let active_tool = app.items.iter().rev().find_map(|it| match it {
            TranscriptItem::Tool { name, running: true, .. } => Some(name.as_str()),
            _ => None,
        });
        let phase = if let Some(tool) = active_tool {
            format!("Running {tool}")
        } else if !app.pending_content.is_empty() {
            "Writing".to_string()
        } else {
            "Thinking".to_string()
        };
        let mut status_row = vec![Span::styled(
            format!("  {breathe}  "),
            Style::default().fg(BRAND_SOFT),
        )];
        status_row.extend(shimmer_spans(&phase, app.shader_phase));
        status_row.push(Span::styled(elapsed, Style::default().fg(DIM)));
        lines.push(Line::from(status_row));
    }

    let text_area = Rect {
        width: inner.width.saturating_sub(1).max(1),
        ..inner
    };
    let para = Paragraph::new(lines).wrap(Wrap { trim: false });
    let total_rows = para.line_count(text_area.width);
    let visible = inner.height as usize;
    let max_scroll = total_rows.saturating_sub(visible) as u16;
    app.last_max_scroll.set(max_scroll);
    let clamped_from_bottom = app.scroll_from_bottom.min(max_scroll);
    let scroll_y = max_scroll.saturating_sub(clamped_from_bottom);

    f.render_widget(para.scroll((scroll_y, 0)), text_area);

    if max_scroll > 0 {
        let mut sb_state =
            ScrollbarState::new(max_scroll as usize + 1).position(scroll_y as usize);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some("┆"))
            .thumb_symbol("┃")
            .track_style(Style::default().fg(HAIRLINE))
            .thumb_style(Style::default().fg(BRAND_SOFT));
        f.render_stateful_widget(scrollbar, inner, &mut sb_state);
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

fn breathing_border_color(phase: f32) -> Color {
    // Calm 2.8s cosine breath between zinc HAIRLINE (56,58,66) and Ajelix iris (139,92,246)
    let t = ((phase * 0.35).sin() * 0.5 + 0.5).clamp(0.0, 1.0);
    let r = (56.0 + (139.0 - 56.0) * t) as u8;
    let g = (58.0 + (92.0 - 58.0) * t) as u8;
    let b = (66.0 + (246.0 - 66.0) * t) as u8;
    Color::Rgb(r, g, b)
}

fn render_statue_lines(phase: f32) -> Vec<Line<'static>> {
    let term_rows = STATUE_H / 2;
    let mut out = Vec::with_capacity(term_rows);

    let shade_px = |x: usize, y: usize| -> Option<(u8, u8, u8)> {
        let (r, g, b, rb) = STATUE_PIXELS[y][x];
        if rb == 0 {
            return None;
        }
        let rim = ((rb - 1) as f32) / 255.0;
        // Diagonal iris rim-light sweeping smoothly across the marble contours
        let wave = ((x as f32) * 0.14 - (y as f32) * 0.12 - phase).cos();
        let glow = wave.max(0.0).powf(2.3) * (0.18 + 0.82 * rim);
        // Secondary subtle ambient breath on the deepest violet shadows
        let ambient = ((phase * 0.5).sin() * 0.5 + 0.5) * 0.14 * rim;
        let k = glow + ambient;
        let nr = (r as f32 + 125.0 * k).min(255.0) as u8;
        let ng = (g as f32 + 88.0 * k).min(255.0) as u8;
        let nb = (b as f32 + 230.0 * k).min(255.0) as u8;
        Some((nr, ng, nb))
    };

    for row in 0..term_rows {
        let y_top = row * 2;
        let y_bot = y_top + 1;
        let mut spans: Vec<Span<'static>> = Vec::with_capacity(STATUE_W);
        for x in 0..STATUE_W {
            let top = shade_px(x, y_top);
            let bot = shade_px(x, y_bot);
            match (top, bot) {
                (None, None) => {
                    // Subtle breathing starlight motes floating in the negative space beside the laurel crown
                    let mote = if (row == 2 && x == 8) || (row == 6 && x == 4) || (row == 11 && x == 7) {
                        let s = ((phase * 0.9 + (row as f32)).sin() * 0.5 + 0.5).powf(2.0);
                        let mr = (56.0 + 111.0 * s) as u8;
                        let mg = (58.0 + 81.0 * s) as u8;
                        let mb = (66.0 + 184.0 * s) as u8;
                        let ch = if row == 2 { "✦" } else { "·" };
                        Some(Span::styled(ch, Style::default().fg(Color::Rgb(mr, mg, mb))))
                    } else {
                        None
                    };
                    spans.push(mote.unwrap_or_else(|| Span::raw(" ")));
                }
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
        format!("{salutation}, builder")
    };

    let workspace_line = if let Some(b) = &app.git_branch {
        format!("{} · {b}", app.project.name)
    } else {
        app.project.name.clone()
    };
    let model_line = format!("{} · {}", app.active_model_label(), app.active_agent_name);
    let account_line = if app.signed_in {
        if !app.billing_badge.is_empty() {
            app.billing_badge.clone()
        } else {
            app.account_label.clone()
        }
    } else {
        "Type /login to sign in · /providers for local models".to_string()
    };

    // Full 2-column ajelix.com Hero Stage: Editorial Left + Living Marble Statue Right
    let statue_rows = (STATUE_H / 2) as u16; // 19 rows
    if inner.width >= 88 && inner.height >= statue_rows + 2 {
        let vpad = inner.height.saturating_sub(statue_rows) / 2;
        let stage = Rect {
            x: inner.x,
            y: inner.y + vpad,
            width: inner.width,
            height: statue_rows,
        };
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Min(40),
                Constraint::Length(STATUE_W as u16 + 1),
            ])
            .split(stage);

        let cmd_row = |cmd: &'static str, desc: &'static str| -> Line<'static> {
            Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    format!(" {cmd:<11}"),
                    Style::default().fg(BRAND_SOFT),
                ),
                Span::styled(format!("  {desc}"), Style::default().fg(DIM)),
            ])
        };

        let left_lines = vec![
            Line::from(""),
            Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    " ✦ AJELIX CODE ",
                    Style::default()
                        .fg(BRAND_SOFT)
                        .bg(BRAND_TINT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  v{}", env!("CARGO_PKG_VERSION")),
                    Style::default().fg(DIM),
                ),
            ]),
            Line::from(""),
            Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    greeting,
                    Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(vec![
                Span::raw("  "),
                Span::styled(workspace_line, Style::default().fg(MUTED)),
            ]),
            Line::from(vec![
                Span::raw("  "),
                Span::styled(model_line, Style::default().fg(BRAND_SOFT)),
            ]),
            Line::from(vec![
                Span::raw("  "),
                Span::styled(account_line, Style::default().fg(DIM)),
            ]),
            Line::from(""),
            Line::from(Span::styled(
                "  ──────────────────────────────────────",
                Style::default().fg(HAIRLINE),
            )),
            Line::from(""),
            cmd_row("@file", "Attach workspace files"),
            cmd_row("/playbooks", "Schedule & inspect runs"),
            cmd_row("/skills", "Skills & GitHub import"),
            cmd_row("/plugins", "Browse official catalog"),
            cmd_row("/agent", "Prompts & hyperparameters"),
            cmd_row("/settings", "Defaults, effort & compaction"),
            Line::from(""),
            Line::from(Span::styled(
                format!("  {}", app.project.path),
                Style::default().fg(DIM),
            )),
        ];

        f.render_widget(Paragraph::new(left_lines), cols[0]);
        f.render_widget(
            Paragraph::new(render_statue_lines(app.shader_phase)),
            cols[1],
        );
        return;
    }

    // Compact fallback for narrow split panes
    let top_pad = inner.height.saturating_sub(12) / 3;
    let mut lines = Vec::new();
    for _ in 0..top_pad {
        lines.push(Line::from(""));
    }
    let side_info: [Vec<Span<'static>>; 5] = [
        vec![Span::styled(
            greeting,
            Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
        )],
        vec![Span::styled(workspace_line, Style::default().fg(MUTED))],
        vec![Span::styled(model_line, Style::default().fg(BRAND_SOFT))],
        vec![Span::styled(account_line, Style::default().fg(DIM))],
        vec![Span::styled(app.project.path.clone(), Style::default().fg(DIM))],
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
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(" @file ", Style::default().fg(BRAND_SOFT).bg(CODE_BG)),
        Span::styled(" attach  ", Style::default().fg(DIM)),
        Span::styled(" /playbooks ", Style::default().fg(BRAND_SOFT).bg(CODE_BG)),
        Span::styled(" automate  ", Style::default().fg(DIM)),
        Span::styled(" /skills ", Style::default().fg(BRAND_SOFT).bg(CODE_BG)),
        Span::styled(" extend  ", Style::default().fg(DIM)),
        Span::styled(" /settings ", Style::default().fg(BRAND_SOFT).bg(CODE_BG)),
        Span::styled(" config", Style::default().fg(DIM)),
    ]));

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_markdown_lines(
    text: &str,
    max_width: usize,
    out: &mut Vec<Line<'static>>,
) {
    let mut in_code = false;
    let card_inner_w = max_width.saturating_sub(8).max(20);
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            let lang = trimmed.trim_start_matches('`').trim();
            if in_code {
                let label = if lang.is_empty() { "code" } else { lang };
                let rule_len = card_inner_w.saturating_sub(label.chars().count() + 1);
                out.push(Line::from(vec![
                    Span::styled("  ╭─ ", Style::default().fg(HAIRLINE)),
                    Span::styled(
                        label.to_string(),
                        Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(" {}╮", "─".repeat(rule_len)),
                        Style::default().fg(HAIRLINE),
                    ),
                ]));
            } else {
                out.push(Line::from(Span::styled(
                    format!("  ╰{}╯", "─".repeat(card_inner_w + 2)),
                    Style::default().fg(HAIRLINE),
                )));
            }
            continue;
        }
        if in_code {
            let clean = raw.replace('\t', "    ");
            let chars_len = clean.chars().count();
            let padded = if chars_len <= card_inner_w {
                format!(" {clean}{} ", " ".repeat(card_inner_w - chars_len))
            } else {
                let clipped: String = clean.chars().take(card_inner_w.saturating_sub(1)).collect();
                format!(" {clipped}… ")
            };
            out.push(Line::from(vec![
                Span::styled("  │", Style::default().fg(HAIRLINE)),
                Span::styled(padded, Style::default().fg(TEXT).bg(CODE_BG)),
                Span::styled("│", Style::default().fg(HAIRLINE)),
            ]));
        } else if let Some(h) = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
        {
            out.push(Line::from(Span::styled(
                format!("  {h}"),
                Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
            )));
        } else if let Some(h) = trimmed.strip_prefix("# ") {
            out.push(Line::from(Span::styled(
                format!("  {h}"),
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            )));
        } else if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            push_wrapped_markdown(
                item,
                Span::styled("  • ", Style::default().fg(BRAND_SOFT)),
                Span::raw("    "),
                max_width,
                out,
            );
        } else {
            push_wrapped_markdown(
                raw,
                Span::raw("  "),
                Span::raw("  "),
                max_width,
                out,
            );
        }
    }
}

fn push_wrapped_markdown(
    text: &str,
    first_prefix: Span<'static>,
    cont_prefix: Span<'static>,
    max_width: usize,
    out: &mut Vec<Line<'static>>,
) {
    let prefix_w = first_prefix.width();
    let avail = max_width.saturating_sub(prefix_w).max(16);
    if text.trim().is_empty() {
        out.push(Line::from(""));
        return;
    }

    // Word-wrap while preserving inline markdown tokens cleanly.
    let mut wrapped: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let wlen = word.chars().count();
        let clen = current.chars().count();
        if !current.is_empty() && clen + 1 + wlen > avail {
            wrapped.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        wrapped.push(current);
    }

    for (i, chunk) in wrapped.into_iter().enumerate() {
        let mut spans = vec![if i == 0 {
            first_prefix.clone()
        } else {
            cont_prefix.clone()
        }];
        spans.extend(parse_inline_spans_no_indent(&chunk));
        out.push(Line::from(spans));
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
    let border_color = if app.is_running {
        breathing_border_color(app.shader_phase)
    } else if app.mode == "plan" {
        WARN
    } else if app.input.is_empty() {
        HAIRLINE
    } else {
        BRAND_SOFT
    };
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color));
    if app.scroll_from_bottom > 0 {
        block = block.title_top(
            Line::from(Span::styled(
                format!(" ↓ scrolled (-{}) · End for live ", app.scroll_from_bottom),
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
        let ctx_color = if pct >= 90 {
            ERR
        } else if pct >= 70 {
            WARN
        } else {
            BRAND_SOFT
        };
        let filled = ((pct as usize) * 5 + 50) / 100;
        let bar = format!(
            "{}{}",
            "▓".repeat(filled.min(5)),
            "░".repeat(5usize.saturating_sub(filled.min(5)))
        );
        left.push(Span::styled("  ", Style::default()));
        left.push(Span::styled(bar, Style::default().fg(ctx_color)));
        left.push(Span::styled(format!(" {pct}%"), Style::default().fg(DIM)));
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

    let hint = if app.scroll_from_bottom > 0 {
        "↓ End / PgDn jump to latest"
    } else if app.is_running {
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
            let mut list = vec![
                (
                    "+ New agent…".to_string(),
                    "Create a custom agent with its own prompt & model".to_string(),
                ),
                ("General".to_string(), "Default built-in agent".to_string()),
            ];
            for a in &app.agents {
                list.push((a.name.clone(), a.description.clone()));
            }
            (
                " Agents  (Enter select · e edit · n new · d del · Esc close) ",
                list,
                *selected,
            )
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
        Overlay::PlaybooksPicker { selected } => {
            let mut list = vec![(
                "+ New playbook…".to_string(),
                "Create a reusable prompt or scheduled job".to_string(),
            )];
            for p in &app.playbooks {
                let sched = match p.schedule.as_ref() {
                    Some(s) if !s.cron.trim().is_empty() => {
                        let st = if s.enabled { "on" } else { "off" };
                        let last = s
                            .last_status
                            .as_deref()
                            .map(|st| format!(" · {st}"))
                            .unwrap_or_default();
                        format!("⏱ {} [{st}]{last}", s.cron)
                    }
                    _ => "manual".to_string(),
                };
                list.push((p.name.clone(), sched));
            }
            (
                " Playbooks  (Enter run · c schedule · s toggle · r runs · d del) ",
                list,
                *selected,
            )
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
                ("Desc", description),
                ("Prompt", content),
                "Tab next field · Enter save · Esc back",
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
                    let glyph = if r.status == "succeeded" { "✓" } else { "✗" };
                    let ts: String = r.started_at.chars().take(16).collect();
                    let dur = format!("{:.1}s", (r.duration_ms as f32) / 1000.0);
                    (
                        format!("{glyph} {ts}"),
                        format!("{dur} · {} · {}", r.mode, r.summary),
                    )
                })
                .collect();
            let title_owned = format!(
                " Runs: {playbook_name}  (Enter inspect · x clear · Esc back) "
            );
            draw_list_overlay(f, transcript_area, &title_owned, list, *selected);
            return;
        }
        Overlay::SkillsPicker { selected } => {
            let mut list = vec![
                (
                    "+ New skill…".to_string(),
                    "Add reusable instructions for the agent".to_string(),
                ),
                (
                    "+ Import from GitHub URL…".to_string(),
                    "Paste any github.com repo, folder, or SKILL.md URL".to_string(),
                ),
            ];
            for s in &app.skills {
                let st = if s.enabled { "on" } else { "off" };
                list.push((s.name.clone(), format!("{} [{st}]", s.description)));
            }
            (
                " Skills  (Enter use · Space toggle · g GitHub · n new · d del) ",
                list,
                *selected,
            )
        }
        Overlay::SkillImportGitHub { field, url, name } => {
            draw_two_field_form(
                f,
                transcript_area,
                " Import Skill from GitHub ",
                *field,
                ("URL", url, "https://github.com/owner/repo/tree/main/skills/..."),
                ("Name", name, "(optional — auto-detected from URL)"),
                "Tab next field · Enter import · Esc back",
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
                ("Desc", description),
                ("Rules", content),
                "Tab next field · Enter save · Esc back",
            );
            return;
        }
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
            auth_token,
        } => {
            draw_mcp_add_overlay(f, transcript_area, *is_http, *field, name, target, auth_token);
            return;
        }
        Overlay::PluginsManager { selected } => {
            let mut list = vec![(
                "+ Browse plugin catalog…".to_string(),
                "Install official Ajelix plugins in 1 click".to_string(),
            )];
            for p in &app.plugins {
                let st = if p.enabled { "on" } else { "off" };
                list.push((
                    p.name.clone(),
                    format!("v{} · {} skill(s) [{}]", p.version, p.skill_ids.len(), st),
                ));
            }
            (
                " Plugins  (Enter/Space toggle · c catalog · d uninstall · Esc close) ",
                list,
                *selected,
            )
        }
        Overlay::PluginCatalog { selected } => {
            let list: Vec<(String, String)> = app
                .plugin_catalog
                .iter()
                .map(|c| {
                    let installed = app.plugins.iter().any(|p| p.name == c.name);
                    let badge = if installed { " [installed]" } else { "" };
                    (c.name.clone(), format!("{}{badge}", c.description))
                })
                .collect();
            (
                " Plugin Catalog  (Enter install · Esc back) ",
                list,
                *selected,
            )
        }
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

    draw_list_overlay(f, transcript_area, title, rows, selected);
}

fn draw_list_overlay(
    f: &mut Frame,
    transcript_area: Rect,
    title: &str,
    rows: Vec<(String, String)>,
    selected: usize,
) {
    let height = (rows.len().clamp(1, 10) as u16) + 2;
    let width = transcript_area.width.min(72);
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
            .border_type(BorderType::Rounded)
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
    auth_token: &str,
) {
    let height = (if is_http { 9u16 } else { 8u16 }).min(transcript_area.height);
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

    let transport_label = if is_http { "Streamable HTTP" } else { "Stdio command" };
    let target_label = if is_http { "URL" } else { "Command" };

    let row = |idx: usize, label: &str, value: String| {
        let active = idx == field;
        let marker = if active { " ▸ " } else { "   " };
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
        row(0, "Type", format!("◀ {transport_label} ▶")),
        row(1, "Name", name.to_string()),
        row(2, target_label, target.to_string()),
    ];
    if is_http {
        let masked = if auth_token.is_empty() {
            "(optional Bearer token)".to_string()
        } else {
            "•".repeat(auth_token.chars().count().min(28))
        };
        lines.push(row(3, "Auth", masked));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "   ←/→ type · Tab next field · Enter save · Esc back",
        Style::default().fg(DIM),
    )));

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BRAND_SOFT))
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
        .border_type(BorderType::Rounded)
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
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BRAND))
        .title(Span::styled(
            " Sign in to Ajelix Cloud ",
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
    let height = 13u16.min(transcript_area.height);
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

    let row = |idx: usize, label: &str, val: &str, placeholder: &str| {
        let active = idx == field;
        let marker = if active { " ▸ " } else { "   " };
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
        "◀ Custom (replace system) ▶"
    } else {
        "◀ Append to built-in ▶"
    };

    let lines = vec![
        Line::from(""),
        row(0, "Name", name, "(required)"),
        row(1, "Description", description, "(optional)"),
        row(2, "Model", &format!("◀ {model_label} ▶"), ""),
        row(3, "Prompt mode", prompt_mode_label, ""),
        row(4, "Temperature", temperature, "(default · ←/→ 0.0–2.0)"),
        row(5, "Top-P", top_p, "(default · ←/→ 0.05–1.0)"),
        row(6, "Prompt", instructions, "(system instructions)"),
        Line::from(""),
        Line::from(Span::styled(
            "   ←/→ adjust · Tab next field · Enter save · Esc back",
            Style::default().fg(DIM),
        )),
    ];
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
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
    let height = 13u16.min(transcript_area.height);
    let width = transcript_area.width.min(74);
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
        let marker = if active { " ▸ " } else { "   " };
        let val_style = if active {
            Style::default().fg(Color::White).bg(BRAND)
        } else {
            Style::default().fg(TEXT)
        };
        Line::from(vec![
            Span::styled(marker, Style::default().fg(BRAND_SOFT)),
            Span::styled(format!("{label:<18}"), Style::default().fg(MUTED)),
            Span::styled(format!(" ◀ {val} ▶ "), val_style),
        ])
    };

    let lines = vec![
        Line::from(""),
        row(0, "Default model", model_label.to_string()),
        row(1, "Reasoning effort", effort_label.to_string()),
        row(2, "Execution mode", if is_plan { "Plan (read-only)".into() } else { "Code".into() }),
        row(3, "Auto-compaction", format!("{auto_compact_pct}% context")),
        row(4, "Git Co-Author", if git_co_author { "Enabled".into() } else { "Disabled".into() }),
        row(5, "Tool outputs", if expand_tools { "Expanded".into() } else { "Collapsed".into() }),
        row(6, "Reasoning trace", if expand_reasoning { "Expanded".into() } else { "Collapsed".into() }),
        Line::from(""),
        Line::from(Span::styled(
            "   ←/→ change · Tab next · Enter save & sync · Esc cancel",
            Style::default().fg(DIM),
        )),
    ];

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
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
    footer: &str,
) {
    let height = 8u16.min(transcript_area.height);
    let width = transcript_area.width.min(76);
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
        let marker = if active { " ▸ " } else { "   " };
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
            Span::styled(format!("{label:<8}"), Style::default().fg(MUTED)),
            Span::styled(format!(" {display} "), val_style),
        ])
    };

    let lines = vec![
        Line::from(""),
        row(0, f0.0, f0.1, f0.2),
        row(1, f1.0, f1.1, f1.2),
        Line::from(""),
        Line::from(Span::styled(format!("   {footer}"), Style::default().fg(DIM))),
    ];
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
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
    footer: &str,
) {
    let height = 9u16.min(transcript_area.height);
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

    let row = |idx: usize, label: &str, val: &str| {
        let active = idx == field;
        let marker = if active { " ▸ " } else { "   " };
        let val_style = if active {
            Style::default().fg(Color::White).bg(BRAND)
        } else {
            Style::default().fg(TEXT)
        };
        let display = if val.is_empty() && !active { "(empty)" } else { val };
        Line::from(vec![
            Span::styled(marker, Style::default().fg(BRAND_SOFT)),
            Span::styled(format!("{label:<9}"), Style::default().fg(MUTED)),
            Span::styled(format!(" {display} "), val_style),
        ])
    };

    let lines = vec![
        Line::from(""),
        row(0, f0.0, f0.1),
        row(1, f1.0, f1.1),
        row(2, f2.0, f2.1),
        Line::from(""),
        Line::from(Span::styled(format!("   {footer}"), Style::default().fg(DIM))),
    ];
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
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
    let height = 11u16.min(transcript_area.height);
    let width = transcript_area.width.min(76);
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
        Some(t) => Span::styled(format!("  next: {t}"), Style::default().fg(OK)),
        None => Span::styled("  invalid cron", Style::default().fg(ERR)),
    };

    let row = |idx: usize, label: &str, value: String, extra: Option<Span<'static>>| {
        let active = idx == field;
        let marker = if active { " ▸ " } else { "   " };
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
        row(0, "Preset", format!("◀ {preset_label} ▶"), None),
        row(1, "Cron", cron.to_string(), Some(next_preview)),
        row(2, "Mode", format!("◀ {mode_label} ▶"), None),
        row(
            3,
            "Script",
            if script.is_empty() {
                "(optional shell check)".to_string()
            } else {
                script.to_string()
            },
            None,
        ),
        row(
            4,
            "Status",
            if enabled { "◀ Enabled ▶".to_string() } else { "◀ Paused ▶".to_string() },
            None,
        ),
        Line::from(""),
        Line::from(Span::styled(
            "   ←/→ change option · Tab next · Enter save · Esc back",
            Style::default().fg(DIM),
        )),
    ];

    let title = format!(" Schedule: {playbook_name} ");
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BRAND_SOFT))
        .title(Span::styled(
            title,
            Style::default().fg(BRAND_SOFT).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(Paragraph::new(lines).block(block), rect);
}
