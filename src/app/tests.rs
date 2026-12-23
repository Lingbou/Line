use std::path::{Path, PathBuf};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use crate::config::{AuthMethod, JumpHop, PortForward, Profile, ProfileHop};

use super::*;

fn profile(id: &str, name: &str) -> Profile {
    Profile {
        id: id.into(),
        name: name.into(),
        host: "example.com".into(),
        port: 22,
        username: "root".into(),
        jump_chain: Vec::new(),
        forwards: Vec::new(),
        forward_only: false,
        auth: AuthMethod::Password {
            password: "secret".into(),
        },
    }
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

#[test]
fn ctrl_f_opens_transfer_for_the_selected_profile() {
    let mut app = App::new(vec![profile("1", "one")]);
    let action = app.handle_key(key(KeyCode::Char('f'), KeyModifiers::CONTROL));

    assert_eq!(action, AppAction::None);
    assert_eq!(app.screen(), Screen::Transfer);
    let state = app.transfer().expect("transfer state");
    assert_eq!(state.profile_id, "1");
    assert_eq!(state.profile_name, "one");
    assert_eq!(state.direction, crate::ssh::TransferDirection::Upload);
    assert_eq!(state.field, TransferField::LocalPath);
}

#[test]
fn transfer_dialog_switches_direction_and_submits_paths() {
    let mut app = App::new(vec![profile("1", "one")]);
    app.begin_transfer();
    {
        let state = app.transfer.as_mut().expect("transfer state");
        state.local_path = "local.txt".into();
        state.remote_path = "/tmp/remote.txt".into();
    }

    app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.transfer().unwrap().field, TransferField::Direction);
    app.handle_key(key(KeyCode::Right, KeyModifiers::NONE));
    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));

    assert!(matches!(
        action,
        AppAction::Transfer(TransferRequest {
            profile_id,
            direction: crate::ssh::TransferDirection::Download,
            local_path,
            remote_path,
        }) if profile_id == "1" && local_path == "local.txt" && remote_path == "/tmp/remote.txt"
    ));
}

#[test]
fn transfer_dialog_rejects_missing_and_unsafe_paths() {
    let mut app = App::new(vec![profile("1", "one")]);
    app.begin_transfer();

    assert_eq!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::None
    );
    assert_eq!(
        app.transfer().unwrap().error.as_deref(),
        Some("Local path cannot be empty")
    );

    app.transfer.as_mut().unwrap().local_path = "-local".into();
    app.transfer.as_mut().unwrap().remote_path = "/tmp/remote".into();
    assert_eq!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::None
    );
    assert_eq!(
        app.transfer().unwrap().error.as_deref(),
        Some("Local path cannot begin with '-'")
    );

    app.transfer.as_mut().unwrap().local_path = "local".into();
    app.transfer.as_mut().unwrap().remote_path = String::new();
    assert_eq!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::None
    );
    assert_eq!(
        app.transfer().unwrap().error.as_deref(),
        Some("Remote path cannot be empty")
    );
}

#[test]
fn transfer_modal_paste_and_outcomes_update_status() {
    let mut app = App::new(vec![profile("1", "one")]);
    app.begin_transfer();
    app.handle_event(Event::Paste("local.txt\n".into()));
    assert_eq!(app.transfer().unwrap().local_path, "local.txt");
    app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    app.handle_event(Event::Paste("/tmp/remote.txt\n".into()));
    assert_eq!(app.transfer().unwrap().remote_path, "/tmp/remote.txt");

    app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.screen(), Screen::Browse);
    assert!(app.transfer().is_none());

    app.begin_transfer();
    app.finish_transfer(crate::ssh::TransferDirection::Upload);
    assert_eq!(app.screen(), Screen::Browse);
    assert_eq!(app.status_message(), Some("Upload complete"));

    app.begin_transfer();
    app.finish_transfer_cancelled();
    assert_eq!(app.status_message(), Some("Transfer cancelled"));
}

#[test]
fn browse_shortcuts_open_forms_and_connect() {
    let mut app = App::new(vec![profile("1", "one"), profile("2", "two")]);
    assert!(matches!(
        app.handle_key(key(KeyCode::Right, KeyModifiers::NONE)),
        AppAction::None
    ));
    assert_eq!(app.selected_index(), Some(1));
    assert!(
        matches!(app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)), AppAction::Connect(id) if id == "2")
    );
    app.handle_key(key(KeyCode::Char('t'), KeyModifiers::CONTROL));
    assert_eq!(app.screen(), Screen::Form);
    app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char('e'), KeyModifiers::CONTROL));
    assert_eq!(app.form().expect("edit form").mode, SaveMode::Edit);
    app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert_eq!(app.screen(), Screen::ConfirmDelete);
    assert!(
        matches!(app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)), AppAction::Delete(id) if id == "2")
    );
}

#[test]
fn ordinary_browse_letters_filter_instead_of_acting_as_shortcuts() {
    let mut app = App::new(vec![profile("1", "one"), profile("2", "two")]);

    for code in [
        KeyCode::Char('h'),
        KeyCode::Char('l'),
        KeyCode::Char('q'),
        KeyCode::Esc,
    ] {
        assert_eq!(
            app.handle_key(key(code, KeyModifiers::NONE)),
            AppAction::None
        );
        assert_eq!(app.screen(), Screen::Browse);
    }
    assert_eq!(app.browse_query(), "");
    assert_eq!(app.selected_index(), Some(0));

    assert_eq!(
        app.handle_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        AppAction::Quit
    );
}

#[test]
fn ctrl_h_and_ctrl_r_request_explicit_health_checks() {
    let mut app = App::new(vec![profile("1", "one"), profile("2", "two")]);

    assert_eq!(
        app.handle_key(key(KeyCode::Char('h'), KeyModifiers::CONTROL)),
        AppAction::CheckHealth(vec!["1".into()])
    );
    assert_eq!(app.health_state("1"), Some(HealthState::Checking));
    assert_eq!(app.health_state("2"), None);

    app.finish_health_check("1", crate::ssh::HealthStatus::Healthy);
    assert_eq!(
        app.health_state("1"),
        Some(HealthState::Finished(crate::ssh::HealthStatus::Healthy))
    );

    assert_eq!(
        app.handle_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL)),
        AppAction::CheckHealth(vec!["1".into(), "2".into()])
    );
    assert_eq!(app.health_state("1"), Some(HealthState::Checking));
    assert_eq!(app.health_state("2"), Some(HealthState::Checking));

    app.handle_event(Event::Paste("two".into()));
    assert_eq!(
        app.handle_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL)),
        AppAction::CheckHealth(vec!["2".into()])
    );
    assert_eq!(
        app.health_state("1"),
        Some(HealthState::Finished(crate::ssh::HealthStatus::Cancelled)),
        "starting a new batch marks superseded checks as cancelled"
    );
    assert_eq!(app.health_state("2"), Some(HealthState::Checking));
}

#[test]
fn escape_cancels_running_health_checks_before_clearing_the_filter() {
    let mut app = App::new(vec![profile("1", "one"), profile("2", "two")]);
    app.handle_event(Event::Paste("one".into()));
    assert_eq!(
        app.handle_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL)),
        AppAction::CheckHealth(vec!["1".into()])
    );

    assert_eq!(
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE)),
        AppAction::CancelHealthChecks
    );
    assert_eq!(app.browse_query(), "one");
    assert_eq!(
        app.health_state("1"),
        Some(HealthState::Finished(crate::ssh::HealthStatus::Cancelled))
    );
    assert!(!app.is_checking_health());
    assert_eq!(app.status_message(), Some("Health checks cancelled"));

    assert_eq!(
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE)),
        AppAction::None
    );
    assert_eq!(app.browse_query(), "");
}

#[test]
fn health_results_ignore_stale_updates_and_profile_changes() {
    let mut app = App::new(vec![profile("1", "one")]);
    app.handle_key(key(KeyCode::Char('h'), KeyModifiers::CONTROL));
    app.finish_health_check("1", crate::ssh::HealthStatus::Healthy);
    app.finish_health_check("1", crate::ssh::HealthStatus::TimedOut);
    assert_eq!(
        app.health_state("1"),
        Some(HealthState::Finished(crate::ssh::HealthStatus::Healthy)),
        "a late result must not replace a completed check"
    );

    let mut changed = app.profiles()[0].clone();
    changed.host = "changed.example.com".into();
    app.set_profiles(vec![changed.clone()]);
    assert_eq!(app.health_state("1"), None);

    app.handle_key(key(KeyCode::Char('h'), KeyModifiers::CONTROL));
    app.finish_health_check("1", crate::ssh::HealthStatus::Healthy);
    app.set_profiles(vec![changed.clone()]);
    assert_eq!(
        app.health_state("1"),
        Some(HealthState::Finished(crate::ssh::HealthStatus::Healthy)),
        "reloading identical profiles keeps their results"
    );
    changed.name = "Renamed".into();
    app.finish_save(changed);
    assert_eq!(app.health_state("1"), None);
}

#[test]
fn clearing_in_flight_checks_does_not_leave_checking_rows() {
    let mut app = App::new(vec![profile("1", "one"), profile("2", "two")]);
    app.handle_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL));
    app.clear_checking_health();
    assert_eq!(app.health_state("1"), None);
    assert_eq!(app.health_state("2"), None);
    assert!(!app.is_checking_health());
}

#[test]
fn active_batch_remains_cancellable_after_its_row_is_invalidated() {
    let mut app = App::new(vec![profile("1", "one")]);
    app.handle_key(key(KeyCode::Char('h'), KeyModifiers::CONTROL));
    let mut changed = app.profiles()[0].clone();
    changed.host = "changed.example.com".into();
    app.set_profiles(vec![changed]);
    assert_eq!(app.health_state("1"), None);
    assert!(
        app.is_checking_health(),
        "the runtime batch is still active even without a visible badge"
    );

    assert_eq!(
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE)),
        AppAction::CancelHealthChecks
    );
    assert!(!app.is_checking_health());
}

#[test]
fn finishing_a_batch_clears_the_active_flag() {
    let mut app = App::new(vec![profile("1", "one")]);
    app.handle_key(key(KeyCode::Char('h'), KeyModifiers::CONTROL));
    app.finish_health_check("1", crate::ssh::HealthStatus::Healthy);
    assert!(app.is_checking_health());
    app.finish_health_batch();
    assert!(!app.is_checking_health());

    let mut unfinished = App::new(vec![profile("2", "two")]);
    unfinished.handle_key(key(KeyCode::Char('h'), KeyModifiers::CONTROL));
    unfinished.finish_health_batch();
    assert_eq!(
        unfinished.health_state("2"),
        Some(HealthState::Finished(crate::ssh::HealthStatus::Failed)),
        "a closed batch must not leave a row checking forever"
    );
}

#[test]
fn changing_a_referenced_jump_profile_invalidates_dependent_health_results() {
    let bastion = profile("bastion", "Bastion");
    let mut target = profile("target", "Target");
    target.jump_chain = vec![JumpHop::Profile(ProfileHop {
        profile_id: "bastion".into(),
    })];
    let mut app = App::new(vec![bastion.clone(), target.clone()]);
    app.handle_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL));
    app.finish_health_check("bastion", crate::ssh::HealthStatus::Healthy);
    app.finish_health_check("target", crate::ssh::HealthStatus::Healthy);

    let mut changed = bastion.clone();
    changed.host = "new-bastion.example.com".into();
    app.set_profiles(vec![changed.clone(), target.clone()]);
    assert_eq!(app.health_state("bastion"), None);
    assert_eq!(app.health_state("target"), None);

    app.handle_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL));
    app.finish_health_check("target", crate::ssh::HealthStatus::Healthy);
    app.set_profiles(vec![changed, target]);
    assert_eq!(
        app.health_state("target"),
        Some(HealthState::Finished(crate::ssh::HealthStatus::Healthy))
    );
}

#[test]
fn browse_filter_matches_names_usernames_and_hosts_case_insensitively() {
    let mut deployment = profile("2", "生产环境");
    deployment.username = "Deploy".into();
    deployment.host = "10.20.30.40".into();
    let mut app = App::new(vec![profile("1", "Staging"), deployment]);

    for (query, expected) in [("staG", 0), ("生产", 1), ("DEPLOY", 1), ("20.30", 1)] {
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
        app.handle_event(Event::Paste(query.into()));
        assert_eq!(app.visible_profile_indices(), &[expected]);
        assert_eq!(app.selected_index(), Some(expected));
    }
    app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
    app.handle_event(Event::Paste("secret".into()));
    assert!(app.visible_profile_indices().is_empty());
}

#[test]
fn filtered_navigation_and_actions_use_actual_profile_indices() {
    let mut app = App::new(vec![
        profile("1", "dev"),
        profile("2", "prod api"),
        profile("3", "staging"),
        profile("4", "prod database"),
    ]);
    app.handle_event(Event::Paste("prod".into()));
    assert_eq!(app.visible_profile_indices(), &[1, 3]);
    assert_eq!(app.selected_index(), Some(1));
    app.handle_mouse_target(MouseTarget::Profile(0));
    assert_eq!(app.selected_index(), Some(1));
    app.handle_mouse_target(MouseTarget::Profile(3));
    assert_eq!(app.selected_index(), Some(3));
    app.handle_key(key(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.selected_index(), Some(1));
    app.handle_key(key(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.selected_index(), Some(3));
    assert_eq!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::Connect("4".into())
    );

    app.handle_key(key(KeyCode::Char('e'), KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().profile_id.as_deref(), Some("4"));
    app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.browse_query(), "prod");
    assert_eq!(app.selected_index(), Some(3));

    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.selected_index(), Some(1));
    app.handle_key(key(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert_eq!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::Delete("2".into())
    );
    app.finish_delete("2");
    assert_eq!(app.browse_query(), "prod");
    assert_eq!(app.visible_profile_indices(), &[2]);
    assert_eq!(app.selected_profile().unwrap().id, "4");
}

#[test]
fn no_filter_results_disable_connection_edit_and_delete() {
    let mut app = App::new(vec![profile("1", "one")]);
    app.handle_event(Event::Paste("missing".into()));
    assert!(app.visible_profile_indices().is_empty());
    assert!(app.selected_profile().is_none());

    for event in [
        key(KeyCode::Enter, KeyModifiers::NONE),
        key(KeyCode::Down, KeyModifiers::NONE),
        key(KeyCode::Char('e'), KeyModifiers::CONTROL),
        key(KeyCode::Char('d'), KeyModifiers::CONTROL),
    ] {
        assert_eq!(app.handle_key(event), AppAction::None);
        assert_eq!(app.screen(), Screen::Browse);
        assert_eq!(app.selected_index(), None);
    }

    for target in [MouseTarget::Connect, MouseTarget::Edit, MouseTarget::Delete] {
        let mut regions = MouseRegions::default();
        regions.add(0, 0, 10, 1, target);
        app.set_mouse_regions(regions);
        assert_eq!(
            app.handle_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 1,
                row: 0,
                modifiers: KeyModifiers::NONE,
            }),
            AppAction::None
        );
        assert_eq!(app.screen(), Screen::Browse);
    }
    app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.visible_profile_indices(), &[0]);
    assert_eq!(app.selected_index(), Some(0));
}

#[test]
fn search_backspace_removes_complete_graphemes_and_escape_clears() {
    let mut app = App::new(vec![profile("1", "生产👩‍💻")]);
    app.handle_key(key(KeyCode::Char('/'), KeyModifiers::NONE));
    assert_eq!(app.browse_query(), "");
    app.handle_key(key(KeyCode::Char('生'), KeyModifiers::NONE));
    app.handle_event(Event::Paste("产👩‍💻\r\n".into()));
    assert_eq!(app.browse_query(), "生产👩‍💻");
    app.handle_key(key(KeyCode::Backspace, KeyModifiers::NONE));
    assert_eq!(app.browse_query(), "生产");
    app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.browse_query(), "");
    assert_eq!(app.screen(), Screen::Browse);
}

#[test]
fn canceled_add_keeps_filter_and_successful_save_reveals_saved_profile() {
    let mut app = App::new(vec![profile("1", "one")]);
    app.handle_event(Event::Paste("missing".into()));
    app.begin_add();
    app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.browse_query(), "missing");
    assert!(app.selected_profile().is_none());

    app.begin_add();
    app.finish_save(profile("2", "new"));
    assert_eq!(app.browse_query(), "");
    assert_eq!(app.visible_profile_indices(), &[0, 1]);
    assert_eq!(app.selected_profile().unwrap().id, "2");
}

#[test]
fn reloading_profiles_refreshes_search_matches() {
    let mut app = App::new(vec![profile("1", "one")]);
    app.handle_event(Event::Paste("prod".into()));
    app.set_profiles(vec![profile("2", "prod api"), profile("3", "dev")]);
    assert_eq!(app.visible_profile_indices(), &[0]);
    assert_eq!(app.selected_profile().unwrap().id, "2");
    app.set_profiles(vec![profile("3", "dev")]);
    assert!(app.selected_profile().is_none());
}

#[test]
fn dialogs_accept_only_documented_confirm_and_cancel_keys() {
    let mut app = App::new(vec![profile("1", "one")]);
    app.handle_key(key(KeyCode::Char('d'), KeyModifiers::CONTROL));

    for code in [
        KeyCode::Char('y'),
        KeyCode::Char('Y'),
        KeyCode::Char('n'),
        KeyCode::Char('N'),
    ] {
        assert_eq!(
            app.handle_key(key(code, KeyModifiers::NONE)),
            AppAction::None
        );
        assert_eq!(app.screen(), Screen::ConfirmDelete);
    }
    app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.screen(), Screen::Browse);

    app.set_error("failure");
    assert_eq!(
        app.handle_key(key(KeyCode::Char('q'), KeyModifiers::NONE)),
        AppAction::None
    );
    assert_eq!(app.screen(), Screen::Error);
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.screen(), Screen::Browse);
}

#[test]
fn key_source_letters_do_not_change_the_selection() {
    for (code, source) in [
        (KeyCode::Char('i'), KeySource::Paste),
        (KeyCode::Char('e'), KeySource::Paste),
        (KeyCode::Char('p'), KeySource::Import),
    ] {
        let mut app = App::new(Vec::new());
        let form = app.form_mut().unwrap();
        form.auth = AuthDraft::Key {
            source,
            value: String::new(),
            public_key: None,
        };
        form.field = FormField::KeySource;

        assert_eq!(
            app.handle_key(key(code, KeyModifiers::NONE)),
            AppAction::None
        );
        assert!(matches!(
            app.form().unwrap().auth,
            AuthDraft::Key {
                source: unchanged,
                ..
            } if unchanged == source
        ));
    }
}

#[test]
fn form_submission_validates_and_emits_draft() {
    let mut app = App::new(Vec::new());
    app.begin_add();
    {
        let form = app.form_mut().unwrap();
        form.name = "New".into();
        form.host = "root@example.com:2200".into();
        form.username.clear();
        form.auth = AuthDraft::Password {
            password: "pw".into(),
        };
    }
    app.form_mut().unwrap().field = FormField::Host;
    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        matches!(action, AppAction::Save(draft) if draft.username == "root" && draft.port == 2200)
    );
}

#[test]
fn enter_saves_when_show_password_has_focus() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.name = "New".into();
    form.host = "example.com".into();
    form.username = "root".into();
    form.auth = AuthDraft::Password {
        password: "pw".into(),
    };
    form.field = FormField::ShowPassword;

    assert!(matches!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::Save(_)
    ));
}

#[test]
fn duplicate_names_are_rejected_case_insensitively() {
    let mut app = App::new(vec![profile("1", "Prod")]);
    app.begin_add();
    let form = app.form_mut().unwrap();
    form.name = "prod".into();
    form.host = "example.org".into();
    form.username = "root".into();
    form.auth = AuthDraft::Password {
        password: "pw".into(),
    };
    assert!(matches!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::None
    ));
    assert_eq!(
        app.form().unwrap().validation_error.as_deref(),
        Some("A connection with this name already exists")
    );
}

#[test]
fn connection_name_must_be_safe_as_one_key_directory_component() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.name = "prod/root".into();
    form.host = "example.org".into();
    form.username = "root".into();

    assert!(matches!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::None
    ));
    assert_eq!(
        app.form().unwrap().validation_error.as_deref(),
        Some("Name cannot contain path separators or use a reserved directory name")
    );
}

#[test]
fn paste_event_inserts_multiline_key() {
    let mut app = App::new(Vec::new());
    app.begin_add();
    app.form_mut().unwrap().auth = AuthDraft::Key {
        source: KeySource::Paste,
        value: String::new(),
        public_key: None,
    };
    app.form_mut().unwrap().field = FormField::KeyValue;
    app.handle_event(Event::Paste("PRIVATE\nKEY".into()));
    assert_eq!(app.form().unwrap().current_text(), Some("PRIVATE\nKEY"));
}

#[test]
fn finish_save_and_delete_update_selection() {
    let mut app = App::new(vec![profile("1", "one")]);
    let mut replacement = profile("1", "renamed");
    replacement.port = 2200;
    app.finish_save(replacement);
    assert_eq!(app.selected_profile().unwrap().name, "renamed");
    app.finish_delete("1");
    assert!(app.selected_profile().is_none());
}

#[test]
fn reloading_a_stale_edit_refreshes_the_password_kept_by_a_blank_field() {
    let mut app = App::new(vec![profile("1", "one")]);
    app.begin_edit();
    let mut changed = profile("1", "one");
    changed.auth = AuthMethod::Password {
        password: "changed elsewhere".into(),
    };
    app.set_profiles(vec![changed]);

    app.form_mut().unwrap().field = FormField::Password;
    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));

    assert!(matches!(
        action,
        AppAction::Save(ProfileDraft {
            auth: AuthDraft::Password { password },
            ..
        }) if password == "changed elsewhere"
    ));
}

#[test]
fn unused_existing_key_requires_confirmation_before_delete_action() {
    let mut app = App::new(Vec::new());
    app.set_available_keys(vec![KeyChoice {
        label: "Key abc".into(),
        private_key: PathBuf::from("keys/.shared/key-abc"),
        public_key: PathBuf::from("keys/.shared/key-abc.pub"),
        used_by: 0,
    }]);
    let form = app.form_mut().unwrap();
    form.auth = AuthDraft::Key {
        source: KeySource::Existing,
        value: "keys/.shared/key-abc".into(),
        public_key: Some("keys/.shared/key-abc.pub".into()),
    };
    form.field = FormField::KeyValue;

    app.handle_key(key(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert_eq!(app.screen(), Screen::ConfirmDeleteKey);
    assert!(matches!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::DeleteKey(path) if path == Path::new("keys/.shared/key-abc")
    ));
}

#[test]
fn second_tab_after_exact_path_completion_advances_the_form() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.auth = AuthDraft::Key {
        source: KeySource::Import,
        value: "/tmp/id_ed25519".into(),
        public_key: None,
    };
    form.field = FormField::KeyValue;

    assert!(matches!(
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE)),
        AppAction::CompletePath(path) if path == "/tmp/id_ed25519"
    ));
    app.finish_path_completion(Ok("/tmp/id_ed25519".into()));
    assert_ne!(app.form().unwrap().field, FormField::KeyValue);
}

#[test]
fn imported_key_accepts_an_optional_public_key_path() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.name = "Imported key".into();
    form.host = "example.org".into();
    form.username = "root".into();
    form.auth = AuthDraft::Key {
        source: KeySource::Import,
        value: "/tmp/private-key".into(),
        public_key: Some("/tmp/public-key".into()),
    };

    assert!(form.fields().contains(&FormField::PublicKey));
    form.field = FormField::PublicKey;
    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));

    assert!(matches!(
        action,
        AppAction::Save(ProfileDraft {
            auth: AuthDraft::Key {
                source: KeySource::Import,
                value,
                public_key: Some(public_key),
            },
            ..
        }) if value == "/tmp/private-key" && public_key == "/tmp/public-key"
    ));
}

#[test]
fn path_completion_targets_the_active_import_path() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.auth = AuthDraft::Key {
        source: KeySource::Import,
        value: "/tmp/private-key".into(),
        public_key: Some("/tmp/public-key".into()),
    };
    form.field = FormField::PublicKey;

    assert!(matches!(
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE)),
        AppAction::CompletePath(path) if path == "/tmp/public-key"
    ));
    app.finish_path_completion(Ok("/tmp/public-key-completed".into()));
    assert!(matches!(
        &app.form().unwrap().auth,
        AuthDraft::Key {
            public_key: Some(public_key),
            ..
        } if public_key == "/tmp/public-key-completed"
    ));
}

#[test]
fn password_paste_drops_one_clipboard_line_ending_but_preserves_spaces() {
    let mut app = App::new(Vec::new());
    app.form_mut().unwrap().field = FormField::Password;
    app.handle_event(Event::Paste("  secret value  \r\n".into()));

    assert!(matches!(
        &app.form().unwrap().auth,
        AuthDraft::Password { password } if password == "  secret value  "
    ));
}

#[test]
fn port_paste_keeps_only_ascii_digits() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.field = FormField::Port;
    form.port.clear();
    form.cursor = 0;

    app.handle_event(Event::Paste("ab12:34\n".into()));

    assert_eq!(app.form().unwrap().port, "1234");
}

#[test]
fn ctrl_left_and_right_jump_words_in_form_fields() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.host = "prod-api-01.us-west.example.com".into();
    form.field = FormField::Host;
    form.cursor = form.host.chars().count();

    // Word boundaries stepping backward
    app.handle_key(key(KeyCode::Left, KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().cursor, 28); // before "com"
    app.handle_key(key(KeyCode::Left, KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().cursor, 20); // before "example"
    app.handle_key(key(KeyCode::Left, KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().cursor, 15); // before "west"
    app.handle_key(key(KeyCode::Left, KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().cursor, 12); // before "us"
    app.handle_key(key(KeyCode::Left, KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().cursor, 9); // before "01"
    app.handle_key(key(KeyCode::Left, KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().cursor, 5); // before "api"
    app.handle_key(key(KeyCode::Left, KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().cursor, 0); // before "prod"

    // Stepping forward
    app.handle_key(key(KeyCode::Right, KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().cursor, 5);
    app.handle_key(key(KeyCode::Right, KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().cursor, 9);
}

#[test]
fn ctrl_w_and_ctrl_backspace_delete_words() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.name = "HongKong_BestAPI-4c4g-Jinyeyun-R".into();
    form.field = FormField::Name;
    form.cursor = form.name.chars().count();

    // Ctrl+W deletes previous word
    app.handle_key(key(KeyCode::Char('w'), KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().name, "HongKong_BestAPI-4c4g-Jinyeyun-");

    // Standard Ctrl+Backspace (sent as KeyCode::Backspace with CONTROL modifier)
    app.handle_key(key(KeyCode::Backspace, KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().name, "HongKong_BestAPI-4c4g-");

    // Terminal-emitted Ctrl+Backspace (sent as 0x08, parsed as Char('h') with CONTROL modifier in Konsole/xterm)
    app.handle_key(key(KeyCode::Char('h'), KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().name, "HongKong_BestAPI-");

    // Alt+Backspace
    app.handle_key(key(KeyCode::Backspace, KeyModifiers::ALT));
    assert_eq!(app.form().unwrap().name, "");
}

#[test]
fn ctrl_a_and_ctrl_e_jump_to_line_boundaries() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.host = "192.168.1.100".into();
    form.field = FormField::Host;
    form.cursor = 5;

    app.handle_key(key(KeyCode::Char('a'), KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().cursor, 0);

    app.handle_key(key(KeyCode::Char('e'), KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().cursor, 13);
}

#[test]
fn ctrl_u_and_ctrl_k_clear_line_segments() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.host = "prefix-target-suffix".into();
    form.field = FormField::Host;
    form.cursor = 13; // after "target"

    app.handle_key(key(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().host, "prefix-target");

    app.handle_key(key(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert_eq!(app.form().unwrap().host, "");
    assert_eq!(app.form().unwrap().cursor, 0);
}

#[test]
fn new_connection_defaults_to_root_and_can_save_with_only_host() {
    let mut app = App::new(Vec::new());
    assert_eq!(app.form().unwrap().username, "root");
    assert_eq!(app.form().unwrap().port, "22");

    let form = app.form_mut().unwrap();
    form.host = "1.2.3.4".into();
    form.auth = AuthDraft::Password {
        password: "secret".into(),
    };

    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        action,
        AppAction::Save(ProfileDraft {
            username,
            port,
            host,
            ..
        }) if username == "root" && port == 22 && host == "1.2.3.4"
    ));
}

#[test]
fn empty_username_and_port_default_to_root_and_22() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.username.clear();
    form.port.clear();
    form.host = "1.2.3.4".into();
    form.auth = AuthDraft::Password {
        password: "secret".into(),
    };

    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        action,
        AppAction::Save(ProfileDraft {
            username,
            port,
            host,
            ..
        }) if username == "root" && port == 22 && host == "1.2.3.4"
    ));
}

#[test]
fn endpoint_shorthand_parses_ssh_and_port_flags() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.host = "ssh -p 2222 deploy@10.0.0.1".into();
    form.auth = AuthDraft::Password {
        password: "secret".into(),
    };

    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        action,
        AppAction::Save(ProfileDraft {
            username,
            port,
            host,
            ..
        }) if username == "deploy" && port == 2222 && host == "10.0.0.1"
    ));
}

#[test]
fn host_command_with_single_jump_populates_profile_draft() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.host = "ssh -J root@124.222.134.112 root@10.77.0.2".into();
    form.auth = AuthDraft::Password {
        password: "secret".into(),
    };

    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        action,
        AppAction::Save(ProfileDraft {
            username,
            host,
            jump_chain,
            ..
        }) if username == "root"
            && host == "10.77.0.2"
            && jump_chain == vec![JumpHop::endpoint(Some("root".into()), "124.222.134.112", 22)]
    ));
}

#[test]
fn editing_profile_keeps_single_jump_chain() {
    let mut existing = profile("1", "one");
    existing.jump_chain = vec![JumpHop::endpoint(
        Some("root".into()),
        "124.222.134.112",
        22,
    )];
    let mut app = App::new(vec![existing]);
    app.begin_edit();

    let draft = app.form().unwrap().draft(app.profiles()).unwrap();

    assert_eq!(
        draft.jump_chain,
        vec![JumpHop::endpoint(
            Some("root".into()),
            "124.222.134.112",
            22
        )]
    );
}

#[test]
fn host_command_with_multi_hop_jump_keeps_hop_order() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.host = "ssh -J root@124.222.134.112,deploy@10.77.0.2:2222 root@10.77.0.3".into();
    form.auth = AuthDraft::Password {
        password: "secret".into(),
    };

    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));

    assert!(matches!(
        action,
        AppAction::Save(ProfileDraft {
            host,
            jump_chain,
            ..
        }) if host == "10.77.0.3"
            && jump_chain == vec![
                JumpHop::endpoint(Some("root".into()), "124.222.134.112", 22),
                JumpHop::endpoint(Some("deploy".into()), "10.77.0.2", 2222),
            ]
    ));
}

#[test]
fn multi_hop_paste_rejects_an_empty_hop() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.host = "ssh -J root@jump-a,,root@jump-b root@10.77.0.2".into();
    form.auth = AuthDraft::Password {
        password: "secret".into(),
    };

    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));

    assert_eq!(action, AppAction::None);
    assert_eq!(
        app.form().unwrap().validation_error.as_deref(),
        Some("Jump chain contains an empty hop")
    );
}

#[test]
fn host_command_with_forwards_extracts_ordered_rules() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.host =
        "ssh -L 8080:localhost:80 -R 127.0.0.1:9000:localhost:3000 -D 1080 -N root@10.77.0.2"
            .into();
    form.auth = AuthDraft::Password {
        password: "secret".into(),
    };

    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));

    assert!(matches!(
        action,
        AppAction::Save(ProfileDraft {
            host,
            username,
            forwards,
            forward_only,
            ..
        }) if host == "10.77.0.2"
            && username == "root"
            && forward_only
            && forwards
                == vec![
                    PortForward::local(None, 8080, "localhost", 80),
                    PortForward::remote(Some("127.0.0.1".into()), 9000, "localhost", 3000),
                    PortForward::dynamic(None, 1080),
                ]
    ));
}

#[test]
fn host_command_with_attached_forward_flags_and_ipv6() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.host = "ssh -L[::1]:8080:[::1]:80 -D127.0.0.1:1080 root@10.77.0.2".into();
    form.auth = AuthDraft::Password {
        password: "secret".into(),
    };

    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));

    assert!(matches!(
        action,
        AppAction::Save(ProfileDraft {
            forwards,
            forward_only,
            ..
        }) if !forward_only
            && forwards
                == vec![
                    PortForward::local(Some("::1".into()), 8080, "::1", 80),
                    PortForward::dynamic(Some("127.0.0.1".into()), 1080),
                ]
    ));
}

#[test]
fn malformed_forward_is_rejected_in_the_form() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.host = "ssh -L 8080:localhost root@10.77.0.2".into();
    form.auth = AuthDraft::Password {
        password: "secret".into(),
    };

    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));

    assert_eq!(action, AppAction::None);
    assert_eq!(
        app.form().unwrap().validation_error.as_deref(),
        Some("-L must use [bind_address:]port:host:hostport")
    );
}

#[test]
fn forward_only_without_rules_is_rejected_in_the_form() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.host = "ssh -N root@10.77.0.2".into();
    form.auth = AuthDraft::Password {
        password: "secret".into(),
    };

    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));

    assert_eq!(action, AppAction::None);
    assert_eq!(
        app.form().unwrap().validation_error.as_deref(),
        Some("Forward-only mode needs at least one -L, -R, or -D rule")
    );
}

#[test]
fn forward_selector_cycles_and_editing_preserves_rules() {
    let mut existing = profile("1", "Target");
    existing.forwards = vec![PortForward::local(
        Some("127.0.0.1".into()),
        8080,
        "localhost",
        80,
    )];
    let mut app = App::new(vec![existing]);
    app.begin_edit();
    assert_eq!(app.form().unwrap().forward_mode, ForwardMode::Shell);
    assert_eq!(
        app.form()
            .unwrap()
            .draft(app.profiles())
            .unwrap()
            .forwards
            .len(),
        1
    );

    app.form_mut().unwrap().set_field(FormField::Forwards);
    app.handle_key(key(KeyCode::Right, KeyModifiers::NONE));
    assert_eq!(app.form().unwrap().forward_mode, ForwardMode::ForwardOnly);
    let forward_only = app.form().unwrap().draft(app.profiles()).unwrap();
    assert!(forward_only.forward_only);
    assert_eq!(forward_only.forwards.len(), 1);

    app.handle_key(key(KeyCode::Right, KeyModifiers::NONE));
    assert_eq!(app.form().unwrap().forward_mode, ForwardMode::None);
    let cleared = app.form().unwrap().draft(app.profiles()).unwrap();
    assert!(cleared.forwards.is_empty());
    assert!(!cleared.forward_only);

    app.handle_key(key(KeyCode::Right, KeyModifiers::NONE));
    assert_eq!(app.form().unwrap().forward_mode, ForwardMode::Shell);
    let restored = app.form().unwrap().draft(app.profiles()).unwrap();
    assert_eq!(restored.forwards.len(), 1);
    assert!(!restored.forward_only);
}

#[test]
fn forward_selector_does_nothing_until_rules_exist() {
    let mut app = App::new(Vec::new());
    app.begin_add();
    app.form_mut().unwrap().set_field(FormField::Forwards);

    app.handle_key(key(KeyCode::Right, KeyModifiers::NONE));

    assert_eq!(app.form().unwrap().forward_mode, ForwardMode::None);
}

#[test]
fn paste_with_forwards_replaces_the_saved_rules() {
    let mut existing = profile("1", "Target");
    existing.forwards = vec![PortForward::local(None, 8080, "localhost", 80)];
    let mut app = App::new(vec![existing]);
    app.begin_edit();
    app.form_mut().unwrap().host = "ssh -L 7777:localhost:70 -N root@example.com".into();

    let draft = app.form().unwrap().draft(app.profiles()).unwrap();

    assert_eq!(
        draft.forwards,
        vec![PortForward::local(None, 7777, "localhost", 70)]
    );
    assert!(draft.forward_only);
}

#[test]
fn jump_selector_cycles_through_direct_saved_profiles_and_custom() {
    let mut app = App::new(vec![profile("1", "Bastion"), profile("2", "Edge")]);
    app.begin_add();
    let form = app.form_mut().unwrap();
    form.field = FormField::Jump;

    let mut seen = vec![format!("{:?}", form.jump.clone())];
    for _ in 0..3 {
        app.handle_key(key(KeyCode::Right, KeyModifiers::NONE));
        seen.push(format!("{:?}", app.form().unwrap().jump.clone()));
    }

    assert_eq!(
        seen,
        vec![
            "Direct".to_owned(),
            r#"Profile("1")"#.to_owned(),
            r#"Profile("2")"#.to_owned(),
            "Custom".to_owned(),
        ]
    );

    app.handle_key(key(KeyCode::Left, KeyModifiers::NONE));
    assert_eq!(app.form().unwrap().jump, JumpChoice::Profile("2".into()));
}

#[test]
fn choosing_a_saved_profile_saves_it_as_the_only_hop() {
    let mut app = App::new(vec![profile("1", "Bastion")]);
    app.begin_add();
    {
        let form = app.form_mut().unwrap();
        form.name = "Target".into();
        form.host = "10.77.0.2".into();
        form.jump = JumpChoice::Profile("1".into());
        form.auth = AuthDraft::Password {
            password: "secret".into(),
        };
    }

    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));

    assert!(matches!(
        action,
        AppAction::Save(ProfileDraft { jump_chain, .. })
            if jump_chain == vec![JumpHop::Profile(ProfileHop { profile_id: "1".into() })]
    ));
}

#[test]
fn choosing_direct_clears_a_saved_chain() {
    let mut existing = profile("1", "Target");
    existing.jump_chain = vec![JumpHop::endpoint(
        Some("root".into()),
        "124.222.134.112",
        22,
    )];
    let mut app = App::new(vec![existing]);
    app.begin_edit();
    app.form_mut().unwrap().jump = JumpChoice::Direct;

    let draft = app.form().unwrap().draft(app.profiles()).unwrap();

    assert!(draft.jump_chain.is_empty());
}

#[test]
fn pasted_jump_chain_still_wins_over_the_selector() {
    let mut app = App::new(vec![profile("1", "Bastion")]);
    app.begin_add();
    {
        let form = app.form_mut().unwrap();
        form.name = "Target".into();
        form.host = "ssh -J root@jump-a,root@jump-b root@10.77.0.2".into();
        form.jump = JumpChoice::Direct;
        form.auth = AuthDraft::Password {
            password: "secret".into(),
        };
    }

    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));

    assert!(matches!(
        action,
        AppAction::Save(ProfileDraft { jump_chain, .. }) if jump_chain.len() == 2
    ));
}

#[test]
fn editing_a_profile_backed_hop_selects_that_profile() {
    let target = {
        let mut target = profile("2", "Target");
        target.jump_chain = vec![JumpHop::Profile(ProfileHop {
            profile_id: "1".into(),
        })];
        target
    };
    let mut app = App::new(vec![profile("1", "Bastion"), target]);
    app.select(1);
    app.begin_edit();

    assert_eq!(app.form().unwrap().jump, JumpChoice::Profile("1".into()));
    assert_eq!(
        app.form()
            .unwrap()
            .draft(app.profiles())
            .unwrap()
            .jump_chain,
        vec![JumpHop::Profile(ProfileHop {
            profile_id: "1".into()
        })]
    );
}

#[test]
fn editing_a_pasted_chain_keeps_the_custom_choice() {
    let mut existing = profile("1", "Target");
    existing.jump_chain = vec![
        JumpHop::endpoint(Some("root".into()), "jump-a", 22),
        JumpHop::endpoint(Some("root".into()), "jump-b", 2222),
    ];
    let mut app = App::new(vec![existing]);
    app.begin_edit();

    assert_eq!(app.form().unwrap().jump, JumpChoice::Custom);
    assert_eq!(
        app.form()
            .unwrap()
            .draft(app.profiles())
            .unwrap()
            .jump_chain,
        vec![
            JumpHop::endpoint(Some("root".into()), "jump-a", 22),
            JumpHop::endpoint(Some("root".into()), "jump-b", 2222),
        ]
    );
}

#[test]
fn editing_profile_keeps_the_whole_multi_hop_chain() {
    let mut existing = profile("1", "one");
    existing.jump_chain = vec![
        JumpHop::endpoint(Some("root".into()), "124.222.134.112", 22),
        JumpHop::endpoint(Some("deploy".into()), "10.77.0.2", 2222),
    ];
    let mut app = App::new(vec![existing]);
    app.begin_edit();

    let draft = app.form().unwrap().draft(app.profiles()).unwrap();

    assert_eq!(draft.jump_chain.len(), 2);
    let second = draft.jump_chain[1]
        .as_endpoint()
        .expect("the pasted chain stores endpoint hops");
    assert_eq!(second.host, "10.77.0.2");
    assert_eq!(second.port, 2222);
}

#[test]
fn empty_import_path_tab_advances_without_error() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.auth = AuthDraft::Key {
        source: KeySource::Import,
        value: String::new(),
        public_key: None,
    };
    form.field = FormField::KeyValue;

    let action = app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(action, AppAction::None);
    assert_eq!(app.form().unwrap().field, FormField::PublicKey);
    assert_eq!(app.form().unwrap().validation_error, None);
}

#[test]
fn port_field_ignores_non_digit_characters() {
    let mut app = App::new(Vec::new());
    let form = app.form_mut().unwrap();
    form.port.clear();
    form.field = FormField::Port;
    form.cursor = 0;

    app.handle_key(key(KeyCode::Char('a'), KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char('8'), KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char('b'), KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char('0'), KeyModifiers::NONE));

    assert_eq!(app.form().unwrap().port, "80");
}

#[test]
fn browse_navigation_supports_page_up_down_home_end_and_query_editing() {
    let profiles: Vec<_> = (0..20)
        .map(|i| profile(&i.to_string(), &format!("Server {i:02}")))
        .collect();
    let mut app = App::new(profiles);

    app.handle_key(key(KeyCode::End, KeyModifiers::NONE));
    assert_eq!(app.selected_index(), Some(19));

    app.handle_key(key(KeyCode::Home, KeyModifiers::NONE));
    assert_eq!(app.selected_index(), Some(0));

    app.handle_key(key(KeyCode::PageDown, KeyModifiers::NONE));
    assert_eq!(app.selected_index(), Some(5));

    app.handle_key(key(KeyCode::PageUp, KeyModifiers::NONE));
    assert_eq!(app.selected_index(), Some(0));

    app.handle_event(Event::Paste("my-test-query".into()));
    assert_eq!(app.browse_query(), "my-test-query");

    app.handle_key(key(KeyCode::Char('w'), KeyModifiers::CONTROL));
    assert_eq!(app.browse_query(), "my-test-");

    app.handle_key(key(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert_eq!(app.browse_query(), "");
}

#[test]
fn ctrl_b_opens_batch_with_the_selected_profile_and_toggles_targets() {
    let mut app = App::new(vec![
        profile("1", "one"),
        profile("2", "two"),
        profile("3", "three"),
    ]);

    assert_eq!(
        app.handle_key(key(KeyCode::Char('b'), KeyModifiers::CONTROL)),
        AppAction::None
    );
    assert_eq!(app.screen(), Screen::Batch);
    let state = app.batch().expect("batch state");
    assert_eq!(state.targets.len(), 3);
    assert_eq!(
        state
            .targets
            .iter()
            .map(|target| target.selected)
            .collect::<Vec<_>>(),
        vec![true, false, false]
    );

    app.handle_key(key(KeyCode::Char(' '), KeyModifiers::NONE));
    assert!(!app.batch().unwrap().targets[0].selected);
    app.handle_key(key(KeyCode::Down, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char(' '), KeyModifiers::NONE));
    assert!(app.batch().unwrap().targets[1].selected);

    app.handle_key(key(KeyCode::Char('a'), KeyModifiers::NONE));
    assert!(
        app.batch()
            .unwrap()
            .targets
            .iter()
            .all(|target| target.selected)
    );
    app.handle_key(key(KeyCode::Char('a'), KeyModifiers::NONE));
    assert!(
        !app.batch()
            .unwrap()
            .targets
            .iter()
            .any(|target| target.selected)
    );
    app.handle_key(key(KeyCode::Char(' '), KeyModifiers::NONE));

    app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.batch().unwrap().field, BatchField::Command);
    app.handle_event(Event::Paste("uptime\n".into()));
    assert_eq!(app.batch().unwrap().command, "uptime");
    let action = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        action,
        AppAction::RunBatch(BatchRequest { command, profile_ids })
            if command == "uptime" && profile_ids == vec!["2".to_owned()]
    ));
    assert_eq!(app.screen(), Screen::BatchResults);
    let results = app.batch_results().expect("batch results");
    assert_eq!(results.entries.len(), 1);
    assert_eq!(results.entries[0].name, "two");
    assert_eq!(results.entries[0].status, BatchResultStatus::Running);
    assert!(results.running);
}

#[test]
fn batch_validation_rejects_empty_command_and_empty_selection() {
    let mut app = App::new(vec![profile("1", "one")]);
    app.handle_key(key(KeyCode::Char('b'), KeyModifiers::CONTROL));
    app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));

    assert_eq!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::None
    );
    assert_eq!(
        app.batch().unwrap().error.as_deref(),
        Some("Command cannot be empty")
    );

    app.handle_event(Event::Paste("uptime".into()));
    app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char(' '), KeyModifiers::NONE));
    assert_eq!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::None
    );
    assert_eq!(
        app.batch().unwrap().error.as_deref(),
        Some("Select at least one connection")
    );

    app.handle_key(key(KeyCode::Char(' '), KeyModifiers::NONE));
    app.batch.as_mut().unwrap().command = "echo one\necho two".into();
    assert_eq!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::None
    );
    assert_eq!(
        app.batch().unwrap().error.as_deref(),
        Some("Command cannot contain control characters")
    );
    app.batch.as_mut().unwrap().command = "echo ok\n".into();
    assert_eq!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::None
    );

    app.batch.as_mut().unwrap().command = "echo trailing ".into();
    assert!(matches!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::RunBatch(BatchRequest { command, .. }) if command == "echo trailing "
    ));
}

#[test]
fn batch_dialog_only_lists_profiles_visible_under_the_filter() {
    let mut app = App::new(vec![profile("1", "one"), profile("2", "two")]);
    app.handle_event(Event::Paste("two".into()));
    assert!(app.begin_batch());

    let targets = &app.batch().unwrap().targets;
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].profile_id, "2");
    assert!(targets[0].selected);
}

#[test]
fn batch_results_update_independently_and_cancel_unfinished_hosts() {
    let mut app = App::new(vec![profile("1", "one"), profile("2", "two")]);
    app.handle_key(key(KeyCode::Char('b'), KeyModifiers::CONTROL));
    app.handle_key(key(KeyCode::Char('a'), KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    app.handle_event(Event::Paste("echo hi".into()));
    assert!(matches!(
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)),
        AppAction::RunBatch(_)
    ));

    app.finish_batch_command(crate::ssh::CommandResult {
        profile_id: "1".into(),
        exit_code: Some(0),
        signal: None,
        timed_out: false,
        cancelled: false,
        stdout: "hi\n".into(),
        stderr: String::new(),
    });
    let results = app.batch_results().unwrap();
    assert_eq!(results.entries[0].status, BatchResultStatus::Succeeded);
    assert_eq!(results.entries[0].stdout, "hi\n");
    assert_eq!(results.entries[1].status, BatchResultStatus::Running);

    assert_eq!(
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE)),
        AppAction::CancelBatch
    );
    let results = app.batch_results().unwrap();
    assert_eq!(results.entries[0].status, BatchResultStatus::Succeeded);
    assert_eq!(results.entries[1].status, BatchResultStatus::Cancelled);
    assert!(!results.running);
    assert_eq!(app.screen(), Screen::BatchResults);

    assert_eq!(
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE)),
        AppAction::None
    );
    assert_eq!(app.screen(), Screen::Browse);
}

#[test]
fn batch_results_map_exit_signal_timeout_and_missing_statuses() {
    let mut app = App::new(vec![profile("1", "one")]);
    for (result, expected) in [
        (
            crate::ssh::CommandResult {
                profile_id: "1".into(),
                exit_code: Some(7),
                signal: None,
                timed_out: false,
                cancelled: false,
                stdout: String::new(),
                stderr: "bad".into(),
            },
            BatchResultStatus::Exited(7),
        ),
        (
            crate::ssh::CommandResult {
                profile_id: "1".into(),
                exit_code: None,
                signal: Some(9),
                timed_out: false,
                cancelled: false,
                stdout: String::new(),
                stderr: String::new(),
            },
            BatchResultStatus::Signaled(9),
        ),
        (
            crate::ssh::CommandResult {
                profile_id: "1".into(),
                exit_code: None,
                signal: None,
                timed_out: true,
                cancelled: false,
                stdout: String::new(),
                stderr: String::new(),
            },
            BatchResultStatus::TimedOut,
        ),
    ] {
        app.handle_key(key(KeyCode::Char('b'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
        app.handle_event(Event::Paste("true".into()));
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
        app.finish_batch_command(result);
        assert_eq!(app.batch_results().unwrap().entries[0].status, expected);
        app.finish_batch_execution();
        app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
    }

    let mut unfinished = App::new(vec![profile("1", "one")]);
    unfinished.handle_key(key(KeyCode::Char('b'), KeyModifiers::CONTROL));
    unfinished.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    unfinished.handle_event(Event::Paste("true".into()));
    unfinished.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    unfinished.finish_batch_execution();
    let results = unfinished.batch_results().unwrap();
    assert_eq!(results.entries[0].status, BatchResultStatus::Failed);
    assert_eq!(results.entries[0].stderr, "command ended without a result");
}

#[test]
fn batch_command_editor_supports_cursors_and_word_deletion() {
    let mut app = App::new(vec![profile("1", "one")]);
    app.handle_key(key(KeyCode::Char('b'), KeyModifiers::CONTROL));
    app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    app.handle_event(Event::Paste("echo hello world".into()));

    app.handle_key(key(KeyCode::Char('w'), KeyModifiers::CONTROL));
    assert_eq!(app.batch().unwrap().command, "echo hello ");
    assert_eq!(app.batch().unwrap().command_cursor, 11);

    app.handle_key(key(KeyCode::Home, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char('x'), KeyModifiers::NONE));
    assert_eq!(app.batch().unwrap().command, "xecho hello ");
    app.handle_key(key(KeyCode::End, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert_eq!(app.batch().unwrap().command, "xecho hello ");
    app.handle_key(key(KeyCode::Delete, KeyModifiers::NONE));
    assert_eq!(app.batch().unwrap().command_cursor, 12);
    app.handle_key(key(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert_eq!(app.batch().unwrap().command, "");
    assert_eq!(app.batch().unwrap().command_cursor, 0);
}
