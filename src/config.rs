use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::util;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub theme: crate::theme::ThemeMode,
    pub adb_path: String,
    pub bundletool_path: String,
    pub java_path: String,
    pub download_proxy: String,
    pub bundletool_version: String,
    pub java_version: String,
    pub java_major: u8,
    pub screenshot_fps: u8,
    pub scrcpy_enabled: bool,
    pub mirror_embedded: bool,
    pub mirror_fps: u8,
    pub mirror_max_size: u16,
    pub mirror_bit_rate_mbps: u8,
    pub max_log_lines: usize,
    pub log_auto_scroll: bool,
    pub auto_install_drops: bool,
    pub external_packages: Vec<String>,
    pub signing_profiles: Vec<SigningProfile>,
    pub mcp_enabled: bool,
    pub mcp_port: u16,
    pub mcp_share_dir: String,
    pub gamepad: GamepadConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: crate::theme::ThemeMode::System,
            adb_path: String::new(),
            bundletool_path: String::new(),
            java_path: String::new(),
            download_proxy: String::new(),
            bundletool_version: String::new(),
            java_version: String::new(),
            java_major: 17,
            screenshot_fps: 3,
            scrcpy_enabled: true,
            mirror_embedded: cfg!(windows),
            mirror_fps: 60,
            mirror_max_size: 1920,
            mirror_bit_rate_mbps: 8,
            max_log_lines: 20_000,
            log_auto_scroll: true,
            auto_install_drops: true,
            external_packages: Vec::new(),
            signing_profiles: Vec::new(),
            mcp_enabled: false,
            mcp_port: 18765,
            mcp_share_dir: String::new(),
            gamepad: GamepadConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn load() -> Self {
        Self::load_from_dir(&util::install_dir())
    }

    fn load_from_dir(directory: &std::path::Path) -> Self {
        // Keep existing portable settings when upgrading from the previous name.
        let current = directory.join("androidtool.settings.json");
        let path = if current.exists() {
            current
        } else {
            directory.join("droiddeck.settings.json")
        };
        let Ok(text) = fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut config: Self = serde_json::from_str(&text).unwrap_or_default();
        config.screenshot_fps = config.screenshot_fps.clamp(1, 60);
        config.mirror_fps = config.mirror_fps.clamp(1, 60);
        config.mirror_max_size = config.mirror_max_size.clamp(640, 2560);
        config.mirror_bit_rate_mbps = config.mirror_bit_rate_mbps.clamp(1, 32);
        config
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&util::settings_path())
    }

    fn save_to(&self, path: &Path) -> Result<(), String> {
        let result = (|| -> std::io::Result<()> {
            let directory = path.parent().unwrap_or_else(|| Path::new("."));
            let mut file = tempfile::NamedTempFile::new_in(directory)?;
            serde_json::to_writer_pretty(&mut file, self)?;
            file.flush()?;
            file.persist(path)?;
            Ok(())
        })();
        result.map_err(|error| format!("无法保存配置 {}: {error}", path.display()))
    }

    pub fn resolved_adb(&self) -> Option<PathBuf> {
        util::detect_adb(&self.adb_path)
    }

    pub fn resolved_bundletool(&self) -> Option<PathBuf> {
        util::detect_bundletool(&self.bundletool_path)
    }

    pub fn resolved_java(&self) -> Option<PathBuf> {
        util::detect_java(&self.java_path)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SigningProfile {
    pub id: String,
    pub name: String,
    pub keystore_path: String,
    pub key_alias: String,
    // Passwords are deliberately session-only, never written to portable settings.
    #[serde(skip)]
    pub store_password: String,
    #[serde(skip)]
    pub key_password: String,
}

impl std::fmt::Debug for SigningProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SigningProfile")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("keystore_path", &self.keystore_path)
            .field("key_alias", &self.key_alias)
            .finish_non_exhaustive()
    }
}

impl SigningProfile {
    pub fn resolved_keystore(&self) -> PathBuf {
        util::install_dir().join(self.keystore_path.trim())
    }

    pub fn validate(&self) -> Result<(), String> {
        self.validate_configuration()?;
        if self.store_password.is_empty() {
            return Err("请输入 keystore 密码；密码仅在本次运行中保留".into());
        }
        Ok(())
    }

    pub fn validate_configuration(&self) -> Result<(), String> {
        if self.keystore_path.trim().is_empty() || !self.resolved_keystore().is_file() {
            return Err("请选择有效的 keystore 文件".into());
        }
        if self.key_alias.trim().is_empty() {
            return Err("请输入密钥别名（Key alias）".into());
        }
        if self.store_password.contains(['\r', '\n']) || self.key_password.contains(['\r', '\n']) {
            return Err("bundletool 密码不支持换行符".into());
        }
        Ok(())
    }

    pub fn redact(&self, text: &str) -> String {
        let mut secrets = [&self.store_password, &self.key_password];
        secrets.sort_by_key(|value| std::cmp::Reverse(value.len()));
        let mut text = text.to_owned();
        for secret in secrets {
            if !secret.is_empty() {
                text = text.replace(secret, "[REDACTED]");
            }
        }
        text
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GamepadConfig {
    pub deadzone: f32,
}
impl Default for GamepadConfig {
    fn default() -> Self {
        Self { deadzone: 0.16 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signing_profiles_persist_metadata_but_never_passwords() {
        let mut config = AppConfig::default();
        config.signing_profiles.push(SigningProfile {
            id: "release".into(),
            name: "Production".into(),
            keystore_path: "keys/release.jks".into(),
            key_alias: "release-key".into(),
            store_password: "store-secret".into(),
            key_password: "key-secret".into(),
        });
        config.signing_profiles.push(SigningProfile {
            id: "test".into(),
            ..Default::default()
        });
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("androidtool.settings.json");
        AppConfig::default().save_to(&path).unwrap();
        config.save_to(&path).unwrap();
        let json = fs::read_to_string(&path).unwrap();
        assert!(!json.contains("secret"));
        assert!(!format!("{config:?}").contains("secret"));
        let restored = AppConfig::load_from_dir(directory.path());
        assert_eq!(restored.signing_profiles.len(), 2);
        let profile = &restored.signing_profiles[0];
        assert_eq!(profile.key_alias, "release-key");
        assert_eq!(
            profile.resolved_keystore(),
            util::install_dir().join("keys/release.jks")
        );
        assert!(profile.store_password.is_empty());
        assert!(profile.key_password.is_empty());
        let legacy: AppConfig = serde_json::from_str("{}").unwrap();
        assert!(legacy.signing_profiles.is_empty());
    }

    #[test]
    fn signing_output_redacts_both_passwords() {
        let profile = SigningProfile {
            store_password: "secret".into(),
            key_password: "secret-long".into(),
            ..Default::default()
        };
        assert_eq!(
            profile.redact("secret-long / secret"),
            "[REDACTED] / [REDACTED]"
        );
    }

    #[test]
    fn theme_preferences_round_trip_and_old_configs_follow_system() {
        let old: AppConfig = serde_json::from_str(r#"{"mirror_fps":30}"#).unwrap();
        assert_eq!(old.theme, crate::theme::ThemeMode::System);
        for theme in crate::theme::ThemeMode::ALL {
            let config = AppConfig {
                theme,
                ..Default::default()
            };
            let json = serde_json::to_string(&config).unwrap();
            let restored: AppConfig = serde_json::from_str(&json).unwrap();
            assert_eq!(restored.theme, theme);
        }
    }

    #[test]
    fn renamed_settings_take_precedence_with_legacy_fallback() {
        let directory =
            std::env::temp_dir().join(format!("androidtool-config-test-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let legacy = directory.join("droiddeck.settings.json");
        let current = directory.join("androidtool.settings.json");
        fs::write(&legacy, r#"{"mirror_fps":30}"#).unwrap();
        assert_eq!(AppConfig::load_from_dir(&directory).mirror_fps, 30);
        fs::write(&current, r#"{"mirror_fps":60}"#).unwrap();
        assert_eq!(AppConfig::load_from_dir(&directory).mirror_fps, 60);
        fs::remove_file(current).unwrap();
        fs::remove_file(legacy).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn legacy_settings_enable_video_stream_with_independent_fps() {
        let config: AppConfig = serde_json::from_str(r#"{"screenshot_fps":3}"#).unwrap();
        assert!(config.scrcpy_enabled);
        assert_eq!(config.mirror_embedded, cfg!(windows));
        assert_eq!(config.mirror_fps, 60);
        assert_eq!(config.mirror_max_size, 1920);
        assert_eq!(config.screenshot_fps, 3);
        assert_eq!(config.java_major, 17);
        assert!(config.download_proxy.is_empty());
    }

    #[test]
    fn download_preferences_round_trip() {
        let mut config = AppConfig::default();
        config.java_major = 21;
        config.java_version = "jdk-21.0.9+10".into();
        config.bundletool_version = "1.18.2".into();
        config.download_proxy = "http://127.0.0.1:7890".into();
        let restored: AppConfig =
            serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
        assert_eq!(restored.java_major, 21);
        assert_eq!(restored.java_version, config.java_version);
        assert_eq!(restored.bundletool_version, config.bundletool_version);
        assert_eq!(restored.download_proxy, config.download_proxy);
    }
}
