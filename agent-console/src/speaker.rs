//! 设备侧访问：所有操作都走 SSH，不在音箱上常驻任何服务。
//!
//! LX06 的 dropbear 只提供 `ssh-rsa` 主机密钥、没有 sftp-server，rootfs 又是只读的，
//! 无法固化公钥。因此这里统一使用 sshpass 做密码登录，并用管道传文件。

use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, Context};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// 单次 ubus/脚本调用的默认超时。重启脚本本身可能跑十几秒，调用方另行放宽。
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct Speaker {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    /// 额外的 ssh 参数，用空格分隔，便于适配不同固件。
    pub extra_args: Vec<String>,
    pub config_path: String,
    pub launcher: String,
    /// agent 固件镜像（gzip）在音箱上的路径。
    pub image_path: String,
    /// agent 运行日志路径，问答历史从这里解析。
    pub log_path: String,
}

pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Speaker {
    pub fn new(
        host: String,
        port: u16,
        user: String,
        password: String,
        extra_args: Vec<String>,
        config_path: String,
        launcher: String,
        image_path: String,
        log_path: String,
    ) -> Self {
        Self {
            host,
            port,
            user,
            password,
            extra_args,
            config_path,
            launcher,
            image_path,
            log_path,
        }
    }

    fn command(&self) -> Command {
        let mut cmd = if self.password.is_empty() {
            Command::new("ssh")
        } else {
            let mut cmd = Command::new("sshpass");
            cmd.arg("-e").arg("ssh");
            cmd.env("SSHPASS", &self.password);
            cmd
        };
        cmd.kill_on_drop(true);
        cmd.arg("-p").arg(self.port.to_string());
        for opt in [
            "-o",
            "StrictHostKeyChecking=no",
            "-o",
            "UserKnownHostsFile=/dev/null",
            "-o",
            "HostKeyAlgorithms=+ssh-rsa",
            "-o",
            "ConnectTimeout=5",
            "-o",
            "LogLevel=ERROR",
        ] {
            cmd.arg(opt);
        }
        for arg in &self.extra_args {
            cmd.arg(arg);
        }
        cmd.arg(format!("{}@{}", self.user, self.host));
        cmd
    }

    /// 在音箱上执行一段命令。命令作为单个参数交给 ssh，远端 shell 会原样执行。
    pub async fn run(&self, script: &str) -> anyhow::Result<Output> {
        self.run_with_timeout(script, DEFAULT_TIMEOUT).await
    }

    pub async fn run_with_timeout(
        &self,
        script: &str,
        timeout: Duration,
    ) -> anyhow::Result<Output> {
        let mut cmd = self.command();
        cmd.arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = cmd.spawn().context("spawn ssh failed")?;
        let output = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_err(|_| anyhow::anyhow!("ssh 执行超时（{}s）", timeout.as_secs()))?
            .context("ssh 执行失败")?;
        Ok(Output {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    /// 通过管道写远端文件（dropbear 没有 sftp，scp 不可用）。
    pub async fn write_file(&self, remote_path: &str, content: &str) -> anyhow::Result<()> {
        self.write_bytes_with_timeout(remote_path, content.as_bytes(), 60)
            .await
    }

    /// 推送二进制内容（固件镜像动辄十几 MB，超时放宽）。
    pub async fn write_bytes(&self, remote_path: &str, content: &[u8]) -> anyhow::Result<()> {
        self.write_bytes_with_timeout(remote_path, content, 300).await
    }

    async fn write_bytes_with_timeout(
        &self,
        remote_path: &str,
        content: &[u8],
        timeout_s: u64,
    ) -> anyhow::Result<()> {
        let mut cmd = self.command();
        cmd.arg(format!("cat > {}", sh_quote(remote_path)))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().context("spawn ssh failed")?;
        {
            let mut stdin = child.stdin.take().context("ssh stdin missing")?;
            stdin
                .write_all(content)
                .await
                .context("写入远端文件失败")?;
            stdin.flush().await.ok();
        }
        let output = tokio::time::timeout(Duration::from_secs(timeout_s), child.wait_with_output())
            .await
            .map_err(|_| anyhow::anyhow!("推送文件超时（{timeout_s}s）"))?
            .context("ssh 执行失败")?;
        if output.status.success() {
            Ok(())
        } else {
            bail!(
                "推送 {} 失败: {}",
                remote_path,
                String::from_utf8_lossy(&output.stderr).trim()
            )
        }
    }

    /// 读取日志尾部。历史同步只关心最近的问答，避免拉取整个日志。
    pub async fn fetch_log_tail(&self, max_bytes: u64) -> anyhow::Result<String> {
        let out = self
            .run_with_timeout(
                &format!("tail -c {} {}", max_bytes, sh_quote(&self.log_path)),
                Duration::from_secs(60),
            )
            .await?;
        if out.code != 0 && out.stdout.trim().is_empty() {
            bail!("读取 {} 失败: {}", self.log_path, out.stderr.trim());
        }
        Ok(out.stdout)
    }

    /// 查询闹钟与倒计时，合并成一次 SSH 往返以降低延迟。
    pub async fn query_alarms(&self) -> anyhow::Result<(Vec<Value>, Vec<Value>)> {
        let script = format!(
            "ubus call alarm query '{{\"type\":\"alarm\"}}'; \
             printf '\\n@@SPLIT@@\\n'; \
             ubus call alarm query '{{\"type\":\"timer\"}}'"
        );
        let out = self.run(&script).await?;
        if out.code != 0 && out.stdout.trim().is_empty() {
            bail!("查询闹钟失败: {}", out.stderr.trim());
        }
        let mut parts = out.stdout.splitn(2, "@@SPLIT@@");
        let alarms = parse_query_part(parts.next().unwrap_or(""), "alarm")?;
        let timers = parse_query_part(parts.next().unwrap_or(""), "timer")?;
        Ok((alarms, timers))
    }

    pub async fn create_alarm(&self, payload: &Value) -> anyhow::Result<Value> {
        self.ubus("create", payload).await
    }

    pub async fn delete_alarm(&self, kind: &str, id: &str) -> anyhow::Result<()> {
        self.ubus("delete", &json!({ "type": kind, "id": id }))
            .await
            .map(|_| ())
    }

    pub async fn set_alarm_enabled(
        &self,
        action: &str,
        kind: &str,
        id: &str,
    ) -> anyhow::Result<()> {
        self.ubus(action, &json!({ "type": kind, "id": id }))
            .await
            .map(|_| ())
    }

    async fn ubus(&self, method: &str, payload: &Value) -> anyhow::Result<Value> {
        let body = serde_json::to_string(payload)?;
        let out = self
            .run(&format!(
                "ubus call alarm {} {}",
                sh_quote(method),
                sh_quote(&body)
            ))
            .await?;
        if out.code != 0 && out.stdout.trim().is_empty() {
            bail!("ubus 调用失败: {}", out.stderr.trim());
        }
        let value: Value = serde_json::from_str(out.stdout.trim()).with_context(|| {
            format!(
                "ubus 输出无法解析: {} {}",
                out.stdout.trim(),
                out.stderr.trim()
            )
        })?;
        let code = value.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 0 {
            bail!("alarm 服务返回 code={code}");
        }
        Ok(value)
    }

    /// 重启 agent 并返回重启脚本的退出状态。
    pub async fn restart_agent(&self) -> anyhow::Result<Output> {
        self.run_with_timeout(
            &format!("{} restart", sh_quote(&self.launcher)),
            Duration::from_secs(180),
        )
        .await
    }

    pub async fn agent_status(&self) -> anyhow::Result<Output> {
        self.run(&format!("{} status", sh_quote(&self.launcher))).await
    }

    pub async fn push_config(&self, yaml: &str) -> anyhow::Result<()> {
        self.write_file(&self.config_path, yaml).await
    }

    /// 读取音箱上现有的 agent.yaml，用于首次初始化 NAS 主副本。
    pub async fn fetch_config(&self) -> anyhow::Result<String> {
        let out = self
            .run(&format!("cat {}", sh_quote(&self.config_path)))
            .await?;
        if out.code != 0 {
            bail!("读取 {} 失败: {}", self.config_path, out.stderr.trim());
        }
        if out.stdout.trim().is_empty() {
            bail!("{} 为空", self.config_path);
        }
        Ok(out.stdout)
    }
}

/// alarm query 返回 `{"code":0,"info":"{...}"}`，info 是二次序列化的 JSON。
/// 列表为空时 code 是 1002，折算成空列表而不是错误。
fn parse_query_part(text: &str, kind: &str) -> anyhow::Result<Vec<Value>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let value: Value =
        serde_json::from_str(trimmed).with_context(|| format!("无法解析 {kind} 查询结果"))?;
    let code = value.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code == 1002 {
        return Ok(Vec::new());
    }
    if code != 0 {
        bail!("查询 {kind} 返回 code={code}");
    }
    let info = match value.get("info") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
        Some(other) => other.clone(),
        None => Value::Null,
    };
    Ok(info
        .get(kind)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

/// 单引号包裹 shell 参数，内部单引号按 POSIX 方式转义。
pub fn sh_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_single_quotes_safely() {
        assert_eq!(sh_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    fn empty_query_code_is_not_an_error() {
        let items = parse_query_part("{\"code\":1002}", "alarm").unwrap();
        assert!(items.is_empty());
    }

    #[test]
    fn parses_double_encoded_info() {
        let text = "{\"code\":0,\"info\":\"{\\\"alarm\\\":[{\\\"id\\\":\\\"x\\\"}]}\"}";
        let items = parse_query_part(text, "alarm").unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], "x");
    }
}
