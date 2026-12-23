use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

use crate::app::{App, BatchEntry, BatchField, BatchResultStatus, MouseRegions, MouseTarget};

use super::{
    browse::visible_profile_range,
    helpers::{ButtonTone, draw_button, input_window, inset, modal_rect, truncate},
    theme::{ACCENT, ACCENT_2, BORDER, DANGER, MUTED, SUCCESS, SURFACE, SURFACE_2, TEXT},
};

pub(super) fn draw_batch_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    regions: &mut MouseRegions,
) {
    let Some(state) = app.batch() else {
        return;
    };
    let desired_height = (state.targets.len() as u16 + 10).clamp(16, 24);
    let modal = modal_rect(area, 78, desired_height);
    frame.render_widget(Clear, modal);
    frame.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(BORDER))
            .title(Span::styled(
                " Batch command ",
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            ))
            .style(Style::default().bg(SURFACE)),
        modal,
    );
    let inner = inset(modal, 2, 1);
    if inner.width == 0 || inner.height < 8 {
        return;
    }

    let actions_y = inner.bottom().saturating_sub(1);
    let hint_y = actions_y.saturating_sub(1);
    let command_active = state.field == BatchField::Command;

    frame.render_widget(
        Paragraph::new(Span::styled(
            "Command",
            Style::default().fg(if command_active { ACCENT } else { MUTED }),
        )),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    let input = Rect::new(inner.x, inner.y + 1, inner.width, 1);
    frame.render_widget(
        Block::default().style(Style::default().bg(SURFACE_2)),
        input,
    );
    if input.width > 2 {
        let available = input.width.saturating_sub(2) as usize;
        let (displayed, visible_cursor) =
            input_window(&state.command, state.command_cursor, available);
        if state.command.is_empty() {
            frame.render_widget(
                Paragraph::new("uptime && df -h").style(Style::default().fg(MUTED)),
                Rect::new(input.x + 1, input.y, available as u16, 1),
            );
        } else {
            frame.render_widget(
                Paragraph::new(displayed.as_str()).style(Style::default().fg(TEXT)),
                Rect::new(input.x + 1, input.y, available as u16, 1),
            );
        }
        if command_active {
            let prefix: String = displayed.chars().take(visible_cursor).collect();
            let offset = UnicodeWidthStr::width(prefix.as_str()).min(available) as u16;
            frame.set_cursor_position((input.x + 1 + offset, input.y));
        }
    }
    regions.add(inner.x, inner.y, inner.width, 2, MouseTarget::BatchCommand);

    let selected_count = state
        .targets
        .iter()
        .filter(|target| target.selected)
        .count();
    let targets_y = inner.y.saturating_add(3);
    if inner.y + 2 < hint_y {
        frame.render_widget(
            Paragraph::new(format!(
                "Targets  {selected_count}/{} selected",
                state.targets.len()
            ))
            .style(Style::default().fg(MUTED)),
            Rect::new(inner.x, inner.y + 2, inner.width, 1),
        );
    }
    if targets_y < hint_y {
        let capacity = hint_y.saturating_sub(targets_y) as usize;
        let (start, end) = visible_profile_range(state.targets.len(), state.cursor, capacity);
        for (offset, index) in (start..end).enumerate() {
            let y = targets_y + offset as u16;
            let target = &state.targets[index];
            let focused = state.cursor == index;
            let row = Rect::new(inner.x, y, inner.width, 1);
            if focused {
                frame.render_widget(Block::default().style(Style::default().bg(ACCENT_2)), row);
            }
            let marker = if focused { "› " } else { "  " };
            let checkbox = if target.selected { "[x]" } else { "[ ]" };
            let text = format!("{marker}{checkbox} {}  {}", target.name, target.endpoint);
            frame.render_widget(
                Paragraph::new(truncate(&text, inner.width as usize)).style(
                    Style::default()
                        .fg(if focused { ACCENT } else { TEXT })
                        .add_modifier(if focused {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                row,
            );
            regions.add(
                row.x,
                row.y,
                row.width,
                row.height,
                MouseTarget::BatchTarget(index),
            );
        }
    }

    if hint_y >= inner.y && hint_y < actions_y {
        let (hint, color) = if let Some(error) = &state.error {
            (error.as_str(), DANGER)
        } else {
            ("Space toggle · A all · Tab fields", MUTED)
        };
        frame.render_widget(
            Paragraph::new(truncate(hint, inner.width as usize)).style(Style::default().fg(color)),
            Rect::new(inner.x, hint_y, inner.width, 1),
        );
    }

    if actions_y >= inner.y && inner.width >= 22 {
        let cancel = Rect::new(inner.right().saturating_sub(22), actions_y, 11, 1);
        let run = Rect::new(cancel.right().saturating_add(1), actions_y, 10, 1);
        draw_button(frame, cancel, "Esc  Cancel", ButtonTone::Quiet);
        draw_button(frame, run, "Enter  Run", ButtonTone::Accent);
        regions.add(
            cancel.x,
            cancel.y,
            cancel.width,
            cancel.height,
            MouseTarget::BatchCancel,
        );
        regions.add(
            run.x,
            run.y,
            run.width,
            run.height,
            MouseTarget::BatchSubmit,
        );
    }
}

pub(super) fn draw_batch_results_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &mut App,
    regions: &mut MouseRegions,
) {
    let (command, entries, selected, running, selected_entry) = {
        let Some(results) = app.batch_results() else {
            return;
        };
        (
            results.command.clone(),
            results
                .entries
                .iter()
                .map(|entry| (entry.profile_id.clone(), entry.name.clone(), entry.status))
                .collect::<Vec<_>>(),
            results.selected,
            results.running,
            results.entries.get(results.selected).cloned(),
        )
    };
    let modal = modal_rect(area, 96, 26);
    frame.render_widget(Clear, modal);
    frame.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(BORDER))
            .title(Span::styled(
                " Batch results ",
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            ))
            .style(Style::default().bg(SURFACE)),
        modal,
    );
    let inner = inset(modal, 2, 1);
    if inner.width == 0 || inner.height < 8 {
        return;
    }

    let actions_y = inner.bottom().saturating_sub(1);
    let completed = entries
        .iter()
        .filter(|(_, _, status)| *status != BatchResultStatus::Running)
        .count();
    let summary = format!(
        "{}  ·  {completed}/{} complete",
        truncate(&command, inner.width.saturating_sub(18) as usize),
        entries.len()
    );
    frame.render_widget(
        Paragraph::new(truncate(&summary, inner.width as usize)).style(Style::default().fg(MUTED)),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    let content_y = inner.y.saturating_add(1);
    let content_height = actions_y.saturating_sub(content_y);
    if content_height > 0 {
        let (list_area, detail_area) = if inner.width >= 72 {
            let list_width = ((inner.width as u32 * 36) / 100).clamp(28, 38) as u16;
            (
                Rect::new(inner.x, content_y, list_width, content_height),
                Rect::new(
                    inner.x + list_width + 2,
                    content_y,
                    inner.width.saturating_sub(list_width + 2),
                    content_height,
                ),
            )
        } else {
            let max_list = content_height.saturating_sub(3).clamp(1, 5);
            let list_height = (entries.len() as u16).min(max_list).max(1);
            (
                Rect::new(inner.x, content_y, inner.width, list_height),
                Rect::new(
                    inner.x,
                    content_y + list_height,
                    inner.width,
                    content_height.saturating_sub(list_height),
                ),
            )
        };

        let capacity = list_area.height as usize;
        let (start, end) = visible_profile_range(entries.len(), selected, capacity);
        for (offset, index) in (start..end).enumerate() {
            let entry = &entries[index];
            let name = entry.1.as_str();
            let (status_label, status_color) = status_style(entry.2);
            let row = Rect::new(list_area.x, list_area.y + offset as u16, list_area.width, 1);
            let focused = selected == index;
            if focused {
                frame.render_widget(Block::default().style(Style::default().bg(ACCENT_2)), row);
            }
            let marker = if focused { "› " } else { "  " };
            let fixed = 2 + 1 + 12;
            let name_width = list_area.width.saturating_sub(fixed) as usize;
            let shown_name = truncate(name, name_width);
            let padding = name_width.saturating_sub(UnicodeWidthStr::width(shown_name.as_str()));
            let line = Line::from(vec![
                Span::styled(
                    format!("{marker}{shown_name}{} ", " ".repeat(padding)),
                    Style::default()
                        .fg(if focused { ACCENT } else { TEXT })
                        .add_modifier(if focused {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Span::styled(status_label, Style::default().fg(status_color)),
            ]);
            frame.render_widget(Paragraph::new(line), row);
            regions.add(
                row.x,
                row.y,
                row.width,
                row.height,
                MouseTarget::BatchResult(index),
            );
        }

        if let Some(entry) = selected_entry
            && detail_area.height > 0
        {
            let (status_label, status_color) = status_style(entry.status);
            let title = format!("{}  ·  {}  ·  {}", entry.name, status_label, entry.endpoint);
            frame.render_widget(
                Paragraph::new(truncate(&title, detail_area.width as usize)).style(
                    Style::default()
                        .fg(status_color)
                        .add_modifier(Modifier::BOLD),
                ),
                Rect::new(detail_area.x, detail_area.y, detail_area.width, 1),
            );
            let body = Rect::new(
                detail_area.x,
                detail_area.y + 1,
                detail_area.width,
                detail_area.height.saturating_sub(1),
            );
            if body.height > 0 {
                let paragraph = Paragraph::new(detail_text(&entry, running))
                    .wrap(Wrap { trim: false })
                    .style(Style::default().fg(TEXT));
                let line_count = paragraph.line_count(body.width);
                let limit = line_count
                    .saturating_sub(body.height as usize)
                    .min(u16::MAX as usize) as u16;
                app.set_batch_output_scroll_limit(limit);
                let scroll = app
                    .batch_results()
                    .map(|results| results.output_scroll)
                    .unwrap_or(0);
                frame.render_widget(paragraph.scroll((scroll, 0)), body);
            }
        }
    }

    if actions_y >= inner.y {
        let button_width = 13.min(inner.width);
        let button = Rect::new(
            inner.right().saturating_sub(button_width),
            actions_y,
            button_width,
            1,
        );
        let hint = if running {
            "↑↓ select · PgUp/PgDn scroll"
        } else {
            "↑↓ select · Enter close"
        };
        frame.render_widget(
            Paragraph::new(truncate(
                hint,
                inner.width.saturating_sub(button_width + 1) as usize,
            ))
            .style(Style::default().fg(MUTED)),
            Rect::new(
                inner.x,
                actions_y,
                inner.width.saturating_sub(button_width + 1),
                1,
            ),
        );
        draw_button(
            frame,
            button,
            if running {
                "Esc  Cancel"
            } else {
                "Enter  Close"
            },
            ButtonTone::Quiet,
        );
        regions.add(
            button.x,
            button.y,
            button.width,
            button.height,
            MouseTarget::BatchCancel,
        );
    }
}

fn status_style(status: BatchResultStatus) -> (String, Color) {
    match status {
        BatchResultStatus::Running => ("RUNNING".into(), ACCENT),
        BatchResultStatus::Succeeded => ("OK".into(), SUCCESS),
        BatchResultStatus::Exited(code) => (format!("EXIT {code}"), DANGER),
        BatchResultStatus::Signaled(signal) => (format!("SIGNAL {signal}"), DANGER),
        BatchResultStatus::TimedOut => ("TIMED OUT".into(), DANGER),
        BatchResultStatus::Failed => ("FAILED".into(), DANGER),
        BatchResultStatus::Cancelled => ("CANCELLED".into(), MUTED),
    }
}

fn detail_text(entry: &BatchEntry, running: bool) -> String {
    let mut sections = Vec::new();
    if !entry.stdout.is_empty() {
        sections.push(format!("stdout\n{}", entry.stdout));
    }
    if !entry.stderr.is_empty() {
        sections.push(format!("stderr\n{}", entry.stderr));
    }
    if sections.is_empty() {
        if running {
            "Waiting for command to finish…".into()
        } else {
            "(no output)".into()
        }
    } else {
        sections.join("\n\n")
    }
}
