use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
};

use crate::{
    app::{App, HealthState, MouseRegions, MouseTarget},
    config::{AuthMethod, Profile},
    ssh::HealthStatus,
    ui::{
        helpers::truncate,
        theme::{ACCENT, ACCENT_2, BG, DANGER, MUTED, SUCCESS, TEXT},
    },
};

pub(super) fn draw_connection_list(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    regions: &mut MouseRegions,
    dense: bool,
) {
    let indices = app.visible_profile_indices();
    if indices.is_empty() {
        let empty = app.profiles().is_empty();
        let y = area.y + area.height.saturating_sub(3) / 2;
        frame.render_widget(
            Paragraph::new(if empty {
                "No connections yet"
            } else {
                "No matching connections"
            })
            .alignment(Alignment::Center)
            .style(Style::default().fg(TEXT)),
            Rect::new(area.x, y, area.width, 1),
        );
        if area.height >= 3 {
            frame.render_widget(
                Paragraph::new(if empty {
                    "Add a server to get started."
                } else {
                    "Try a name, user or host. Esc clears."
                })
                .alignment(Alignment::Center)
                .style(Style::default().fg(MUTED)),
                Rect::new(area.x, y + 2, area.width, 1),
            );
        }
        return;
    }

    let columns = Columns::new(area);
    let heading_height = 1;
    let row_height = if dense || columns.endpoint.is_some() {
        1
    } else {
        2
    };
    let capacity = (area.height.saturating_sub(heading_height) / row_height) as usize;
    let selected_index = app.selected_index();
    let selected = selected_index
        .and_then(|index| indices.iter().position(|i| *i == index))
        .unwrap_or(0);
    let (start, end) = visible_profile_range(indices.len(), selected, capacity);
    let heading = if end - start < indices.len() {
        format!("{}–{} / {}", start + 1, end, indices.len())
    } else {
        "CONNECTION".to_owned()
    };
    draw_text(frame, columns.name, area.y, &heading, MUTED, false);
    if let Some(endpoint) = columns.endpoint {
        draw_text(frame, columns.auth, area.y, "AUTH", MUTED, false);
        draw_text(frame, endpoint, area.y, "DESTINATION", MUTED, false);
        draw_text(frame, columns.health, area.y, "HEALTH", MUTED, false);
    } else {
        frame.render_widget(
            Paragraph::new("AUTH")
                .alignment(Alignment::Right)
                .style(Style::default().fg(MUTED)),
            Rect::new(columns.auth.x, area.y, columns.auth.width, 1),
        );
    }
    for (row, &index) in indices[start..end].iter().enumerate() {
        let y = area.y + heading_height + row as u16 * row_height;
        let rect = Rect::new(area.x, y, area.width, row_height);
        let profile = &app.profiles()[index];
        draw_row(
            frame,
            rect,
            profile,
            app.health_state(&profile.id),
            selected_index == Some(index),
        );
        regions.add(
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            MouseTarget::Profile(index),
        );
    }
}

fn draw_row(
    frame: &mut Frame<'_>,
    area: Rect,
    profile: &Profile,
    health: Option<HealthState>,
    selected: bool,
) {
    let columns = Columns::new(area);
    let health = health_label(health);
    let compact_health = columns.endpoint.is_none() && area.height == 1 && health.is_some();
    let auth_column = if compact_health {
        Rect::new(
            columns.health.x.saturating_sub(6),
            area.y,
            columns.auth.width,
            1,
        )
    } else {
        columns.auth
    };
    let name_column = if compact_health {
        Rect::new(
            area.x + 2,
            area.y,
            auth_column.x.saturating_sub(area.x + 3),
            1,
        )
    } else {
        columns.name
    };
    let background = if selected { ACCENT_2 } else { BG };
    // Wide tables use a single row; narrow lists put the destination below
    // the name rather than squeezing three columns into the same line.
    let visual_height = if columns.endpoint.is_some() {
        1
    } else {
        area.height
    };
    frame.render_widget(
        Block::default().style(Style::default().bg(background)),
        Rect::new(area.x, area.y, area.width, visual_height),
    );
    draw_text(
        frame,
        Rect::new(area.x, area.y, 2, 1),
        area.y,
        if selected { "›" } else { " " },
        ACCENT,
        true,
    );
    draw_text(
        frame,
        name_column,
        area.y,
        &profile.name,
        if selected { ACCENT } else { TEXT },
        selected,
    );
    let endpoint = endpoint(profile);
    if let Some(column) = columns.endpoint {
        draw_text(
            frame,
            column,
            area.y,
            &endpoint,
            if selected { TEXT } else { MUTED },
            false,
        );
        if let Some((label, color)) = health {
            draw_text(frame, columns.health, area.y, label, color, false);
        } else {
            draw_text(frame, columns.health, area.y, "—", MUTED, false);
        }
    } else if area.height > 1 {
        let endpoint_width = if health.is_some() {
            columns.health.x.saturating_sub(area.x.saturating_add(3)) as usize
        } else {
            area.width.saturating_sub(3) as usize
        };
        draw_text(
            frame,
            Rect::new(area.x + 2, area.y, endpoint_width as u16, 1),
            area.y + 1,
            &endpoint,
            MUTED,
            false,
        );
        if let Some((label, color)) = health {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(label, Style::default().fg(color))))
                    .alignment(Alignment::Right),
                Rect::new(columns.health.x, area.y + 1, columns.health.width, 1),
            );
        }
    } else if let Some((label, color)) = health {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(label, Style::default().fg(color))))
                .alignment(Alignment::Right),
            Rect::new(columns.health.x, area.y, columns.health.width, 1),
        );
    }
    let auth = match profile.auth {
        AuthMethod::Password { .. } => "PWD",
        AuthMethod::Key { .. } => "KEY",
    };
    if columns.endpoint.is_some() {
        draw_text(
            frame,
            columns.auth,
            area.y,
            auth,
            if selected { ACCENT } else { MUTED },
            selected,
        );
    } else {
        frame.render_widget(
            Paragraph::new(Line::from(vec![Span::styled(
                auth,
                Style::default().fg(if selected { ACCENT } else { MUTED }),
            )]))
            .alignment(Alignment::Right),
            auth_column,
        );
    }
}

fn health_label(state: Option<HealthState>) -> Option<(&'static str, ratatui::style::Color)> {
    match state? {
        HealthState::Checking => Some(("CHECKING", ACCENT)),
        HealthState::Finished(HealthStatus::Healthy) => {
            Some((HealthStatus::Healthy.label(), SUCCESS))
        }
        HealthState::Finished(HealthStatus::Cancelled) => {
            Some((HealthStatus::Cancelled.label(), MUTED))
        }
        HealthState::Finished(status) => Some((status.label(), DANGER)),
    }
}

pub(super) fn endpoint(profile: &Profile) -> String {
    if profile.host.contains(':') && !profile.host.starts_with('[') {
        format!("{}@[{}]:{}", profile.username, profile.host, profile.port)
    } else {
        format!("{}@{}:{}", profile.username, profile.host, profile.port)
    }
}

/// Calculated geometry for tabular connection row items.
///
/// In wide terminals (`width >= 68`), rows are drawn in a single line using a
/// 4-column layout: `CONNECTION` -> `AUTH` -> `DESTINATION` -> `HEALTH`.
///
/// Placing the short, fixed-width `AUTH` tag (`KEY` / `PWD`) immediately after
/// the connection name allows the variable-length `DESTINATION` (`user@host:port`)
/// to stretch naturally to the right without leaving a wide visual void.
///
/// In narrow terminals (`width < 68`), `endpoint` is `None` and each entry takes
/// two visual rows: row 1 displays the name and right-aligned auth tag, and row 2
/// displays the destination address with any health result at the right edge.
struct Columns {
    name: Rect,
    auth: Rect,
    endpoint: Option<Rect>,
    health: Rect,
}

impl Columns {
    /// Compute column boundaries for a given list row rectangle.
    ///
    /// The name column is dynamically scaled (42% of available width, clamped
    /// between 26 and 40 columns) so long hostnames and CJK identifiers remain
    /// readable without crowding out the destination address.
    fn new(area: Rect) -> Self {
        let health_width = 11;
        let health = Rect::new(
            area.right().saturating_sub(health_width),
            area.y,
            health_width,
            1,
        );
        if area.width >= 68 {
            // At the smallest one-line table, trade one name column for the
            // 11-wide health status so realistic user@host:port endpoints do
            // not truncate.
            let compact_table = area.width < 76;
            let available = area
                .width
                .saturating_sub(if compact_table { 12 } else { 10 });
            let min_name_width = if compact_table { 25 } else { 26 };
            let name_width = ((available as u32 * 42) / 100).clamp(min_name_width, 40) as u16;
            let name = Rect::new(area.x + 2, area.y, name_width, 1);
            let auth = Rect::new(name.right() + 2, area.y, 4, 1);
            let endpoint_x = auth.right() + 1;
            let endpoint_width = health.x.saturating_sub(endpoint_x + 1);
            let endpoint = Some(Rect::new(endpoint_x, area.y, endpoint_width, 1));
            Self {
                name,
                auth,
                endpoint,
                health,
            }
        } else {
            let auth = Rect::new(area.right().saturating_sub(5), area.y, 4, 1);
            let name_width = auth.x.saturating_sub(area.x + 3);
            let name = Rect::new(area.x + 2, area.y, name_width, 1);
            Self {
                name,
                auth,
                endpoint: None,
                health,
            }
        }
    }
}

fn draw_text(
    frame: &mut Frame<'_>,
    column: Rect,
    y: u16,
    text: &str,
    color: ratatui::style::Color,
    bold: bool,
) {
    frame.render_widget(
        Paragraph::new(truncate(text, column.width as usize)).style(
            Style::default().fg(color).add_modifier(if bold {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }),
        ),
        Rect::new(column.x, y, column.width, 1),
    );
}

pub(in crate::ui) fn visible_profile_range(
    count: usize,
    selected: usize,
    capacity: usize,
) -> (usize, usize) {
    if count == 0 || capacity == 0 {
        return (0, 0);
    }
    let capacity = capacity.min(count);
    let selected = selected.min(count - 1);
    let start = selected.saturating_sub(capacity / 2).min(count - capacity);
    (start, start + capacity)
}
