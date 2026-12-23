use std::path::PathBuf;

use crate::config::{JumpHop, PortForward};
use crate::ssh::{HealthStatus, TransferDirection};

/// The default SSH port used when a form is opened.
pub const DEFAULT_PORT: u16 = 22;

/// A value being assembled by the profile form.
///
/// For key authentication, [`KeySource`] tells the adapter whether `value` is
/// a file path, a relative path to an existing key, or pasted private-key
/// text. `public_key` is an optional source path for an imported key and
/// optional pasted public-key text for a pasted key. The storage adapter can
/// derive the public half with `ssh-keygen` when it is absent.
#[derive(Clone, PartialEq, Eq)]
pub enum AuthDraft {
    Password {
        password: String,
    },
    Key {
        source: KeySource,
        value: String,
        public_key: Option<String>,
    },
}

impl std::fmt::Debug for AuthDraft {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Password { .. } => formatter.write_str("Password { password: <redacted> }"),
            Self::Key { source, .. } => formatter
                .debug_struct("Key")
                .field("source", source)
                .field("value", &"<redacted>")
                .field("public_key", &"<redacted>")
                .finish(),
        }
    }
}

/// Whether a key field is a path to import, a path already in `~/.line/keys`,
/// or literal pasted key material.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    Import,
    Existing,
    Paste,
}

impl KeySource {
    pub const ALL: [Self; 3] = [Self::Import, Self::Existing, Self::Paste];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Import => "Import new key",
            Self::Existing => "Choose existing key",
            Self::Paste => "Paste key",
        }
    }

    pub(super) fn next(self, delta: i32) -> Self {
        let current = Self::ALL
            .iter()
            .position(|candidate| *candidate == self)
            .unwrap_or(0) as i32;
        let next = (current + delta).rem_euclid(Self::ALL.len() as i32) as usize;
        Self::ALL[next]
    }
}

/// Whether a form creates or edits a profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveMode {
    Add,
    Edit,
}

/// Data emitted when the user submits the profile form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileDraft {
    pub mode: SaveMode,
    pub id: Option<String>,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub jump_chain: Vec<JumpHop>,
    pub forwards: Vec<PortForward>,
    pub forward_only: bool,
    pub auth: AuthDraft,
}

/// Actions that require work outside the TUI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppAction {
    /// No external operation is requested.
    None,
    /// Replace the TUI with an OpenSSH process for this profile.
    Connect(String),
    /// Run a one-shot file transfer through a saved connection profile.
    Transfer(TransferRequest),
    /// Run one non-interactive command over several saved profiles.
    RunBatch(BatchRequest),
    /// Stop the active batch command run.
    CancelBatch,
    /// Probe one or more saved profiles through OpenSSH.
    CheckHealth(Vec<String>),
    /// Stop the active health-check batch.
    CancelHealthChecks,
    /// Persist a newly-created or edited profile. Key import/paste is
    /// intentionally left to the storage adapter.
    Save(ProfileDraft),
    /// Remove a profile after the adapter has deleted it from storage.
    Delete(String),
    /// Ask the filesystem adapter to complete an imported private-key path.
    CompletePath(String),
    /// Delete an imported key after the user confirmed it is unused.
    DeleteKey(PathBuf),
    /// End the event loop.
    Quit,
}

/// A reusable key discovered by the storage layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyChoice {
    pub label: String,
    pub private_key: PathBuf,
    pub public_key: PathBuf,
    pub used_by: usize,
}

/// High-level screen currently visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Browse,
    Form,
    Transfer,
    Batch,
    BatchResults,
    ConfirmDelete,
    ConfirmDeleteKey,
    Error,
}

/// Form field receiving keyboard input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormField {
    Name,
    Host,
    Port,
    Username,
    Jump,
    Forwards,
    Authentication,
    Password,
    ShowPassword,
    KeySource,
    KeyValue,
    PublicKey,
}

/// Whether a form's saved port-forward rules are applied, and if so whether
/// the session still opens a shell (`-N` is not passed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForwardMode {
    None,
    Shell,
    ForwardOnly,
}

impl ForwardMode {
    pub(super) fn next(self, delta: i32) -> Self {
        let modes = [Self::None, Self::Shell, Self::ForwardOnly];
        let current = modes.iter().position(|mode| *mode == self).unwrap_or(0) as i32;
        modes[(current + delta).rem_euclid(modes.len() as i32) as usize]
    }
}

/// One-shot transfer requested from the TUI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferRequest {
    pub profile_id: String,
    pub direction: TransferDirection,
    pub local_path: String,
    pub remote_path: String,
}

/// Field receiving input in the transfer dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferField {
    LocalPath,
    RemotePath,
    Direction,
}

/// Mutable state rendered by the transfer dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferState {
    pub profile_id: String,
    pub profile_name: String,
    pub direction: TransferDirection,
    pub local_path: String,
    pub remote_path: String,
    pub field: TransferField,
    pub cursor: usize,
    pub error: Option<String>,
}

/// In-memory health state rendered beside a saved profile.
///
/// Checks are never persisted: a restart starts with no badges, and editing
/// or replacing a profile invalidates its previous result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthState {
    Checking,
    Finished(HealthStatus),
}

/// One profile selected in the Batch Command dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchTarget {
    pub profile_id: String,
    pub name: String,
    pub endpoint: String,
    pub selected: bool,
}

/// Focused control in the Batch Command dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchField {
    Targets,
    Command,
}

/// Mutable state rendered by the Batch Command dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchState {
    pub targets: Vec<BatchTarget>,
    pub cursor: usize,
    pub field: BatchField,
    pub command: String,
    pub command_cursor: usize,
    pub error: Option<String>,
}

/// One submitted batch command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchRequest {
    pub command: String,
    pub profile_ids: Vec<String>,
}

/// Independent completion state for one host in a batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchResultStatus {
    Running,
    Succeeded,
    Exited(i32),
    Signaled(i32),
    TimedOut,
    Failed,
    Cancelled,
}

/// One host row and its bounded captured output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchEntry {
    pub profile_id: String,
    pub name: String,
    pub endpoint: String,
    pub status: BatchResultStatus,
    pub stdout: String,
    pub stderr: String,
}

/// In-memory per-host results for one submitted batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchResultsState {
    pub command: String,
    pub entries: Vec<BatchEntry>,
    pub selected: usize,
    pub output_scroll: u16,
    pub output_scroll_limit: u16,
    pub running: bool,
}

/// What the form's jump field selects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JumpChoice {
    /// No jump host.
    Direct,
    /// Use another saved profile as the only hop.
    Profile(String),
    /// Keep the chain pasted into the Host field, or the one already saved.
    Custom,
}

impl FormField {
    pub(super) fn is_text(self) -> bool {
        matches!(
            self,
            Self::Name
                | Self::Host
                | Self::Port
                | Self::Username
                | Self::Password
                | Self::KeyValue
                | Self::PublicKey
        )
    }
}
