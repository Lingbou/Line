# Batch command execution

**Status:** accepted

A batch command is one explicit non-interactive command run over several
selected saved profiles. It is not a scheduler, inventory system, or live
interleaved log stream.

`Ctrl+B` opens the Batch Command dialog from the browse screen. The dialog
lists profiles currently visible under the search filter, with the current
profile checked by default. `Space` toggles the focused profile, `A` toggles
all visible profiles, and `Tab` switches between the target list and the
single-line command field. The command must be non-empty and contain no control
characters.

Each target invokes the system `ssh` client with `-T`, the profile's saved
authentication, the Line-owned known-hosts policy, and its resolved jump
chain. The command string is passed as one argument after `-- <destination>`.
Port-forwarding flags, `-N`, and `-tt` are omitted. Saved passwords use the
same askpass path as normal connections and health checks; Windows continues
to refuse saved-password profiles because its OpenSSH lacks `SSH_ASKPASS`.

At most four commands run concurrently. Each host has an independent
60-second hard deadline and independent status; one failure or timeout never
stops the other targets. Stdout and stderr each retain their final 16 KiB.
Unix commands run in isolated process groups so cancellation terminates every
descendant even if the root `ssh` process exits first.

Results are shown per host rather than interleaved. Each row reports
`RUNNING`, `OK`, `EXIT n`, `SIGNAL n`, `TIMED OUT`, `FAILED`, or `CANCELLED`,
and selecting a row shows its bounded stdout/stderr in a scrollable detail
pane. `Esc` cancels an active batch, marks unfinished targets `CANCELLED`, and
keeps the results visible; a second `Esc` returns to the browse list. Quitting
also cancels all workers. Results live only in memory.
