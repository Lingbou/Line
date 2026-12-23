use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

use crate::app::{App, MouseRegions, MouseTarget, TransferField};

use super::{
    helpers::{ButtonTone, draw_button, input_window, inset, modal_rect, truncate},
    theme::{ACCENT_2, BORDER, DANGER, MUTED, SURFACE, SURFACE_2, TEXT},
};

pub(super) fn draw_delete_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    regions: &mut MouseRegions,
) {
    let name = app
        .delete_target_profile()
        .map(|profile| profile.name.as_str())
        .unwrap_or("this connection");
    draw_confirmation(
        frame,
        area,
        "Delete connection",
        name,
        "The saved connection will be removed. Shared key files stay on disk.",
        regions,
    );
}

pub(super) fn draw_delete_key_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    regions: &mut MouseRegions,
) {
    let label = app
        .delete_key_target()
        .map(|key| key.label.as_str())
        .unwrap_or("this key");
    draw_confirmation(
        frame,
        area,
        "Delete imported key pair",
        label,
        "Both the private key and public key files will be permanently deleted.",
        regions,
    );
}

fn draw_confirmation(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    subject: &str,
    detail: &str,
    regions: &mut MouseRegions,
) {
    let modal = modal_rect(area, 62, 10);
    frame.render_widget(Clear, modal);
    frame.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(BORDER))
            .title(Span::styled(
                format!(" {title} "),
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            ))
            .style(Style::default().bg(SURFACE)),
        modal,
    );
    let inner = inset(modal, 2, 1);
    let actions_y = inner.bottom().saturating_sub(1);
    frame.render_widget(
        Paragraph::new(Text::from(vec![
            Line::from(vec![
                Span::styled("Remove ", Style::default().fg(MUTED)),
                Span::styled(
                    format!(
                        "“{}”",
                        truncate(subject, inner.width.saturating_sub(9) as usize)
                    ),
                    Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
                ),
                Span::styled("?", Style::default().fg(MUTED)),
            ]),
            Line::raw(""),
            Line::styled(detail, Style::default().fg(MUTED)),
        ]))
        .wrap(Wrap { trim: true }),
        Rect::new(
            inner.x,
            inner.y,
            inner.width,
            actions_y.saturating_sub(inner.y).saturating_sub(1),
        ),
    );
    let button_area = Rect::new(inner.x, actions_y, inner.width, 1);
    let buttons = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(0),
            Constraint::Length(13),
            Constraint::Length(1),
            Constraint::Length(15),
        ])
        .split(button_area);
    draw_button(frame, buttons[1], "Esc  Cancel", ButtonTone::Quiet);
    draw_button(frame, buttons[3], "Enter  Delete", ButtonTone::Danger);
    regions.add(
        buttons[3].x,
        buttons[3].y,
        buttons[3].width,
        buttons[3].height,
        MouseTarget::Confirm,
    );
    regions.add(
        buttons[1].x,
        buttons[1].y,
        buttons[1].width,
        buttons[1].height,
        MouseTarget::Cancel,
    );
}

pub(super) fn draw_transfer_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    regions: &mut MouseRegions,
) {
    let Some(state) = app.transfer() else {
        return;
    };
    let modal = modal_rect(area, 66, 16);
    frame.render_widget(Clear, modal);
    frame.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(BORDER))
            .title(Span::styled(
                " Transfer file ",
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            ))
            .style(Style::default().bg(SURFACE)),
        modal,
    );
    let inner = inset(modal, 2, 1);
    if inner.width == 0 || inner.height < 12 {
        return;
    }

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Connection  ", Style::default().fg(MUTED)),
            Span::styled(
                truncate(&state.profile_name, inner.width.saturating_sub(12) as usize),
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            ),
        ])),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    let direction_y = inner.y + 2;
    let active_direction = state.field == TransferField::Direction;
    let direction_style = if active_direction {
        Style::default().fg(ACCENT_2)
    } else {
        Style::default().fg(TEXT)
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Direction  ", Style::default().fg(MUTED)),
            Span::styled(format!("‹ {} ›", state.direction.label()), direction_style),
        ])),
        Rect::new(inner.x, direction_y, inner.width, 1),
    );
    regions.add(
        inner.x,
        direction_y,
        inner.width,
        1,
        MouseTarget::TransferField(TransferField::Direction),
    );

    draw_transfer_field(
        frame,
        inner,
        inner.y + 4,
        "Local path",
        &state.local_path,
        state.field == TransferField::LocalPath,
        state.cursor,
        regions,
        TransferField::LocalPath,
    );
    draw_transfer_field(
        frame,
        inner,
        inner.y + 7,
        "Remote path",
        &state.remote_path,
        state.field == TransferField::RemotePath,
        state.cursor,
        regions,
        TransferField::RemotePath,
    );

    if let Some(error) = &state.error {
        frame.render_widget(
            Paragraph::new(truncate(error, inner.width as usize))
                .style(Style::default().fg(DANGER)),
            Rect::new(inner.x, inner.y + 10, inner.width, 1),
        );
    }

    let actions_y = inner.bottom().saturating_sub(1);
    let button_area = Rect::new(inner.x, actions_y, inner.width, 1);
    let cancel_width = 14.min(button_area.width);
    let submit_width = 18.min(button_area.width.saturating_sub(cancel_width + 1));
    let gap = u16::from(button_area.width > cancel_width + submit_width);
    let total = cancel_width + gap + submit_width;
    let x = button_area.right().saturating_sub(total);
    let cancel = Rect::new(x, actions_y, cancel_width, 1);
    let submit = Rect::new(
        cancel.right().saturating_add(gap),
        actions_y,
        submit_width,
        1,
    );
    draw_button(frame, cancel, "Esc  Cancel", ButtonTone::Quiet);
    draw_button(frame, submit, "Enter  Transfer", ButtonTone::Accent);
    regions.add(
        cancel.x,
        cancel.y,
        cancel.width,
        cancel.height,
        MouseTarget::TransferCancel,
    );
    regions.add(
        submit.x,
        submit.y,
        submit.width,
        submit.height,
        MouseTarget::TransferSubmit,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_transfer_field(
    frame: &mut Frame<'_>,
    inner: Rect,
    y: u16,
    label: &str,
    value: &str,
    active: bool,
    cursor: usize,
    regions: &mut MouseRegions,
    field: TransferField,
) {
    if y.saturating_add(1) >= inner.bottom() {
        return;
    }
    frame.render_widget(
        Paragraph::new(Span::styled(label, Style::default().fg(MUTED))),
        Rect::new(inner.x, y, inner.width, 1),
    );
    let input = Rect::new(inner.x, y + 1, inner.width, 1);
    frame.render_widget(
        Block::default().style(Style::default().bg(SURFACE_2)),
        input,
    );
    let available = input.width.saturating_sub(2) as usize;
    let (displayed, visible_cursor) = input_window(value, cursor, available);
    frame.render_widget(
        Paragraph::new(displayed.as_str()).style(Style::default().fg(TEXT)),
        Rect::new(input.x + 1, input.y, available as u16, 1),
    );
    if active && input.width > 1 {
        let prefix: String = displayed.chars().take(visible_cursor).collect();
        let offset = UnicodeWidthStr::width(prefix.as_str())
            .min(input.width.saturating_sub(2) as usize) as u16;
        frame.set_cursor_position((input.x + 1 + offset, input.y));
    }
    regions.add(
        inner.x,
        y,
        inner.width,
        2,
        MouseTarget::TransferField(field),
    );
}

pub(super) fn draw_error_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &mut App,
    regions: &mut MouseRegions,
) {
    let message = app.error_message().unwrap_or("Unknown error").to_owned();
    let body = Paragraph::new(message)
        .wrap(Wrap { trim: false })
        .style(Style::default().fg(TEXT));
    let width = 66.min(area.width.saturating_sub(2));
    let line_count = body.line_count(width.saturating_sub(4));
    let height = (line_count.saturating_add(6)).clamp(8, 14) as u16;
    let modal = modal_rect(area, width, height);
    frame.render_widget(Clear, modal);
    frame.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(BORDER))
            .title(Span::styled(
                " Error ",
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            ))
            .style(Style::default().bg(SURFACE)),
        modal,
    );
    let inner = inset(modal, 2, 1);
    let body_height = inner.height.saturating_sub(3);
    app.set_error_scroll_limit(
        line_count
            .saturating_sub(body_height as usize)
            .min(u16::MAX as usize) as u16,
    );
    frame.render_widget(
        body.scroll((app.error_scroll(), 0)),
        Rect::new(inner.x, inner.y, inner.width, body_height),
    );
    if body_height > 0 && line_count > body_height as usize {
        frame.render_widget(
            Paragraph::new("↑↓ scroll")
                .alignment(Alignment::Right)
                .style(Style::default().fg(MUTED)),
            Rect::new(inner.x, inner.y + body_height, inner.width, 1),
        );
    }
    let button_width = 14.min(inner.width);
    let button = Rect::new(
        inner.right().saturating_sub(button_width),
        inner.bottom().saturating_sub(1),
        button_width,
        1,
    );
    draw_button(frame, button, "Enter  Close", ButtonTone::Accent);
    regions.add(
        button.x,
        button.y,
        button.width,
        button.height,
        MouseTarget::Dismiss,
    );
}
