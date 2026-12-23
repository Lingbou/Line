use crate::{config::Profile, ssh::CommandResult};

use super::{
    App, AppAction, BatchEntry, BatchField, BatchRequest, BatchResultStatus, BatchResultsState,
    BatchState, BatchTarget, Screen,
};

impl App {
    #[must_use]
    pub fn batch(&self) -> Option<&BatchState> {
        self.batch.as_ref()
    }

    #[must_use]
    pub fn batch_results(&self) -> Option<&BatchResultsState> {
        self.batch_results.as_ref()
    }

    pub fn set_batch_output_scroll_limit(&mut self, limit: u16) {
        if let Some(results) = self.batch_results.as_mut() {
            results.output_scroll_limit = limit;
            results.output_scroll = results.output_scroll.min(limit);
        }
    }

    /// Open the batch dialog over the profiles currently visible in browse.
    pub fn begin_batch(&mut self) -> bool {
        let Some(selected_id) = self.selected_profile().map(|profile| profile.id.clone()) else {
            return false;
        };
        let targets = self
            .visible_profiles
            .iter()
            .filter_map(|&index| self.profiles.get(index))
            .map(|profile| BatchTarget {
                profile_id: profile.id.clone(),
                name: profile.name.clone(),
                endpoint: endpoint(profile),
                selected: profile.id == selected_id,
            })
            .collect::<Vec<_>>();
        if targets.is_empty() {
            return false;
        }
        let cursor = targets
            .iter()
            .position(|target| target.selected)
            .unwrap_or(0);
        self.batch = Some(BatchState {
            targets,
            cursor,
            field: BatchField::Targets,
            command: String::new(),
            command_cursor: 0,
            error: None,
        });
        self.status_message = None;
        self.screen = Screen::Batch;
        true
    }

    pub(super) fn cancel_batch_setup(&mut self) {
        self.batch = None;
        self.screen = Screen::Browse;
    }

    pub(super) fn batch_next_field(&mut self) {
        let Some(state) = self.batch.as_mut() else {
            return;
        };
        state.field = match state.field {
            BatchField::Targets => BatchField::Command,
            BatchField::Command => BatchField::Targets,
        };
        state.command_cursor = state.command.chars().count();
        state.error = None;
    }

    pub(super) fn batch_move(&mut self, delta: i32) {
        let Some(state) = self.batch.as_mut() else {
            return;
        };
        if state.targets.is_empty() {
            return;
        }
        let next = (state.cursor as i64 + i64::from(delta)).rem_euclid(state.targets.len() as i64)
            as usize;
        state.cursor = next;
        state.error = None;
    }

    pub(super) fn batch_toggle_current(&mut self) {
        let Some(state) = self.batch.as_mut() else {
            return;
        };
        if let Some(target) = state.targets.get_mut(state.cursor) {
            target.selected = !target.selected;
            state.error = None;
        }
    }

    pub(super) fn batch_toggle_all(&mut self) {
        let Some(state) = self.batch.as_mut() else {
            return;
        };
        let select_all = !state.targets.iter().all(|target| target.selected);
        for target in &mut state.targets {
            target.selected = select_all;
        }
        state.error = None;
    }

    pub(super) fn batch_command_cursor(&mut self, cursor: usize) {
        if let Some(state) = self.batch.as_mut() {
            state.command_cursor = cursor;
            state.error = None;
        }
    }

    pub(super) fn batch_focus(&mut self, field: BatchField) {
        if let Some(state) = self.batch.as_mut() {
            state.field = field;
            if field == BatchField::Command {
                state.command_cursor = state.command.chars().count();
            }
            state.error = None;
        }
    }

    pub(super) fn batch_toggle_at(&mut self, index: usize) {
        if let Some(state) = self.batch.as_mut()
            && let Some(target) = state.targets.get_mut(index)
        {
            state.cursor = index;
            target.selected = !target.selected;
            state.error = None;
        }
    }

    pub(super) fn submit_batch(&mut self) -> AppAction {
        let Some(state) = self.batch.as_ref() else {
            return AppAction::None;
        };
        let command = state.command.trim().to_owned();
        let selected = state
            .targets
            .iter()
            .filter(|target| target.selected)
            .cloned()
            .collect::<Vec<_>>();
        let error = if command.is_empty() {
            Some("Command cannot be empty")
        } else if command.chars().any(char::is_control) {
            Some("Command cannot contain control characters")
        } else if selected.is_empty() {
            Some("Select at least one connection")
        } else {
            None
        };
        if let Some(error) = error {
            if let Some(state) = self.batch.as_mut() {
                state.error = Some(error.into());
            }
            return AppAction::None;
        }

        let profile_ids = selected
            .iter()
            .map(|target| target.profile_id.clone())
            .collect::<Vec<_>>();
        let entries = selected
            .into_iter()
            .map(|target| BatchEntry {
                profile_id: target.profile_id,
                name: target.name,
                endpoint: target.endpoint,
                status: BatchResultStatus::Running,
                stdout: String::new(),
                stderr: String::new(),
            })
            .collect();
        self.batch = None;
        self.batch_results = Some(BatchResultsState {
            command: command.clone(),
            entries,
            selected: 0,
            output_scroll: 0,
            output_scroll_limit: 0,
            running: true,
        });
        self.screen = Screen::BatchResults;
        AppAction::RunBatch(BatchRequest {
            command,
            profile_ids,
        })
    }

    /// Apply one host result to a still-running row in the results view.
    pub fn finish_batch_command(&mut self, result: CommandResult) {
        let Some(results) = self.batch_results.as_mut() else {
            return;
        };
        let Some(entry) = results.entries.iter_mut().find(|entry| {
            entry.profile_id == result.profile_id && entry.status == BatchResultStatus::Running
        }) else {
            return;
        };
        entry.status = if result.cancelled {
            BatchResultStatus::Cancelled
        } else if result.timed_out {
            BatchResultStatus::TimedOut
        } else if let Some(signal) = result.signal {
            BatchResultStatus::Signaled(signal)
        } else if let Some(code) = result.exit_code {
            if code == 0 {
                BatchResultStatus::Succeeded
            } else {
                BatchResultStatus::Exited(code)
            }
        } else {
            BatchResultStatus::Failed
        };
        entry.stdout = result.stdout;
        entry.stderr = result.stderr;
    }

    /// Mark the runtime batch as closed; any row without a result fails
    /// instead of staying `RUNNING` indefinitely.
    pub fn finish_batch_execution(&mut self) {
        let Some(results) = self.batch_results.as_mut() else {
            return;
        };
        results.running = false;
        for entry in &mut results.entries {
            if entry.status == BatchResultStatus::Running {
                entry.status = BatchResultStatus::Failed;
                if entry.stderr.is_empty() {
                    entry.stderr = "command ended without a result".into();
                }
            }
        }
    }

    pub(super) fn cancel_batch_execution(&mut self) -> AppAction {
        let Some(results) = self.batch_results.as_mut() else {
            return AppAction::None;
        };
        if !results.running {
            return AppAction::None;
        }
        results.running = false;
        for entry in &mut results.entries {
            if entry.status == BatchResultStatus::Running {
                entry.status = BatchResultStatus::Cancelled;
            }
        }
        AppAction::CancelBatch
    }

    pub(super) fn close_batch_results(&mut self) {
        self.batch_results = None;
        self.screen = Screen::Browse;
    }

    pub(super) fn batch_result_move(&mut self, delta: i32) {
        let Some(results) = self.batch_results.as_mut() else {
            return;
        };
        if results.entries.is_empty() {
            return;
        }
        results.selected = (results.selected as i64 + i64::from(delta))
            .rem_euclid(results.entries.len() as i64) as usize;
        results.output_scroll = 0;
    }

    pub(super) fn select_batch_result(&mut self, index: usize) {
        if let Some(results) = self.batch_results.as_mut()
            && index < results.entries.len()
        {
            results.selected = index;
            results.output_scroll = 0;
        }
    }

    pub(super) fn batch_result_scroll(&mut self, delta: i32) {
        let Some(results) = self.batch_results.as_mut() else {
            return;
        };
        results.output_scroll = if delta < 0 {
            results
                .output_scroll
                .saturating_sub(delta.unsigned_abs().min(u16::MAX as u32) as u16)
        } else {
            results
                .output_scroll
                .saturating_add(delta.min(u16::MAX as i32) as u16)
                .min(results.output_scroll_limit)
        };
    }
}

fn endpoint(profile: &Profile) -> String {
    if profile.host.contains(':') && !profile.host.starts_with('[') {
        format!("{}@[{}]:{}", profile.username, profile.host, profile.port)
    } else {
        format!("{}@{}:{}", profile.username, profile.host, profile.port)
    }
}
