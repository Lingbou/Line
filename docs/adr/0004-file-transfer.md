# File transfer representation

**Status:** accepted

A file transfer is a one-shot upload or download between a local path and a
remote path through a saved profile. It is not a sync engine and keeps no
persistent transfer state.

Line drives the system `scp` client, the same OpenSSH installation that
provides `ssh`. The transfer reuses the profile's host, port, username,
authentication, known-hosts policy, and jump chain: the command receives the
same configuration options and `ProxyCommand` construction as an SSH session,
with `-P` for the port and `-r` so directories transfer recursively. Port
forwarding flags, `-N`, and `-tt` belong to session control and are not passed
to `scp`.

The TUI opens a Transfer dialog with `Ctrl+F`: direction (Upload or Download),
local path, and remote path. While `scp` runs, the TUI is suspended so the
progress meter and diagnostics are visible on the terminal; it is resumed on
every outcome, including errors and cancellation. Errors reopen in the normal
error panel and leave the dialog available for correction. Cancelling through
Ctrl-C or the shutdown flag terminates the child process tree so no transfer
process is orphaned.

The CLI exposes the same operation as `line upload <profile> <local> <remote>`
and `line download <profile> <remote> <local>`. Transfer paths must be
non-empty and free of control characters, and a local path may not begin with
`-`; the TUI expands a leading `~` on the local path before invoking `scp`.
