use crate::wol::{self, WakeOptions};
use anyhow::{bail, Context, Result};
#[cfg(feature = "feishu")]
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub const FILE_NAME: &str = "config.json";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(flatten)]
    pub target: WakeOptions,
    pub app_id: Option<String>,
    pub app_secret: Option<String>,
    pub owner_open_id: Option<String>,
    pub bind_token: Option<String>,
}

impl Config {
    pub fn credentials(&self) -> Result<(&str, &str)> {
        let app_id = self
            .app_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let secret = self
            .app_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match (app_id, secret) {
            (Some(app_id), Some(secret)) => Ok((app_id, secret)),
            _ => bail!("App ID and App Secret are required; run feishu-wol configure"),
        }
    }
}

pub fn directory() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join(".config/feishu-wol"))
}

pub fn ensure_directory(path: &Path) -> Result<()> {
    fs::create_dir_all(path).context("Create configuration directory")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub fn save(path: &Path, value: &str) -> Result<()> {
    let mut temporary =
        tempfile::NamedTempFile::new_in(path.parent().context("Missing parent directory")?)?;
    writeln!(temporary, "{value}")?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(path)
        .context("Save configuration atomically")?;
    Ok(())
}

pub fn load(directory: &Path) -> Result<Config> {
    let contents = fs::read_to_string(directory.join(FILE_NAME)).context(
        "Missing config.json; run feishu-wol configure or create the configuration file",
    )?;
    // Do not include deserialization errors: they may quote secret values.
    let config: Config = serde_json::from_str(&contents).map_err(|_| {
        anyhow::anyhow!("Invalid config.json; mac and broadcast are required; check field types")
    })?;
    wol::magic_packet(&config.target.mac)?;
    Ok(config)
}

pub fn store(directory: &Path, config: &Config) -> Result<()> {
    wol::magic_packet(&config.target.mac)?;
    ensure_directory(directory)?;
    save(
        &directory.join(FILE_NAME),
        &serde_json::to_string_pretty(config)?,
    )
}

/// Write a complete configuration and generate a one-time pairing token.
#[cfg(feature = "feishu")]
pub fn configure(
    directory: &Path,
    app_id: &str,
    secret: &str,
    target: WakeOptions,
) -> Result<String> {
    let app_id = app_id.trim();
    let secret = secret.trim();
    if app_id.is_empty() || secret.is_empty() {
        bail!("App ID and App Secret cannot be empty");
    }
    wol::magic_packet(&target.mac)?;
    let mut bytes = [0u8; 16];
    OsRng
        .try_fill_bytes(&mut bytes)
        .context("Generate pairing token")?;
    let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    store(
        directory,
        &Config {
            target,
            app_id: Some(app_id.to_owned()),
            app_secret: Some(secret.to_owned()),
            owner_open_id: None,
            bind_token: Some(token.clone()),
        },
    )?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "feishu")]
    fn target() -> WakeOptions {
        WakeOptions {
            mac: "02:00:00:00:00:01".into(),
            broadcast: "192.0.2.255".parse().unwrap(),
            port: 9,
        }
    }

    #[test]
    fn addresses_are_required_but_feishu_is_optional_for_local_wake() {
        let dir = tempfile::tempdir().unwrap();
        for content in [
            "{}",
            r#"{"mac":"02:00:00:00:00:01"}"#,
            r#"{"broadcast":"192.0.2.255"}"#,
            r#"{"mac":"","broadcast":"192.0.2.255"}"#,
        ] {
            save(&dir.path().join(FILE_NAME), content).unwrap();
            assert!(load(dir.path()).is_err());
        }
        save(
            &dir.path().join(FILE_NAME),
            r#"{"mac":"02:00:00:00:00:01","broadcast":"192.0.2.255"}"#,
        )
        .unwrap();
        let config = load(dir.path()).unwrap();
        assert_eq!(config.target.port, 9);
        assert!(config.credentials().is_err());
        assert!(config.owner_open_id.is_none());
    }

    #[test]
    fn malformed_config_errors_do_not_disclose_values() {
        let dir = tempfile::tempdir().unwrap();
        save(
            &dir.path().join(FILE_NAME),
            r#"{"mac":"02:00:00:00:00:01","broadcast":"secret-value"}"#,
        )
        .unwrap();
        let error = load(dir.path()).err().unwrap();
        assert!(!format!("{error:#}").contains("secret-value"));
    }

    #[cfg(feature = "feishu")]
    #[test]
    fn setup_stores_all_settings_in_one_private_file() {
        let dir = tempfile::tempdir().unwrap();
        let token = configure(dir.path(), " cli_test ", " secret ", target()).unwrap();
        let config = load(dir.path()).unwrap();
        assert_eq!(config.credentials().unwrap(), ("cli_test", "secret"));
        assert_eq!(config.target.mac, "02:00:00:00:00:01");
        assert_eq!(config.target.broadcast.to_string(), "192.0.2.255");
        assert!(config.owner_open_id.is_none());
        assert_eq!(config.bind_token.as_deref(), Some(token.as_str()));
        assert_eq!(token.len(), 32);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(dir.path().join(FILE_NAME))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }

    #[cfg(feature = "feishu")]
    #[test]
    fn invalid_setup_does_not_overwrite_configuration() {
        let dir = tempfile::tempdir().unwrap();
        configure(dir.path(), "cli_test", "secret", target()).unwrap();
        let before = fs::read(dir.path().join(FILE_NAME)).unwrap();
        assert!(configure(dir.path(), " ", "secret", target()).is_err());
        let mut invalid = target();
        invalid.mac.clear();
        assert!(configure(dir.path(), "cli_test", "secret", invalid).is_err());
        assert_eq!(fs::read(dir.path().join(FILE_NAME)).unwrap(), before);
    }
}
