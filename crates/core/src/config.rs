//! Persistent user configuration (`alchemydrop config get|set`).
//!
//! A small TOML file, `<config dir>/config.toml`, holds *defaults* for options
//! that can also be given on the command line; a flag always wins. Nothing
//! secret is ever stored here (no passwords, tokens or keys), and unknown keys
//! are rejected so a typo is noticed instead of silently ignored.
//!
//! The config directory is the platform's per-user directory for `alchemydrop`
//! (`~/Library/Application Support/alchemydrop` on macOS), or
//! `$ALCHEMYDROP_CONFIG_DIR` when that variable is set (tests, scripts).

use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Environment variable that relocates the config directory (tests, scripts).
pub const CONFIG_DIR_ENV: &str = "ALCHEMYDROP_CONFIG_DIR";

/// Largest config file we are willing to read.
const MAX_FILE_BYTES: u64 = 64 * 1024;

/// What can go wrong with the config.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The OS reports no per-user configuration directory.
    #[error("could not determine the configuration directory")]
    NoConfigDir,
    /// File-system failure.
    #[error("{context}: {source}")]
    Io {
        /// What was being done.
        context: String,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// The file is not valid for this version.
    #[error("{path} is not a valid configuration file: {message}")]
    Parse {
        /// The offending file.
        path: PathBuf,
        /// What is wrong (never contains secrets: the file holds none).
        message: String,
    },
    /// `config get/set` was given a key that does not exist.
    #[error("unknown configuration key '{0}' (valid keys: iface, port, admin_port, tls, expire)")]
    UnknownKey(String),
    /// The value is not acceptable for the key.
    #[error("invalid value for '{key}': {reason}")]
    InvalidValue {
        /// Key being set.
        key: &'static str,
        /// Why the value was rejected.
        reason: String,
    },
}

/// Documentation of one key (`config` help and the user guide).
#[derive(Debug, Clone, Copy)]
pub struct KeySpec {
    /// Key name, as typed.
    pub name: &'static str,
    /// What it does.
    pub help: &'static str,
}

/// Every key `config get|set` understands.
pub const KEYS: &[KeySpec] = &[
    KeySpec {
        name: "iface",
        help: "Default network interface to share on (like --iface), e.g. en0",
    },
    KeySpec {
        name: "port",
        help: "Default receiver port (like --port), 1-65535",
    },
    KeySpec {
        name: "admin_port",
        help: "Default loopback dashboard port (like --admin-port), 1-65535",
    },
    KeySpec {
        name: "tls",
        help: "Serve HTTPS by default (like --tls): true or false",
    },
    KeySpec {
        name: "expire",
        help: "Default share lifetime (like --expire), e.g. 2h",
    },
];

/// The stored configuration. Every field is optional: unset means "use the
/// built-in default".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Default `--iface`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iface: Option<String>,
    /// Default `--port`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Default `--admin-port`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_port: Option<u16>,
    /// Default `--tls`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls: Option<bool>,
    /// Default `--expire`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expire: Option<String>,
}

/// A loaded configuration and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    /// The configuration (defaults when there is no file).
    pub config: Config,
    /// The file that is (or would be) used.
    pub path: PathBuf,
    /// Whether `path` exists and was read.
    pub from_file: bool,
}

/// The per-user config directory (see the module docs).
///
/// # Errors
/// [`ConfigError::NoConfigDir`] when the OS reports none.
pub fn config_dir() -> Result<PathBuf, ConfigError> {
    if let Some(base) = std::env::var_os(CONFIG_DIR_ENV).filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(base));
    }
    directories::ProjectDirs::from("", "", "alchemydrop")
        .map(|d| d.config_dir().to_path_buf())
        .ok_or(ConfigError::NoConfigDir)
}

/// Path of the config file.
///
/// # Errors
/// See [`config_dir`].
pub fn config_path() -> Result<PathBuf, ConfigError> {
    Ok(config_dir()?.join("config.toml"))
}

fn io_err(context: impl Into<String>) -> impl FnOnce(io::Error) -> ConfigError {
    let context = context.into();
    move |source| ConfigError::Io { context, source }
}

fn bad(key: &'static str, reason: impl Into<String>) -> ConfigError {
    ConfigError::InvalidValue {
        key,
        reason: reason.into(),
    }
}

impl Config {
    /// Loads the default file ([`config_path`]).
    ///
    /// # Errors
    /// See [`Config::load_from`].
    pub fn load() -> Result<Loaded, ConfigError> {
        Self::load_from(&config_path()?)
    }

    /// Loads `path`; a missing file yields the defaults.
    ///
    /// # Errors
    /// I/O errors, an oversized file, or [`ConfigError::Parse`].
    pub fn load_from(path: &Path) -> Result<Loaded, ConfigError> {
        let text = match read_small(path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Loaded {
                    config: Self::default(),
                    path: path.to_path_buf(),
                    from_file: false,
                });
            }
            Err(e) => return Err(io_err(format!("reading {}", path.display()))(e)),
        };
        let config = Self::parse(&text).map_err(|message| ConfigError::Parse {
            path: path.to_path_buf(),
            message,
        })?;
        Ok(Loaded {
            config,
            path: path.to_path_buf(),
            from_file: true,
        })
    }

    /// Parses and validates TOML text.
    ///
    /// # Errors
    /// A one-line description of what is wrong.
    pub fn parse(text: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(text).map_err(|e| {
            // `message()` leaves out the quoted source line.
            e.message().to_string()
        })?;
        config.validate().map_err(|e| e.to_string())?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if let Some(v) = &self.iface {
            check_iface(v)?;
        }
        if self.port == Some(0) {
            return Err(bad("port", "must be between 1 and 65535"));
        }
        if self.admin_port == Some(0) {
            return Err(bad("admin_port", "must be between 1 and 65535"));
        }
        if let Some(v) = &self.expire {
            check_expire(v)?;
        }
        Ok(())
    }

    /// Reads one key as text (`None` when unset).
    ///
    /// # Errors
    /// [`ConfigError::UnknownKey`].
    pub fn get(&self, key: &str) -> Result<Option<String>, ConfigError> {
        Ok(match key {
            "iface" => self.iface.clone(),
            "port" => self.port.map(|p| p.to_string()),
            "admin_port" => self.admin_port.map(|p| p.to_string()),
            "tls" => self.tls.map(|b| b.to_string()),
            "expire" => self.expire.clone(),
            other => return Err(ConfigError::UnknownKey(other.to_string())),
        })
    }

    /// Sets one key from text. An empty value or `none`/`unset` clears it.
    ///
    /// # Errors
    /// [`ConfigError::UnknownKey`] or [`ConfigError::InvalidValue`].
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), ConfigError> {
        let value = value.trim();
        let clear = value.is_empty()
            || value.eq_ignore_ascii_case("none")
            || value.eq_ignore_ascii_case("unset");
        match key {
            "iface" => {
                self.iface = if clear {
                    None
                } else {
                    check_iface(value)?;
                    Some(value.to_string())
                };
            }
            "port" => self.port = parse_port("port", value, clear)?,
            "admin_port" => self.admin_port = parse_port("admin_port", value, clear)?,
            "tls" => {
                self.tls = if clear {
                    None
                } else {
                    Some(match value.to_ascii_lowercase().as_str() {
                        "true" | "yes" | "on" | "1" => true,
                        "false" | "no" | "off" | "0" => false,
                        _ => return Err(bad("tls", "use true or false")),
                    })
                };
            }
            "expire" => {
                self.expire = if clear {
                    None
                } else {
                    check_expire(value)?;
                    Some(value.to_string())
                };
            }
            other => return Err(ConfigError::UnknownKey(other.to_string())),
        }
        Ok(())
    }

    /// Writes the configuration to `path` (atomically; the directory is created).
    ///
    /// # Errors
    /// I/O errors.
    pub fn save_to(&self, path: &Path) -> Result<(), ConfigError> {
        let text = toml::to_string_pretty(self).map_err(|e| ConfigError::Parse {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(io_err(format!("creating {}", dir.display())))?;
        }
        let tmp = path.with_extension("toml.tmp");
        let result = fs::write(&tmp, text.as_bytes()).and_then(|()| fs::rename(&tmp, path));
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result.map_err(io_err(format!("writing {}", path.display())))
    }
}

fn parse_port(key: &'static str, value: &str, clear: bool) -> Result<Option<u16>, ConfigError> {
    if clear {
        return Ok(None);
    }
    match value.parse::<u16>() {
        Ok(p) if p > 0 => Ok(Some(p)),
        _ => Err(bad(key, "must be a number between 1 and 65535")),
    }
}

fn check_iface(value: &str) -> Result<(), ConfigError> {
    let ok = !value.is_empty()
        && value.len() <= 64
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':'));
    if ok {
        Ok(())
    } else {
        Err(bad(
            "iface",
            "use an interface name such as en0 (letters, digits, . _ - :)",
        ))
    }
}

fn check_expire(value: &str) -> Result<(), ConfigError> {
    // The real parser lives in the CLI; here only the shape is checked so a
    // garbage value cannot be stored. The CLI validates it fully before it
    // saves and again when it applies the default.
    let ok = !value.is_empty()
        && value.len() <= 32
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '.');
    if ok {
        Ok(())
    } else {
        Err(bad("expire", "use a duration such as 30m, 2h or 1d"))
    }
}

/// Reads a small text file (bounded, so a bad path cannot exhaust memory).
// The clippy ban on `read_to_string` protects *served* files from being loaded whole
// (AGENTS.md §2.1). This is the user's own config file, capped at 64 KiB by `take`.
#[allow(clippy::disallowed_methods)]
fn read_small(path: &Path) -> io::Result<String> {
    use io::Read;
    let file = fs::File::open(path)?;
    let mut text = String::new();
    file.take(MAX_FILE_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the file is larger than 64 KiB",
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_means_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = Config::load_from(&dir.path().join("config.toml")).unwrap();
        assert!(!loaded.from_file);
        assert_eq!(loaded.config, Config::default());
    }

    #[test]
    fn set_get_save_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/config.toml");
        let mut c = Config::default();
        c.set("iface", "en0").unwrap();
        c.set("port", "48000").unwrap();
        c.set("tls", "Yes").unwrap();
        c.set("expire", "2h").unwrap();
        c.save_to(&path).unwrap();
        let loaded = Config::load_from(&path).unwrap();
        assert!(loaded.from_file);
        assert_eq!(loaded.config, c);
        assert_eq!(loaded.config.get("iface").unwrap().as_deref(), Some("en0"));
        assert_eq!(loaded.config.get("tls").unwrap().as_deref(), Some("true"));
        assert_eq!(loaded.config.get("admin_port").unwrap(), None);
    }

    #[test]
    fn clearing_a_key() {
        let mut c = Config::default();
        c.set("port", "1234").unwrap();
        c.set("port", "none").unwrap();
        assert_eq!(c.port, None);
        c.set("iface", "en0").unwrap();
        c.set("iface", "").unwrap();
        assert_eq!(c.iface, None);
    }

    #[test]
    fn bad_values_are_rejected() {
        let mut c = Config::default();
        for (k, v) in [
            ("port", "0"),
            ("port", "70000"),
            ("port", "abc"),
            ("admin_port", "-1"),
            ("tls", "maybe"),
            ("iface", "en0; rm -rf /"),
            ("iface", "a b"),
            ("expire", "$(whoami)"),
        ] {
            assert!(
                matches!(c.set(k, v), Err(ConfigError::InvalidValue { .. })),
                "{k}={v}"
            );
        }
        assert_eq!(c, Config::default());
        assert!(matches!(
            c.set("colour", "blue"),
            Err(ConfigError::UnknownKey(_))
        ));
        assert!(matches!(c.get("colour"), Err(ConfigError::UnknownKey(_))));
    }

    #[test]
    fn unknown_keys_in_the_file_are_an_error_not_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "prot = 4\n").unwrap();
        let err = Config::load_from(&path).unwrap_err();
        assert!(matches!(err, ConfigError::Parse { .. }), "{err}");
        assert!(err.to_string().contains("prot"), "{err}");
    }

    #[test]
    fn invalid_values_in_the_file_are_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "port = 0\n").unwrap();
        assert!(Config::load_from(&path).is_err());
        fs::write(&path, "port = \"x\"\n").unwrap();
        assert!(Config::load_from(&path).is_err());
        fs::write(&path, "this is not toml").unwrap();
        assert!(Config::load_from(&path).is_err());
    }

    #[test]
    fn an_oversized_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "# x\n".repeat(30_000)).unwrap();
        assert!(matches!(
            Config::load_from(&path),
            Err(ConfigError::Io { .. })
        ));
    }

    #[test]
    fn the_config_dir_can_be_relocated() {
        // The variable is process-wide; this is the only test that sets it.
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var(CONFIG_DIR_ENV, dir.path());
        assert_eq!(config_dir().unwrap(), dir.path());
        assert_eq!(config_path().unwrap(), dir.path().join("config.toml"));
        std::env::remove_var(CONFIG_DIR_ENV);
    }
}
