//! `helper.toml`. A file that is missing or fails to parse falls back to the defaults, and
//! `/v1/health` says so; it never stops the helper from starting.
use crate::net::Cidr;
use serde::Deserialize;
use std::net::IpAddr;
use std::path::Path;

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// TCP port. 7820 unless set.
    pub port: u16,
    /// Address to listen on. `0.0.0.0` (every IPv4 address) unless set; `127.0.0.1` keeps the
    /// helper to this machine, `::` adds IPv6 where the system allows dual-stack sockets.
    pub bind: String,
    /// Extra networks allowed to connect, beyond loopback, private, link-local and Tailscale
    /// ranges, such as `"203.0.113.0/24"`.
    pub allow: Vec<String>,
    /// Extra names for the server certificate, such as a DNS name you reach the machine by.
    pub names: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            port: crate::DEFAULT_PORT,
            bind: "0.0.0.0".into(),
            allow: vec![],
            names: vec![],
        }
    }
}

pub struct Loaded {
    pub config: Config,
    pub bind: IpAddr,
    pub allow: Vec<Cidr>,
    /// Why the defaults are in use, when the file couldn't be used. Fixed text, no path.
    pub problem: Option<&'static str>,
}

pub fn load(path: &Path) -> Loaded {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => defaults(None),
        Err(_) => defaults(Some(
            "The config file couldn't be read; using the defaults.",
        )),
    }
}

pub fn parse(text: &str) -> Loaded {
    let Ok(config) = toml::from_str::<Config>(text) else {
        return defaults(Some("The config file didn't parse; using the defaults."));
    };
    let Ok(bind) = config.bind.parse::<IpAddr>() else {
        return defaults(Some(
            "The config's bind address isn't an IP address; using the defaults.",
        ));
    };
    let mut allow = Vec::new();
    for entry in &config.allow {
        match Cidr::parse(entry) {
            Some(c) => allow.push(c),
            None => {
                return defaults(Some(
                    "An allow entry isn't a network like 203.0.113.0/24; using the defaults.",
                ));
            }
        }
    }
    if config.port == 0 || config.names.iter().any(|n| n.is_empty() || n.len() > 253) {
        return defaults(Some(
            "The config's port or names aren't valid; using the defaults.",
        ));
    }
    Loaded {
        config,
        bind,
        allow,
        problem: None,
    }
}

fn defaults(problem: Option<&'static str>) -> Loaded {
    let config = Config::default();
    Loaded {
        bind: config.bind.parse().unwrap(),
        config,
        allow: vec![],
        problem,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_broken_files_fall_back_to_defaults() {
        let loaded = load(Path::new("/nonexistent/helper.toml"));
        assert_eq!(loaded.config, Config::default());
        assert!(loaded.problem.is_none());
        for text in [
            "port = \"x\"",
            "nonsense = 1",
            "bind = \"example.com\"",
            "allow = [\"10.0.0.0\"]",
            "port = 0",
        ] {
            let loaded = parse(text);
            assert_eq!(loaded.config, Config::default(), "{text}");
            assert!(loaded.problem.is_some(), "{text}");
        }
    }

    #[test]
    fn a_valid_file_is_used() {
        let loaded = parse(
            "port = 9000\nbind = \"127.0.0.1\"\nallow = [\"203.0.113.0/24\"]\nnames = [\"nas.example\"]\n",
        );
        assert!(loaded.problem.is_none());
        assert_eq!(loaded.config.port, 9000);
        assert_eq!(loaded.bind, "127.0.0.1".parse::<IpAddr>().unwrap());
        assert_eq!(loaded.allow.len(), 1);
    }
}
