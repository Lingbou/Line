# Explicit end-to-end health checks

**Status:** accepted

A health check is an explicit, user-triggered probe of one saved profile. It
answers whether Line can complete the same OpenSSH authentication, host-key
policy, and jump-chain path that a real connection uses, then run a harmless
remote `exit 0`. It is not a TCP-only port test and not a background monitor.

The probe invokes the system `ssh` client with `-T`, the profile's saved
authentication, the Line-owned known-hosts policy, and the same resolved jump
chain as a session. It omits `-tt`, `-N`, port-forwarding flags, and
`ExitOnForwardFailure`, because a health check tests the connection itself
rather than opening an interactive shell or binding listeners. Running
`exit 0` is portable across POSIX shells, cmd.exe, and PowerShell.

Checks run only after an explicit TUI action: `Ctrl+H` checks the selected
profile, and `Ctrl+R` checks all profiles currently visible under the search
filter. No profile is checked at startup or on a timer. Results live only in
memory and are discarded when their profile changes or the process exits.

Batches use at most four worker threads. Each profile has a 12-second hard
deadline covering version probing, authentication setup, the remote command,
and draining diagnostics, in addition to OpenSSH's existing 10-second
connection timeout. Unix probes run in an isolated process group so a
timed-out or cancelled worker can terminate descendants even after the root
OpenSSH process exits; a descendant holding an output pipe cannot keep the
worker blocked past the deadline. `Esc` cancels an active batch before
clearing a search filter, and quitting the application also cancels all
workers.

The result distinguishes a healthy probe, rejected credentials, a timeout, an
unreachable endpoint (including a failed jump hop or DNS/TCP failure), a
changed host key, other failures, and cancellation. The connection list shows
these outcomes in a compact Health column beside each profile.
