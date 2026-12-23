use std::path::Path;

use crate::config::{JumpHop, PortForward, Profile, profile_names_equal};

use super::DEFAULT_PORT;

pub(super) fn path_to_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Check whether a character belongs to a word token (alphanumeric or underscore).
pub(super) fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Calculate the character index of the preceding word start boundary.
///
/// Skips any trailing non-word delimiters to the left of `char_cursor`, and then
/// skips contiguous word characters to land at the first character of the word.
/// Returns 0 when moving past the start of the string.
pub(super) fn prev_word_boundary(text: &str, char_cursor: usize) -> usize {
    if char_cursor == 0 {
        return 0;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut i = char_cursor.min(chars.len());
    while i > 0 && !is_word_char(chars[i - 1]) {
        i -= 1;
    }
    while i > 0 && is_word_char(chars[i - 1]) {
        i -= 1;
    }
    i
}

/// Calculate the character index of the subsequent word boundary.
///
/// Skips word characters to the right of `char_cursor`, then skips following
/// delimiters to land at the start of the next token or the end of the string.
pub(super) fn next_word_boundary(text: &str, char_cursor: usize) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    if char_cursor >= len {
        return len;
    }
    let mut i = char_cursor;
    while i < len && is_word_char(chars[i]) {
        i += 1;
    }
    while i < len && !is_word_char(chars[i]) {
        i += 1;
    }
    i
}

pub(super) fn insert_char(text: &mut String, char_index: usize, character: char) {
    let byte_index = text
        .char_indices()
        .nth(char_index)
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    text.insert(byte_index, character);
}

pub(super) fn insert_str(text: &mut String, char_index: usize, value: &str) {
    let byte_index = text
        .char_indices()
        .nth(char_index)
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    text.insert_str(byte_index, value);
}

pub(super) fn remove_char(text: &mut String, char_index: usize) {
    let Some(start) = text.char_indices().nth(char_index).map(|(index, _)| index) else {
        return;
    };
    let end = text
        .char_indices()
        .nth(char_index + 1)
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    text.replace_range(start..end, "");
}

pub(super) fn remove_char_range(text: &mut String, start_char: usize, end_char: usize) {
    if start_char >= end_char {
        return;
    }
    let start_byte = text
        .char_indices()
        .nth(start_char)
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    let end_byte = text
        .char_indices()
        .nth(end_char)
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    text.replace_range(start_byte..end_byte, "");
}

pub(super) fn next_default_name(profiles: &[Profile]) -> String {
    (1..)
        .map(|number| format!("Connection {number}"))
        .find(|candidate| {
            profiles
                .iter()
                .all(|profile| !profile_names_equal(&profile.name, candidate))
        })
        .expect("an unused numeric default connection name always exists")
}

/// Parse an OpenSSH `-J` list into ordered Line jump hops.
///
/// ```text
/// ssh -J hop1,hop2 target   ->   [hop1, hop2]
/// ```
pub(super) fn parse_jump_chain(value: &str) -> Result<Vec<JumpHop>, String> {
    let mut hops = Vec::new();
    for part in value.split(',') {
        if part.trim().is_empty() {
            return Err("Jump chain contains an empty hop".into());
        }
        hops.push(parse_jump_hop(part)?);
    }
    Ok(hops)
}

/// Parse one OpenSSH `-J` endpoint into a Line jump hop.
pub(super) fn parse_jump_hop(value: &str) -> Result<JumpHop, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("Jump host cannot be empty".into());
    }
    if value.contains(',') {
        return Err("Jump host cannot contain ','; pass one hop at a time".into());
    }
    if value
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err("Jump host cannot contain whitespace or control characters".into());
    }

    let (username, host_port) = match value.rsplit_once('@') {
        Some((username, host_port)) => {
            let username = username.trim();
            if username.is_empty() {
                return Err("Jump username cannot be empty".into());
            }
            (Some(username.to_owned()), host_port)
        }
        None => (None, value),
    };
    let (host, port) = parse_jump_host_port(host_port)?;
    Ok(JumpHop::endpoint(username, host, port))
}

fn parse_jump_host_port(value: &str) -> Result<(String, u16), String> {
    if let Some(rest) = value.strip_prefix('[') {
        let Some(close) = rest.find(']') else {
            return Err("Jump host has an unclosed IPv6 bracket".into());
        };
        let host = rest[..close].to_owned();
        let suffix = &rest[close + 1..];
        let port = if suffix.is_empty() {
            22
        } else if let Some(port) = suffix.strip_prefix(':') {
            parse_port(port)?
        } else {
            return Err("Jump host has an invalid port suffix".into());
        };
        return Ok((host, port));
    }

    if value.matches(':').count() == 1
        && let Some((host, port)) = value.rsplit_once(':')
        && !port.is_empty()
    {
        return Ok((host.to_owned(), parse_port(port)?));
    }
    Ok((value.to_owned(), 22))
}

fn parse_port(value: &str) -> Result<u16, String> {
    let port = value
        .parse::<u16>()
        .map_err(|_| "Jump port must be a number between 1 and 65535")?;
    if port == 0 {
        return Err("Jump port must be a number between 1 and 65535".into());
    }
    Ok(port)
}

/// Values extracted from an SSH command or endpoint shorthand pasted into the Host field.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ParsedHostShorthand {
    pub jump: Option<String>,
    /// Present when the pasted command carried at least one `-L`, `-R`, or `-D`.
    pub forwards: Option<Vec<PortForward>>,
    /// `Some(true)` for `-N`, `Some(false)` for forward flags without `-N`,
    /// and `None` when the paste said nothing about forwarding.
    pub forward_only: Option<bool>,
}

/// Parse convenient SSH invocation and endpoint shorthands pasted into the Host field.
///
/// Automatically handles:
/// - Leading `ssh ` commands (e.g. `ssh -p 2222 root@192.0.2.1` -> host `192.0.2.1`, user `root`, port `2222`)
/// - Port flags: `-p <port>` or `-p<port>`
/// - Jump flags: `-J <hops>`
/// - Forwarding flags: `-L`, `-R`, `-D` (separate or attached) and `-N`
/// - Standard `user@host` and `user@host:port`
/// - Bracketed IPv6 literals: `[2001:db8::1]:2222`
pub(super) fn parse_endpoint_shorthand(
    host: &mut String,
    username: &mut String,
    port: &mut String,
) -> Result<ParsedHostShorthand, String> {
    let mut text = host.trim();
    if let Some(without_ssh) = text.strip_prefix("ssh ") {
        text = without_ssh.trim();
    }
    let parts: Vec<&str> = text.split_whitespace().collect();
    let mut remaining_parts = Vec::new();
    let mut jump = None;
    let mut forwards = Vec::new();
    let mut saw_forwards = false;
    let mut saw_no_shell = false;
    let mut i = 0;
    while i < parts.len() {
        let part = parts[i];
        if part == "-J" {
            if jump.is_some() {
                return Err("Only one -J option can be configured".into());
            }
            let Some(value) = parts.get(i + 1) else {
                return Err("Jump host is missing after -J".into());
            };
            jump = Some((*value).to_owned());
            i += 2;
        } else if let Some((flag, value)) = split_forward_flag(part) {
            let (value, consumed) = match value {
                Some(value) => (value, 1),
                None => {
                    let Some(value) = parts.get(i + 1) else {
                        return Err(format!("Port forward is missing after {flag}"));
                    };
                    (*value, 2)
                }
            };
            forwards.push(parse_port_forward(flag, value)?);
            saw_forwards = true;
            i += consumed;
        } else if part == "-N" {
            saw_no_shell = true;
            i += 1;
        } else if part == "-p" && i + 1 < parts.len() && parts[i + 1].parse::<u16>().is_ok() {
            *port = parts[i + 1].to_owned();
            i += 2;
        } else if let Some(suffix) = part.strip_prefix("-p")
            && suffix.parse::<u16>().is_ok()
        {
            *port = suffix.to_owned();
            i += 1;
        } else {
            remaining_parts.push(part);
            i += 1;
        }
    }
    let combined = remaining_parts.join(" ");
    let mut host_candidate = combined.as_str();

    if let Some(at) = host_candidate.rfind('@') {
        if username.is_empty() || username == "root" {
            *username = host_candidate[..at].to_owned();
        }
        host_candidate = &host_candidate[at + 1..];
    }

    let forward_only = if saw_no_shell {
        Some(true)
    } else if saw_forwards {
        Some(false)
    } else {
        None
    };
    let parsed = ParsedHostShorthand {
        jump: jump.clone(),
        forwards: saw_forwards.then_some(forwards),
        forward_only,
    };

    if host_candidate.starts_with('[') {
        if let Some(close) = host_candidate.find(']') {
            let address = host_candidate[1..close].to_owned();
            if host_candidate.as_bytes().get(close + 1) == Some(&b':')
                && *port == DEFAULT_PORT.to_string()
            {
                let suffix = &host_candidate[close + 2..];
                if !suffix.is_empty() {
                    *port = suffix.to_owned();
                }
            }
            *host = address;
            return Ok(parsed);
        }
    } else if *port == DEFAULT_PORT.to_string()
        && host_candidate.matches(':').count() == 1
        && let Some(colon) = host_candidate.rfind(':')
    {
        let suffix = &host_candidate[colon + 1..];
        if suffix.parse::<u16>().is_ok() {
            *port = suffix.to_owned();
            *host = host_candidate[..colon].to_owned();
            return Ok(parsed);
        }
    }
    *host = host_candidate.to_owned();
    Ok(parsed)
}

/// Split a standalone or attached `-L`/`-R`/`-D` token.
fn split_forward_flag(part: &str) -> Option<(&'static str, Option<&str>)> {
    for flag in ["-L", "-R", "-D"] {
        if part == flag {
            return Some((flag, None));
        }
        if let Some(value) = part.strip_prefix(flag)
            && !value.is_empty()
        {
            return Some((flag, Some(value)));
        }
    }
    None
}

/// Parse one OpenSSH forwarding value into an ordered, validated rule.
pub(super) fn parse_port_forward(flag: &str, spec: &str) -> Result<PortForward, String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err(format!("Port forward after {flag} cannot be empty"));
    }
    if spec
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(format!(
            "Port forward after {flag} cannot contain whitespace or control characters"
        ));
    }
    let parts = split_forward_parts(spec)?;
    match flag {
        "-D" => {
            let (bind, port) = match parts.as_slice() {
                [port] => (None, parse_forward_port(port, "dynamic forward port")?),
                [bind, port] => (
                    Some(parse_forward_host(bind, "forward bind address")?),
                    parse_forward_port(port, "dynamic forward port")?,
                ),
                _ => return Err("Dynamic forward must use [bind_address:]port".into()),
            };
            Ok(PortForward::dynamic(bind, port))
        }
        "-L" | "-R" => {
            let (bind, port, target_host, target_port) = match parts.as_slice() {
                [port, target_host, target_port] => (
                    None,
                    parse_forward_port(port, "forward listen port")?,
                    parse_forward_host(target_host, "forward target host")?,
                    parse_forward_port(target_port, "forward target port")?,
                ),
                [bind, port, target_host, target_port] => (
                    Some(parse_forward_host(bind, "forward bind address")?),
                    parse_forward_port(port, "forward listen port")?,
                    parse_forward_host(target_host, "forward target host")?,
                    parse_forward_port(target_port, "forward target port")?,
                ),
                _ => {
                    return Err(format!("{flag} must use [bind_address:]port:host:hostport"));
                }
            };
            if flag == "-L" {
                Ok(PortForward::local(bind, port, target_host, target_port))
            } else {
                Ok(PortForward::remote(bind, port, target_host, target_port))
            }
        }
        _ => Err(format!("Unsupported port forward flag {flag}")),
    }
}

fn split_forward_parts(spec: &str) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_brackets = false;
    for character in spec.chars() {
        match character {
            '[' if !in_brackets => {
                in_brackets = true;
                current.push(character);
            }
            ']' if in_brackets => {
                in_brackets = false;
                current.push(character);
            }
            ':' if !in_brackets => {
                parts.push(std::mem::take(&mut current));
            }
            _ => current.push(character),
        }
    }
    if in_brackets {
        return Err("Port forward has an unclosed IPv6 bracket".into());
    }
    parts.push(current);
    Ok(parts)
}

fn parse_forward_host(value: &str, role: &str) -> Result<String, String> {
    let trimmed = value.trim();
    let host = if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((inside, suffix)) = rest.split_once(']') else {
            return Err(format!("{role} has an unclosed IPv6 bracket"));
        };
        if !suffix.is_empty() {
            return Err(format!("{role} has trailing characters after ']'"));
        }
        inside.to_owned()
    } else {
        if trimmed.contains(['[', ']']) {
            return Err(format!("{role} has an unmatched bracket"));
        }
        trimmed.to_owned()
    };
    if host.is_empty() {
        return Err(format!("{role} cannot be empty"));
    }
    if host
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(format!(
            "{role} cannot contain whitespace or control characters"
        ));
    }
    if host.contains(['[', ']']) {
        return Err(format!("{role} has an unmatched bracket"));
    }
    Ok(host)
}

fn parse_forward_port(value: &str, role: &str) -> Result<u16, String> {
    let port = value
        .parse::<u16>()
        .map_err(|_| format!("{role} must be a number between 1 and 65535"))?;
    if port == 0 {
        return Err(format!("{role} must be a number between 1 and 65535"));
    }
    Ok(port)
}
