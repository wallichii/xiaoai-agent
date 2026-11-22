//! NAS 卷上的 agent.yaml 主副本：读取、带备份写入、失败回滚。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;

const KEEP_BACKUPS: usize = 20;

#[derive(Clone)]
pub struct ConfigStore {
    path: PathBuf,
    template: PathBuf,
    backup_dir: PathBuf,
}

impl ConfigStore {
    pub fn new(path: PathBuf, template: PathBuf, backup_dir: PathBuf) -> Self {
        Self {
            path,
            template,
            backup_dir,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// NAS 上是否已经有主副本（区别于 `read()` 会拿模板补一份）。
    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    /// 镜像内模板的内容，用于判断 NAS 副本是否还是未修改的默认值。
    pub fn template_text(&self) -> String {
        fs::read_to_string(&self.template).unwrap_or_default()
    }

    /// 读取配置。文件不存在时用镜像内的 agent.example.yaml 初始化，
    /// 保证首次打开页面就能看到完整默认值。
    pub fn read(&self) -> anyhow::Result<String> {
        if self.path.exists() {
            return fs::read_to_string(&self.path)
                .with_context(|| format!("读取 {} 失败", self.path.display()));
        }
        let seed = if self.template.exists() {
            fs::read_to_string(&self.template)
                .with_context(|| format!("读取模板 {} 失败", self.template.display()))?
        } else {
            "llm:\n  provider: dashscope\n  model: qwen-plus\n".to_string()
        };
        self.write(&seed)?;
        Ok(seed)
    }

    /// 写入新配置，旧文件先备份。返回备份文件路径（如果原来没有文件则为 None）。
    pub fn save(&self, content: &str) -> anyhow::Result<Option<PathBuf>> {
        let previous = if self.path.exists() {
            Some(fs::read_to_string(&self.path)?)
        } else {
            None
        };
        let backup = previous
            .as_deref()
            .map(|old| self.backup(old))
            .transpose()?;
        self.write(content)?;
        Ok(backup)
    }

    pub fn restore(&self, content: &str) -> anyhow::Result<()> {
        self.write(content)
    }

    pub fn backup_count(&self) -> usize {
        fs::read_dir(&self.backup_dir)
            .map(|entries| entries.flatten().count())
            .unwrap_or(0)
    }

    fn write(&self, content: &str) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("创建目录 {} 失败", parent.display()))?;
        }
        let tmp = self.path.with_extension("yaml.tmp");
        fs::write(&tmp, content).context("写临时文件失败")?;
        fs::rename(&tmp, &self.path).context("替换 agent.yaml 失败")?;
        Ok(())
    }

    /// 额外留一份快照，用于保存音箱上正在运行的配置（`speaker-` 前缀，与 NAS 旧副本区分）。
    pub fn backup_snapshot(&self, prefix: &str, content: &str) -> anyhow::Result<PathBuf> {
        self.backup_as(prefix, content)
    }

    fn backup(&self, content: &str) -> anyhow::Result<PathBuf> {
        self.backup_as("agent", content)
    }

    fn backup_as(&self, prefix: &str, content: &str) -> anyhow::Result<PathBuf> {
        fs::create_dir_all(&self.backup_dir)
            .with_context(|| format!("创建备份目录 {} 失败", self.backup_dir.display()))?;
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let file = self.backup_dir.join(format!("{prefix}-{stamp}.yaml"));
        fs::write(&file, content).context("写备份失败")?;
        self.prune();
        Ok(file)
    }

    fn prune(&self) {
        let mut names: Vec<PathBuf> = fs::read_dir(&self.backup_dir)
            .map(|entries| entries.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        if names.len() <= KEEP_BACKUPS {
            return;
        }
        names.sort();
        let excess = names.len() - KEEP_BACKUPS;
        for path in names.into_iter().take(excess) {
            if fs::remove_file(&path).is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_use_their_own_prefix() {
        let dir = std::env::temp_dir().join(format!("xc-config-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let template = dir.join("template.yaml");
        fs::write(&template, "a: 1\n").unwrap();
        let store = ConfigStore::new(dir.join("agent.yaml"), template, dir.join("backups"));
        store.read().unwrap();
        store.save("b: 2\n").unwrap();
        let snapshot = store.backup_snapshot("speaker", "c: 3\n").unwrap();
        assert_eq!(fs::read_to_string(&snapshot).unwrap(), "c: 3\n");
        assert!(snapshot
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("speaker-"));
        let agent_backups: Vec<PathBuf> = fs::read_dir(dir.join("backups"))
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().starts_with("agent-"))
                    .unwrap_or(false)
            })
            .collect();
        assert_eq!(agent_backups.len(), 1);
        assert_eq!(fs::read_to_string(&agent_backups[0]).unwrap(), "a: 1\n");
        let _ = fs::remove_dir_all(&dir);
    }
}
