mod agent;
mod airplay;
mod asr;
mod base;
mod capture;
mod config;
mod countdown;
mod device;
mod keypad;
mod mcp;
mod mcp_legacy_sse;
mod music;
mod radio;
mod shell;
mod shortcut;
mod speech;
mod tools;
mod vad;
mod weather;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use clap::{Parser, Subcommand};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use tokio::sync::mpsc;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio::time::{interval, sleep, timeout, MissedTickBehavior};
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use crate::agent::{AgentRuntime, AgentTurnResult};
use crate::airplay::AirPlayService;
use crate::asr::{AsrClient, RealtimeAsrSession};
use crate::capture::{
    record_utterance, record_utterance_server_vad_streaming, record_utterance_streaming,
    CaptureTimeout,
};
use crate::config::{AppConfig, DeviceConfig};
use crate::device::Device;
use crate::music::MusicService;
use crate::radio::RadioService;
use crate::shortcut::{match_shortcut, Shortcut};
use crate::speech::{SpeechHandle, SpeechService, SpeechServiceEvent, SpeechTurn};

const ASR_SERVICE_ERROR_PROMPT: &str = "抱歉，语音识别服务遇到问题，请稍后重试";
const LLM_SERVICE_ERROR_PROMPT: &str = "抱歉，大模型服务遇到问题，请稍后重试";

#[derive(Debug, Parser)]
#[command(name = "xiaoai-agent")]
#[command(about = "Standalone XiaoAI on-device agent using the native mipns speech frontend")]
struct Cli {
    #[arg(short, long, default_value = "/data/open-xiaoai/agent.yaml")]
    config: PathBuf,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// 校验固件镜像的 Ed25519 签名（公钥与签名均为 base64 文本），不启动 agent。
    VerifyImage {
        #[arg(long)]
        image: PathBuf,
        #[arg(long)]
        sig: PathBuf,
        #[arg(long = "pub")]
        pub_key: PathBuf,
    },
}

/// 用 release.pub 校验 xiaoai-agent.gz 的 .sig。验签对象是镜像原始字节，
/// 与 console 端签名保持一致（Ed25519 内部自带哈希，无需额外摘要）。
/// 成功返回 Ok，失败返回 Err 由调用方决定保留旧二进制。
fn verify_image(image: &std::path::Path, sig: &std::path::Path, pub_key: &std::path::Path) -> anyhow::Result<()> {
    let image_bytes = std::fs::read(image)
        .with_context(|| format!("failed to read image {}", image.display()))?;
    let sig_text = std::fs::read_to_string(sig)
        .with_context(|| format!("failed to read signature {}", sig.display()))?;
    let pub_text = std::fs::read_to_string(pub_key)
        .with_context(|| format!("failed to read public key {}", pub_key.display()))?;

    let sig_raw = BASE64.decode(sig_text.trim())
        .context("signature is not valid base64")?;
    let pub_raw = BASE64.decode(pub_text.trim())
        .context("public key is not valid base64")?;

    let pub_arr = <[u8; 32]>::try_from(pub_raw.as_slice())
        .map_err(|_| anyhow::anyhow!("public key must be 32 bytes"))?;
    let verifying = VerifyingKey::from_bytes(&pub_arr).context("invalid verifying key")?;
    let sig_arr = <[u8; 64]>::try_from(sig_raw.as_slice())
        .map_err(|_| anyhow::anyhow!("signature must be 64 bytes"))?;
    let signature = Signature::from_bytes(&sig_arr);

    verifying
        .verify(&image_bytes, &signature)
        .context("firmware signature verification FAILED")?;
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_timer(tracing_subscriber::fmt::time::ChronoLocal::new(
            "%Y-%m-%dT%H:%M:%S%.6f%:z".to_string(),
        ))
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let cli = Cli::parse();
    if let Some(Command::VerifyImage { image, sig, pub_key }) = &cli.command {
        return verify_image(image, sig, pub_key);
    }
    tune_vm_for_low_memory();
    protect_self_from_oom();
    let config = Arc::new(
        AppConfig::load(&cli.config)
            .with_context(|| format!("failed to load config {}", cli.config.display()))?,
    );
    let mut speech = SpeechService::bind(&config.runtime.speech_socket).await?;
    let speech_handle = speech.handle();

    let device = Device::new(config.device.clone());
    let asr = AsrClient::new(config.asr.clone())?;
    let music = Arc::new(MusicService::new(config.clone(), device.clone())?);
    Arc::clone(&music).spawn_qq_keepalive();
    let radio = Arc::new(RadioService::new(config.clone(), device.clone()));
    let airplay = AirPlayService::start(config.airplay.clone()).await?;
    let agent = Arc::new(
        AgentRuntime::new(config.clone(), device.clone(), music.clone(), radio.clone()).await?,
    );

    info!(socket = %config.runtime.speech_socket, "xiaoai-agent ready");
    device
        .blink_ready(config.device.led_listening, Duration::from_millis(250))
        .await;

    let mut active_session: Option<ActiveSession> = None;
    let mut session_check = interval(Duration::from_millis(250));
    session_check.set_missed_tick_behavior(MissedTickBehavior::Delay);

    // 触摸键只读监听，不独占 evdev；节点不存在时 sender 会随线程结束被丢弃，
    // 接收分支随即关闭，不影响其余逻辑。
    let mut keypad_active = config.device.keypad_enabled;
    let (keypad_tx, mut keypad_rx) = mpsc::channel(8);
    if keypad_active {
        keypad::spawn(keypad_tx);
    }

    // 上一轮回答结束的时刻。dialog_continuous 关闭后每句话都是新的 wakeup 事件，
    // 若无条件清空 history，多轮对话的上下文永远为空。只有间隔超过 idle 超时
    // 才视为新会话。
    let last_answer_at: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));

    loop {
        tokio::select! {
            event = speech.recv() => {
                let Some(event) = event else {
                    anyhow::bail!("speech.usock service stopped unexpectedly");
                };
                match event {
                    SpeechServiceEvent::Registered { vendor, codec } => {
                        info!(vendor, codec = codec.as_deref().unwrap_or("pcm16"), "speech frontend registered");
                        // 遍历 /proc 是同步文件系统操作，放 spawn_blocking 里做，
                        // 不在主循环任务上短暂阻塞事件分发。结果只影响 OOM 打分，发了就不管。
                        tokio::task::spawn_blocking(protect_mipns_from_oom);
                    }
                    SpeechServiceEvent::Fatal(message) => anyhow::bail!(message),
                    SpeechServiceEvent::Turn(turn) if turn.activation().is_wakeup() => {
                        info!(
                            turn_id = turn.id(),
                            interaction_mode = turn.interaction_mode(),
                            "WAKE native mipns"
                        );
                        if let Some(active) = active_session.take() {
                            interrupt_active_session(active, &music, &radio, &airplay, &device)
                                .await;
                        }
                        cleanup_turn_leds(&device, &config.device).await;
                        // 20s 内再次唤醒视为同一段对话，保留历史；超时才重置。
                        let within_session = last_answer_at
                            .lock()
                            .await
                            .map(|at| at.elapsed().as_secs_f64() < config.runtime.session_idle_timeout_s)
                            .unwrap_or(false);
                        if !within_session {
                            agent.reset_session("wake keyword").await;
                        }

                        let state = TurnState {
                            config: config.clone(),
                            device: device.clone(),
                            asr: asr.clone(),
                            agent: agent.clone(),
                            music: music.clone(),
                            radio: radio.clone(),
                            airplay: airplay.clone(),
                            last_answer_at: last_answer_at.clone(),
                        };
                        let (followup_tx, followup_rx) = mpsc::channel(2);
                        let handle = speech_handle.clone();
                        let task = tokio::spawn(async move {
                            if let Err(err) = run_turn(state, handle, turn, followup_rx).await {
                                error!("turn failed: {err:?}");
                            }
                        });
                        active_session = Some(ActiveSession { task, followup_tx });
                    }
                    SpeechServiceEvent::Turn(turn) => {
                        info!(
                            turn_id = turn.id(),
                            activation = ?turn.activation(),
                            interaction_mode = turn.interaction_mode(),
                            "FOLLOW_UP native mipns"
                        );
                        let receiver_ready = active_session
                            .as_ref()
                            .is_some_and(|active| !active.task.is_finished());
                        if receiver_ready {
                            let send_result = active_session
                                .as_ref()
                                .expect("active session was checked")
                                .followup_tx
                                .send(turn)
                                .await;
                            if let Err(err) = send_result {
                                reject_orphaned_turn(err.0, &speech_handle).await;
                            }
                        } else {
                            reject_orphaned_turn(turn, &speech_handle).await;
                        }
                    }
                }
            }
            keypad_event = keypad_rx.recv(), if keypad_active => {
                let Some(press) = keypad_event else {
                    warn!("keypad listener stopped");
                    keypad_active = false;
                    continue;
                };
                info!(press = ?press, "KEYPAD press");
                // 没有正在进行的回答时按键完全交给原生 touchpad（播放/暂停、静音）。
                let session_running = active_session
                    .as_ref()
                    .is_some_and(|active| !active.task.is_finished());
                if !session_running {
                    continue;
                }
                let active = active_session.take().expect("session was checked");
                info!(press = ?press, "KEYPAD barge-in");
                interrupt_active_session(active, &music, &radio, &airplay, &device).await;
                cleanup_turn_leds(&device, &config.device).await;
                device
                    .blink_ready(config.device.led_listening, Duration::from_millis(250))
                    .await;
            }
            _ = session_check.tick() => {
                let session_finished = active_session
                    .as_ref()
                    .is_some_and(|active| active.task.is_finished());
                if session_finished {
                    if let Some(active) = active_session.take() {
                        if let Err(err) = active.task.await {
                            warn!("turn task ended unexpectedly: {err:?}");
                        }
                    }
                    device
                        .blink_ready(config.device.led_listening, Duration::from_millis(250))
                        .await;
                }
            }
        }
    }
}

struct ActiveSession {
    task: JoinHandle<()>,
    followup_tx: mpsc::Sender<SpeechTurn>,
}

#[derive(Clone)]
struct TurnState {
    config: Arc<AppConfig>,
    device: Device,
    asr: AsrClient,
    agent: Arc<AgentRuntime>,
    music: Arc<MusicService>,
    radio: Arc<RadioService>,
    airplay: AirPlayService,
    last_answer_at: Arc<Mutex<Option<Instant>>>,
}

async fn reject_orphaned_turn(mut turn: SpeechTurn, speech: &SpeechHandle) {
    warn!(turn_id = turn.id(), activation = ?turn.activation(), "rejecting speech turn without an active session");
    let turn_id = turn.id();
    let _ = turn.stop_capture().await;
    let _ = speech.finish_dialog(turn_id).await;
}

/// 掐断当前回答：先等任务真正退出，再暂停播放。
///
/// abort 只在下个 await 点生效，必须先等旧任务真正退出，再掐断播放：旧任务末尾会
/// restore_after_interruption（先 take 状态再 await 恢复），与 interrupt 并发时
/// 可能把刚暂停的播放恢复回来，或把中断状态丢掉。两个 interrupt 之间仍然并行，
/// 省掉的是「串行掐两路」的时间。
async fn interrupt_active_session(
    active: ActiveSession,
    music: &MusicService,
    radio: &RadioService,
    airplay: &AirPlayService,
    device: &Device,
) {
    active.task.abort();
    let _ = active.task.await;
    let (music_interrupted, radio_interrupted, airplay_interrupted) = tokio::join!(
        music.interrupt_for_wake(),
        radio.interrupt_for_wake(),
        airplay.interrupt_for_wake()
    );
    if !music_interrupted && !radio_interrupted && !airplay_interrupted {
        device.abort_current_output().await;
    }
}

/// 低内存设备的 VM 水位调参。
///
/// 内核默认 min_free_kbytes 只有 1.3MB，任何进程 fork 需要 16KB 连续页时，
/// 内核都可能直接判 all_unreclaimable 并触发 OOM（实测 43 小时 27 次，
/// 每次都挑 RSS 最大的 mipns）。把水位抬到 4MB 让 kswapd 提前回收，
/// 保住连续空闲页，从源头减少 OOM。只写 /proc，不动 NAND。
fn tune_vm_for_low_memory() {
    const TARGET: &str = "4096";
    let path = "/proc/sys/vm/min_free_kbytes";
    let current = std::fs::read_to_string(path).unwrap_or_default();
    let current = current.trim().to_string();
    if current == TARGET {
        return;
    }
    match std::fs::write(path, TARGET) {
        Ok(()) => info!(from = %current, to = TARGET, "raised vm.min_free_kbytes"),
        Err(err) => warn!(%err, "failed to raise vm.min_free_kbytes"),
    }
}

/// 让原生语音前端免疫 OOM。
///
/// 设备总内存只有 118MB，常态空闲不足 10MB。内核遇到高阶分配失败时会挑
/// RSS 最大的进程献祭，实测反复选中 mipns-xiaomi（11MB）：它一死唤醒词通路
/// 立刻失效，用户表现为"喊小爱同学没反应"。mipns 是麦克风通路的唯一所有者、
/// 也没有自愈机制，而 agent 有 launcher 看门狗兜底，所以给 mipns 最低的
/// OOM 权重，让内核改挑能自动重启的进程。
/// 设备 118MB 内存常年吃紧，内核分配失败时 OOM killer 会随机挑受害者，
/// agent 被杀后 watchdog 反复重启，对话轮次被腰斩、LED 卡在慢闪。
/// agent 是核心服务，启动时把自己 oom_score_adj 压低，让位给别的进程。
fn protect_self_from_oom() {
    match std::fs::write("/proc/self/oom_score_adj", "-500") {
        Ok(()) => info!("agent protected from OOM (oom_score_adj=-500)"),
        Err(err) => warn!(%err, "failed to set own oom_score_adj"),
    }
}

fn protect_mipns_from_oom() {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        warn!("cannot scan /proc to protect mipns from OOM");
        return;
    };
    for entry in entries.flatten() {
        let pid = entry.file_name();
        let pid = pid.to_string_lossy().to_string();
        if !pid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let comm = std::fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
        let comm = comm.trim().to_string();
        if !comm.starts_with("mipns") {
            continue;
        }
        match std::fs::write(entry.path().join("oom_score_adj"), "-900") {
            Ok(()) => info!(pid, %comm, "protected the native speech frontend from OOM"),
            Err(err) => warn!(pid, %comm, %err, "failed to set oom_score_adj for mipns"),
        }
    }
}

async fn run_turn(
    state: TurnState,
    speech: SpeechHandle,
    first_turn: SpeechTurn,
    followup_rx: mpsc::Receiver<SpeechTurn>,
) -> anyhow::Result<()> {
    let active_turn_id = Arc::new(AtomicU64::new(first_turn.id()));
    let result = run_session(
        state.clone(),
        speech.clone(),
        first_turn,
        followup_rx,
        active_turn_id.clone(),
    )
    .await;
    if result.is_err() {
        let _ = speech
            .finish_dialog(active_turn_id.load(Ordering::Relaxed))
            .await;
        state.agent.reset_session("turn failed").await;
    }
    cleanup_turn_leds(&state.device, &state.config.device).await;
    state.music.restore_after_interruption().await;
    state.radio.restore_after_interruption().await;
    state.airplay.restore_after_interruption().await;
    result
}

async fn run_session(
    state: TurnState,
    speech: SpeechHandle,
    mut turn: SpeechTurn,
    mut followup_rx: mpsc::Receiver<SpeechTurn>,
    active_turn_id: Arc<AtomicU64>,
) -> anyhow::Result<()> {
    let led = &state.config.device;
    let idle_timeout =
        Duration::from_secs_f64(state.config.runtime.session_idle_timeout_s.max(1.0));

    let mut answer_done_at: Option<Instant> = None;
    // 上一轮 TTS 播放期间预留的流式 ASR 连接。设备上建连约 1.7s，
    // 播放耗时足够，提前建好就能把这 1.7s 从首声里抹掉。
    let prewarm_slot: Arc<Mutex<Option<RealtimeAsrSession>>> = Arc::new(Mutex::new(None));

    let mut round = 0_u32;
    loop {
        let turn_id = turn.id();
        // 只有唤醒后的第一轮才屏蔽开头音频；后续追问轮到用户时应答音已结束。
        let mut capture_config = state.config.capture.clone();
        if round > 0 {
            capture_config.wake_guard_ms = 0;
        }
        round += 1;
        active_turn_id.store(turn_id, Ordering::Relaxed);
        if let Some(done_at) = answer_done_at.take() {
            // Dead air between the end of the previous answer and the moment the
            // next stream is ready to capture; part of the perceived slowness.
            info!(
                turn_id,
                gap_ms = done_at.elapsed().as_millis() as u64,
                "LATENCY_FOLLOWUP_GAP"
            );
        }
        let turn_started = Instant::now();
        let mut asr_ms = 0_u128;
        state.device.show_led(led.led_listening).await;
        let device_for_speech = state.device.clone();
        let maybe_stream = match prewarm_slot.lock().await.take() {
            Some(session) => Some(session),
            None => match state
                .asr
                .start_streaming_transcription(state.config.capture.sample_rate)
                .await
            {
                Ok(stream) => stream,
                Err(err) => {
                    speak_service_error(&state.device, led, ASR_SERVICE_ERROR_PROMPT).await;
                    return Err(err.context("ASR failed after retries"));
                }
            },
        };
        let text = if let Some(mut stream) = maybe_stream {
            if stream.server_vad_enabled() {
                let device_for_server_start = device_for_speech.clone();
                let device_for_server_stop = state.device.clone();
                let led_user_speaking = led.led_user_speaking;
                let led_thinking = led.led_thinking;
                match record_utterance_server_vad_streaming(
                    capture_config.clone(),
                    idle_timeout,
                    &mut turn,
                    &mut stream,
                    move || {
                        let device = device_for_server_start.clone();
                        async move {
                            device.show_led(led_user_speaking).await;
                        }
                    },
                    move || {
                        let device = device_for_server_stop.clone();
                        async move {
                            device.show_led(led_thinking).await;
                        }
                    },
                )
                .await
                {
                    Ok(text) => text,
                    Err(err) if is_capture_timeout(&err) => {
                        stream.close().await;
                        info!(turn_id, "session idle timeout");
                        speech.finish_dialog(turn_id).await?;
                        state.agent.reset_session("session idle timeout").await;
                        return Ok(());
                    }
                    Err(err) => {
                        stream.close().await;
                        speak_service_error(&state.device, led, ASR_SERVICE_ERROR_PROMPT).await;
                        return Err(err.context("ASR failed after retries"));
                    }
                }
            } else {
                let appender = stream.appender();
                let appender_for_chunk = appender.clone();
                let appender_for_reject = appender.clone();
                let led_user_speaking = led.led_user_speaking;
                let _pcm = match record_utterance_streaming(
                    capture_config.clone(),
                    idle_timeout,
                    &mut turn,
                    move || {
                        let device = device_for_speech.clone();
                        async move {
                            device.show_led(led_user_speaking).await;
                        }
                    },
                    move |bytes| {
                        let appender = appender_for_chunk.clone();
                        async move { appender.append_pcm(bytes).await }
                    },
                    move || {
                        let appender = appender_for_reject.clone();
                        async move { appender.clear().await }
                    },
                )
                .await
                {
                    Ok(pcm) => pcm,
                    Err(err) if is_capture_timeout(&err) => {
                        stream.close().await;
                        info!(turn_id, "session idle timeout");
                        speech.finish_dialog(turn_id).await?;
                        state.agent.reset_session("session idle timeout").await;
                        return Ok(());
                    }
                    Err(err) => {
                        stream.close().await;
                        return Err(err);
                    }
                };

                state.device.show_led(led.led_thinking).await;
                let asr_started = Instant::now();
                match stream.commit_and_transcribe().await {
                    Ok(text) => {
                        asr_ms = asr_started.elapsed().as_millis();
                        text
                    }
                    Err(err) => {
                        speak_service_error(&state.device, led, ASR_SERVICE_ERROR_PROMPT).await;
                        return Err(err.context("ASR failed after retries"));
                    }
                }
            }
        } else {
            let pcm = match record_utterance(capture_config.clone(), idle_timeout, &mut turn, {
                let led_user_speaking = led.led_user_speaking;
                move || {
                    let device = device_for_speech.clone();
                    async move {
                        device.show_led(led_user_speaking).await;
                    }
                }
            })
            .await
            {
                Ok(pcm) => pcm,
                Err(err) if is_capture_timeout(&err) => {
                    info!(turn_id, "session idle timeout");
                    speech.finish_dialog(turn_id).await?;
                    state.agent.reset_session("session idle timeout").await;
                    return Ok(());
                }
                Err(err) => return Err(err),
            };

            state.device.show_led(led.led_thinking).await;
            let asr_started = Instant::now();
            match state
                .asr
                .transcribe_pcm(&pcm, state.config.capture.sample_rate)
                .await
            {
                Ok(text) => {
                    asr_ms = asr_started.elapsed().as_millis();
                    text
                }
                Err(err) => {
                    speak_service_error(&state.device, led, ASR_SERVICE_ERROR_PROMPT).await;
                    return Err(err.context("ASR failed after retries"));
                }
            }
        };

        let command = text.trim();
        if command.is_empty() {
            info!(turn_id, "empty ASR result; ending session");
            speech.finish_dialog(turn_id).await?;
            state.agent.reset_session("empty ASR result").await;
            return Ok(());
        }
        let capture_asr_ms = turn_started.elapsed().as_millis();
        info!("USER_ASR text={command}");

        // 快捷命令通道：整句精确命中播控词表时直接执行，跳过 LLM；
        // 命中后合成轮次结果，复用后续播报与追问流程。
        let shortcut_hit = state
            .config
            .shortcut
            .enabled
            .then(|| match_shortcut(command))
            .flatten();

        let llm_started = Instant::now();
        // 首句 TTS 与 LLM 流式并行：agent 命中首句边界就通过 channel 抛过来，
        // 这里的 task 立刻合成+播放，不等整段生成完。
        let (first_tx, mut first_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let device_first = state.device.clone();
        let led_speaking_first = led.led_speaking;
        let first_play = tokio::spawn(async move {
            if let Some(first) = first_rx.recv().await {
                device_first.show_led(led_speaking_first).await;
                let t0 = Instant::now();
                if let Err(err) = device_first.speak(&first).await {
                    warn!("first-sentence TTS failed: {err:?}");
                }
                Some(t0.elapsed().as_millis() as u64)
            } else {
                None
            }
        });
        let reply = match shortcut_hit {
            Some(shortcut) => {
                // 不经过模型，首句 channel 不会有内容：关掉发送端让 first_play 立即结束。
                drop(first_tx);
                let confirm = apply_shortcut(shortcut, &state).await;
                info!(
                    turn_id,
                    ?shortcut,
                    shortcut_ms = llm_started.elapsed().as_millis() as u64,
                    "SHORTCUT executed"
                );
                AgentTurnResult {
                    text: confirm.to_string(),
                    should_end: false,
                    end_reason: String::new(),
                    first_sentence_len: None,
                }
            }
            None => match state.agent.run_turn(command, Some(first_tx)).await {
                Ok(reply) => reply,
                Err(err) => {
                    let _ = first_play.await;
                    speak_service_error(&state.device, led, LLM_SERVICE_ERROR_PROMPT).await;
                    return Err(err.context("LLM failed after retries"));
                }
            },
        };
        let llm_ms = llm_started.elapsed().as_millis() as u64;
        state.device.shut_led(led.led_thinking).await;

        // 首句还在播放时先把剩余文本合成好：设备端合成一次要 4-5s，
        // 等首句播完再合成会有明显静音空档。
        let rest_text = reply
            .first_sentence_len
            .and_then(|len| reply.text.get(len..))
            .map(str::trim)
            .filter(|rest| !rest.is_empty())
            .map(str::to_string);
        let prefetched_tts = match rest_text.as_deref() {
            Some(rest) if state.device.can_prefetch_tts() => {
                let device = state.device.clone();
                let rest = rest.to_string();
                Some(tokio::spawn(async move { device.synthesize(&rest).await }))
            }
            _ => None,
        };

        let first_play_ms = first_play.await.unwrap_or(None);
        // TTS 播放要 5-10s，足够在后台建好下一轮的流式 ASR 连接。
        {
            let slot = prewarm_slot.clone();
            let asr = state.asr.clone();
            let sample_rate = state.config.capture.sample_rate;
            tokio::spawn(async move {
                if let Ok(Some(session)) = asr.start_streaming_transcription(sample_rate).await {
                    // 覆盖旧连接：旧的若已闲置会被 drop 并关闭。
                    *slot.lock().await = Some(session);
                }
            });
        }
        let tts_started = Instant::now();
        let mut tts_ms = first_play_ms.unwrap_or(0);
        if let Some(rest) = rest_text {
            // 首句已播，播放剩余部分：优先用首句播放期间预合成的文件，失败时回退整段合成。
            state.device.show_led(led.led_speaking).await;
            match prefetched_tts {
                Some(task) => match task.await {
                    Ok(Ok(path)) => {
                        if let Err(err) = state.device.play_file(&path).await {
                            warn!("playing prefetched TTS failed, speaking directly: {err:?}");
                            state.device.speak(&rest).await?;
                        }
                    }
                    Ok(Err(err)) => {
                        warn!("prefetch TTS failed, speaking directly: {err:?}");
                        state.device.speak(&rest).await?;
                    }
                    Err(err) => {
                        warn!("prefetch TTS task failed, speaking directly: {err:?}");
                        state.device.speak(&rest).await?;
                    }
                },
                None => state.device.speak(&rest).await?,
            }
        } else if !reply.text.trim().is_empty() {
            state.device.show_led(led.led_speaking).await;
            state.device.speak(&reply.text).await?;
        }
        tts_ms += tts_started.elapsed().as_millis() as u64;
        answer_done_at = Some(Instant::now());
        *state.last_answer_at.lock().await = answer_done_at;
        info!(
            turn_id,
            capture_ms = capture_asr_ms.saturating_sub(asr_ms) as u64,
            asr_ms = asr_ms as u64,
            llm_ms,
            tts_ms,
            tts_chars = reply.text.chars().count() as u64,
            total_ms = turn_started.elapsed().as_millis() as u64,
            "TURN_LATENCY"
        );
        if reply.should_end {
            info!("agent ended conversation: {}", reply.end_reason);
            speech.finish_dialog(turn_id).await?;
            state.agent.reset_session("agent ended conversation").await;
            return Ok(());
        }

        speech.continue_dialog(turn_id).await?;
        request_followup_capture().await?;
        state.device.shut_led(led.led_speaking).await;
        state.device.show_led(led.led_listening).await;
        turn = match timeout(idle_timeout, followup_rx.recv()).await {
            Ok(Some(turn)) => turn,
            Ok(None) => {
                speech.finish_dialog(turn_id).await?;
                state.agent.reset_session("speech frontend stopped").await;
                return Ok(());
            }
            Err(_) => {
                info!(turn_id, "timed out waiting for follow-up stream");
                speech.finish_dialog(turn_id).await?;
                state.agent.reset_session("session idle timeout").await;
                return Ok(());
            }
        };
    }
}

/// 执行快捷命令并返回播报确认文案。播控方法返回的 JSON 状态只写日志，
/// 快捷通道不进模型上下文，对用户只保留一句固定短确认。
async fn apply_shortcut(shortcut: Shortcut, state: &TurnState) -> &'static str {
    match shortcut {
        Shortcut::StopAll => {
            let result = state.radio.stop().await;
            info!(?result, "shortcut stop radio");
            let result = state.music.stop().await;
            info!(?result, "shortcut stop music");
            "已停止播放"
        }
        Shortcut::StopRadio => {
            let result = state.radio.stop().await;
            info!(?result, "shortcut stop radio");
            "电台已关闭"
        }
        Shortcut::Pause => {
            let result = state.music.pause().await;
            info!(?result, "shortcut pause music");
            "已暂停"
        }
        Shortcut::Resume => {
            let result = state.music.resume().await;
            info!(?result, "shortcut resume music");
            "继续播放"
        }
        Shortcut::NextSong => {
            let result = state.music.next().await;
            info!(?result, "shortcut next music");
            "播放下一首"
        }
        Shortcut::NextStation => {
            let result = state.radio.next().await;
            info!(?result, "shortcut next radio");
            "换到下一个电台"
        }
    }
}

async fn request_followup_capture() -> anyhow::Result<()> {
    // Let mipns process DialogFinish and return to idle before asking its
    // public mic-open path to start a real multi-round VPM stream.
    sleep(Duration::from_millis(100)).await;
    let result = crate::shell::run_shell(
        r#"ubus -t 1 -S call pnshelper event_notify '{"src":1,"event":0}'"#,
    )
    .await
    .map_err(|err| anyhow::anyhow!("failed to request follow-up capture: {err}"))?;
    if result.exit_code != 0 {
        anyhow::bail!(
            "pnshelper follow-up request failed exit={} stderr={}",
            result.exit_code,
            result.stderr.trim()
        );
    }
    let response: serde_json::Value = serde_json::from_str(&result.stdout)
        .context("pnshelper returned an invalid follow-up response")?;
    if response.get("code").and_then(serde_json::Value::as_i64) != Some(0) {
        anyhow::bail!(
            "pnshelper rejected follow-up capture: {}",
            result.stdout.trim()
        );
    }
    info!("requested follow-up capture through pnshelper");
    Ok(())
}

async fn speak_service_error(device: &Device, led: &DeviceConfig, text: &str) {
    device.shut_led(led.led_thinking).await;
    device.show_led(led.led_speaking).await;
    if let Err(err) = device.speak(text).await {
        warn!("failed to speak service error prompt: {err:?}");
    }
}

async fn cleanup_turn_leds(device: &Device, led: &DeviceConfig) {
    for id in [
        led.led_speaking,
        led.led_thinking,
        led.led_user_speaking,
        led.led_listening,
    ] {
        device.shut_led(id).await;
    }
}

fn is_capture_timeout(err: &anyhow::Error) -> bool {
    err.downcast_ref::<CaptureTimeout>().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn write_signed(dir: &std::path::Path, image: &[u8]) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        use ed25519_dalek::Signer;
        std::fs::create_dir_all(dir).unwrap();
        let image_path = dir.join("agent.gz");
        let sig_path = dir.join("agent.gz.sig");
        let pub_path = dir.join("release.pub");
        std::fs::write(&image_path, image).unwrap();
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let sig = key.sign(image);
        std::fs::write(&sig_path, BASE64.encode(sig.to_bytes())).unwrap();
        std::fs::write(&pub_path, BASE64.encode(key.verifying_key().to_bytes())).unwrap();
        (image_path, sig_path, pub_path)
    }

    #[test]
    fn verify_image_accepts_matching_signature() {
        let dir = std::env::temp_dir().join(format!("xc-verify-ok-{}", std::process::id()));
        let (image, sig, pub_key) = write_signed(&dir, b"firmware-bytes");
        assert!(verify_image(&image, &sig, &pub_key).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_image_rejects_tampered_bytes() {
        let dir = std::env::temp_dir().join(format!("xc-verify-bad-{}", std::process::id()));
        let (image, sig, pub_key) = write_signed(&dir, b"firmware-bytes");
        std::fs::write(&image, b"tampered-bytes").unwrap();
        assert!(verify_image(&image, &sig, &pub_key).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
