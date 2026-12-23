# Line

Line is a lightweight terminal SSH connection manager. It stores connection
profiles locally and hands the actual connection to the system OpenSSH client.

## Language

**Profile**:
A saved connection identity containing a name, endpoint, authentication
settings, and optional connection behavior.
_Avoid_: Server, host entry, config entry

**Direct Connection**:
A connection whose jump chain is absent or empty.
_Avoid_: Normal mode, plain SSH

**Jump Hop**:
One intermediate SSH endpoint used before reaching the target.
_Avoid_: Proxy, gateway, relay

**Jump Chain**:
An ordered list of jump hops. Hop order is part of the connection meaning.
_Avoid_: Proxy list, jump list

**Port Forward**:
A local, remote, or dynamic TCP forwarding rule attached to a profile and
handed to OpenSSH as `-L`, `-R`, or `-D`.
_Avoid_: Tunnel, port map

**Forward-Only Session**:
A connection run with OpenSSH `-N`, keeping its port forwards and opening no
remote shell.
_Avoid_: Headless mode, background mode

**File Transfer**:
A one-shot upload or download of a local path through a saved profile, reusing
its authentication and jump chain.
_Avoid_: Sync, mount

**Health Check**:
An explicit, user-triggered end-to-end OpenSSH probe of a saved profile. It
uses the profile's authentication, host-key policy, and jump chain to run a
harmless remote `exit 0` without opening an interactive shell, allocating a
PTY, or forwarding ports.
_Avoid_: Ping, monitor, status poll

**Batch Command**:
One explicit non-interactive remote command run over several selected saved
profiles, with an independent bounded result for each profile.
_Avoid_: Broadcast, script job, task

**Platform Target**:
An operating system and CPU architecture supported by a release artifact.
_Avoid_: Build, port

**Distribution Target**:
A Linux distribution and package format supported by a release artifact.
_Avoid_: Package, installer

**Release Artifact**:
A downloadable package, archive, or single-file binary produced for a platform target.
_Avoid_: Build output, bundle

**OpenSSH Baseline**:
The minimum OpenSSH capability required by a connection mode.
_Avoid_: SSH version
