use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct AppConfig {
    pub root: Option<PathBuf>,
    pub runtime: RuntimeConfig,
    pub device: DeviceConfig,
    pub capture: CaptureConfig,
    pub asr: AsrConfig,
    pub llm: LlmConfig,
    pub agent: AgentConfig,
    pub mcp: McpConfig,
    pub music: MusicConfig,
    pub radio: RadioConfig,
    pub airplay: AirPlayConfig,
    pub shortcut: ShortcutConfig,
}

impl AppConfig {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = fs::read_to_string(path)?;
        let mut config: Self = serde_yaml::from_str(&text)?;
        if config.root.is_none() {
            config.root = Some(
                path.parent()
                    .unwrap_or_else(|| Path::new("."))
                    .canonicalize()
                    .unwrap_or_else(|_| PathBuf::from(".")),
            );
        }
        config.resolve_paths();
        config.expand_api_keys();
        config.agent.web_search.validate()?;
        // 预设命中时 base_url 是各家文档里的原样地址，不能再补 /v1。
        let preset_url = config.llm.apply_provider()?;
        if !preset_url && config.llm.protocol == LlmProtocol::OpenAiChat {
            config.llm.base_url = openai_base_url(&config.llm.base_url);
        }
        config.asr.open_ai.base_url = openai_base_url(&config.asr.open_ai.base_url);
        config.asr.openai_realtime.base_url =
            openai_realtime_base_url(&config.asr.openai_realtime.base_url);
        config.llm.normalize_fallback_urls()?;
        Ok(config)
    }

    /// 允许在 yaml 中用 `${VAR}` 引用环境变量，避免密钥落盘。
    /// 变量缺失时保留原字面值，交由请求阶段报鉴权错误，而不是静默换成空串。
    fn expand_api_keys(&mut self) {
        for value in [
            &mut self.llm.api_key,
            &mut self.asr.open_ai.api_key,
            &mut self.asr.openai_realtime.api_key,
            &mut self.asr.dashscope.api_key,
            &mut self.asr.qwen_realtime.api_key,
            &mut self.agent.web_search.api_key,
        ] {
            let Some(name) = value
                .strip_prefix("${")
                .and_then(|inner| inner.strip_suffix('}'))
            else {
                continue;
            };
            if let Ok(secret) = std::env::var(name) {
                *value = secret;
            }
        }
        // 备援端点的 api_key 同样支持 ${VAR}，否则它只能落到主配置的继承值。
        for fb in &mut self.llm.fallbacks {
            let Some(name) = fb
                .api_key
                .strip_prefix("${")
                .and_then(|inner| inner.strip_suffix('}'))
                .map(|s| s.to_string())
            else {
                continue;
            };
            if let Ok(secret) = std::env::var(name) {
                fb.api_key = secret;
            }
        }
    }

    fn resolve_paths(&mut self) {
        let Some(root) = self.root.as_deref() else {
            return;
        };
        resolve_optional_path(root, &mut self.music.netease.cookie_file);
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct RuntimeConfig {
    pub speech_socket: String,
    pub session_idle_timeout_s: f64,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            speech_socket: "/tmp/mico_aivs_lab/usock/speech.usock".to_string(),
            session_idle_timeout_s: 20.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    pub tts_command: String,
    pub play_url_command: String,
    pub stop_audio_command: String,
    pub pause_audio_command: String,
    pub resume_audio_command: String,
    pub duck_audio_command: String,
    pub unduck_audio_command: String,
    pub abort_command: String,
    pub led_enabled: bool,
    pub led_listening: u8,
    pub led_user_speaking: u8,
    pub led_thinking: u8,
    pub led_speaking: u8,
    /// 触摸键打断：播放/暂停键和静音键按下时中止当前回答。
    pub keypad_enabled: bool,
    /// 只合成不播放的 TTS 命令，stdout 输出音频文件路径。为空表示设备不支持预合成。
    pub tts_synth_command: String,
    /// 播放预合成音频文件，需阻塞到播放结束。与 `tts_synth_command` 同时配置才启用。
    pub tts_play_file_command: String,
}

impl Default for DeviceConfig {
    fn default() -> Self {
        Self {
            tts_command: "/usr/sbin/tts_play.sh --notify-pns {text}".to_string(),
            play_url_command:
                "killall miplayer 2>/dev/null; miplayer -f {url} >/tmp/xiaoai-miplayer.log 2>&1 &"
                    .to_string(),
            stop_audio_command: "killall tts_play.sh miplayer 2>/dev/null; mphelper pause"
                .to_string(),
            pause_audio_command:
                "mphelper pause 2>/dev/null || true; for p in $(pidof miplayer 2>/dev/null); do kill -STOP \"$p\" 2>/dev/null || true; done"
                    .to_string(),
            resume_audio_command:
                "for p in $(pidof miplayer 2>/dev/null); do kill -CONT \"$p\" 2>/dev/null || true; done; mphelper play 2>/dev/null || true"
                    .to_string(),
            duck_audio_command:
                "amixer sget mysoftvol | awk -F'[][]' '/%/ {print $2; exit}' | tr -d '%' >/tmp/xiaoai-mysoftvol.before; amixer sset mysoftvol 25% >/dev/null 2>&1 || true"
                    .to_string(),
            unduck_audio_command:
                "v=$(cat /tmp/xiaoai-mysoftvol.before 2>/dev/null); if [ -n \"$v\" ]; then amixer sset mysoftvol \"${v}%\" >/dev/null 2>&1 || true; fi; rm -f /tmp/xiaoai-mysoftvol.before"
                    .to_string(),
            abort_command: "killall tts_play.sh miplayer 2>/dev/null; mphelper pause 2>/dev/null || true; ubus call mediaplayer media_control '{\"player\":\"mediaplayer\",\"action\":\"pause\",\"volume\":0}' 2>/dev/null || true; ubus call mediaplayer player_play_operation '{\"media\":\"app_ios\",\"action\":\"stop\"}' 2>/dev/null || true".to_string(),
            led_enabled: true,
            led_listening: 3,
            led_user_speaking: 4,
            led_thinking: 2,
            led_speaking: 5,
            keypad_enabled: true,
            tts_synth_command: String::new(),
            tts_play_file_command: String::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct CaptureConfig {
    pub sample_rate: u32,
    pub threshold: f64,
    pub mic_gain: f64,
    pub block_ms: u64,
    pub pre_roll_ms: u64,
    pub silence_ms: u64,
    pub min_speech_ms: u64,
    pub max_utterance_s: f64,
    pub cooldown_s: f64,
    /// 唤醒后丢弃的音频时长。原生 mipns 的应答音经由 speech.usock 回灌，
    /// 且唤醒到开始采集之间 socket 会积压，需在开头屏蔽掉，否则会被当成用户说话。
    pub wake_guard_ms: u64,
    pub print_levels: bool,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            sample_rate: 16000,
            threshold: 0.006,
            mic_gain: 1.0,
            block_ms: 100,
            pre_roll_ms: 300,
            silence_ms: 1500,
            min_speech_ms: 300,
            max_utterance_s: 15.0,
            cooldown_s: 0.7,
            wake_guard_ms: 0,
            print_levels: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AsrConfig {
    pub provider: AsrProvider,
    pub open_ai: OpenAiAsrConfig,
    pub openai_realtime: OpenAiRealtimeAsrConfig,
    pub qwen_realtime: QwenRealtimeAsrConfig,
    pub dashscope: DashScopeAsrConfig,
}

impl Default for AsrConfig {
    fn default() -> Self {
        Self {
            provider: AsrProvider::OpenAi,
            open_ai: OpenAiAsrConfig::default(),
            openai_realtime: OpenAiRealtimeAsrConfig::default(),
            qwen_realtime: QwenRealtimeAsrConfig::default(),
            dashscope: DashScopeAsrConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AsrProvider {
    #[default]
    #[serde(alias = "openai")]
    OpenAi,
    #[serde(alias = "openai_realtime", alias = "open_ai_realtime")]
    OpenAiRealtime,
    #[serde(alias = "dashscope", alias = "qwen", alias = "qianwen")]
    DashScope,
    #[serde(alias = "qwen_realtime", alias = "dashscope_realtime")]
    QwenRealtime,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct QwenRealtimeAsrConfig {
    /// 千问实时 ASR 的 base_url。实际连接地址为
    /// `{base_url}/api-ws/v1/realtime?model={model}`，若 base_url 已含
    /// `/api-ws/v1` 也能正确拼接。
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub language: String,
    pub target_sample_rate: u32,
    pub timeout_s: f64,
    pub retries: u32,
    pub server_vad: RealtimeServerVadConfig,
}

impl Default for QwenRealtimeAsrConfig {
    fn default() -> Self {
        Self {
            base_url: "https://dashscope.aliyuncs.com".to_string(),
            api_key: "EMPTY".to_string(),
            model: "qwen3-asr-flash-realtime".to_string(),
            language: "zh".to_string(),
            target_sample_rate: 16_000,
            timeout_s: 10.0,
            retries: 1,
            server_vad: RealtimeServerVadConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct OpenAiAsrConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub language: String,
    pub prompt: String,
    pub timeout_s: f64,
    pub retries: u32,
}

impl Default for OpenAiAsrConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: "EMPTY".to_string(),
            model: "whisper-1".to_string(),
            language: "zh".to_string(),
            prompt: String::new(),
            timeout_s: 5.0,
            retries: 1,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct OpenAiRealtimeAsrConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub target_sample_rate: u32,
    pub chunk_ms: u32,
    pub timeout_s: f64,
    pub retries: u32,
    pub server_vad: RealtimeServerVadConfig,
}

impl Default for OpenAiRealtimeAsrConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: "EMPTY".to_string(),
            model: "gpt-realtime-whisper".to_string(),
            target_sample_rate: 16_000,
            chunk_ms: 200,
            timeout_s: 10.0,
            retries: 1,
            server_vad: RealtimeServerVadConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DashScopeAsrConfig {
    // 完整接口地址，Token Plan 与百炼按量付费的路径不同，因此不拼接固定后缀。
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub language: String,
    pub timeout_s: f64,
    pub retries: u32,
}

impl Default for DashScopeAsrConfig {
    fn default() -> Self {
        Self {
            base_url: "https://token-plan.maas.qianwenaiapi.com/api/v1/services/aigc/multimodal-generation/generation".to_string(),
            api_key: "EMPTY".to_string(),
            model: "qwen-audio-3.0-asr-flash".to_string(),
            language: "zh".to_string(),
            timeout_s: 15.0,
            retries: 1,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct RealtimeServerVadConfig {
    pub enabled: bool,
    pub prefix_padding_ms: u32,
    pub silence_duration_ms: u32,
    pub threshold: f32,
}

impl Default for RealtimeServerVadConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            prefix_padding_ms: 300,
            silence_duration_ms: 1_200,
            threshold: 0.5,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    /// 厂商预设名，只负责填 `base_url` 的默认值。
    /// 显式写过 `base_url` 时以显式值为准，所以预设和自建网关可以混用。
    pub provider: String,
    pub protocol: LlmProtocol,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// 流式块间空闲超时（秒）：最长允许多少秒收不到任何流式数据，含首包前的等待。
    /// 不再是单请求总时长——思考模型的长回答、DashScope enable_search 的服务端
    /// 搜索都可能整体超过它，只要数据持续到达就不该掐断。工具调用期间暂停计时。
    /// Anthropic 等非流式协议没有块间概念，按单请求总时长生效。
    pub timeout_s: f64,
    pub max_tokens: u64,
    pub temperature: f64,
    pub thinking: LlmThinkingConfig,
    pub enable_search: bool,
    /// 备援链：主用端点在本轮尚未开播首句、也没拿到任何文本时出错，就按顺序切到这里重试。
    /// 每项的空字段继承主配置对应值，只有 base_url/model/api_key 这类真正换供应商时才必填。
    pub fallbacks: Vec<LlmFallback>,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            provider: String::new(),
            protocol: LlmProtocol::OpenAiChat,
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: "EMPTY".to_string(),
            model: "gpt-5.4-mini".to_string(),
            timeout_s: 30.0,
            max_tokens: 300,
            temperature: 0.5,
            thinking: LlmThinkingConfig::default(),
            enable_search: false,
            fallbacks: Vec::new(),
        }
    }
}

/// 单个备援端点的可覆盖字段。留空/None 一律回落到主配置，
/// 因此一个只写 `model` 的备援项就是「同供应商换一个模型」。
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct LlmFallback {
    pub provider: String,
    pub protocol: Option<LlmProtocol>,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub max_tokens: Option<u64>,
    pub temperature: Option<f64>,
    pub timeout_s: Option<f64>,
    pub thinking: Option<LlmThinkingConfig>,
    pub enable_search: Option<bool>,
}

/// 国内主要厂商的接入点预设。这些厂商的 Chat Completions 都是 OpenAI 兼容协议，
/// 真正的差异只在 base_url（和各家不一致的版本段），因此预设只填 base_url，
/// 不引入新的适配器层；`protocol` 和模型 ID 一律由配置显式给出。
struct LlmPreset {
    openai_url: &'static str,
    /// 该厂商的 Anthropic 兼容入口，没有则为 None。
    anthropic_url: Option<&'static str>,
}

/// `provider` 名（小写）到预设的映射。别名沿用各家控制台/文档里出现的叫法。
fn llm_preset(name: &str) -> Option<&'static LlmPreset> {
    static PRESETS: &[(&str, LlmPreset)] = &[
        (
            // 阿里百炼 / DashScope 兼容模式。
            "dashscope",
            LlmPreset {
                openai_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
                anthropic_url: None,
            },
        ),
        (
            // DeepSeek 的 base_url 没有版本段，补 /v1 会 404，所以预设命中时不归一化。
            "deepseek",
            LlmPreset {
                openai_url: "https://api.deepseek.com",
                anthropic_url: Some("https://api.deepseek.com/anthropic"),
            },
        ),
        (
            "moonshot",
            LlmPreset {
                openai_url: "https://api.moonshot.cn/v1",
                anthropic_url: None,
            },
        ),
        (
            // 智谱 GLM 用 /api/paas/v4，不是 /v1。
            "zhipu",
            LlmPreset {
                openai_url: "https://open.bigmodel.cn/api/paas/v4",
                anthropic_url: Some("https://open.bigmodel.cn/api/anthropic"),
            },
        ),
        (
            // 火山方舟 Ark。Coding Plan 的入口是 /api/coding/v3，
            // 用错会额外计费，所以套餐用户必须显式写 base_url。
            "ark",
            LlmPreset {
                openai_url: "https://ark.cn-beijing.volces.com/api/v3",
                anthropic_url: None,
            },
        ),
        (
            // 腾讯混元走 TokenHub，不再是旧的 hunyuan 接口。
            "hunyuan",
            LlmPreset {
                openai_url: "https://tokenhub.tencentmaas.com/v1",
                anthropic_url: None,
            },
        ),
        (
            // 千帆 v2 与百度智能云文档核对过路径，但未在设备上实测。
            "qianfan",
            LlmPreset {
                openai_url: "https://qianfan.baidubce.com/v2",
                anthropic_url: None,
            },
        ),
        (
            // 国内开放平台的接入域名是 api.minimax.cn（文档站是 platform.minimaxi.com，
            // 两者不同名）。海外站才用 api.minimax.io，需要时显式覆盖 base_url。
            "minimax",
            LlmPreset {
                openai_url: "https://api.minimax.cn/v1",
                anthropic_url: Some("https://api.minimax.cn/anthropic"),
            },
        ),
    ];

    // 不提供 "aliyun" 别名：agent.web_search.backend 里的 aliyun 指阿里云 IQS 搜索，
    // 放进来会让同名的两个配置项含义相反。
    let key = match name {
        "qwen" | "tongyi" | "bailian" => "dashscope",
        "kimi" => "moonshot",
        "glm" | "bigmodel" => "zhipu",
        "volc" | "volces" | "doubao" | "volcengine" => "ark",
        "tencent" => "hunyuan",
        "baidu" => "qianfan",
        other => other,
    };
    PRESETS.iter().find(|(n, _)| *n == key).map(|(_, p)| p)
}

impl LlmConfig {
    /// 应用 `provider` 预设。返回 true 表示 base_url 来自预设，
    /// 调用方据此跳过 `/v1` 归一化 —— 各家的版本段不统一，猜不得。
    /// `base_url` 显式写过时以显式值为准，所以预设可以和自建网关混用。
    fn apply_provider(&mut self) -> anyhow::Result<bool> {
        let name = self.provider.trim().to_ascii_lowercase();
        if name.is_empty() {
            return Ok(false);
        }
        let Some(preset) = llm_preset(&name) else {
            return Err(anyhow::anyhow!(
                "unknown llm.provider {name}, expected one of: \
                 dashscope, deepseek, moonshot, zhipu, ark, hunyuan, qianfan, minimax"
            ));
        };

        // 留空和保持默认值都视为「没配」，交给预设填。
        let default_url = LlmConfig::default().base_url;
        let base_url = self.base_url.trim();
        if !base_url.is_empty() && base_url != default_url {
            self.base_url = base_url.to_string();
            return Ok(false);
        }

        let url = if self.protocol == LlmProtocol::Anthropic {
            preset.anthropic_url.ok_or_else(|| {
                anyhow::anyhow!(
                    "llm.provider {name} has no Anthropic endpoint, set llm.base_url explicitly"
                )
            })?
        } else {
            preset.openai_url
        };
        self.base_url = url.to_string();
        Ok(true)
    }

    /// 解析备援项的 base_url：provider 命中预设时不补 /v1，其余按各家版本段归一化。
    /// 逻辑与主配置的 apply_provider 对齐，只是每项可能用不同协议、不同供应商。
    fn normalize_fallback_urls(&mut self) -> anyhow::Result<()> {
        let main_protocol = self.protocol.clone();
        let default_url = LlmConfig::default().base_url;
        for fb in &mut self.fallbacks {
            let protocol = fb.protocol.clone().unwrap_or_else(|| main_protocol.clone());
            let name = fb.provider.trim().to_ascii_lowercase();
            let explicit = !fb.base_url.trim().is_empty() && fb.base_url != default_url;
            if !name.is_empty() && !explicit {
                let preset = llm_preset(&name).ok_or_else(|| {
                    anyhow::anyhow!(
                        "unknown llm.fallbacks[].provider {name}, expected one of: \
                         dashscope, deepseek, moonshot, zhipu, ark, hunyuan, qianfan, minimax"
                    )
                })?;
                fb.base_url = if protocol == LlmProtocol::Anthropic {
                    preset.anthropic_url.ok_or_else(|| {
                        anyhow::anyhow!(
                            "llm.fallbacks provider {name} has no Anthropic endpoint, \
                             set base_url explicitly"
                        )
                    })?
                } else {
                    preset.openai_url
                }
                .to_string();
                continue;
            }
            if protocol == LlmProtocol::OpenAiChat && !fb.base_url.trim().is_empty() {
                fb.base_url = openai_base_url(&fb.base_url);
            }
        }
        Ok(())
    }

    /// 主配置对应的运行时端点。
    pub fn primary_endpoint(&self) -> LlmEndpoint {
        LlmEndpoint {
            protocol: self.protocol.clone(),
            base_url: self.base_url.clone(),
            api_key: self.api_key.clone(),
            model: self.model.clone(),
            max_tokens: self.max_tokens,
            temperature: self.temperature,
            timeout_s: self.timeout_s,
            thinking: self.thinking.clone(),
            enable_search: self.enable_search,
        }
    }

    /// 备援端点列表，每项的空字段继承主配置。
    pub fn fallback_endpoints(&self) -> Vec<LlmEndpoint> {
        self.fallbacks
            .iter()
            .map(|fb| LlmEndpoint {
                protocol: fb.protocol.clone().unwrap_or_else(|| self.protocol.clone()),
                base_url: if fb.base_url.trim().is_empty() {
                    self.base_url.clone()
                } else {
                    fb.base_url.clone()
                },
                api_key: if fb.api_key.trim().is_empty() {
                    self.api_key.clone()
                } else {
                    fb.api_key.clone()
                },
                model: if fb.model.trim().is_empty() {
                    self.model.clone()
                } else {
                    fb.model.clone()
                },
                max_tokens: fb.max_tokens.unwrap_or(self.max_tokens),
                temperature: fb.temperature.unwrap_or(self.temperature),
                timeout_s: fb.timeout_s.unwrap_or(self.timeout_s),
                thinking: fb
                    .thinking
                    .clone()
                    .unwrap_or_else(|| self.thinking.clone()),
                enable_search: fb.enable_search.unwrap_or(self.enable_search),
            })
            .collect()
    }
}

/// 一次 LLM 请求所需的全部参数：主用端点和每个备援端点都解析成这个结构，
/// agent.rs 只认它，不再直接读 LlmConfig 的散字段。
#[derive(Debug, Clone)]
pub struct LlmEndpoint {
    pub protocol: LlmProtocol,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub max_tokens: u64,
    pub temperature: f64,
    pub timeout_s: f64,
    pub thinking: LlmThinkingConfig,
    pub enable_search: bool,
}

#[derive(Debug, Clone, Deserialize, Default, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum LlmProtocol {
    #[serde(alias = "openai", alias = "chat_completions")]
    #[default]
    OpenAiChat,
    Anthropic,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LlmThinkingConfig {
    pub mode: LlmThinkingMode,
    pub budget_tokens: u64,
}

impl Default for LlmThinkingConfig {
    fn default() -> Self {
        Self {
            mode: LlmThinkingMode::Disabled,
            budget_tokens: 1024,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum LlmThinkingMode {
    Auto,
    #[default]
    Disabled,
    Enabled,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    pub timezone: String,
    pub weather: WeatherConfig,
    pub web_search: WebSearchConfig,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            timezone: "Asia/Shanghai".to_string(),
            weather: WeatherConfig::default(),
            web_search: WebSearchConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct WeatherConfig {
    pub qweather_url: String,
    pub default_location: String,
    pub ip_lookup_url: String,
    pub timeout_s: f64,
    pub jwt_kid: String,
    pub jwt_iss: String,
    pub jwt_sub: String,
    pub jwt_key_path: String,
    pub jwt_ttl_s: u64,
}

impl Default for WeatherConfig {
    fn default() -> Self {
        Self {
            qweather_url: String::new(),
            default_location: String::new(),
            ip_lookup_url: "https://ipinfo.io/json".to_string(),
            timeout_s: 5.0,
            jwt_kid: String::new(),
            jwt_iss: String::new(),
            jwt_sub: String::new(),
            jwt_key_path: String::new(),
            jwt_ttl_s: 900,
        }
    }
}

/// `agent.web_search.backend` 的合法值。`iqs` 是 `aliyun` 的别名，其余与
/// `WebSearch::call` 的分发分支一一对应，两处必须共用这份列表。
pub(crate) const WEB_SEARCH_BACKENDS: [&str; 6] =
    ["tavily", "qwen", "volc", "aliyun", "iqs", "deepseek"];

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct WebSearchConfig {
    pub enabled: bool,
    pub backend: String,
    pub qwen_model: String,
    pub tavily_url: String,
    pub volc_url: String,
    /// 阿里云 IQS 通用搜索（UnifiedSearch）。用的是 IQS 控制台创建的 API Key，
    /// 不是阿里云 AccessKey。
    pub aliyun_url: String,
    /// IQS 引擎类型：Generic / GenericAdvanced / CNLiteBasic / CNAuto
    /// / GlobalBasic / GlobalAdvanced。GenericAdvanced 与 summary 属于收费选项。
    pub aliyun_engine: String,
    /// DeepSeek 自研搜索是独立接口，不在 Chat Completions 的 baseUrl 下，
    /// 也不受 llm.base_url 指向的网关影响，所以单独配置。
    pub deepseek_url: String,
    pub api_key: String,
    pub timeout_s: f64,
    pub max_results: usize,
    pub search_depth: String,
}

impl Default for WebSearchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            backend: "tavily".to_string(),
            qwen_model: "qwen3.7-plus".to_string(),
            tavily_url: "https://api.tavily.com/search".to_string(),
            // 豆包搜索 Custom 版（原「联网搜索」），API Key 接入用 Bearer。
            volc_url: "https://open.feedcoopapi.com/search_api/web_search".to_string(),
            // 阿里云 IQS，服务端超时固定 5s。
            aliyun_url: "https://cloud-iqs.aliyuncs.com/search/unified".to_string(),
            aliyun_engine: "Generic".to_string(),
            deepseek_url: "https://api.deepseek.com/v1/tools/search".to_string(),
            api_key: String::new(),
            // 实测千问 Responses 的 web_search 单次要 15-22s，原来的 20s 余量太小。
            timeout_s: 45.0,
            max_results: 3,
            search_depth: "basic".to_string(),
        }
    }
}

impl WebSearchConfig {
    /// `backend` 和 `aliyun_engine` 是枚举值。此前写错要等模型真的发起搜索，
    /// 才在工具调用里报「unknown backend」，用户看到的现象却是「搜不到东西」。
    /// 放到 load 阶段 fail fast，并直接列出合法值。
    fn validate(&self) -> anyhow::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let backend = self.backend.trim();
        if !WEB_SEARCH_BACKENDS
            .iter()
            .any(|candidate| backend.eq_ignore_ascii_case(candidate))
        {
            anyhow::bail!(
                "unknown agent.web_search.backend {:?}, expected one of: {}",
                self.backend,
                WEB_SEARCH_BACKENDS.join(", ")
            );
        }
        // qwen 复用 llm.api_key，其余四个后端只认 agent.web_search.api_key。
        // 留到模型真的发起搜索才报「api_key is empty」，现象同样是「配置看着对、
        // 就是搜不到」，所以一并拦在这里。
        if !backend.eq_ignore_ascii_case("qwen") && self.api_key.trim().is_empty() {
            anyhow::bail!(
                "agent.web_search.api_key is empty but backend {:?} requires it (qwen uses llm.api_key instead)",
                self.backend
            );
        }
        // IQS 的引擎名由接口原样解释且区分大小写，只能按官方枚举精确匹配。
        if backend.eq_ignore_ascii_case("aliyun") || backend.eq_ignore_ascii_case("iqs") {
            const ENGINES: [&str; 6] = [
                "Generic",
                "GenericAdvanced",
                "CNLiteBasic",
                "CNAuto",
                "GlobalBasic",
                "GlobalAdvanced",
            ];
            let engine = self.aliyun_engine.trim();
            if !ENGINES.contains(&engine) {
                anyhow::bail!(
                    "unknown agent.web_search.aliyun_engine {:?}, expected one of: {}",
                    self.aliyun_engine,
                    ENGINES.join(", ")
                );
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct McpConfig {
    pub servers: Vec<McpServerConfig>,
    // Backward-compatible single-server configuration.
    pub home_assistant: HomeAssistantMcpConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct McpServerConfig {
    pub name: String,
    pub enabled: bool,
    pub url: String,
    pub token: String,
    pub timeout_s: f64,
    pub tools: Vec<String>,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            name: "mcp".to_string(),
            enabled: false,
            url: String::new(),
            token: String::new(),
            timeout_s: 10.0,
            tools: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct HomeAssistantMcpConfig {
    pub enabled: bool,
    pub url: String,
    pub token: String,
    pub timeout_s: f64,
}

impl Default for HomeAssistantMcpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            url: "http://homeassistant.local:8123/mcp_server/sse".to_string(),
            token: String::new(),
            timeout_s: 5.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct MusicConfig {
    pub enabled: bool,
    pub provider: String,
    pub interruption: MusicInterruptionConfig,
    pub netease: NeteaseConfig,
    pub navidrome: NavidromeConfig,
    pub qq: QqConfig,
}

impl Default for MusicConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: "navidrome".to_string(),
            interruption: MusicInterruptionConfig::default(),
            netease: NeteaseConfig::default(),
            navidrome: NavidromeConfig::default(),
            qq: QqConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct RadioConfig {
    pub enabled: bool,
    pub timeout_s: f64,
    pub stations: Vec<RadioStation>,
}

impl Default for RadioConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            timeout_s: 8.0,
            stations: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct RadioStation {
    pub name: String,
    pub url: String,
    pub genre: Option<String>,
    pub region: Option<String>,
    /// 由控制台「电台目录订阅」自动维护的频道标记；手动频道保持 false。
    /// agent 本身不区分来源，仅原样透传，供控制台同步时保留手动频道。
    #[serde(default)]
    pub synced: bool,
    /// 订阅来源名称（多来源订阅时控制台按它整体替换对应频道）；同样仅透传。
    #[serde(default)]
    pub source: Option<String>,
}

/// 快捷命令：高频播控口令（停止/暂停/下一首/换台等）整句精确匹配后
/// 直接执行播控并跳过 LLM，把这类轮次的响应从秒级降到毫秒级。
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ShortcutConfig {
    pub enabled: bool,
}

impl Default for ShortcutConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AirPlayConfig {
    pub enabled: bool,
    pub name: String,
    pub port: u16,
    pub password: String,
    pub hwaddr: String,
    pub output: AirPlayOutputConfig,
    pub interruption: AirPlayInterruptionConfig,
}

impl Default for AirPlayConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            name: "XiaoAI AirPlay".to_string(),
            port: 5000,
            password: String::new(),
            hwaddr: String::new(),
            output: AirPlayOutputConfig::default(),
            interruption: AirPlayInterruptionConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AirPlayOutputConfig {
    pub backend: String,
    pub aplay_path: String,
    pub device: String,
    pub format: String,
}

impl Default for AirPlayOutputConfig {
    fn default() -> Self {
        Self {
            backend: "aplay".to_string(),
            aplay_path: "/usr/bin/aplay".to_string(),
            device: "default".to_string(),
            format: "S16_LE".to_string(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AirPlayInterruptionConfig {
    pub mode: String,
    pub duck_gain: f32,
}

impl Default for AirPlayInterruptionConfig {
    fn default() -> Self {
        Self {
            mode: "duck".to_string(),
            duck_gain: 0.25,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct MusicInterruptionConfig {
    pub mode: String,
}

impl Default for MusicInterruptionConfig {
    fn default() -> Self {
        Self {
            mode: "pause".to_string(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct NeteaseConfig {
    pub api_base_url: String,
    pub login_mode: String,
    pub account: String,
    pub phone: String,
    pub password: String,
    pub md5_password: String,
    pub cookie_file: Option<PathBuf>,
    pub default_level: String,
    pub timeout_s: f64,
    pub login_on_start: bool,
}

impl Default for NeteaseConfig {
    fn default() -> Self {
        Self {
            api_base_url: "http://127.0.0.1:3300".to_string(),
            login_mode: "captcha".to_string(),
            account: String::new(),
            phone: String::new(),
            password: String::new(),
            md5_password: String::new(),
            cookie_file: None,
            default_level: "standard".to_string(),
            timeout_s: 5.0,
            login_on_start: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct QqConfig {
    /// 自建 QQ 音乐 API 服务地址（qq-music-api，默认端口 3200）。
    pub api_base_url: String,
    /// 服务端扫码登录后签发的会话 token，请求时通过 `x-qq-session` 头传给服务。
    /// 留空表示匿名访问，只能搜索和取公开歌曲链接，歌单类接口会失败。
    pub session: String,
    /// 默认音质：m4a / 128 / 320 / flac / ape / best。
    pub quality: String,
    pub timeout_s: f64,
}

impl Default for QqConfig {
    fn default() -> Self {
        Self {
            api_base_url: "http://127.0.0.1:3200".to_string(),
            session: String::new(),
            quality: "320".to_string(),
            timeout_s: 8.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct NavidromeConfig {
    pub base_url: String,
    pub username: String,
    pub password: String,
    pub api_version: String,
    pub timeout_s: f64,
}

impl Default for NavidromeConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:4533".to_string(),
            username: String::new(),
            password: String::new(),
            api_version: "1.16.1".to_string(),
            timeout_s: 5.0,
        }
    }
}

/// 补全 OpenAI 兼容接口的版本段。原来无条件补 `/v1`，会把智谱的 `/api/paas/v4`、
/// 方舟的 `/api/v3`、千帆的 `/v2` 拼成 `/v4/v1`、`/v3/v1`、`/v2/v1` 而 404。
/// 现在只在最后一段不是 `v<数字>` 时才补。
pub fn openai_base_url(raw: &str) -> String {
    let base = raw.trim().trim_end_matches('/');
    let last = base.rsplit('/').next().unwrap_or_default();
    let has_version = last.len() >= 2
        && last.as_bytes()[0] == b'v'
        && last[1..].bytes().all(|b| b.is_ascii_digit());
    if has_version {
        base.to_string()
    } else {
        format!("{base}/v1")
    }
}

pub fn openai_realtime_base_url(raw: &str) -> String {
    let base = raw.trim_end_matches('/');
    if base.ends_with("/v1") || base.ends_with("/realtime") {
        base.to_string()
    } else {
        format!("{base}/v1")
    }
}

pub fn require_music_enabled(config: &AppConfig) -> anyhow::Result<()> {
    anyhow::ensure!(config.music.enabled, "music.enabled is false");
    Ok(())
}

pub fn timeout_duration(seconds: f64) -> Duration {
    Duration::from_secs_f64(seconds.max(0.1))
}

fn resolve_path(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

fn resolve_optional_path(root: &Path, path: &mut Option<PathBuf>) {
    if let Some(value) = path {
        *value = resolve_path(root, value);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        openai_base_url, AppConfig, AsrConfig, AsrProvider, LlmConfig, LlmFallback, LlmProtocol,
        LlmThinkingMode, McpConfig, WebSearchConfig,
    };

    #[test]
    fn example_uses_external_asr_by_default() {
        let config: AppConfig =
            serde_yaml::from_str(include_str!("../agent.example.yaml")).unwrap();
        assert!(matches!(config.asr.provider, AsrProvider::OpenAi));
    }

    #[test]
    fn rejects_removed_xiaomi_aivs_provider() {
        let error = serde_yaml::from_str::<AsrConfig>("provider: xiaomi_aivs\n").unwrap_err();
        assert!(error.to_string().contains("unknown variant"));
    }

    #[test]
    fn parses_openai_realtime_provider_alias() {
        let config: AsrConfig = serde_yaml::from_str("provider: openai_realtime\n").unwrap();
        assert!(matches!(config.provider, AsrProvider::OpenAiRealtime));
        assert_eq!(config.openai_realtime.target_sample_rate, 16_000);
        assert!(config.openai_realtime.server_vad.enabled);
    }

    #[test]
    fn parses_realtime_server_vad_settings() {
        let config: AsrConfig = serde_yaml::from_str(
            "openai_realtime:\n  target_sample_rate: 16000\n  server_vad:\n    enabled: false\n    prefix_padding_ms: 450\n    silence_duration_ms: 900\n    threshold: 0.7\n",
        )
        .unwrap();
        assert!(!config.openai_realtime.server_vad.enabled);
        assert_eq!(config.openai_realtime.server_vad.prefix_padding_ms, 450);
        assert_eq!(config.openai_realtime.server_vad.silence_duration_ms, 900);
        assert_eq!(config.openai_realtime.server_vad.threshold, 0.7);
    }

    #[test]
    fn keeps_server_vad_enabled_when_partially_overridden() {
        let config: AsrConfig =
            serde_yaml::from_str("openai_realtime:\n  server_vad:\n    silence_duration_ms: 900\n")
                .unwrap();
        let vad = config.openai_realtime.server_vad;
        assert!(vad.enabled);
        assert_eq!(vad.prefix_padding_ms, 300);
        assert_eq!(vad.silence_duration_ms, 900);
        assert_eq!(vad.threshold, 0.5);
    }

    #[test]
    fn parses_anthropic_with_disabled_thinking() {
        let config: LlmConfig = serde_yaml::from_str(
            "protocol: anthropic\nthinking:\n  mode: disabled\n  budget_tokens: 2048\n",
        )
        .unwrap();
        assert_eq!(config.protocol, LlmProtocol::Anthropic);
        assert_eq!(config.thinking.mode, LlmThinkingMode::Disabled);
        assert_eq!(config.thinking.budget_tokens, 2048);
    }

    #[test]
    fn parses_generic_mcp_server_with_tool_allowlist() {
        let config: McpConfig = serde_yaml::from_str(
            "servers:\n  - name: home_assistant\n    enabled: true\n    url: http://homeassistant.local/api/mcp\n    tools: [ha_search, ha_get_state]\n",
        )
        .unwrap();
        assert_eq!(config.servers.len(), 1);
        assert_eq!(config.servers[0].name, "home_assistant");
        assert_eq!(config.servers[0].tools, ["ha_search", "ha_get_state"]);
    }

    #[test]
    fn keeps_existing_version_segments_when_normalizing_base_url() {
        assert_eq!(
            openai_base_url("https://api.openai.com/v1"),
            "https://api.openai.com/v1"
        );
        assert_eq!(
            openai_base_url("https://gw.example.com"),
            "https://gw.example.com/v1"
        );
        assert_eq!(
            openai_base_url("https://open.bigmodel.cn/api/paas/v4/"),
            "https://open.bigmodel.cn/api/paas/v4"
        );
        assert_eq!(
            openai_base_url("https://ark.cn-beijing.volces.com/api/v3"),
            "https://ark.cn-beijing.volces.com/api/v3"
        );
        assert_eq!(
            openai_base_url("https://qianfan.baidubce.com/v2"),
            "https://qianfan.baidubce.com/v2"
        );
    }

    #[test]
    fn provider_preset_fills_base_url_and_skips_version_normalization() {
        let mut config: LlmConfig =
            serde_yaml::from_str("provider: deepseek\nmodel: deepseek-chat\n").unwrap();
        assert!(config.apply_provider().unwrap());
        // DeepSeek 没有版本段，预设命中后不能再被补成 /v1。
        assert_eq!(config.base_url, "https://api.deepseek.com");

        let mut config: LlmConfig = serde_yaml::from_str("provider: glm\n").unwrap();
        assert!(config.apply_provider().unwrap());
        assert_eq!(config.base_url, "https://open.bigmodel.cn/api/paas/v4");
    }

    #[test]
    fn explicit_base_url_wins_over_preset() {
        let mut config: LlmConfig =
            serde_yaml::from_str("provider: dashscope\nbase_url: https://gw.internal/llm\n")
                .unwrap();
        assert!(!config.apply_provider().unwrap());
        assert_eq!(config.base_url, "https://gw.internal/llm");
        assert_eq!(
            openai_base_url(&config.base_url),
            "https://gw.internal/llm/v1"
        );
    }

    #[test]
    fn preset_follows_anthropic_protocol_when_available() {
        let mut config: LlmConfig =
            serde_yaml::from_str("provider: deepseek\nprotocol: anthropic\n").unwrap();
        assert!(config.apply_provider().unwrap());
        assert_eq!(config.base_url, "https://api.deepseek.com/anthropic");

        // MiniMax 国内站的接入域名是 api.minimax.cn，文档站域名 minimaxi.com 不是接口域名。
        let mut config: LlmConfig =
            serde_yaml::from_str("provider: minimax\nprotocol: anthropic\n").unwrap();
        assert!(config.apply_provider().unwrap());
        assert_eq!(config.base_url, "https://api.minimax.cn/anthropic");

        // 没有 Anthropic 入口的厂商标清楚报错，而不是拼出一个 404 的地址。
        let mut config: LlmConfig =
            serde_yaml::from_str("provider: kimi\nprotocol: anthropic\n").unwrap();
        let error = config.apply_provider().unwrap_err().to_string();
        assert!(error.contains("no Anthropic endpoint"), "{error}");
    }

    #[test]
    fn rejects_unknown_provider_preset() {
        let mut config: LlmConfig = serde_yaml::from_str("provider: xunfei\n").unwrap();
        let error = config.apply_provider().unwrap_err().to_string();
        assert!(error.contains("unknown llm.provider xunfei"), "{error}");
    }

    #[test]
    fn rejects_unknown_web_search_backend_at_load() {
        let mut config = WebSearchConfig {
            enabled: true,
            api_key: "key".to_string(),
            ..Default::default()
        };
        config.backend = "tavli".to_string();
        let error = config.validate().unwrap_err().to_string();
        assert!(
            error.contains("unknown agent.web_search.backend"),
            "{error}"
        );

        // 校验与运行期分发保持一致：大小写不敏感，iqs 是 aliyun 的别名。
        config.backend = "IQS".to_string();
        assert!(config.validate().is_ok());

        // 未启用时不校验，避免 disabled 的历史配置因为拼写错误起不来。
        config.backend = "bogus".to_string();
        config.enabled = false;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn rejects_unknown_aliyun_engine_only_for_aliyun() {
        let mut config = WebSearchConfig {
            enabled: true,
            api_key: "key".to_string(),
            ..Default::default()
        };
        config.backend = "aliyun".to_string();
        config.aliyun_engine = "generic".to_string();
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains("aliyun_engine"), "{error}");

        // 其他后端不读这个字段，不应阻止启动。
        config.backend = "tavily".to_string();
        assert!(config.validate().is_ok());
    }

    #[test]
    fn rejects_empty_api_key_for_keyed_backends() {
        let mut config = WebSearchConfig {
            enabled: true,
            ..Default::default()
        };
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains("agent.web_search.api_key"), "{error}");

        // qwen 复用 llm.api_key，不受这个字段约束。
        config.backend = "qwen".to_string();
        assert!(config.validate().is_ok());

        config.backend = "volc".to_string();
        config.api_key = "key".to_string();
        assert!(config.validate().is_ok());

        // 未启用时连 api_key 也不校验。
        config.api_key = String::new();
        config.enabled = false;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn fallback_inherits_primary_when_fields_empty() {
        let mut llm = LlmConfig {
            model: "primary-model".to_string(),
            api_key: "primary-key".to_string(),
            base_url: "https://api.primary.com/v1".to_string(),
            ..Default::default()
        };
        llm.fallbacks.push(Default::default());
        llm.fallbacks.push(LlmFallback {
            model: "backup-model".to_string(),
            ..Default::default()
        });
        llm.normalize_fallback_urls().unwrap();
        let eps = llm.fallback_endpoints();
        assert_eq!(eps[0].model, "primary-model");
        assert_eq!(eps[0].api_key, "primary-key");
        assert_eq!(eps[0].base_url, "https://api.primary.com/v1");
        // 只写 model 的备援继承其余字段。
        assert_eq!(eps[1].model, "backup-model");
        assert_eq!(eps[1].api_key, "primary-key");
    }

    #[test]
    fn fallback_provider_resolves_preset_url() {
        let mut llm = LlmConfig::default();
        llm.fallbacks.push(LlmFallback {
            provider: "dashscope".to_string(),
            model: "qwen-max".to_string(),
            ..Default::default()
        });
        llm.normalize_fallback_urls().unwrap();
        let ep = &llm.fallback_endpoints()[0];
        // 预设地址原样采用（不再叠加 openai_base_url 归一化）。
        assert_eq!(ep.base_url, "https://dashscope.aliyuncs.com/compatible-mode/v1");
        assert_eq!(ep.model, "qwen-max");
    }
}
