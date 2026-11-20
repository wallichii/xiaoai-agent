//! 倒计时的主动播报：阶段性提醒 + 最后一分钟滴答声。
//!
//! alarmd 的 `type=timer` 只负责到点响铃，中途不会提醒。这里在 agent 侧维护一份
//! 倒计时列表（以 `/data/timer` 为持久化来源，进程重启后 restore 重建），按剩余
//! 时间主动 TTS 播报，并在最后 60 秒播放合成的滴答音频（WAV，miplayer 可直接播放）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

use crate::device::Device;

/// 最后多少秒进入滴答模式。
const TICK_SECONDS: i64 = 60;
const SAMPLE_RATE: u32 = 16_000;

struct Entry {
    id: String,
    deadline: i64,
    /// 设定时的总时长，阶段提醒点由它推导，避免随剩余时间漂移。
    total: i64,
    label: String,
    /// 已经播报过的提醒点，避免同一次提醒重复触发。
    announced: HashSet<i64>,
    ticking: bool,
}

#[derive(Clone)]
pub struct CountdownManager {
    entries: Arc<Mutex<Vec<Entry>>>,
    device: Device,
}

impl CountdownManager {
    pub fn new(device: Device) -> Self {
        Self {
            entries: Arc::new(Mutex::new(Vec::new())),
            device,
        }
    }

    /// 启动守护任务。500ms 轮询一次，误差不超过半秒，开销可忽略。
    pub fn spawn(self: &Arc<Self>) {
        let this = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(500));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                this.step().await;
            }
        });
    }

    pub async fn add(&self, id: &str, deadline: i64, label: &str) {
        if id.is_empty() {
            return;
        }
        let mut entries = self.entries.lock().await;
        entries.retain(|entry| entry.id != id);
        entries.push(Entry {
            id: id.to_string(),
            deadline,
            total: (deadline - unix_now()).max(0),
            label: label.to_string(),
            announced: HashSet::new(),
            ticking: false,
        });
    }

    pub async fn remove(&self, id: &str) {
        let was_ticking = {
            let mut entries = self.entries.lock().await;
            let ticking = entries
                .iter()
                .find(|entry| entry.id == id)
                .is_some_and(|entry| entry.ticking);
            entries.retain(|entry| entry.id != id);
            ticking
        };
        if was_ticking {
            let _ = self.device.stop_audio().await;
        }
    }

    /// 从设备恢复现存倒计时（进程重启、OOM 后自愈时用）。
    pub async fn restore(&self) {
        match crate::tools::alarm_query_list("timer").await {
            Ok(items) => {
                for item in items {
                    let id = item.get("id").and_then(Value::as_str).unwrap_or("");
                    let deadline = item.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
                    let label = item.get("event").and_then(Value::as_str).unwrap_or("");
                    if deadline > unix_now() {
                        self.add(id, deadline, label).await;
                    }
                }
                debug!("countdown restored");
            }
            Err(err) => warn!(%err, "failed to restore countdowns"),
        }
    }

    async fn step(&self) {
        let now = unix_now();
        let mut announcements: Vec<i64> = Vec::new();
        let mut ticks: Vec<(String, u64, bool)> = Vec::new();
        {
            let mut entries = self.entries.lock().await;
            // 到点后交给 alarmd 的 timer 响铃，这里只负责提前提醒。
            entries.retain(|entry| entry.deadline > now);
            for entry in entries.iter_mut() {
                let remaining = entry.deadline - now;
                if remaining <= TICK_SECONDS {
                    if !entry.ticking {
                        entry.ticking = true;
                        // 本身就短于两分钟的倒计时，开场提示「还有一分钟」没有意义。
                        ticks.push((entry.id.clone(), remaining.max(1) as u64, entry.total > 90));
                    }
                    continue;
                }
                for milestone in milestones(entry.total) {
                    if remaining <= milestone && entry.announced.insert(milestone) {
                        announcements.push(milestone);
                    }
                }
            }
        }
        for milestone in announcements {
            let text = if milestone % 60 == 0 {
                format!("还有{}分钟", milestone / 60)
            } else {
                format!("还有{}分{}秒", milestone / 60, milestone % 60)
            };
            info!(milestone, %text, "COUNTDOWN_ANNOUNCE");
            let _ = self.device.speak(&text).await;
        }
        for (id, seconds, intro) in ticks {
            self.play_ticks(&id, seconds, intro).await;
        }
    }

    async fn play_ticks(&self, id: &str, seconds: u64, intro: bool) {
        info!(id, seconds, intro, "COUNTDOWN_TICKS");
        let mut seconds = seconds;
        if intro {
            let _ = self.device.speak("还有一分钟").await;
            // TTS 大约占 1-2 秒，滴答音频相应缩短，保证和到点响铃对齐。
            seconds = seconds.saturating_sub(2).max(1);
        }
        let path = PathBuf::from("/tmp/xiaoai-agent").join(format!("countdown-{id}.wav"));
        if let Err(err) = write_tick_wav(&path, seconds) {
            warn!(id, %err, "failed to write tick audio");
            return;
        }
        let Some(path_str) = path.to_str() else {
            return;
        };
        if let Err(err) = self.device.play_url(path_str).await {
            warn!(id, %err, "failed to play tick audio");
        }
        // miplayer 在后台播放，等播完再删文件，避免提前删掉正在读取的音频。
        let cleanup = path.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(seconds + 3)).await;
            let _ = tokio::fs::remove_file(cleanup).await;
        });
    }
}

/// 阶段性提醒点（剩余秒数）：长倒计时在一半处提醒，超过 10 分钟的再加一次 10 分钟提醒。
/// 60 秒由滴答开始前的「还有一分钟」覆盖，不重复计入。
fn milestones(total: i64) -> Vec<i64> {
    let mut points = Vec::new();
    if total >= 300 {
        let half = ((total / 2 + 30) / 60) * 60;
        if half > TICK_SECONDS + 30 {
            points.push(half);
        }
    }
    if total > 600 {
        points.push(600);
    }
    points.sort_unstable();
    points.dedup();
    points
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 生成 `seconds` 秒的滴答声：每秒开头一个 60ms 的 1kHz 衰减音。
/// WAV 体积 = 32KB/s，最后一分钟约 1.9MB，只写 /tmp（tmpfs）。
fn write_tick_wav(path: &Path, seconds: u64) -> std::io::Result<()> {
    let total_samples = (seconds as u32 * SAMPLE_RATE) as usize;
    let tick_samples = (SAMPLE_RATE / 1000 * 60) as usize;
    let mut data = Vec::with_capacity(total_samples * 2);
    for index in 0..total_samples {
        let offset = index % SAMPLE_RATE as usize;
        let value = if offset < tick_samples {
            let t = offset as f64 / SAMPLE_RATE as f64;
            let envelope = (-t * 60.0).exp();
            (6000.0 * (2.0 * std::f64::consts::PI * 1000.0 * t).sin() * envelope) as i16
        } else {
            0
        };
        data.extend_from_slice(&value.to_le_bytes());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
    write_wav_header(&mut file, SAMPLE_RATE, data.len() as u32)?;
    use std::io::Write;
    file.write_all(&data)?;
    file.flush()
}

fn write_wav_header(
    out: &mut impl std::io::Write,
    sample_rate: u32,
    data_len: u32,
) -> std::io::Result<()> {
    let channels: u16 = 1;
    let bits: u16 = 16;
    let byte_rate = sample_rate * channels as u32 * (bits as u32 / 8);
    let block_align = channels * (bits / 8);
    out.write_all(b"RIFF")?;
    out.write_all(&(36 + data_len).to_le_bytes())?;
    out.write_all(b"WAVEfmt ")?;
    out.write_all(&16u32.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?;
    out.write_all(&channels.to_le_bytes())?;
    out.write_all(&sample_rate.to_le_bytes())?;
    out.write_all(&byte_rate.to_le_bytes())?;
    out.write_all(&block_align.to_le_bytes())?;
    out.write_all(&bits.to_le_bytes())?;
    out.write_all(b"data")?;
    out.write_all(&data_len.to_le_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_countdown_announces_at_halfway_and_ten_minutes() {
        // 30 分钟：一半在 15 分钟，另有 10 分钟提醒。
        let points = milestones(1800);
        assert!(points.contains(&900), "half of 30min is 15min: {points:?}");
        assert!(points.contains(&600), "10min mark missing: {points:?}");
    }

    #[test]
    fn short_countdown_has_no_halfway_announcement() {
        // 2 分钟：一半 60 秒与滴答起点重合，不该额外播报。
        assert!(milestones(120).is_empty());
        // 5 分钟：一半 2:30 向上取整到 3 分钟提醒。
        assert_eq!(milestones(300), vec![180]);
    }

    #[test]
    fn tick_wav_has_valid_header_and_length() {
        let dir = std::env::temp_dir().join("xiaoai-countdown-test");
        let path = dir.join("tick.wav");
        write_tick_wav(&path, 2).expect("write wav");
        let bytes = std::fs::read(&path).expect("read wav");
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        // 2 秒 16kHz 16bit 单声道 = 64000 字节数据 + 44 字节头。
        assert_eq!(bytes.len(), 64_044);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tick_wav_is_audible_at_each_second() {
        let dir = std::env::temp_dir().join("xiaoai-countdown-test-2");
        let path = dir.join("tick.wav");
        write_tick_wav(&path, 3).expect("write wav");
        let bytes = std::fs::read(&path).expect("read wav");
        // 每个整秒开头 60ms 内应有非零采样。
        for second in 0..3 {
            let start = 44 + second * SAMPLE_RATE as usize * 2;
            let window = &bytes[start..start + 200];
            assert!(window.iter().any(|b| *b != 0), "second {second} is silent");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
