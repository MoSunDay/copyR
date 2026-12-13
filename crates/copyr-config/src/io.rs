//! XDG config path resolution, safe loading, and atomic TOML persistence.

use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use thiserror::Error;

use crate::schema::{default_config, normalize_config, CopyrConfig};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Unified error type for `copyr-config`.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("unable to determine XDG config directory")]
    MissingConfigDir,
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse TOML config at {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("failed to serialize TOML config: {0}")]
    Serialize(#[from] toml::ser::Error),
}

/// Resolve the default XDG config file (`$XDG_CONFIG_HOME/copyr/config.toml`).
pub fn default_config_path() -> Result<PathBuf, ConfigError> {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed).join("copyr").join("config.toml"));
        }
    }
    let home = env::var("HOME").map_err(|_| ConfigError::MissingConfigDir)?;
    let trimmed = home.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::MissingConfigDir);
    }
    Ok(PathBuf::from(trimmed)
        .join(".config")
        .join("copyr")
        .join("config.toml"))
}

/// Parse a TOML config string and normalize defaults.
pub fn parse_config_str(raw: &str, source_path: &Path) -> Result<CopyrConfig, ConfigError> {
    let parsed: CopyrConfig = toml::from_str(raw).map_err(|source| ConfigError::Parse {
        path: source_path.to_path_buf(),
        source,
    })?;
    Ok(normalize_config(parsed))
}

/// Serialize a configuration to human-readable pretty TOML.
pub fn serialize_config(config: &CopyrConfig) -> Result<String, ConfigError> {
    let normalized = normalize_config(config.clone());
    Ok(toml::to_string_pretty(&normalized)?)
}

/// Load config from `path`. Returns [`default_config`] when the file does not yet exist.
/// Returns `Err(ConfigError::Parse)` on corrupted TOML without touching the file on disk.
pub fn load_config(path: &Path) -> Result<CopyrConfig, ConfigError> {
    if !path.exists() {
        return Ok(default_config());
    }
    let raw = fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_config_str(&raw, path)
}

/// Load config with safe fallback to defaults while surfacing any parse/IO diagnostic.
pub fn load_config_or_default(path: &Path) -> (CopyrConfig, Option<ConfigError>) {
    match load_config(path) {
        Ok(cfg) => (cfg, None),
        Err(err) => (default_config(), Some(err)),
    }
}

/// Atomically persist TOML config via same-directory temp file + `sync_all` + `rename`.
pub fn save_config_atomic(path: &Path, config: &CopyrConfig) -> Result<(), ConfigError> {
    let serialized = serialize_config(config)?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source| ConfigError::Io {
        path: parent.to_path_buf(),
        source,
    })?;

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.toml");
    let tmp_path = parent.join(format!(".{file_name}.{pid}.{seq}.tmp"));

    let write_res = (|| -> Result<(), ConfigError> {
        let mut file = File::create(&tmp_path).map_err(|source| ConfigError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        file.write_all(serialized.as_bytes())
            .map_err(|source| ConfigError::Io {
                path: tmp_path.clone(),
                source,
            })?;
        file.sync_all().map_err(|source| ConfigError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        fs::rename(&tmp_path, path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}
