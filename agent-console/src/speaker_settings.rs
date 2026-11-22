//! 音箱 SSH 连接参数：环境变量提供默认值，页面修改后持久化到 NAS 卷。

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::speaker::Speaker;

#[derive(Clone, Serialize, Deserialize)]
pub struct SpeakerSettings {
    /// 稳定标识，也是 NAS 上这台音箱数据目录的名字。
    #[serde(default)]
    pub id: String,
    /// 页面展示用名称，留空时按顺序生成「音箱 1」。
    #[serde(default)]
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    #[serde(default)]
    pub extra_args: Vec<String>,
    pub config_path: String,
    pub launcher: String,
    #[serde(default = "default_image_path")]
    pub image_path: String,
    #[serde(default = "default_log_path")]
    pub log_path: String,
}

fn default_image_path() -> String {
    "/data/open-xiaoai/xiaoai-agent.gz".to_string()
}

fn default_log_path() -> String {
    "/tmp/xiaoai-agent/xiaoai-agent.log".to_string()
}

fn default_config_path() -> String {
    "/data/open-xiaoai/agent.yaml".to_string()
}

fn default_launcher() -> String {
    "/data/open-xiaoai/start-agent.sh".to_string()
}

impl SpeakerSettings {
    /// 新增设备时的空白模板：路径用设备侧默认值，口令留空由用户填写。
    pub fn blank() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            host: String::new(),
            port: 22,
            user: "root".to_string(),
            password: String::new(),
            extra_args: Vec::new(),
            config_path: default_config_path(),
            launcher: default_launcher(),
            image_path: default_image_path(),
            log_path: default_log_path(),
        }
    }

    pub fn from_env() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            host: env_or("SPEAKER_HOST", ""),
            port: env_or("SPEAKER_PORT", "22").parse().unwrap_or(22),
            user: env_or("SPEAKER_USER", "root"),
            password: env_or("SPEAKER_PASSWORD", ""),
            extra_args: env_or("SPEAKER_SSH_EXTRA", "")
                .split_whitespace()
                .map(str::to_string)
                .collect(),
            config_path: env_or("REMOTE_CONFIG_PATH", "/data/open-xiaoai/agent.yaml"),
            launcher: env_or("REMOTE_LAUNCHER", "/data/open-xiaoai/start-agent.sh"),
            image_path: env_or("REMOTE_AGENT_IMAGE", &default_image_path()),
            log_path: env_or("REMOTE_AGENT_LOG", &default_log_path()),
        }
    }

    pub fn to_speaker(&self) -> Speaker {
        Speaker::new(
            self.host.clone(),
            self.port,
            self.user.clone(),
            self.password.clone(),
            self.extra_args.clone(),
            self.config_path.clone(),
            self.launcher.clone(),
            self.image_path.clone(),
            self.log_path.clone(),
        )
    }

    /// 单机时代的 `speaker.json`，多设备后由 `SpeakerRegistry` 迁移。
    pub fn load(path: &Path, defaults: Self) -> Self {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(_) => return defaults,
        };
        match serde_json::from_str(&text) {
            Ok(settings) => settings,
            Err(err) => {
                tracing::warn!("解析 {} 失败，改用环境变量: {err}", path.display());
                defaults
            }
        }
    }
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}
