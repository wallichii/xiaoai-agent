//! 固件镜像（xiaoai-agent.gz）在 NAS 上的暂存：保留当前版与上一版用于回滚。
//! 同时负责 Ed25519 固件签名：私钥只存在 NAS 卷（已 gitignore），签完推 .sig 与
//! release.pub 到音箱，音箱启动脚本用旧二进制验签新镜像。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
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

    fn signing_key_file(&self) -> PathBuf {
        self.dir.join("agent-signing-key.bin")
    }

    /// 加载或首次生成 Ed25519 私钥（原始 32 字节），返回签名公钥 base64。
    /// 私钥文件落在 NAS 卷（/data 已 gitignore），权限 600，绝不入 git。
    fn signing_key(&self) -> anyhow::Result<SigningKey> {
        let path = self.signing_key_file();
        if let Ok(raw) = fs::read(&path) {
            if let Ok(arr) = <[u8; 32]>::try_from(raw.as_slice()) {
                return Ok(SigningKey::from_bytes(&arr));
            }
            anyhow::bail!("签名私钥 {} 损坏（应为 32 字节）", path.display());
        }
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("创建目录 {} 失败", self.dir.display()))?;
        let seed = random_seed().context("读取随机源生成签名密钥失败")?;
        let key = SigningKey::from_bytes(&seed);
        fs::write(&path, key.to_bytes()).context("写入签名私钥失败")?;
        restrict_permissions(&path);
        tracing::info!(path = %path.display(), "生成新的固件签名密钥");
        Ok(key)
    }

    /// 用固件私钥对镜像原始字节签名，返回 (签名 base64, 公钥 base64)。
    pub fn sign(&self, bytes: &[u8]) -> anyhow::Result<(String, String)> {
        let key = self.signing_key()?;
        let signature = key.sign(bytes);
        Ok((
            BASE64.encode(signature.to_bytes()),
            BASE64.encode(key.verifying_key().to_bytes()),
        ))
    }

    /// 保存当前版镜像对应的签名，供回滚时一并使用。
    pub fn write_current_sig(&self, sig_b64: &str) -> anyhow::Result<()> {
        fs::write(self.current_sig_file(), sig_b64.trim()).context("写入当前版签名失败")?;
        Ok(())
    }

    pub fn current_sig(&self) -> Option<String> {
        fs::read_to_string(self.current_sig_file()).ok()
    }

    fn current_sig_file(&self) -> PathBuf {
        self.dir.join("current.sig")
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
            // 同步转存签名，回滚时上一版镜像仍需匹配的 .sig。
            let _ = fs::remove_file(self.previous_sig_file());
            if self.current_sig_file().exists() {
                let _ = fs::rename(self.current_sig_file(), self.previous_sig_file());
            }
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
        let _ = fs::remove_file(self.current_sig_file());
        if self.previous_sig_file().exists() {
            let _ = fs::rename(self.previous_sig_file(), self.current_sig_file());
        }
        Ok(())
    }

    fn previous_sig_file(&self) -> PathBuf {
        self.dir.join("previous.sig")
    }

    pub fn previous_sig(&self) -> Option<String> {
        fs::read_to_string(self.previous_sig_file()).ok()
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

/// 从 /dev/urandom 取 32 字节种子。容器内可用，避免引入额外 RNG 依赖。
fn random_seed() -> anyhow::Result<[u8; 32]> {
    use std::io::Read;
    let mut buf = [0u8; 32];
    fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut buf))
        .context("读取 /dev/urandom 失败")?;
    Ok(buf)
}

/// 私钥文件仅属主可读写。
fn restrict_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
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

    #[test]
    fn sign_roundtrips_and_persists_key() {
        use ed25519_dalek::{Signature, Verifier, VerifyingKey};
        let dir = std::env::temp_dir().join(format!("xc-sign-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = FirmwareStore::new(dir.clone());
        let image = vec![0x1f, 0x8b, 0x08, 0x00, 0xaa];
        let (sig_b64, pub_b64) = store.sign(&image).unwrap();
        let pub_raw = BASE64.decode(&pub_b64).unwrap();
        let vk = VerifyingKey::from_bytes(&<[u8; 32]>::try_from(pub_raw.as_slice()).unwrap()).unwrap();
        let sig = Signature::from_bytes(
            &<[u8; 64]>::try_from(BASE64.decode(&sig_b64).unwrap().as_slice()).unwrap(),
        );
        assert!(vk.verify(&image, &sig).is_ok());
        // 同一 store 二次签名使用已落盘的私钥，公钥保持一致。
        let (_, pub2) = store.sign(b"other").unwrap();
        assert_eq!(pub_b64, pub2);
        let _ = fs::remove_dir_all(&dir);
    }
}
