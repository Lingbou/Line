use line::{
    app::App,
    config::Profile,
    ssh::{HealthCheckBatch, SshRunner},
};

/// Owns the background health-check batch for the interactive runtime.
///
/// Keeping worker lifetime and result draining here lets the main event loop
/// only ask whether checks are active, start or stop them, and apply updates.
#[derive(Default)]
pub(super) struct HealthChecks {
    batch: Option<HealthCheckBatch>,
}

impl HealthChecks {
    pub(super) fn is_active(&self) -> bool {
        self.batch.is_some()
    }

    pub(super) fn start(&mut self, runner: &SshRunner, profiles: Vec<Profile>) {
        self.batch = None;
        if !profiles.is_empty() {
            self.batch = Some(runner.start_health_checks(profiles));
        }
    }

    /// Stop the active batch because the TUI is leaving the browse screen for
    /// a foreground action, and drop its in-flight row badges.
    pub(super) fn stop(&mut self, app: &mut App) {
        self.batch = None;
        app.clear_checking_health();
    }

    /// Stop an already-cancelled batch while preserving the `CANCELLED` row
    /// status that the application state recorded before returning the action.
    pub(super) fn cancel(&mut self) {
        self.batch = None;
    }

    /// Drain completed checks into the application and retire a finished
    /// batch. Returns whether the screen needs a redraw.
    pub(super) fn apply_results(&mut self, app: &mut App) -> bool {
        let mut redraw = false;
        let finished = if let Some(batch) = self.batch.as_mut() {
            while let Some(update) = batch.try_recv() {
                app.finish_health_check(&update.profile_id, update.status);
                redraw = true;
            }
            batch.is_finished()
        } else {
            false
        };
        if finished {
            self.batch = None;
            app.finish_health_batch();
            redraw = true;
        }
        redraw
    }
}
