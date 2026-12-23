use crate::ssh::TransferDirection;

use super::{App, AppAction, Screen, TransferField, TransferRequest, TransferState};

impl TransferState {
    pub(super) const FIELDS: [TransferField; 3] = [
        TransferField::LocalPath,
        TransferField::RemotePath,
        TransferField::Direction,
    ];

    pub(super) fn set_field(&mut self, field: TransferField) {
        self.field = field;
        self.cursor = self
            .current_text()
            .map(|text| text.chars().count())
            .unwrap_or(0);
    }

    pub(super) fn current_text(&self) -> Option<&str> {
        match self.field {
            TransferField::LocalPath => Some(&self.local_path),
            TransferField::RemotePath => Some(&self.remote_path),
            TransferField::Direction => None,
        }
    }

    pub(super) fn current_text_mut(&mut self) -> Option<&mut String> {
        match self.field {
            TransferField::LocalPath => Some(&mut self.local_path),
            TransferField::RemotePath => Some(&mut self.remote_path),
            TransferField::Direction => None,
        }
    }
}

impl App {
    /// Open the transfer dialog for the selected connection.
    pub fn begin_transfer(&mut self) -> bool {
        let Some(profile) = self.selected_profile().cloned() else {
            return false;
        };
        self.transfer = Some(TransferState {
            profile_id: profile.id,
            profile_name: profile.name,
            direction: TransferDirection::Upload,
            local_path: String::new(),
            remote_path: String::new(),
            field: TransferField::LocalPath,
            cursor: 0,
            error: None,
        });
        self.status_message = None;
        self.screen = Screen::Transfer;
        true
    }

    pub fn transfer(&self) -> Option<&TransferState> {
        self.transfer.as_ref()
    }

    pub fn cancel_transfer(&mut self) {
        self.transfer = None;
        self.screen = Screen::Browse;
    }

    pub fn finish_transfer(&mut self, direction: TransferDirection) {
        self.transfer = None;
        self.screen = Screen::Browse;
        self.status_message = Some(
            match direction {
                TransferDirection::Upload => "Upload complete",
                TransferDirection::Download => "Download complete",
            }
            .into(),
        );
    }

    pub fn finish_transfer_cancelled(&mut self) {
        self.transfer = None;
        self.screen = Screen::Browse;
        self.status_message = Some("Transfer cancelled".into());
    }

    pub(super) fn transfer_next(&mut self, backwards: bool) {
        let Some(state) = self.transfer.as_mut() else {
            return;
        };
        let fields = TransferState::FIELDS;
        let index = fields
            .iter()
            .position(|field| *field == state.field)
            .unwrap_or(0);
        let delta = if backwards { -1 } else { 1 };
        let next = (index as i32 + delta).rem_euclid(fields.len() as i32) as usize;
        state.set_field(fields[next]);
    }

    pub(super) fn submit_transfer(&mut self) -> AppAction {
        let Some(state) = self.transfer.as_ref() else {
            return AppAction::None;
        };
        let local = state.local_path.clone();
        let remote = state.remote_path.clone();
        let direction = state.direction;
        let profile_id = state.profile_id.clone();

        let error = if local.trim().is_empty() {
            Some("Local path cannot be empty")
        } else if local.starts_with('-') {
            Some("Local path cannot begin with '-'")
        } else if local.chars().any(char::is_control) {
            Some("Local path cannot contain control characters")
        } else if remote.trim().is_empty() {
            Some("Remote path cannot be empty")
        } else if remote.chars().any(char::is_control) {
            Some("Remote path cannot contain control characters")
        } else {
            None
        };
        if let Some(error) = error {
            if let Some(state) = self.transfer.as_mut() {
                state.error = Some(error.into());
            }
            return AppAction::None;
        }
        if let Some(state) = self.transfer.as_mut() {
            state.error = None;
        }
        AppAction::Transfer(TransferRequest {
            profile_id,
            direction,
            local_path: local,
            remote_path: remote,
        })
    }
}
