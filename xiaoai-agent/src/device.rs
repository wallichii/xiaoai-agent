use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::time::sleep;
use tracing::{debug, warn};

use crate::config::DeviceConfig;
use crate::shell::run_shell;

#[derive(Clone)]
pub struct Device {
    config: DeviceConfig,
    /// LED 命令世代号。每次 LED 变更自增，用于让延时关灯（blink）放弃过期操作：
    /// 闪烁期间若有更新的一次点亮（例如新唤醒点亮监听灯），旧的关灯不能覆盖它。
    led_epoch: Arc<AtomicU64>,
}

impl Device {
    pub fn new(config: DeviceConfig) -> Self {
        Self {
            config,
            led_epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    pub async fn speak(&self, text: &str) -> anyhow::Result<()> {
        if text.trim().is_empty() {
            return Ok(());
        }
        self.run_template(&self.config.tts_command, &[("text", text)])
            .await
    }

    pub async fn play_url(&self, url: &str) -> anyhow::Result<()> {
        self.run_template(&self.config.play_url_command, &[("url", url)])
            .await
    }

    pub async fn stop_audio(&self) -> anyhow::Result<()> {
        self.run_script(&self.config.stop_audio_command).await
    }

    pub async fn pause_audio(&self) -> anyhow::Result<()> {
        self.run_script(&self.config.pause_audio_command).await
    }

    pub async fn resume_audio(&self) -> anyhow::Result<()> {
        self.run_script(&self.config.resume_audio_command).await
    }

    pub async fn duck_audio(&self) -> anyhow::Result<()> {
        self.run_script(&self.config.duck_audio_command).await
    }

    pub async fn unduck_audio(&self) -> anyhow::Result<()> {
        self.run_script(&self.config.unduck_audio_command).await
    }

    pub async fn abort_current_output(&self) {
        if let Err(err) = self.run_script(&self.config.abort_command).await {
            warn!("failed to abort current device output: {err:?}");
        }
    }

    pub async fn show_led(&self, id: u8) {
        self.set_led("/bin/show_led", id);
    }

    pub async fn shut_led(&self, id: u8) {
        self.set_led("/bin/shut_led", id);
    }

    /// LED 状态只是视觉反馈，一次 /bin/sh 派生要 20-30ms，一轮里有多次串行等待。
    /// 改成后台派发，不阻塞对话轮次。
    fn set_led(&self, command: &str, id: u8) {
        if !self.config.led_enabled || id == 0 {
            return;
        }
        self.led_epoch.fetch_add(1, Ordering::Relaxed);
        let script = format!("{command} {id} >/dev/null 2>&1");
        tokio::spawn(async move {
            if let Err(err) = run_shell(&script).await {
                warn!("failed to set LED {id}: {err:?}");
            }
        });
    }

    /// 就绪闪烁，顺序是「亮 → 持续 duration → 灭」。
    /// 整段放后台，不阻塞主循环；灭灯前比对世代号，闪烁期间若有新的 LED 变更
    /// （例如新唤醒点亮了监听灯），就放弃这次关灯，避免把后来的状态覆盖掉。
    pub async fn blink_ready(&self, id: u8, duration: Duration) {
        if !self.config.led_enabled || id == 0 {
            return;
        }
        self.show_led(id).await;
        // 取「本次点亮之后」的世代号：把自己这次 show 排除在外，
        // 只让之后发生的 LED 变更使这次关灯失效。
        let epoch = self.led_epoch.load(Ordering::Relaxed);
        let device = self.clone();
        tokio::spawn(async move {
            sleep(duration).await;
            if device.led_epoch.load(Ordering::Relaxed) != epoch {
                return;
            }
            device.shut_led(id).await;
        });
    }

    async fn run_template(&self, template: &str, values: &[(&str, &str)]) -> anyhow::Result<()> {
        let mut script = template.to_string();
        for (key, value) in values {
            let quoted = shell_words::quote(value);
            script = script.replace(&format!("{{{key}}}"), quoted.as_ref());
        }
        self.run_script(&script).await
    }

    async fn run_script(&self, script: &str) -> anyhow::Result<()> {
        let result = run_shell(script)
            .await
            .map_err(|err| anyhow::anyhow!("{err}"))?;
        if result.exit_code != 0 {
            anyhow::bail!(
                "command failed exit={} stderr={}",
                result.exit_code,
                result.stderr.trim()
            );
        }
        debug!(
            "device command ok: {}",
            script.lines().next().unwrap_or(script)
        );
        Ok(())
    }
}

impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Device").finish_non_exhaustive()
    }
}
