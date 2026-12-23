use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::{
    App, AppAction, BatchField,
    helpers::{
        insert_char, next_word_boundary, prev_word_boundary, remove_char, remove_char_range,
    },
};

impl App {
    pub(super) fn handle_batch_key(&mut self, key: KeyEvent) -> AppAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Esc => {
                self.cancel_batch_setup();
                return AppAction::None;
            }
            KeyCode::Tab | KeyCode::BackTab => {
                self.batch_next_field();
                return AppAction::None;
            }
            KeyCode::Enter => return self.submit_batch(),
            _ => {}
        }

        let Some(field) = self.batch.as_ref().map(|state| state.field) else {
            return AppAction::None;
        };
        if field == BatchField::Targets {
            match key.code {
                KeyCode::Up => self.batch_move(-1),
                KeyCode::Down => self.batch_move(1),
                KeyCode::Char(' ') => self.batch_toggle_current(),
                KeyCode::Char('a' | 'A') if !ctrl && !alt => self.batch_toggle_all(),
                _ => {}
            }
            return AppAction::None;
        }

        match key.code {
            KeyCode::Char('a') if ctrl => self.batch_command_cursor(0),
            KeyCode::Char('e') if ctrl => {
                let cursor = self
                    .batch
                    .as_ref()
                    .map(|state| state.command.chars().count())
                    .unwrap_or(0);
                self.batch_command_cursor(cursor);
            }
            KeyCode::Char('u') if ctrl => {
                let Some(state) = self.batch.as_mut() else {
                    return AppAction::None;
                };
                let cursor = state.command_cursor;
                if cursor > 0 {
                    remove_char_range(&mut state.command, 0, cursor);
                    state.command_cursor = 0;
                    state.error = None;
                }
            }
            KeyCode::Char('k') if ctrl => {
                let Some(state) = self.batch.as_mut() else {
                    return AppAction::None;
                };
                let cursor = state.command_cursor;
                let len = state.command.chars().count();
                if cursor < len {
                    remove_char_range(&mut state.command, cursor, len);
                    state.error = None;
                }
            }
            KeyCode::Char('w' | 'h') if ctrl => delete_previous_word(self),
            KeyCode::Char('d') if alt => delete_next_word(self),
            KeyCode::Char(character) if !ctrl && !alt && !character.is_control() => {
                let Some(state) = self.batch.as_mut() else {
                    return AppAction::None;
                };
                let cursor = state.command_cursor;
                insert_char(&mut state.command, cursor, character);
                state.command_cursor = cursor + 1;
                state.error = None;
            }
            KeyCode::Backspace if ctrl || alt => delete_previous_word(self),
            KeyCode::Backspace => {
                let Some(state) = self.batch.as_mut() else {
                    return AppAction::None;
                };
                let cursor = state.command_cursor;
                if cursor > 0 {
                    remove_char(&mut state.command, cursor - 1);
                    state.command_cursor = cursor - 1;
                    state.error = None;
                }
            }
            KeyCode::Delete if ctrl || alt => delete_next_word(self),
            KeyCode::Delete => {
                let Some(state) = self.batch.as_mut() else {
                    return AppAction::None;
                };
                let cursor = state.command_cursor;
                remove_char(&mut state.command, cursor);
                state.error = None;
            }
            KeyCode::Left if ctrl || alt => {
                if let Some(state) = self.batch.as_ref() {
                    let cursor = prev_word_boundary(&state.command, state.command_cursor);
                    self.batch_command_cursor(cursor);
                }
            }
            KeyCode::Left => {
                let cursor = self
                    .batch
                    .as_ref()
                    .map(|state| state.command_cursor.saturating_sub(1))
                    .unwrap_or(0);
                self.batch_command_cursor(cursor);
            }
            KeyCode::Right if ctrl || alt => {
                if let Some(state) = self.batch.as_ref() {
                    let cursor = next_word_boundary(&state.command, state.command_cursor);
                    self.batch_command_cursor(cursor);
                }
            }
            KeyCode::Right => {
                let cursor = self
                    .batch
                    .as_ref()
                    .map(|state| (state.command_cursor + 1).min(state.command.chars().count()))
                    .unwrap_or(0);
                self.batch_command_cursor(cursor);
            }
            KeyCode::Home => self.batch_command_cursor(0),
            KeyCode::End => {
                let cursor = self
                    .batch
                    .as_ref()
                    .map(|state| state.command.chars().count())
                    .unwrap_or(0);
                self.batch_command_cursor(cursor);
            }
            _ => {}
        }
        AppAction::None
    }

    pub(super) fn handle_batch_results_key(&mut self, key: KeyEvent) -> AppAction {
        match key.code {
            KeyCode::Esc => {
                let running = self
                    .batch_results
                    .as_ref()
                    .is_some_and(|results| results.running);
                if running {
                    return self.cancel_batch_execution();
                }
                self.close_batch_results();
            }
            KeyCode::Enter
                if self
                    .batch_results
                    .as_ref()
                    .is_some_and(|results| !results.running) =>
            {
                self.close_batch_results();
            }
            KeyCode::Up => self.batch_result_move(-1),
            KeyCode::Down => self.batch_result_move(1),
            KeyCode::PageUp => self.batch_result_scroll(-6),
            KeyCode::PageDown => self.batch_result_scroll(6),
            KeyCode::Home => self.batch_result_scroll(i32::MIN),
            KeyCode::End => self.batch_result_scroll(i32::MAX),
            _ => {}
        }
        AppAction::None
    }
}

fn delete_previous_word(app: &mut App) {
    let Some(state) = app.batch.as_mut() else {
        return;
    };
    let cursor = state.command_cursor;
    let target = prev_word_boundary(&state.command, cursor);
    remove_char_range(&mut state.command, target, cursor);
    state.command_cursor = target;
    state.error = None;
}

fn delete_next_word(app: &mut App) {
    let Some(state) = app.batch.as_mut() else {
        return;
    };
    let cursor = state.command_cursor;
    let target = next_word_boundary(&state.command, cursor);
    remove_char_range(&mut state.command, cursor, target);
    state.error = None;
}
