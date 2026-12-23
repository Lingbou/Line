use line::{
    app::App,
    config::Profile,
    ssh::{BatchCommandRun, SshRunner},
};

/// Owns the background batch-command run for the interactive runtime.
#[derive(Default)]
pub(super) struct BatchCommandRunner {
    batch: Option<BatchCommandRun>,
}

impl BatchCommandRunner {
    pub(super) fn is_active(&self) -> bool {
        self.batch.is_some()
    }

    pub(super) fn start(&mut self, runner: &SshRunner, profiles: Vec<Profile>, command: &str) {
        self.batch = None;
        if !profiles.is_empty() {
            self.batch = Some(runner.start_command_batch(profiles, command));
        }
    }

    pub(super) fn cancel(&mut self) {
        self.batch = None;
    }

    pub(super) fn apply_results(&mut self, app: &mut App) -> bool {
        let mut redraw = false;
        let finished = if let Some(batch) = self.batch.as_mut() {
            while let Some(result) = batch.try_recv() {
                app.finish_batch_command(result);
                redraw = true;
            }
            batch.is_finished()
        } else {
            false
        };
        if finished {
            self.batch = None;
            app.finish_batch_execution();
            redraw = true;
        }
        redraw
    }
}
