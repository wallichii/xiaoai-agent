use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::time::sleep;
use tracing::{debug, warn};

use crate::config::DeviceConfig;
use crate::shell::{run_shell, CommandResult};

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
        let text = normalize_for_tts(text);
        if text.trim().is_empty() {
            return Ok(());
        }
        self.run_template(&self.config.tts_command, &[("text", text.as_str())])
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

    /// 只合成不播放，返回音频文件路径。用于在首句播放时预合成剩余文本。
    pub async fn synthesize(&self, text: &str) -> anyhow::Result<String> {
        let result = self
            .run_template_output(&self.config.tts_synth_command, &[("text", text)])
            .await?;
        let path = result
            .stdout
            .lines()
            .last()
            .unwrap_or("")
            .trim()
            .to_string();
        if path.is_empty() {
            anyhow::bail!("tts synth command printed no file path");
        }
        Ok(path)
    }

    /// 播放预合成文件，阻塞到播放结束，与 `speak` 的时序一致。
    pub async fn play_file(&self, path: &str) -> anyhow::Result<()> {
        self.run_template(&self.config.tts_play_file_command, &[("path", path)])
            .await
    }

    pub fn can_prefetch_tts(&self) -> bool {
        !self.config.tts_synth_command.is_empty() && !self.config.tts_play_file_command.is_empty()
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
        self.run_script(&render_template(template, values)).await
    }

    async fn run_template_output(
        &self,
        template: &str,
        values: &[(&str, &str)],
    ) -> anyhow::Result<CommandResult> {
        let script = render_template(template, values);
        let result = run_shell(&script)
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
            script.lines().next().unwrap_or(&script)
        );
        Ok(result)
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

/// 把 `{key}` 占位替换成 shell 安全引用的值。
fn render_template(template: &str, values: &[(&str, &str)]) -> String {
    let mut script = template.to_string();
    for (key, value) in values {
        let quoted = shell_words::quote(value);
        script = script.replace(&format!("{{{key}}}"), quoted.as_ref());
    }
    script
}

/// TTS 前的文本规整。
///
/// 模型经常在数字和单位之间插空格（「25 分」）或用换行分句，合成引擎会把这类
/// 空白当成停顿，听起来像「25（停）分」。这里把中文前后的空白去掉，其余换行
/// 换成逗号，保证数字和单位连着读。
fn normalize_for_tts(text: &str) -> String {
    let chars: Vec<char> = text.chars().filter(|ch| !is_invisible(*ch)).collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            let mut j = i;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            let has_newline = chars[i..j].iter().any(|c| matches!(c, '\n' | '\r'));
            let prev = out.chars().next_back();
            let next = chars.get(j).copied();
            // 一侧是汉字就去掉空白；纯英文/数字之间的空格保留，避免把英文词粘在一起。
            let touching_han = next.is_some_and(is_han) || prev.is_some_and(is_han);
            if touching_han {
                // 不写入任何字符。
            } else if has_newline {
                push_punct(&mut out, '，');
            } else {
                out.push(' ');
            }
            i = j;
            continue;
        }
        if matches!(ch, '，' | '。' | '、' | '；' | '：') {
            push_punct(&mut out, ch);
        } else {
            out.push(ch);
        }
        i += 1;
    }
    out.trim().to_string()
}

/// 连续标点只留一个，空白替换后容易产生「，，」。
fn push_punct(out: &mut String, ch: char) {
    if out.ends_with(ch) {
        return;
    }
    if out.ends_with('，') && matches!(ch, '，' | '、') {
        return;
    }
    out.push(ch);
}

fn is_han(ch: char) -> bool {
    matches!(ch, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}')
}

/// 零宽字符和软连字符会让合成结果出现莫名停顿，直接丢掉。
fn is_invisible(ch: char) -> bool {
    matches!(
        ch,
        '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{00AD}'
    )
}

#[cfg(test)]
mod tests {
    use super::normalize_for_tts;

    #[test]
    fn joins_number_and_unit() {
        assert_eq!(normalize_for_tts("一本线是 527 分。"), "一本线是527分。");
        assert_eq!(normalize_for_tts("加25分"), "加25分");
        assert_eq!(normalize_for_tts("25\u{3000}分"), "25分");
    }

    #[test]
    fn turns_newlines_into_pauses_but_not_inside_units() {
        assert_eq!(
            normalize_for_tts("录取线是 525\n分左右。"),
            "录取线是525分左右。"
        );
        assert_eq!(normalize_for_tts("第一点。\n第二点。"), "第一点。第二点。");
    }

    #[test]
    fn keeps_spaces_between_latin_words() {
        assert_eq!(
            normalize_for_tts("用 iPhone 15 Pro 拍照"),
            "用iPhone 15 Pro拍照"
        );
    }

    #[test]
    fn collapses_repeated_punctuation() {
        assert_eq!(normalize_for_tts("你好，，世界"), "你好，世界");
    }
}
