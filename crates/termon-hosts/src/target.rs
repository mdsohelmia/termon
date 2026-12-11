//! Parsing of typed SSH destinations such as `deploy@web-1:2222` or
//! `ssh -p 2222 deploy@web-1`, so a search field can offer to add them.

use crate::draft::validate_hostname;

/// A destination typed by the user. Only what was typed is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTarget {
    pub username: Option<String>,
    pub hostname: String,
    pub port: Option<u16>,
}

impl SshTarget {
    /// Parses `[ssh] [-p PORT] [user@]host[:port]`.
    ///
    /// Plain words are not targets, so search queries stay searches: the input
    /// must start with `ssh ` or contain `user@`.
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        let (explicit, rest) = match input.strip_prefix("ssh ") {
            Some(rest) => (true, rest),
            None => (false, input),
        };

        let mut port = None;
        let mut destination = None;
        let mut tokens = rest.split_whitespace();
        while let Some(token) = tokens.next() {
            if token == "-p" {
                port = Some(tokens.next()?.parse::<u16>().ok().filter(|p| *p > 0)?);
            } else if let Some(value) = token.strip_prefix("-p") {
                port = Some(value.parse::<u16>().ok().filter(|p| *p > 0)?);
            } else if token.starts_with('-') || destination.is_some() {
                // Other options and commands are not supported here.
                return None;
            } else {
                destination = Some(token);
            }
        }
        let destination = destination?;

        let (username, host_port) = match destination.rsplit_once('@') {
            Some((user, host)) if !user.is_empty() => (Some(user.to_string()), host),
            Some(_) => return None,
            None if explicit => (None, destination),
            None => return None,
        };

        let (hostname, inline_port) = split_port(host_port)?;
        if let Some(inline) = inline_port {
            if port.is_some_and(|p| p != inline) {
                return None;
            }
            port = Some(inline);
        }
        validate_hostname(&hostname).ok()?;
        Some(Self {
            username,
            hostname,
            port,
        })
    }
}

/// Splits `host:port` or `[v6]:port`. A bare IPv6 address has no port.
fn split_port(value: &str) -> Option<(String, Option<u16>)> {
    if let Some(rest) = value.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = match after.strip_prefix(':') {
            Some(port) => Some(port.parse::<u16>().ok().filter(|p| *p > 0)?),
            None if after.is_empty() => None,
            None => return None,
        };
        return Some((host.to_string(), port));
    }
    match value.matches(':').count() {
        0 => Some((value.to_string(), None)),
        1 => {
            let (host, port) = value.split_once(':')?;
            Some((
                host.to_string(),
                Some(port.parse::<u16>().ok().filter(|p| *p > 0)?),
            ))
        }
        // Several colons: an IPv6 address without a port.
        _ => Some((value.to_string(), None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(user: Option<&str>, host: &str, port: Option<u16>) -> Option<SshTarget> {
        Some(SshTarget {
            username: user.map(str::to_string),
            hostname: host.to_string(),
            port,
        })
    }

    #[test]
    fn parses_common_forms() {
        assert_eq!(
            SshTarget::parse("root@10.0.0.5"),
            target(Some("root"), "10.0.0.5", None)
        );
        assert_eq!(
            SshTarget::parse(" deploy@web-1.example.com:2222 "),
            target(Some("deploy"), "web-1.example.com", Some(2222))
        );
        assert_eq!(
            SshTarget::parse("ssh -p 2200 ops@bastion"),
            target(Some("ops"), "bastion", Some(2200))
        );
        assert_eq!(
            SshTarget::parse("ssh nas.local"),
            target(None, "nas.local", None)
        );
        assert_eq!(
            SshTarget::parse("ssh -p22 nas"),
            target(None, "nas", Some(22))
        );
        assert_eq!(
            SshTarget::parse("admin@[2001:db8::1]:22"),
            target(Some("admin"), "2001:db8::1", Some(22))
        );
        assert_eq!(
            SshTarget::parse("ssh 2001:db8::1"),
            target(None, "2001:db8::1", None)
        );
    }

    #[test]
    fn plain_searches_and_invalid_input_are_not_targets() {
        for input in [
            "web",
            "prod web",
            "tag:prod",
            "",
            "ssh",
            "@host",
            "user@",
            "user@bad host",
            "user@host:0",
            "user@host:99999",
            "ssh -L 8080:localhost:80 host",
            "ssh host uptime",
            "ssh -p 22 user@host:2222",
            "user@-bad",
        ] {
            assert_eq!(SshTarget::parse(input), None, "{input:?}");
        }
    }
}
