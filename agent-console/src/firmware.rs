//! 固件镜像（xiaoai-agent.gz）在 NAS 上的暂存：保留当前版与上一版用于回滚。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FirmwareInfo {
    /// 旧版 current.json 没有这个字段，用 default 兼容已部署的 NAS。
    #[serde(default)]
    pub version: String,
    pub name: String,
    pub size: u64,
    pub at: String,
}

pub struct FirmwareStore {
    dir: PathBuf,
}

impl FirmwareStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn current_file(&self) -> PathBuf {
        self.dir.join("current.gz")
    }

    fn previous_file(&self) -> PathBuf {
        self.dir.join("previous.gz")
    }

    fn current_info_file(&self) -> PathBuf {
        self.dir.join("current.json")
    }

    fn previous_info_file(&self) -> PathBuf {
        self.dir.join("previous.json")
    }

    /// NAS 上当前保存的固件信息。
    pub fn info(&self) -> Option<FirmwareInfo> {
        read_info(&self.current_info_file())
    }

    pub fn previous_info(&self) -> Option<FirmwareInfo> {
        read_info(&self.previous_info_file())
    }

    /// 保存上传的镜像：当前版转存为上一版，新内容成为当前版。
    pub fn stage(&self, name: &str, bytes: &[u8]) -> anyhow::Result<FirmwareInfo> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("创建目录 {} 失败", self.dir.display()))?;
        if self.current_file().exists() {
            let _ = fs::remove_file(self.previous_file());
            fs::rename(self.current_file(), self.previous_file()).context("转存上一版固件失败")?;
            let _ = fs::remove_file(self.previous_info_file());
            let _ = fs::rename(self.current_info_file(), self.previous_info_file());
        }
        fs::write(self.current_file(), bytes).context("写入固件失败")?;
        let info = FirmwareInfo {
            version: detect_version(name, bytes),
            name: name.to_string(),
            size: bytes.len() as u64,
            at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        };
        fs::write(
            self.current_info_file(),
            serde_json::to_string_pretty(&info)?,
        )
        .context("写入固件信息失败")?;
        Ok(info)
    }

    /// 回滚成功后，把 NAS 上的当前版恢复为上一版。
    pub fn restore_previous(&self) -> anyhow::Result<()> {
        if !self.previous_file().exists() {
            anyhow::bail!("没有可回滚的上一版固件");
        }
        let _ = fs::remove_file(self.current_file());
        fs::rename(self.previous_file(), self.current_file()).context("恢复上一版固件失败")?;
        let _ = fs::remove_file(self.current_info_file());
        let _ = fs::rename(self.previous_info_file(), self.current_info_file());
        Ok(())
    }

    pub fn previous_bytes(&self) -> Option<Vec<u8>> {
        read_bytes(&self.previous_file())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

fn read_info(path: &Path) -> Option<FirmwareInfo> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
}

fn read_bytes(path: &Path) -> Option<Vec<u8>> {
    fs::read(path).ok()
}

/// 固件版本号：优先取文件名里的 `x.y[.z]`，否则取非通用文件名，最后退回内容指纹。
fn detect_version(name: &str, bytes: &[u8]) -> String {
    let stem = name
        .strip_suffix(".gz")
        .or_else(|| name.strip_suffix(".GZ"))
        .unwrap_or(name);
    if let Some(found) = find_version(stem) {
        return found;
    }
    if !is_generic_name(stem) {
        return stem.to_string();
    }
    format!("build-{:08x}", fingerprint(bytes))
}

fn is_generic_name(stem: &str) -> bool {
    matches!(
        stem.to_ascii_lowercase().as_str(),
        "" | "xiaoai-agent" | "firmware" | "current" | "previous"
    )
}

/// 从文件名中挑出 `0.1.7`、`1.94.13` 这类至少两段的版本片段。
fn find_version(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        let mut cursor = index;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        let mut segments = 1;
        while cursor + 1 < bytes.len()
            && bytes[cursor] == b'.'
            && bytes[cursor + 1].is_ascii_digit()
        {
            segments += 1;
            cursor += 1;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
            }
        }
        if segments >= 2 {
            return Some(text[start..cursor].to_string());
        }
        index = cursor.max(start + 1);
    }
    None
}

/// FNV-1a 64：只用来给无版本信息的镜像生成稳定短标识，不用于安全校验。
fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

/// 校验是不是可用的 gzip。音箱上的启动脚本用 `gzip -dc` 展开，损坏的包会让 agent 起不来。
pub fn validate_gzip(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 1024 {
        return Err("文件太小，不像固件镜像".into());
    }
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return Err("不是 gzip 文件（需要 xiaoai-agent.gz）".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_gzip() {
        assert!(validate_gzip(b"hello").is_err());
        let mut fake = vec![0u8; 2048];
        fake[0] = 0x1f;
        fake[1] = 0x8b;
        assert!(validate_gzip(&fake).is_ok());
    }

    #[test]
    fn detects_version_from_name_or_content() {
        assert_eq!(detect_version("xiaoai-agent-0.1.7.gz", b""), "0.1.7");
        assert_eq!(detect_version("firmware_1.94.13.GZ", b""), "1.94.13");
        assert_eq!(detect_version("my-build.gz", b""), "my-build");
        let hashed = detect_version("xiaoai-agent.gz", b"hello");
        assert!(hashed.starts_with("build-"));
        assert_eq!(detect_version("xiaoai-agent.gz", b"hello"), hashed);
    }

    #[test]
    fn stage_keeps_previous() {
        let dir = std::env::temp_dir().join(format!("xc-firmware-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = FirmwareStore::new(dir.clone());
        let first = vec![0x1f, 0x8b, 1, 2];
        let second = vec![0x1f, 0x8b, 3, 4];
        store.stage("a.gz", &first).unwrap();
        store.stage("b.gz", &second).unwrap();
        assert_eq!(read_bytes(&store.current_file()).unwrap(), second);
        assert_eq!(store.previous_bytes().unwrap(), first);
        assert_eq!(store.previous_info().unwrap().name, "a.gz");
        let _ = fs::remove_dir_all(&dir);
    }
}
