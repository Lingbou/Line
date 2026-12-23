use std::{
    io::{self, IsTerminal},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use crossterm::event::{self, Event, KeyEventKind};
use line::{
    app::{App, AppAction},
    config::ConfigStore,
    ssh::{HealthCheckBatch, SshRunner},
    ui,
};

use super::{
    DynError,
    path::complete_path,
    persistence::{
        delete_profile, load_with_recovery, maybe_recover_runtime_config, refresh_key_choices,
        save_profile,
    },
    session::{connect, transfer},
    terminal::TuiSession,
};

/// Signals that mean "put the terminal back and exit".
///
/// Windows delivers console control events: Ctrl-C as SIGINT, Ctrl-Break as
/// SIGBREAK, and window close or logoff as SIGTERM. It has no SIGHUP/SIGQUIT.
#[cfg(unix)]
const SHUTDOWN_SIGNALS: &[i32] = &[
    signal_hook::consts::SIGTERM,
    signal_hook::consts::SIGHUP,
    signal_hook::consts::SIGINT,
    signal_hook::consts::SIGQUIT,
];

#[cfg(windows)]
const SHUTDOWN_SIGNALS: &[i32] = &[
    signal_hook::consts::SIGTERM,
    signal_hook::consts::SIGINT,
    signal_hook::consts::SIGBREAK,
];

pub(crate) fn run() -> Result<(), DynError> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("line needs an interactive terminal".into());
    }

    let store = ConfigStore::in_home()?;
    let profiles = load_with_recovery(&store, None)?;
    let runner = SshRunner::new(store.root())?;
    let shutdown = Arc::new(AtomicBool::new(false));
    for signal in SHUTDOWN_SIGNALS {
        signal_hook::flag::register(*signal, Arc::clone(&shutdown))?;
    }
    let mut app = App::new(profiles.profiles);
    refresh_key_choices(&store, &mut app)?;

    let mut terminal = TuiSession::enter()?;
    let mut health_checks: Option<HealthCheckBatch> = None;
    terminal.draw(|frame| ui::draw(frame, &mut app))?;
    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        let poll_interval = if health_checks.is_some() {
            Duration::from_millis(25)
        } else {
            Duration::from_millis(250)
        };
        let mut redraw = false;
        if event::poll(poll_interval)? {
            let event = event::read()?;
            let is_release = matches!(&event, Event::Key(key) if key.kind == KeyEventKind::Release);
            if !is_release {
                redraw = true;
                match app.handle_event(event) {
                    AppAction::None => {}
                    AppAction::Quit => break,
                    AppAction::Save(draft) => match save_profile(&store, &app, draft) {
                        Ok((latest, saved)) => {
                            app.set_profiles(latest.profiles);
                            app.finish_save(saved);
                            if let Err(error) = refresh_key_choices(&store, &mut app) {
                                app.set_error(error.to_string());
                            }
                        }
                        Err(error) => {
                            if let Some(restored) =
                                maybe_recover_runtime_config(&store, &mut terminal, &shutdown)?
                            {
                                health_checks = None;
                                app = App::new(restored.profiles);
                                refresh_key_choices(&store, &mut app)?;
                                app.set_status("Restored profiles.json.bak");
                            } else if let Ok(latest) = store.load() {
                                app.set_profiles(latest.profiles);
                                let _ = refresh_key_choices(&store, &mut app);
                                app.set_error(format!(
                                    "{error}\n\nLatest connections were reloaded. Cancel this form and edit the connection again."
                                ));
                            } else {
                                app.set_error(error);
                            }
                        }
                    },
                    AppAction::Delete(id) => match delete_profile(&store, &app, &id) {
                        Ok(latest) => {
                            app.set_profiles(latest.profiles);
                            app.finish_delete(&id);
                            if app.profiles().is_empty() {
                                app.begin_add();
                            }
                            if let Err(error) = refresh_key_choices(&store, &mut app) {
                                app.set_error(error.to_string());
                            }
                        }
                        Err(error) => {
                            if let Some(restored) =
                                maybe_recover_runtime_config(&store, &mut terminal, &shutdown)?
                            {
                                health_checks = None;
                                app = App::new(restored.profiles);
                                refresh_key_choices(&store, &mut app)?;
                                app.set_status("Restored profiles.json.bak");
                            } else {
                                app.cancel_delete();
                            }
                            if let Ok(latest) = store.load() {
                                app.set_profiles(latest.profiles);
                                let _ = refresh_key_choices(&store, &mut app);
                            }
                            if app.status_message().is_none() {
                                app.set_error(error);
                            }
                        }
                    },
                    AppAction::CompletePath(value) => {
                        app.finish_path_completion(complete_path(&value));
                    }
                    AppAction::DeleteKey(private_key) => {
                        let deleted = match store.delete_key_if_unused(&private_key) {
                            Ok(()) => {
                                app.finish_delete_key(&private_key);
                                true
                            }
                            Err(error) => {
                                app.cancel_delete_key();
                                if let Ok(latest) = store.load() {
                                    app.set_profiles(latest.profiles);
                                }
                                let _ = refresh_key_choices(&store, &mut app);
                                app.set_error(error.to_string());
                                false
                            }
                        };
                        if deleted && let Err(error) = refresh_key_choices(&store, &mut app) {
                            app.set_error(error.to_string());
                        }
                    }
                    AppAction::Connect(id) => {
                        health_checks = None;
                        app.clear_checking_health();
                        connect(&store, &runner, &mut terminal, &mut app, &id, &shutdown)?;
                    }
                    AppAction::Transfer(request) => {
                        health_checks = None;
                        app.clear_checking_health();
                        transfer(&store, &runner, &mut terminal, &mut app, request, &shutdown)?;
                    }
                    AppAction::CheckHealth(ids) => {
                        health_checks = None;
                        let profiles = ids
                            .iter()
                            .filter_map(|id| {
                                app.profiles()
                                    .iter()
                                    .find(|profile| &profile.id == id)
                                    .cloned()
                            })
                            .collect::<Vec<_>>();
                        if profiles.is_empty() {
                            app.clear_checking_health();
                        } else {
                            health_checks = Some(runner.start_health_checks(profiles));
                        }
                    }
                    AppAction::CancelHealthChecks => {
                        health_checks = None;
                    }
                }
            }
        }
        let finished = if let Some(batch) = health_checks.as_mut() {
            while let Some(update) = batch.try_recv() {
                app.finish_health_check(&update.profile_id, update.status);
                redraw = true;
            }
            batch.is_finished()
        } else {
            false
        };
        if finished {
            health_checks = None;
        }
        if redraw {
            terminal.draw(|frame| ui::draw(frame, &mut app))?;
        }
    }
    drop(health_checks);

    Ok(())
}
