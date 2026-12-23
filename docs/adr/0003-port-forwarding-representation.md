# Port-forwarding representation

**Status:** accepted

A connection profile may carry an ordered list of TCP port-forwarding rules in
`forwards`, together with a `forward_only` flag.

A rule has one of three forms:

- `local`: OpenSSH `-L [bind:]port:host:hostport`
- `remote`: OpenSSH `-R [bind:]port:host:hostport`
- `dynamic`: OpenSSH `-D [bind:]port` (a SOCKS5 proxy)

`bind` is optional; when omitted OpenSSH's loopback default applies. Ports are
always explicit and must be between 1 and 65535. IPv6 addresses are stored
without brackets and bracketed again when passed to OpenSSH, so a rule survives
a round trip through JSON without depending on the parser's input spelling.

Forwarding flags are accepted by pasting an `ssh` command into the Host field,
alongside `-J`: `-L`, `-R`, and `-D` may be separate or attached arguments, and
`-N` selects a forward-only session. An explicit pasted command replaces the
stored rules and shell mode; a paste without forwarding flags leaves them
unchanged. Once rules exist, the form's Forwards selector cycles between
`none`, keeping a shell, and forward-only (`-N`). A forward-only profile must
have at least one rule, and that validation runs before OpenSSH starts.

Line adds `-o ExitOnForwardFailure=yes` whenever rules are present, so a bind
conflict or remote refusal ends the session instead of continuing without a
requested tunnel. OpenSSH diagnostics name the listen port on the failing
line; Line matches that port against the ordered rules and reports
`forward i/n -L ... failed` (or `-R`/`-D`) while leaving the raw diagnostics
attached. The same attribution is printed by the direct CLI connection path.

Profiles saved before port forwarding existed omit both fields and load with an
empty rule list and `forward_only = false`; both fields are omitted from JSON
when they hold those defaults.
