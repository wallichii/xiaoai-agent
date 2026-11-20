use std::collections::VecDeque;
use std::time::{Duration, Instant};

use tracing::{debug, info};

use crate::config::CaptureConfig;

pub const BYTES_PER_SAMPLE: usize = 2;

/// 判定语音开始所需的连续超阈值帧数。
const VOICE_START_BLOCKS: u32 = 3;
/// 噪声地板采样窗口（帧）。只保留最近的静音帧，跟随环境变化。
const NOISE_WINDOW: usize = 50;
/// 自适应阈值 = 噪声中位数 × 该系数，且不低于配置的固定阈值。
const NOISE_THRESHOLD_RATIO: f64 = 3.0;
/// 唤醒保护期内的语音判定门限（实际取其与固定 threshold 的较大者）。
/// 原生应答音电平固定，实测 RMS≈0.05；真实人声 RMS 普遍 ≥0.1。
/// 0.07 拦住应答音，同时放行"小爱同学"之后立刻连读的用户问题。
const GUARD_VOICE_TRIGGER: f64 = 0.07;

pub enum SpeechEvent {
    SpeechStart(Vec<u8>),
    SpeechChunk(Vec<u8>),
    SpeechRejected,
    Utterance(Vec<u8>),
}

pub struct SpeechCollector {
    sample_rate: u32,
    block_bytes: usize,
    threshold: f64,
    mic_gain: f64,
    pre_roll_blocks: usize,
    silence_ms: u64,
    min_speech_ms: u64,
    max_utterance_ms: u64,
    cooldown: Duration,
    print_levels: bool,
    pending: Vec<u8>,
    pre_roll: VecDeque<Vec<u8>>,
    utterance: Vec<u8>,
    in_speech: bool,
    voiced_ms: u64,
    silence_run_ms: u64,
    utterance_ms: u64,
    noise_levels: Vec<f64>,
    /// 连续超过阈值的帧数。用于触发防抖：单帧瞬态噪声不再直接判为语音。
    voice_run_blocks: u32,
    /// 唤醒保护期截止时刻。期间低电平音频（原生应答音）被丢弃且不进噪声地板，
    /// 高电平的人声正常触发语音判定。
    block_ms: u64,
    wake_guard_until: Option<Instant>,
    wake_guard_discarded: u64,
    wake_guard_voice: u64,
    last_completed: Option<Instant>,
    last_level_log: Instant,
}

impl SpeechCollector {
    pub fn new(config: &CaptureConfig) -> Self {
        let block_ms = config.block_ms.max(10);
        let block_bytes =
            ((config.sample_rate as u64 * block_ms / 1000) as usize).max(1) * BYTES_PER_SAMPLE;
        let pre_roll_blocks = config.pre_roll_ms.max(block_ms).div_ceil(block_ms) as usize;
        Self {
            sample_rate: config.sample_rate,
            block_bytes,
            threshold: config.threshold,
            mic_gain: config.mic_gain,
            pre_roll_blocks: pre_roll_blocks.max(1),
            silence_ms: config.silence_ms,
            min_speech_ms: config.min_speech_ms,
            max_utterance_ms: (config.max_utterance_s.max(1.0) * 1000.0) as u64,
            cooldown: Duration::from_secs_f64(config.cooldown_s.max(0.0)),
            print_levels: config.print_levels,
            pending: Vec::new(),
            pre_roll: VecDeque::new(),
            utterance: Vec::new(),
            in_speech: false,
            voiced_ms: 0,
            silence_run_ms: 0,
            utterance_ms: 0,
            noise_levels: Vec::new(),
            voice_run_blocks: 0,
            block_ms,
            wake_guard_until: (config.wake_guard_ms > 0)
                .then(|| Instant::now() + Duration::from_millis(config.wake_guard_ms)),
            wake_guard_discarded: 0,
            wake_guard_voice: 0,
            last_completed: None,
            last_level_log: Instant::now(),
        }
    }

    pub fn push(&mut self, bytes: &[u8]) -> Vec<SpeechEvent> {
        let mut events = Vec::new();
        self.pending.extend_from_slice(bytes);
        while self.pending.len() >= self.block_bytes {
            let block = self.pending.drain(..self.block_bytes).collect::<Vec<_>>();
            events.extend(self.push_block(block));
        }
        events
    }

    /// 有效触发阈值：噪声样本足够时按环境中位数上浮，
    /// 避免嘈杂环境下固定阈值被持续噪声击穿。
    fn effective_threshold(&self) -> f64 {
        if self.noise_levels.len() < 5 {
            return self.threshold;
        }
        let mut levels = self.noise_levels.clone();
        levels.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let p50 = levels[levels.len() / 2];
        (p50 * NOISE_THRESHOLD_RATIO).max(self.threshold)
    }

    pub fn log_noise_floor(&self, reason: &'static str) {
        self.log_noise_floor_with_trigger(reason, None);
    }

    fn push_block(&mut self, mut block: Vec<u8>) -> Vec<SpeechEvent> {
        if let Some(last_completed) = self.last_completed {
            if !self.in_speech && last_completed.elapsed() < self.cooldown {
                return Vec::new();
            }
        }
        apply_gain(&mut block, self.mic_gain);
        let level = rms_norm(&block);
        if self.print_levels && self.last_level_log.elapsed() >= Duration::from_secs(1) {
            info!("CAPTURE_LEVEL level={level:.5}");
            self.last_level_log = Instant::now();
        }

        // 唤醒保护期按挂钟时间计算（自 collector 构造起算，涵盖 capture 启动前
        // 积压在 socket 里的音频）。窗口内不再整块丢弃：按能量门限把原生应答音
        // （RMS≈0.05）挡在触发之外，同时让人声——尤其是喊完"小爱同学"立刻
        // 连读的问题——正常触发，否则整句会被时间窗口吞掉（empty ASR / 超时）。
        let mut in_guard = false;
        if let Some(deadline) = self.wake_guard_until {
            if Instant::now() < deadline {
                in_guard = true;
            } else {
                self.wake_guard_until = None;
                info!(
                    "CAPTURE_WAKE_GUARD end discarded_blocks={} voice_blocks={}",
                    self.wake_guard_discarded, self.wake_guard_voice
                );
            }
        }

        let block_ms =
            (block.len() as u64 * 1000) / (self.sample_rate as u64 * BYTES_PER_SAMPLE as u64);
        let is_voice = if in_guard && !self.in_speech {
            if level >= GUARD_VOICE_TRIGGER.max(self.threshold) {
                self.wake_guard_voice += 1;
                true
            } else {
                // 应答音与环境噪声：丢弃且不进噪声地板，避免污染自适应阈值。
                self.wake_guard_discarded += 1;
                return Vec::new();
            }
        } else {
            level >= self.effective_threshold()
        };

        if !self.in_speech {
            if is_voice {
                self.voice_run_blocks += 1;
            } else {
                self.voice_run_blocks = 0;
                self.noise_levels.push(level);
                if self.noise_levels.len() > NOISE_WINDOW {
                    self.noise_levels.remove(0);
                }
            }
            self.pre_roll.push_back(block.clone());
            while self.pre_roll.len() > self.pre_roll_blocks {
                self.pre_roll.pop_front();
            }
            // 必须连续多帧超阈值才判定语音开始：单帧瞬态噪声
            // （关门声、电流声、衣物摩擦）不再触发一次完整识别。
            if self.voice_run_blocks >= VOICE_START_BLOCKS {
                self.in_speech = true;
                self.utterance.clear();
                for item in &self.pre_roll {
                    self.utterance.extend_from_slice(item);
                }
                // 触发前防抖累积的那几帧同样是语音，必须计入有声时长，
                // 否则短句会被 min_speech_ms 误判为过短而丢弃。
                self.voiced_ms = block_ms * self.voice_run_blocks as u64;
                self.silence_run_ms = 0;
                self.utterance_ms = block_ms * self.pre_roll.len() as u64;
                self.log_noise_floor_with_trigger("speech_start", Some(level));
                debug!("CAPTURE_SPEECH_START level={level:.5}");
                return vec![SpeechEvent::SpeechStart(self.utterance.clone())];
            }
            return Vec::new();
        }

        self.utterance.extend_from_slice(&block);
        self.utterance_ms += block_ms;
        if is_voice {
            self.voiced_ms += block_ms;
            self.silence_run_ms = 0;
        } else {
            self.silence_run_ms += block_ms;
        }

        if self.silence_run_ms < self.silence_ms && self.utterance_ms < self.max_utterance_ms {
            return vec![SpeechEvent::SpeechChunk(block)];
        }

        let final_chunk = block;
        let utterance = std::mem::take(&mut self.utterance);
        let duration_s =
            utterance.len() as f64 / (self.sample_rate as f64 * BYTES_PER_SAMPLE as f64);
        let peak = peak_norm(&utterance);
        let voiced_ms = self.voiced_ms;
        let end_reason = if self.silence_run_ms >= self.silence_ms {
            "silence"
        } else {
            "max_duration"
        };
        self.reset_after_utterance();

        if voiced_ms < self.min_speech_ms {
            debug!("CAPTURE_SKIP_SHORT duration={duration_s:.2}s peak={peak:.5}");
            return vec![
                SpeechEvent::SpeechChunk(final_chunk),
                SpeechEvent::SpeechRejected,
            ];
        }

        info!(
            "CAPTURE_UTTERANCE duration={duration_s:.2}s peak={peak:.5} voiced_ms={voiced_ms} end={end_reason}"
        );
        vec![
            SpeechEvent::SpeechChunk(final_chunk),
            SpeechEvent::Utterance(utterance),
        ]
    }

    fn reset_after_utterance(&mut self) {
        self.pre_roll.clear();
        self.in_speech = false;
        self.voiced_ms = 0;
        self.voice_run_blocks = 0;
        self.silence_run_ms = 0;
        self.utterance_ms = 0;
        self.noise_levels.clear();
        self.last_completed = Some(Instant::now());
    }

    fn log_noise_floor_with_trigger(&self, reason: &'static str, trigger_level: Option<f64>) {
        let mut levels = self.noise_levels.clone();
        levels.sort_by(f64::total_cmp);
        let p50 = percentile(&levels, 0.50);
        let p95 = percentile(&levels, 0.95);
        let trigger = trigger_level.unwrap_or(0.0);
        info!(
            "CAPTURE_NOISE_FLOOR reason={reason} samples={} rms_p50={p50:.5} rms_p95={p95:.5} threshold={:.5} trigger={trigger:.5}",
            levels.len(),
            self.effective_threshold(),
        );
    }
}

fn percentile(sorted: &[f64], quantile: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * quantile).round() as usize;
    sorted[index]
}

pub fn apply_gain(block: &mut [u8], gain: f64) {
    if (gain - 1.0).abs() < f64::EPSILON {
        return;
    }
    for sample in block.chunks_exact_mut(BYTES_PER_SAMPLE) {
        let raw = i16::from_le_bytes([sample[0], sample[1]]) as f64;
        let value = (raw * gain).round().clamp(i16::MIN as f64, i16::MAX as f64) as i16;
        sample.copy_from_slice(&value.to_le_bytes());
    }
}

fn rms_norm(block: &[u8]) -> f64 {
    let mut sum = 0.0;
    let mut count = 0usize;
    for sample in block.chunks_exact(BYTES_PER_SAMPLE) {
        let value = i16::from_le_bytes([sample[0], sample[1]]) as f64;
        sum += value * value;
        count += 1;
    }
    if count == 0 {
        0.0
    } else {
        (sum / count as f64).sqrt() / 32768.0
    }
}

fn peak_norm(block: &[u8]) -> f64 {
    block
        .chunks_exact(BYTES_PER_SAMPLE)
        .map(|sample| i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs() as f64)
        .fold(0.0, f64::max)
        / 32768.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> CaptureConfig {
        CaptureConfig {
            sample_rate: 1_000,
            block_ms: 100,
            pre_roll_ms: 300,
            silence_ms: 200,
            min_speech_ms: 100,
            max_utterance_s: 5.0,
            cooldown_s: 0.0,
            threshold: 0.1,
            ..CaptureConfig::default()
        }
    }

    fn pcm_block(sample: i16) -> Vec<u8> {
        (0..100).flat_map(|_| sample.to_le_bytes()).collect()
    }

    #[test]
    fn wake_guard_blocks_chime_but_passes_real_speech() {
        let mut config = test_config();
        // 与生产一致的低固定阈值，让应答音电平足以越过 threshold，只有 guard
        // 的能量门限能拦住它。
        config.threshold = 0.015;
        config.wake_guard_ms = 5_000;
        let mut collector = SpeechCollector::new(&config);

        // 保护期内到达的应答音（RMS≈0.05）：既不触发，也不进噪声地板。
        for _ in 0..10 {
            assert!(collector.push(&pcm_block(1_700)).is_empty());
        }

        // 真实人声（RMS≈0.3）即使整句都发生在保护期内，也必须正常触发：
        // 按时间一刀切的实现会在这里把整句吞掉（empty ASR / 超时）。
        assert!(collector.push(&pcm_block(10_000)).is_empty());
        assert!(collector.push(&pcm_block(10_000)).is_empty());
        let events = collector.push(&pcm_block(10_000));
        assert!(matches!(events.as_slice(), [SpeechEvent::SpeechStart(_)]));
    }

    #[test]
    fn streams_only_after_speech_start_with_pre_roll() {
        let mut collector = SpeechCollector::new(&test_config());
        assert!(collector.push(&pcm_block(100)).is_empty());
        assert!(collector.push(&pcm_block(200)).is_empty());

        // 防抖：前两帧语音不触发，第三帧才判定 SpeechStart
        assert!(collector.push(&pcm_block(10_000)).is_empty());
        assert!(collector.push(&pcm_block(10_000)).is_empty());
        let events = collector.push(&pcm_block(10_000));
        assert_eq!(events.len(), 1);
        let SpeechEvent::SpeechStart(prefix) = &events[0] else {
            panic!("expected speech start");
        };
        assert_eq!(prefix.len(), 3 * 100 * BYTES_PER_SAMPLE);

        let events = collector.push(&pcm_block(12_000));
        assert!(matches!(events.as_slice(), [SpeechEvent::SpeechChunk(_)]));

        assert!(matches!(
            collector.push(&pcm_block(0)).as_slice(),
            [SpeechEvent::SpeechChunk(_)]
        ));
        let events = collector.push(&pcm_block(0));
        assert!(matches!(
            events.as_slice(),
            [SpeechEvent::SpeechChunk(_), SpeechEvent::Utterance(_)]
        ));
    }

    #[test]
    fn short_speech_is_streamed_then_rejected() {
        let mut config = test_config();
        // 防抖要求至少 3 帧语音（voiced_ms=300），min_speech_ms 需更高才能走到 reject
        config.min_speech_ms = 400;
        let mut collector = SpeechCollector::new(&config);

        assert!(collector.push(&pcm_block(10_000)).is_empty());
        assert!(collector.push(&pcm_block(10_000)).is_empty());
        assert!(matches!(
            collector.push(&pcm_block(10_000)).as_slice(),
            [SpeechEvent::SpeechStart(_)]
        ));
        assert!(matches!(
            collector.push(&pcm_block(0)).as_slice(),
            [SpeechEvent::SpeechChunk(_)]
        ));
        assert!(matches!(
            collector.push(&pcm_block(0)).as_slice(),
            [SpeechEvent::SpeechChunk(_), SpeechEvent::SpeechRejected]
        ));
    }

    #[test]
    fn transient_noise_does_not_trigger_speech() {
        let mut collector = SpeechCollector::new(&test_config());
        for _ in 0..3 {
            assert!(collector.push(&pcm_block(100)).is_empty());
        }
        // 单帧瞬态噪声，随后回落静音：计数器复位，不应触发
        assert!(collector.push(&pcm_block(10_000)).is_empty());
        assert!(collector.push(&pcm_block(100)).is_empty());
        assert!(collector.push(&pcm_block(10_000)).is_empty());
        assert!(collector.push(&pcm_block(10_000)).is_empty());
        assert!(collector.push(&pcm_block(100)).is_empty());
    }

    #[test]
    fn debounce_blocks_count_as_voiced() {
        let mut config = test_config();
        // 恰好 3 帧语音即说完的短句，应通过 min_speech_ms 判定
        config.min_speech_ms = 300;
        let mut collector = SpeechCollector::new(&config);

        assert!(collector.push(&pcm_block(10_000)).is_empty());
        assert!(collector.push(&pcm_block(10_000)).is_empty());
        assert!(matches!(
            collector.push(&pcm_block(10_000)).as_slice(),
            [SpeechEvent::SpeechStart(_)]
        ));
        assert!(matches!(
            collector.push(&pcm_block(0)).as_slice(),
            [SpeechEvent::SpeechChunk(_)]
        ));
        assert!(matches!(
            collector.push(&pcm_block(0)).as_slice(),
            [SpeechEvent::SpeechChunk(_), SpeechEvent::Utterance(_)]
        ));
    }

    #[test]
    fn threshold_adapts_to_noise_floor() {
        let mut config = test_config();
        config.threshold = 0.01;
        let mut collector = SpeechCollector::new(&config);
        // 环境噪声 RMS ≈ 0.0061，自适应阈值升至 ≈0.0183
        for _ in 0..6 {
            assert!(collector.push(&pcm_block(200)).is_empty());
        }
        // 400 ≈ 0.0122：高于固定阈值 0.01，但低于自适应阈值，连续 3 帧也不应触发
        for _ in 0..3 {
            assert!(collector.push(&pcm_block(400)).is_empty());
        }
    }
}
