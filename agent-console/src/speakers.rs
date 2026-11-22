//! 多台音箱：连接参数列表、当前选中设备，以及每台音箱独立的 NAS 数据目录。
//!
//! 名单存在 `/data/speakers.json`，每台音箱的配置、备份、固件和历史分别放在
//! `/data/speakers/<id>/` 下，互不影响。旧的单机文件（`speaker.json`、`agent.yaml`、
//! `history.jsonl`、`firmware/`、`backups/`）在首次启动时自动归入第一台音箱。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::speaker_settings::SpeakerSettings;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct RegistryFile {
    #[serde(default)]
    pub active: String,
    #[serde(default)]
    pub items: Vec<SpeakerSettings>,
}

/// 旧版单机部署的文件位置，用于一次性迁移。
pub struct LegacyPaths {
    pub settings: PathBuf,
    pub config: PathBuf,
    pub history: PathBuf,
    pub firmware: PathBuf,
    pub backups: PathBuf,
}

/// 一台音箱在 NAS 上的数据位置。
pub struct SpeakerPaths {
    pub config: PathBuf,
    pub backups: PathBuf,
    pub history: PathBuf,
    pub firmware: PathBuf,
}

pub struct SpeakerRegistry {
    file: PathBuf,
    root: PathBuf,
    state: RwLock<RegistryFile>,
}

impl SpeakerRegistry {
    pub fn new(
        file: PathBuf,
        root: PathBuf,
        legacy: LegacyPaths,
        defaults: SpeakerSettings,
    ) -> Self {
        let state = match read_registry(&file) {
            Some(state) => state,
            None => {
                let mut state = RegistryFile::default();
                let mut settings = SpeakerSettings::load(&legacy.settings, defaults);
                if !settings.host.trim().is_empty() {
                    if settings.name.trim().is_empty() {
                        settings.name = "音箱 1".to_string();
                    }
                    settings.id = unique_id(&state.items, &settings.host);
                    state.active = settings.id.clone();
                    state.items.push(settings);
                }
                // 旧的单机数据搬到第一台音箱目录，升级后页面里直接能看到。
                if let Some(first) = state.items.first() {
                    let dir = root.join(&first.id);
                    migrate(&legacy, &dir);
                }
                state
            }
        };
        let registry = Self {
            file,
            root,
            state: RwLock::new(state),
        };
        if let Err(err) = registry.persist() {
            tracing::warn!("保存音箱名单失败: {err:#}");
        }
        registry
    }

    pub fn snapshot(&self) -> RegistryFile {
        self.state
            .read()
            .map(|state| state.clone())
            .unwrap_or_default()
    }

    pub fn active(&self) -> Option<SpeakerSettings> {
        let state = self.snapshot();
        let id = state.active.as_str();
        state
            .items
            .iter()
            .find(|item| item.id == id)
            .or_else(|| state.items.first())
            .cloned()
    }

    pub fn set_active(&self, id: &str) -> anyhow::Result<()> {
        {
            let mut state = self
                .state
                .write()
                .map_err(|_| anyhow::anyhow!("音箱名单被占用"))?;
            if !state.items.iter().any(|item| item.id == id) {
                anyhow::bail!("没有这台音箱: {id}");
            }
            state.active = id.to_string();
        }
        self.persist()
    }

    /// 新增（id 为空）或更新一台音箱，返回落盘后的设置。
    pub fn upsert(&self, mut settings: SpeakerSettings) -> anyhow::Result<SpeakerSettings> {
        {
            let mut state = self
                .state
                .write()
                .map_err(|_| anyhow::anyhow!("音箱名单被占用"))?;
            if settings.id.trim().is_empty() {
                settings.id = unique_id(&state.items, &settings.host);
                if settings.name.trim().is_empty() {
                    settings.name = format!("音箱 {}", state.items.len() + 1);
                }
                if state.active.trim().is_empty() {
                    state.active = settings.id.clone();
                }
                state.items.push(settings.clone());
            } else {
                let target = state
                    .items
                    .iter_mut()
                    .find(|item| item.id == settings.id)
                    .ok_or_else(|| anyhow::anyhow!("没有这台音箱: {}", settings.id))?;
                if settings.name.trim().is_empty() {
                    settings.name = target.name.clone();
                }
                *target = settings.clone();
            }
        }
        self.persist()?;
        Ok(settings)
    }

    pub fn remove(&self, id: &str) -> anyhow::Result<()> {
        {
            let mut state = self
                .state
                .write()
                .map_err(|_| anyhow::anyhow!("音箱名单被占用"))?;
            let before = state.items.len();
            state.items.retain(|item| item.id != id);
            if state.items.len() == before {
                anyhow::bail!("没有这台音箱: {id}");
            }
            if state.active == id {
                state.active = state
                    .items
                    .first()
                    .map(|item| item.id.clone())
                    .unwrap_or_default();
            }
        }
        // 只从名单里移除，数据目录保留，误删后还能手动找回。
        self.persist()
    }

    pub fn paths(&self, id: &str) -> SpeakerPaths {
        let dir = self.root.join(id);
        SpeakerPaths {
            config: dir.join("agent.yaml"),
            backups: dir.join("backups"),
            history: dir.join("history.jsonl"),
            firmware: dir.join("firmware"),
        }
    }

    fn persist(&self) -> anyhow::Result<()> {
        let state = self.snapshot();
        if let Some(parent) = self.file.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("创建 {} 失败", parent.display()))?;
        }
        let tmp = PathBuf::from(format!("{}.tmp", self.file.display()));
        let text = serde_json::to_string_pretty(&state)?;
        fs::write(&tmp, text).with_context(|| format!("写入 {} 失败", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
                .with_context(|| format!("设置 {} 权限失败", tmp.display()))?;
        }
        fs::rename(&tmp, &self.file)
            .with_context(|| format!("替换 {} 失败", self.file.display()))?;
        Ok(())
    }
}

fn read_registry(file: &Path) -> Option<RegistryFile> {
    let text = fs::read_to_string(file).ok()?;
    match serde_json::from_str::<RegistryFile>(&text) {
        Ok(mut state) => {
            // 名单里 id 缺失或重复时补一个，避免不同音箱共用同一个数据目录。
            let mut seen: Vec<String> = Vec::new();
            for item in state.items.iter_mut() {
                if item.id.trim().is_empty() || seen.contains(&item.id) {
                    item.id = unique_id_raw(&seen, &item.host);
                }
                if item.name.trim().is_empty() {
                    item.name = format!("音箱 {}", seen.len() + 1);
                }
                seen.push(item.id.clone());
            }
            if !seen.contains(&state.active) {
                state.active = seen.first().cloned().unwrap_or_default();
            }
            Some(state)
        }
        Err(err) => {
            tracing::warn!("解析 {} 失败，按尚未配置设备处理: {err}", file.display());
            None
        }
    }
}

/// 用地址生成目录名；同一地址加序号区分。
fn unique_id(items: &[SpeakerSettings], host: &str) -> String {
    let seen: Vec<String> = items.iter().map(|item| item.id.clone()).collect();
    unique_id_raw(&seen, host)
}

fn unique_id_raw(seen: &[String], host: &str) -> String {
    let base: String = host
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    let base = base.trim_matches('-').to_string();
    let base = if base.is_empty() {
        "speaker".to_string()
    } else {
        base
    };
    if !seen.iter().any(|id| id == &base) {
        return base;
    }
    for index in 2..1000 {
        let candidate = format!("{base}-{index}");
        if !seen.iter().any(|id| id == &candidate) {
            return candidate;
        }
    }
    format!("{base}-{}", seen.len() + 1)
}

fn migrate(legacy: &LegacyPaths, dir: &Path) {
    let targets = [
        (&legacy.config, dir.join("agent.yaml")),
        (&legacy.backups, dir.join("backups")),
        (&legacy.history, dir.join("history.jsonl")),
        (&legacy.firmware, dir.join("firmware")),
    ];
    for (source, target) in targets {
        if !source.exists() || target.exists() {
            continue;
        }
        if let Some(parent) = target.parent() {
            let _ = fs::create_dir_all(parent);
        }
        match fs::rename(source, &target) {
            Ok(()) => tracing::info!("已迁移 {} → {}", source.display(), target.display()),
            Err(err) => tracing::warn!(
                "迁移 {} → {} 失败: {err}",
                source.display(),
                target.display()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xc-speakers-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn legacy_for(root: &Path) -> LegacyPaths {
        LegacyPaths {
            settings: root.join("speaker.json"),
            config: root.join("agent.yaml"),
            history: root.join("history.jsonl"),
            firmware: root.join("firmware"),
            backups: root.join("backups"),
        }
    }

    #[test]
    fn migrates_single_speaker_files() {
        let root = temp_root("migrate");
        let legacy = legacy_for(&root);
        fs::write(
            &legacy.settings,
            r#"{"host":"192.168.1.10","port":22,"user":"root","password":"x",
                "config_path":"/data/open-xiaoai/agent.yaml",
                "launcher":"/data/open-xiaoai/start-agent.sh"}"#,
        )
        .unwrap();
        fs::write(&legacy.config, "llm:\n  model: a\n").unwrap();
        fs::write(&legacy.history, "{}\n").unwrap();

        let registry = SpeakerRegistry::new(
            root.join("speakers.json"),
            root.join("speakers"),
            legacy_for(&root),
            SpeakerSettings::blank(),
        );
        let state = registry.snapshot();
        assert_eq!(state.items.len(), 1);
        assert_eq!(state.items[0].name, "音箱 1");
        assert_eq!(state.items[0].id, "192-168-1-10");
        assert_eq!(state.active, state.items[0].id);
        let paths = registry.paths(&state.items[0].id);
        assert_eq!(
            fs::read_to_string(&paths.config).unwrap(),
            "llm:\n  model: a\n"
        );
        assert!(paths.history.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ids_stay_unique_and_active_is_repaired() {
        let root = temp_root("unique");
        let file = root.join("speakers.json");
        fs::write(
            &file,
            r#"{"active":"missing","items":[
                {"id":"","name":"","host":"10.0.0.1","port":22,"user":"root","password":"",
                 "config_path":"/a","launcher":"/b"},
                {"id":"","name":"","host":"10.0.0.1","port":22,"user":"root","password":"",
                 "config_path":"/a","launcher":"/b"}]}"#,
        )
        .unwrap();
        let registry = SpeakerRegistry::new(
            file,
            root.join("speakers"),
            legacy_for(&root),
            SpeakerSettings::blank(),
        );
        let state = registry.snapshot();
        assert_eq!(state.items[0].id, "10-0-0-1");
        assert_eq!(state.items[1].id, "10-0-0-1-2");
        assert_eq!(state.active, "10-0-0-1");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn upsert_and_remove_keep_registry_consistent() {
        let root = temp_root("upsert");
        let registry = SpeakerRegistry::new(
            root.join("speakers.json"),
            root.join("speakers"),
            legacy_for(&root),
            SpeakerSettings::blank(),
        );
        let mut first = SpeakerSettings::blank();
        first.host = "192.168.1.20".into();
        let first = registry.upsert(first).unwrap();
        assert_eq!(registry.snapshot().active, first.id);

        let mut second = SpeakerSettings::blank();
        second.host = "192.168.1.21".into();
        let second = registry.upsert(second).unwrap();
        assert_eq!(registry.snapshot().items.len(), 2);
        assert_eq!(registry.snapshot().active, first.id);

        registry.set_active(&second.id).unwrap();
        assert_eq!(registry.snapshot().active, second.id);

        registry.remove(&second.id).unwrap();
        let state = registry.snapshot();
        assert_eq!(state.items.len(), 1);
        assert_eq!(state.active, first.id);
        let _ = fs::remove_dir_all(&root);
    }
}
