//! `alchemydrop config get | set | list`, and the config defaults applied to
//! `share` and `ui`.
//!
//! Precedence, highest first: command-line flag, config file, built-in default.

use crate::{
    cli::{ConfigAction, NetArgs},
    duration,
    error::CliError,
};
use alchemydrop_core::config::{Config, ConfigError, Loaded, KEYS};
use std::time::Duration;

fn usage(e: &ConfigError) -> CliError {
    match e {
        ConfigError::UnknownKey(_) | ConfigError::InvalidValue { .. } => {
            CliError::Usage(e.to_string())
        }
        _ => CliError::Runtime(anyhow::anyhow!("{e}")),
    }
}

/// Loads the config file (defaults when it does not exist).
pub fn load() -> Result<Loaded, CliError> {
    Config::load().map_err(|e| CliError::Runtime(anyhow::anyhow!("{e}")))
}

/// Fills options the user did not pass from the config defaults.
pub fn apply_to_net(net: &mut NetArgs, config: &Config) {
    if net.iface.is_none() {
        net.iface.clone_from(&config.iface);
    }
    if net.port.is_none() {
        net.port = config.port;
    }
    if net.admin_port.is_none() {
        net.admin_port = config.admin_port;
    }
    if net.no_tls {
        net.tls = false;
    } else if !net.tls {
        net.tls = config.tls == Some(true);
    }
}

/// The default `--expire` from the config, validated.
pub fn default_expiry(config: &Config) -> Result<Option<Duration>, CliError> {
    config
        .expire
        .as_deref()
        .map(|text| {
            duration::parse(text).map_err(|m| CliError::Usage(format!("config key 'expire': {m}")))
        })
        .transpose()
}

/// Runs a `config` subcommand.
pub fn execute(action: &ConfigAction) -> Result<(), CliError> {
    match action {
        ConfigAction::Get { key } => {
            let loaded = load()?;
            match loaded.config.get(key).map_err(|e| usage(&e))? {
                Some(value) => println!("{value}"),
                None => println!("(not set)"),
            }
            Ok(())
        }
        ConfigAction::Set { key, value } => {
            let mut loaded = load()?;
            loaded.config.set(key, value).map_err(|e| usage(&e))?;
            if key == "expire" {
                // The full duration grammar is the CLI's.
                default_expiry(&loaded.config)?;
            }
            loaded
                .config
                .save_to(&loaded.path)
                .map_err(|e| CliError::Runtime(anyhow::anyhow!("{e}")))?;
            match loaded.config.get(key).map_err(|e| usage(&e))? {
                Some(v) => println!("{key} = {v}"),
                None => println!("{key} is not set"),
            }
            Ok(())
        }
        ConfigAction::List => {
            let loaded = load()?;
            println!(
                "Config file: {} ({})",
                loaded.path.display(),
                if loaded.from_file {
                    "in use"
                } else {
                    "not created yet; built-in defaults apply"
                }
            );
            for spec in KEYS {
                let value = loaded
                    .config
                    .get(spec.name)
                    .map_err(|e| usage(&e))?
                    .unwrap_or_else(|| "(not set)".to_string());
                println!("  {:<11} {:<12} {}", spec.name, value, spec.help);
            }
            Ok(())
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use super::*;

    fn net() -> NetArgs {
        NetArgs {
            iface: None,
            port: None,
            admin_port: None,
            bind: None,
            tls: false,
            no_tls: false,
            login_rate: 5,
        }
    }

    fn config() -> Config {
        Config {
            iface: Some("en5".into()),
            port: Some(48000),
            admin_port: Some(48001),
            tls: Some(true),
            expire: Some("2h".into()),
        }
    }

    #[test]
    fn config_fills_in_what_the_flags_left_out() {
        let mut n = net();
        apply_to_net(&mut n, &config());
        assert_eq!(n.iface.as_deref(), Some("en5"));
        assert_eq!(n.port, Some(48000));
        assert_eq!(n.admin_port, Some(48001));
        assert!(n.tls);
    }

    #[test]
    fn flags_beat_the_config() {
        let mut n = net();
        n.iface = Some("en0".into());
        n.port = Some(1234);
        n.no_tls = true;
        apply_to_net(&mut n, &config());
        assert_eq!(n.iface.as_deref(), Some("en0"));
        assert_eq!(n.port, Some(1234));
        assert!(!n.tls, "--no-tls overrides the config default");
    }

    #[test]
    fn an_empty_config_changes_nothing() {
        let mut n = net();
        apply_to_net(&mut n, &Config::default());
        assert!(n.iface.is_none() && n.port.is_none() && !n.tls);
    }

    #[test]
    fn the_default_expiry_is_parsed_with_the_cli_grammar() {
        assert_eq!(
            default_expiry(&config()).unwrap(),
            Some(Duration::from_hours(2))
        );
        let bad = Config {
            expire: Some("soon".into()),
            ..Config::default()
        };
        assert!(default_expiry(&bad).is_err());
        assert_eq!(default_expiry(&Config::default()).unwrap(), None);
    }
}
