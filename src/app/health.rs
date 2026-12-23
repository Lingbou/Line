use crate::{
    config::{JumpHop, Profile},
    ssh::HealthStatus,
};

use super::{App, AppAction, HealthState};

impl App {
    /// Current in-memory health state for a saved profile.
    #[must_use]
    pub fn health_state(&self, profile_id: &str) -> Option<HealthState> {
        self.health.get(profile_id).copied()
    }

    /// Whether any health check in the current batch is still running.
    #[must_use]
    pub fn is_checking_health(&self) -> bool {
        self.health_batch_active
            || self
                .health
                .values()
                .any(|state| matches!(state, HealthState::Checking))
    }

    /// Apply a result from the runtime. Late results for superseded,
    /// completed, removed, or changed profiles are ignored.
    pub fn finish_health_check(&mut self, profile_id: &str, status: HealthStatus) {
        if !self.profiles.iter().any(|profile| profile.id == profile_id) {
            return;
        }
        if matches!(self.health.get(profile_id), Some(HealthState::Checking)) {
            self.health
                .insert(profile_id.to_owned(), HealthState::Finished(status));
        }
    }

    /// Drop any in-flight badges, for example before suspending the TUI for a
    /// session or transfer that supersedes background probing.
    pub fn clear_checking_health(&mut self) {
        self.health
            .retain(|_, state| !matches!(state, HealthState::Checking));
        self.health_batch_active = false;
    }

    /// Mark the runtime's active health-check batch as complete.
    pub fn finish_health_batch(&mut self) {
        self.health_batch_active = false;
        for state in self.health.values_mut() {
            if matches!(state, HealthState::Checking) {
                *state = HealthState::Finished(HealthStatus::Failed);
            }
        }
    }

    pub(super) fn retain_health_for_profiles(&mut self, previous: &[Profile], current: &[Profile]) {
        let mut changed_ids = previous
            .iter()
            .filter(|old| current.iter().find(|new| new.id == old.id) != Some(*old))
            .map(|old| old.id.clone())
            .collect::<Vec<_>>();
        changed_ids.extend(
            current
                .iter()
                .filter(|new| !previous.iter().any(|old| old.id == new.id))
                .map(|new| new.id.clone()),
        );

        self.health.retain(|id, _| {
            let Some(old) = previous.iter().find(|profile| &profile.id == id) else {
                return false;
            };
            let Some(new) = current.iter().find(|profile| &profile.id == id) else {
                return false;
            };
            old == new
                && !changed_ids
                    .iter()
                    .any(|changed| profile_depends_on(new, changed))
        });
    }

    pub(super) fn invalidate_health_for_profile(&mut self, changed_id: &str) {
        self.health.remove(changed_id);
        let dependents = self
            .profiles
            .iter()
            .filter(|profile| profile_depends_on(profile, changed_id))
            .map(|profile| profile.id.clone())
            .collect::<Vec<_>>();
        for id in dependents {
            self.health.remove(&id);
        }
    }

    pub(super) fn check_selected_health(&mut self) -> AppAction {
        let Some(profile_id) = self.selected_profile().map(|profile| profile.id.clone()) else {
            return AppAction::None;
        };
        self.begin_health_checks(vec![profile_id])
    }

    pub(super) fn check_visible_health(&mut self) -> AppAction {
        let ids = self
            .visible_profiles
            .iter()
            .filter_map(|&index| self.profiles.get(index))
            .map(|profile| profile.id.clone())
            .collect::<Vec<_>>();
        self.begin_health_checks(ids)
    }

    fn begin_health_checks(&mut self, ids: Vec<String>) -> AppAction {
        if ids.is_empty() {
            return AppAction::None;
        }
        self.mark_checking_as_cancelled();
        for id in &ids {
            self.health.insert(id.clone(), HealthState::Checking);
        }
        self.health_batch_active = true;
        self.status_message = None;
        AppAction::CheckHealth(ids)
    }

    pub(super) fn cancel_health_checks(&mut self) -> AppAction {
        if !self.is_checking_health() {
            return AppAction::None;
        }
        self.mark_checking_as_cancelled();
        self.health_batch_active = false;
        self.status_message = Some("Health checks cancelled".into());
        AppAction::CancelHealthChecks
    }

    fn mark_checking_as_cancelled(&mut self) {
        for state in self.health.values_mut() {
            if matches!(state, HealthState::Checking) {
                *state = HealthState::Finished(HealthStatus::Cancelled);
            }
        }
    }
}

fn profile_depends_on(profile: &Profile, profile_id: &str) -> bool {
    profile
        .jump_chain
        .iter()
        .any(|hop| matches!(hop, JumpHop::Profile(reference) if reference.profile_id == profile_id))
}
