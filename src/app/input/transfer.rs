use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::{
    App, AppAction, TransferField,
    helpers::{
        insert_char, next_word_boundary, prev_word_boundary, remove_char, remove_char_range,
    },
};

impl App {
    pub(super) fn handle_transfer_key(&mut self, key: KeyEvent) -> AppAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Esc => {
                self.cancel_transfer();
                return AppAction::None;
            }
            KeyCode::Enter => return self.submit_transfer(),
            KeyCode::Tab => {
                self.transfer_next(false);
                return AppAction::None;
            }
            KeyCode::BackTab => {
                self.transfer_next(true);
                return AppAction::None;
            }
            KeyCode::Up => {
                self.transfer_next(true);
                return AppAction::None;
            }
            KeyCode::Down => {
                self.transfer_next(false);
                return AppAction::None;
            }
            _ => {}
        }

        let Some(field) = self.transfer.as_ref().map(|state| state.field) else {
            return AppAction::None;
        };
        if field == TransferField::Direction {
            if matches!(
                key.code,
                KeyCode::Left | KeyCode::Right | KeyCode::Char(' ')
            ) && let Some(state) = self.transfer.as_mut()
            {
                state.direction = state.direction.flipped();
                state.error = None;
            }
            return AppAction::None;
        }

        let Some(state) = self.transfer.as_mut() else {
            return AppAction::None;
        };
        match key.code {
            KeyCode::Char('a') if ctrl => state.cursor = 0,
            KeyCode::Char('e') if ctrl => {
                state.cursor = state
                    .current_text()
                    .map(|text| text.chars().count())
                    .unwrap_or(0);
            }
            KeyCode::Char('u') if ctrl => {
                let cursor = state.cursor;
                if cursor > 0
                    && let Some(text) = state.current_text_mut()
                {
                    remove_char_range(text, 0, cursor);
                    state.cursor = 0;
                    state.error = None;
                }
            }
            KeyCode::Char('k') if ctrl => {
                let cursor = state.cursor;
                if let Some(text) = state.current_text_mut() {
                    let len = text.chars().count();
                    if cursor < len {
                        remove_char_range(text, cursor, len);
                        state.error = None;
                    }
                }
            }
            KeyCode::Char('w' | 'h') if ctrl => delete_previous_word(state),
            KeyCode::Char('d') if alt => delete_next_word(state),
            KeyCode::Char(character) if !ctrl && !alt && !character.is_control() => {
                let cursor = state.cursor;
                if let Some(text) = state.current_text_mut() {
                    insert_char(text, cursor, character);
                    state.cursor = cursor + 1;
                    state.error = None;
                }
            }
            KeyCode::Backspace if ctrl || alt => delete_previous_word(state),
            KeyCode::Backspace => {
                let cursor = state.cursor;
                if cursor > 0
                    && let Some(text) = state.current_text_mut()
                {
                    remove_char(text, cursor - 1);
                    state.cursor = cursor - 1;
                    state.error = None;
                }
            }
            KeyCode::Delete if ctrl || alt => delete_next_word(state),
            KeyCode::Delete => {
                let cursor = state.cursor;
                if let Some(text) = state.current_text_mut() {
                    remove_char(text, cursor);
                    state.error = None;
                }
            }
            KeyCode::Left if ctrl || alt => {
                if let Some(text) = state.current_text() {
                    state.cursor = prev_word_boundary(text, state.cursor);
                }
            }
            KeyCode::Left => state.cursor = state.cursor.saturating_sub(1),
            KeyCode::Right if ctrl || alt => {
                if let Some(text) = state.current_text() {
                    state.cursor = next_word_boundary(text, state.cursor);
                }
            }
            KeyCode::Right => {
                let max = state
                    .current_text()
                    .map(|text| text.chars().count())
                    .unwrap_or(0);
                state.cursor = (state.cursor + 1).min(max);
            }
            KeyCode::Home => state.cursor = 0,
            KeyCode::End => {
                state.cursor = state
                    .current_text()
                    .map(|text| text.chars().count())
                    .unwrap_or(0);
            }
            _ => {}
        }
        AppAction::None
    }
}

fn delete_previous_word(state: &mut super::super::TransferState) {
    let cursor = state.cursor;
    let Some(target) = state
        .current_text()
        .map(|text| prev_word_boundary(text, cursor))
    else {
        return;
    };
    if let Some(text) = state.current_text_mut() {
        remove_char_range(text, target, cursor);
    }
    state.cursor = target;
    state.error = None;
}

fn delete_next_word(state: &mut super::super::TransferState) {
    let cursor = state.cursor;
    let Some(target) = state
        .current_text()
        .map(|text| next_word_boundary(text, cursor))
    else {
        return;
    };
    if let Some(text) = state.current_text_mut() {
        remove_char_range(text, cursor, target);
    }
    state.error = None;
}
