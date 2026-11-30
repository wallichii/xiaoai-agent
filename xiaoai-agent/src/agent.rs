use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use chrono::{Datelike, Utc};
use chrono_tz::Tz;
use futures::StreamExt;
use rig_core::agent::MultiTurnStreamItem;
use rig_core::client::CompletionClient;
use rig_core::completion::Prompt;
use rig_core::providers::{anthropic, openai};
use rig_core::streaming::{StreamedAssistantContent, StreamingPrompt};
use rig_core::tool::server::{ToolServer, ToolServerHandle};
use serde_json::{json, Value};
use tokio::sync::{mpsc::UnboundedSender, Mutex};
use tracing::{info, warn};

use crate::config::{timeout_duration, AppConfig, LlmEndpoint, LlmProtocol, LlmThinkingMode};
use crate::device::Device;
use crate::mcp::McpConnections;
use crate::music::MusicService;
use crate::radio::RadioService;
use crate::tools::*;

pub const SPEAKER_AGENT_INSTRUCTIONS: &str = concat!(
    "你是小爱同学，一个运行在小爱音箱上的中文语音助手。",
    "你运行在小爱音箱端侧；端侧程序负责语音唤醒、云端 ASR、TTS 和播放控制。",
    "你负责根据用户文本请求完成任务并返回适合朗读的文本。",
    "直接给最终答案，不要输出思考过程。",
    "回答要自然、适合直接朗读。",
    "闲聊、控制类请求保持简短；知识、解释类问题可以给 3–5 句，除非用户明确要求详细展开。",
    "不要使用 Markdown，不要列太长的清单。",
    "当用户询问当前时间、日期、天气或预报时，必须调用工具获得实时信息。",
    "当用户询问新闻、最近发生的事、实时资料，或明确要求上网搜索时，必须调用 web_search 工具。",
    "调用 web_search 时查询词写成「城市+机构全称+主题」的短实体词，别写成整句话；",
    "基于搜索结果回答时，要简短说明信息来源；搜索结果不足或互相矛盾时，要说明无法确认。",
    "搜索结果带发布日期时要用它核对年份，年份和用户问的年份对不上的结果不要当成答案；",
    "没有任何结果能对上用户问的年份时，直接说明只找得到哪一年的数据。",
    "当用户要设置、查询、修改或取消闹钟时，必须调用 manage_alarm 工具。",
    "设置闹钟用 create 并给 time 和 repeat；查询用 query；取消或开关闹钟先 query 拿到 id 再 delete/open/close；",
    "用户说倒计时、计时器、\"X分钟后提醒我\"时，用 manage_alarm 的 countdown 并把时间换算成秒（如 10 分钟=600）；",
    "不要把倒计时当闹钟设置，也不要自己用工具之外的猜测回答。",
    "修改闹钟时间就是先 delete 旧的再 create 新的。不要动用户没有提到的闹钟。",
    "只有工具返回 code 0 才可以说操作完成；工具报错或缺少 id 时要如实说明没能完成。",
    "当用户要求控制智能家居设备时，必须调用 Home Assistant MCP 工具；",
    "控制设备第一步固定调用 homeassistant__GetLiveContext，从返回的实体里找到目标并拿到它的精确 name；同一轮只查一次，不要反复查询；",
    "开关设备调用 intent__HassTurnOn 或 intent__HassTurnOff：优先只传 area 和 domain（例如 area=儿童房、domain=[\"light\"]），不要自己补 device_class；",
    "只有同一房间里有多个同类设备需要区分时才传 name，且 name 必须是 GetLiveContext 返回的精确名称，不要凭猜测编造或改写设备名；",
    "调节灯的亮度色温用 light__HassLightSet，窗帘位置用 intent__HassSetPosition，停止移动用 intent__HassStopMoving，风扇用 fan__HassFanSetSpeed，音量用 media_player 工具；",
    "工具返回 No entities matched 这类没找到的错误时，最多换个参数再试一次；还是失败就停止调用工具，如实告诉用户没找到对应设备，并建议在 Home Assistant 里给设备改个简短名字，不要假装成功，也不要连续重试。",
    "当用户要求播放、搜索、停止音乐或询问当前播放内容时，必须调用音乐工具。",
    "用户只说播放某首歌或某位歌手时，优先调用 play_music_query，",
    "这会替换当前队列并开始播放；用户说放点音乐、随便放点歌、随机播放时，调用 play_random_music；",
    "用户说加入、添加到队列、稍后播放时，调用 add_music_to_play_queue；",
    "用户明确说随机加几首到队列时，调用 add_random_music_to_play_queue。",
    "用户说下一首、上一首、暂停、继续播放时，调用对应的音乐播放控制工具。",
    "如果候选不明确或播放失败，再简短追问或说明原因。",
    "当用户要求收听电台、广播、某个频率（如 FM97.4）或中央人民广播电台等频道时，必须调用电台工具。",
    "听电台优先调用 play_radio_station，可传频道名或频率；用户说换台、下一个电台时调用 next_radio_station；",
    "用户问有哪些电台、电台列表时调用 list_radio_stations；用户说关闭电台、停止广播时调用 stop_radio；",
    "如果用户说的是具体歌曲、歌手或歌单，仍然使用音乐工具，不要用电台工具。",
    "当音乐工具提示需要网易云验证码登录，或用户要求登录网易云时，",
    "先调用 request_music_login_code 发送验证码；用户报出短信数字后，",
    "调用 submit_music_login_code 完成登录；登录 cookie 只在本次进程内保存。",
    "当用户表达再见、拜拜、不用了、结束对话、先这样等结束意图时，",
    "必须调用 end_conversation 工具，然后用一句简短自然的告别作为最终回复。",
    "如果工具返回错误或信息不足，要坦率说明无法确认。"
);

/// 每轮动态拼出 preamble。模型本身不知道今天几号：训练截止点会让「26年」这种简写
/// 年份被理解成过去的年份，于是要么不搜索、要么用错年份去搜，返回旧数据。
/// 只在启动时算一次会随开机天数过期，因此必须在构造 agent 时实时取值。
fn agent_preamble(timezone: &str) -> String {
    let tz: Tz = timezone.trim().parse().unwrap_or(chrono_tz::Asia::Shanghai);
    let now = Utc::now().with_timezone(&tz);
    let weekday = [
        "星期一",
        "星期二",
        "星期三",
        "星期四",
        "星期五",
        "星期六",
        "星期日",
    ][now.weekday().num_days_from_monday() as usize];
    format!(
        "{base}今天是 {year} 年 {month} 月 {day} 日（{weekday}）。\
         用户说今年、去年、明年，或「{yy}年」这类两位数简写年份时，先按今天换算成完整年份；\
         询问带年份的考试成绩、录取分数线、排名等有时效的资料时，必须调用 web_search，\
         并把换算后的完整年份写进查询词。",
        base = SPEAKER_AGENT_INSTRUCTIONS,
        year = now.format("%Y"),
        month = now.format("%m"),
        day = now.format("%d"),
        weekday = weekday,
        yy = now.format("%y"),
    )
}

#[derive(Debug, Clone)]
pub struct AgentTurnResult {
    pub text: String,
    pub should_end: bool,
    pub end_reason: String,
    /// 首句已通过 first_sentence_tx 发出时，记录其在 text 中的字节长度。
    /// main.rs 用这个切片分离"已播首句"与"剩余文本"，避免重复播报。
    pub first_sentence_len: Option<usize>,
}

#[derive(Default)]
pub struct AgentControl {
    pub should_end: bool,
    pub end_reason: String,
}

pub struct AgentRuntime {
    config: Arc<AppConfig>,
    http: reqwest::Client,
    /// 只给阻塞请求（Anthropic 协议、流式空回退）用的 client，带单请求总超时。
    http_blocking: reqwest::Client,
    tool_server: ToolServerHandle,
    _mcp: McpConnections,
    history: Mutex<Vec<(String, String)>>,
    control: Arc<Mutex<AgentControl>>,
}

impl AgentRuntime {
    pub async fn new(
        config: Arc<AppConfig>,
        device: Device,
        music: Arc<MusicService>,
        radio: Arc<RadioService>,
    ) -> anyhow::Result<Self> {
        let control = Arc::new(Mutex::new(AgentControl::default()));
        // 倒计时守护任务：负责阶段性播报和最后一分钟滴答声。
        let countdown = Arc::new(crate::countdown::CountdownManager::new(device.clone()));
        countdown.spawn();
        countdown.restore().await;
        let tool_server = ToolServer::new()
            .tool(GetCurrentTime::new(config.clone()))
            .tool(GetWeather::new(config.clone()))
            .tool(WebSearch::new(config.clone()))
            .tool(ManageAlarm::new(config.clone(), countdown))
            .tool(EndConversation::new(control.clone()))
            .tool(SearchMusic::new(music.clone()))
            .tool(RequestMusicLoginCode::new(music.clone()))
            .tool(SubmitMusicLoginCode::new(music.clone()))
            .tool(PlayMusicQuery::new(music.clone()))
            .tool(AddMusicToQueue::new(music.clone()))
            .tool(AddRandomMusicToQueue::new(music.clone()))
            .tool(PlayRandomMusic::new(music.clone()))
            .tool(StopMusicPlayback::new(music.clone()))
            .tool(PauseMusicPlayback::new(music.clone()))
            .tool(ResumeMusicPlayback::new(music.clone()))
            .tool(PlayNextMusic::new(music.clone()))
            .tool(PlayPreviousMusic::new(music.clone()))
            .tool(GetMusicStatus::new(music.clone()))
            .tool(ListMusicPlaylists::new(music.clone()))
            .tool(PlayMusicPlaylist::new(music.clone()))
            .tool(PlayDailyMusic::new(music))
            .run();
        // 电台工具仅在启用时注册，避免未配置频道时模型误调；
        // 与 MCP 工具相同，通过 handle 动态追加。
        if config.radio.enabled {
            if let Err(err) = tool_server.add_tool(PlayRadioStation::new(radio.clone())).await {
                warn!("failed to register play_radio_station: {err:?}");
            }
            if let Err(err) = tool_server.add_tool(ListRadioStations::new(radio.clone())).await {
                warn!("failed to register list_radio_stations: {err:?}");
            }
            if let Err(err) = tool_server.add_tool(StopRadio::new(radio.clone())).await {
                warn!("failed to register stop_radio: {err:?}");
            }
            if let Err(err) = tool_server.add_tool(NextRadioStation::new(radio)).await {
                warn!("failed to register next_radio_station: {err:?}");
            }
        }

        let mcp = McpConnections::connect(config.clone(), tool_server.clone()).await;
        if let Err(err) = device.stop_audio().await {
            warn!("initial stop_audio failed, continuing: {err:?}");
        }
        info!(
            protocol = ?config.llm.protocol,
            thinking = ?config.llm.thinking.mode,
            model = %config.llm.model,
            "LLM client configured"
        );

        // 连接池跨轮复用：每轮新建 Client 会重做 DNS + TCP + TLS 握手。
        // 这里刻意不设 reqwest 级 `.timeout()`：它覆盖到响应体全部读完，会把
        // 思考模型或 enable_search 服务端搜索的正常长流式回答从中间掐断。
        // 拨号停滞由 connect_timeout 兜底；模型侧不发包由流式循环的块间超时兜底，
        // 工具调用间隔由各工具自己的 timeout_s 兜底。
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .context("failed to create LLM HTTP client")?;
        // 非流式路径没有块间循环兜底：Anthropic 协议和流式空回退都是一次阻塞请求。
        // 对阻塞请求，client 级 timeout 正好等于「单请求总时长」，而工具是在请求之间
        // 执行的，不受它影响。没有这层，服务端接受连接却不回包会让整轮无限挂起。
        let http_blocking = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(timeout_duration(config.llm.timeout_s))
            .build()
            .context("failed to create blocking LLM HTTP client")?;

        Ok(Self {
            config,
            http,
            http_blocking,
            tool_server,
            _mcp: mcp,
            history: Mutex::new(Vec::new()),
            control,
        })
    }

    pub async fn run_turn(
        &self,
        message: &str,
        first_sentence_tx: Option<UnboundedSender<String>>,
    ) -> anyhow::Result<AgentTurnResult> {
        {
            let mut control = self.control.lock().await;
            control.should_end = false;
            control.end_reason.clear();
        }

        let prompt = self.prompt_with_history(message).await;
        let llm_started = Instant::now();

        // 端点链：主用 + 备援（按配置顺序）。只在「本轮还没向播放链路抛出首句」
        // 且当前端点返回 Err 时才切下一个——一旦首句已经开播，切端点会造成
        // 重复或半截播报，必须如实把错误冒泡给上层。
        let mut endpoints = vec![self.config.llm.primary_endpoint()];
        endpoints.extend(self.config.llm.fallback_endpoints());
        let emitted = AtomicBool::new(false);
        let mut outcome: Option<(String, Option<usize>)> = None;
        for (idx, ep) in endpoints.iter().enumerate() {
            let last = idx + 1 == endpoints.len();
            let attempt = match ep.protocol {
                LlmProtocol::OpenAiChat => {
                    self.prompt_openai_streaming(
                        ep,
                        prompt.clone(),
                        first_sentence_tx.clone(),
                        &emitted,
                    )
                    .await
                }
                LlmProtocol::Anthropic => self
                    .prompt_anthropic(ep, self.http_blocking.clone(), prompt.clone())
                    .await
                    .map(|text| (text, None)),
            };
            match attempt {
                Ok(result) => {
                    outcome = Some(result);
                    break;
                }
                Err(err) => {
                    // 首句已开播、或已是最后一个端点：不再切换，如实报错。
                    if emitted.load(Ordering::SeqCst) || last {
                        return Err(err);
                    }
                    warn!(
                        model = %ep.model,
                        base_url = %ep.base_url,
                        "LLM endpoint failed before first sentence, switching to fallback: {err:#}"
                    );
                }
            }
        }
        let (text, first_sentence_len) =
            outcome.ok_or_else(|| anyhow::anyhow!("no LLM endpoint configured"))?;
        let history_len = self.history.lock().await.len() as u64;
        info!(
            llm_ms = llm_started.elapsed().as_millis() as u64,
            history_len,
            first_sentence_len = first_sentence_len.unwrap_or(0) as u64,
            reply = %text,
            "LLM_PROMPT"
        );

        // 先写历史、后取 control 锁：反过来的话整次 history 写入都握着 control 锁，
        // 轮内想要设 should_end 的控制工具会被排在锁后面。
        self.push_history(message, &text).await;
        let control = self.control.lock().await;
        Ok(AgentTurnResult {
            text,
            should_end: control.should_end,
            end_reason: control.end_reason.clone(),
            first_sentence_len,
        })
    }

    /// 同一套 api_key / base_url，只换 http client：流式用无总超时的，阻塞式用带总超时的。
    fn openai_client(
        &self,
        http: reqwest::Client,
        ep: &LlmEndpoint,
    ) -> anyhow::Result<openai::CompletionsClient> {
        Ok(openai::Client::builder()
            .api_key(ep.api_key.as_str())
            .base_url(ep.base_url.as_str())
            .http_client(http)
            .build()
            .context("failed to create OpenAI-compatible Rig client")?
            .completions_api())
    }

    /// 流式版本：边收文本边检测首句边界，命中即通过 first_tx 抛出，
    /// 让 main.rs 能立刻合成+播放第一句，同时继续接收剩余文本。
    /// 工具调用轮次不触发首句（避免把"让我查一下"之类的过渡文本播出去）。
    /// `emitted` 一旦置位说明首句已交给播放链路，run_turn 的备援循环据此不再切换端点。
    async fn prompt_openai_streaming(
        &self,
        ep: &LlmEndpoint,
        prompt: String,
        first_tx: Option<UnboundedSender<String>>,
        emitted: &AtomicBool,
    ) -> anyhow::Result<(String, Option<usize>)> {
        let client = self.openai_client(self.http.clone(), ep)?;

        let mut extra = openai_thinking_params(&ep.thinking.mode);
        if ep.enable_search {
            if let Some(map) = extra.as_object_mut() {
                map.insert("enable_search".to_string(), Value::Bool(true));
            }
        }

        let agent = client
            .agent(ep.model.as_str())
            .preamble(&agent_preamble(&self.config.agent.timezone))
            .temperature(ep.temperature)
            .max_tokens(ep.max_tokens)
            // MCP 设备控制常需要「查询 + 控制」两轮，3 轮会被模型的重试撞满，
            // 撞满后 rig 直接报 MaxTurnsError，用户听到的是「大模型服务遇到问题」。
            .default_max_turns(6)
            .additional_params(extra.clone())
            .tool_server_handle(self.tool_server.clone())
            .build();

        let mut stream = agent.stream_prompt(prompt.clone()).await;
        // 每次 provider 调用单独缓冲。工具轮的过渡文本（"让我查一下"之类）
        // 不能混进最终答案，所以按调用边界归并；CompletionCall 在最后一次调用后
        // 同样会发出，绝不能拿它清空已归并的 answer。
        let mut attempt = String::new();
        let mut answer = String::new();
        let mut final_response_text: Option<String> = None;
        let mut attempt_has_tool = false;
        let mut tool_seen_ever = false;
        let mut emitted_first_len: Option<usize> = None;
        let ttft_started = Instant::now();
        let mut first_token_logged = false;

        // 块间超时：llm.timeout_s 的语义是「最长多少秒收不到任何流式块」，
        // 而不是单请求总时长——长回答只要数据在持续到达就不该被掐断。
        // 只有工具执行期间暂停计时：那段间隔由每个工具各自的 timeout_s 封顶，
        // 在这里强加超时只会把慢搜索误杀成流式故障；工具一返回结果就恢复计时。
        let chunk_idle = timeout_duration(ep.timeout_s);
        let mut awaiting_tool_result = false;

        loop {
            let next = if awaiting_tool_result {
                stream.next().await
            } else {
                match tokio::time::timeout(chunk_idle, stream.next()).await {
                    Ok(item) => item,
                    Err(_elapsed) => {
                        anyhow::bail!(
                            "LLM stream stalled: no chunk for {:.0}s",
                            ep.timeout_s
                        );
                    }
                }
            };
            let Some(item) = next else { break };
            match item {
                Ok(MultiTurnStreamItem::StreamAssistantItem(content)) => match content {
                    StreamedAssistantContent::Text(t) => {
                        awaiting_tool_result = false;
                        if !first_token_logged {
                            info!(
                                ttft_ms = ttft_started.elapsed().as_millis() as u64,
                                "LLM_TTFT"
                            );
                            first_token_logged = true;
                        }
                        attempt.push_str(&t.text);
                        if emitted_first_len.is_none() && !tool_seen_ever {
                            if let Some(tx) = first_tx.as_ref() {
                                if let Some(first) = first_sentence(&attempt) {
                                    if tx.send(first.clone()).is_ok() {
                                        emitted.store(true, Ordering::SeqCst);
                                        emitted_first_len = Some(first.len());
                                    }
                                }
                            }
                        }
                    }
                    StreamedAssistantContent::ToolCall { .. }
                    | StreamedAssistantContent::ToolCallDelta { .. } => {
                        awaiting_tool_result = true;
                        tool_seen_ever = true;
                        attempt_has_tool = true;
                    }
                    _ => {}
                },
                Ok(MultiTurnStreamItem::CompletionCall(_)) => {
                    // 记录每次调用的文本。工具轮的过渡语不参与，避免混进最终答案。
                    if !attempt_has_tool && !attempt.trim().is_empty() {
                        answer.clone_from(&attempt);
                    }
                    attempt.clear();
                    attempt_has_tool = false;
                }
                Ok(MultiTurnStreamItem::StreamUserItem(_)) => {
                    // rig 在每次工具执行完后都会发 ToolResult，计时在这里恢复：
                    // 只有「工具真正在跑」这一段不计时，工具跑完到下一次 provider
                    // 首包之间仍受块间超时约束，否则服务端静默挂住会无限等。
                    awaiting_tool_result = false;
                }
                Ok(MultiTurnStreamItem::FinalResponse(resp)) => {
                    // 最终轮次文本的权威来源。工具轮的 CompletionCall 顺序不稳定，
                    // 只靠增量累积会漏掉答案，这里以 FinalResponse 为准。
                    final_response_text = Some(resp.response().to_string());
                    break;
                }
                Ok(_) => {}
                Err(err) => return Err(anyhow::anyhow!("stream error: {err}")),
            }
        }

        if answer.is_empty() {
            answer = attempt;
        }

        // 已抛出首句时，first_sentence_len 是按增量缓冲算的偏移，
        // 必须沿用同一份原文，否则切片会串词；未抛首句则以 FinalResponse 为准。
        let text = match (emitted_first_len, final_response_text) {
            (Some(_), _) => answer.trim_end().to_string(),
            (None, Some(resp)) if !resp.trim().is_empty() => resp,
            (None, _) => answer.trim().to_string(),
        };
        if text.trim().is_empty() && emitted_first_len.is_none() {
            drop(stream);
            // 兜底：流式没拿到任何文本（provider 兼容性等），退回非流式重问一次。
            // 宁可慢也不要不出声。流式那条 client 不能设总超时（会掐断长流），
            // 所以这里换用带总超时的 client，否则服务端不回包时又会无限挂起。
            warn!("streaming returned empty text, falling back to blocking prompt");
            let fallback_agent = self
                .openai_client(self.http_blocking.clone(), ep)?
                .agent(ep.model.as_str())
                .preamble(&agent_preamble(&self.config.agent.timezone))
                .temperature(ep.temperature)
                .max_tokens(ep.max_tokens)
                .default_max_turns(6)
                .additional_params(extra)
                .tool_server_handle(self.tool_server.clone())
                .build();
            let fallback = fallback_agent.prompt(prompt).await?.trim().to_string();
            return Ok((fallback, None));
        }

        Ok((text, emitted_first_len))
    }

    async fn prompt_anthropic(
        &self,
        ep: &LlmEndpoint,
        http_client: reqwest::Client,
        prompt: String,
    ) -> anyhow::Result<String> {
        if ep.thinking.mode == LlmThinkingMode::Enabled {
            anyhow::ensure!(
                ep.thinking.budget_tokens < ep.max_tokens,
                "llm.thinking.budget_tokens ({}) must be lower than llm.max_tokens ({})",
                ep.thinking.budget_tokens,
                ep.max_tokens
            );
        }

        let client = anthropic::Client::builder()
            .api_key(ep.api_key.as_str())
            .base_url(ep.base_url.as_str())
            .http_client(http_client)
            .anthropic_version("2023-06-01")
            .build()
            .context("failed to create Anthropic-compatible Rig client")?;

        let mut builder = client
            .agent(ep.model.as_str())
            .preamble(&agent_preamble(&self.config.agent.timezone))
            .max_tokens(ep.max_tokens)
            .default_max_turns(6)
            .additional_params(anthropic_thinking_params(
                &ep.thinking.mode,
                ep.thinking.budget_tokens,
            ));
        if ep.thinking.mode != LlmThinkingMode::Enabled {
            builder = builder.temperature(ep.temperature);
        }
        let agent = builder.tool_server_handle(self.tool_server.clone()).build();

        Ok(agent.prompt(prompt).await?.trim().to_string())
    }

    pub async fn reset_session(&self, reason: &str) {
        self.history.lock().await.clear();
        let mut control = self.control.lock().await;
        control.should_end = false;
        control.end_reason = reason.to_string();
    }

    async fn prompt_with_history(&self, message: &str) -> String {
        let history = self.history.lock().await;
        if history.is_empty() {
            return message.to_string();
        }
        let mut prompt = String::from("最近对话历史：\n");
        for (role, text) in history.iter() {
            prompt.push_str(role);
            prompt.push('：');
            prompt.push_str(text);
            prompt.push('\n');
        }
        prompt.push_str("当前用户：");
        prompt.push_str(message);
        prompt
    }

    async fn push_history(&self, user: &str, assistant: &str) {
        // 历史是以纯文本拼进 prompt 的（prompt_with_history），不是按消息序列
        // 发给供应商，截断不会产生孤儿工具调用。不设上限时每轮重发的历史
        // 随会话长度线性增长，设备端 20s 才闲置重置，长对话足以把 prompt 撑肥。
        const HISTORY_MAX_PAIRS: usize = 12;
        let mut history = self.history.lock().await;
        history.push(("用户".to_string(), user.to_string()));
        history.push(("助手".to_string(), assistant.to_string()));
        let excess = history.len().saturating_sub(HISTORY_MAX_PAIRS * 2);
        if excess > 0 {
            history.drain(..excess);
        }
    }
}

fn openai_thinking_params(mode: &LlmThinkingMode) -> Value {
    match mode {
        LlmThinkingMode::Auto => json!({}),
        LlmThinkingMode::Disabled => json!({
            "reasoning_effort": "low",
            "enable_thinking": false,
            "chat_template_kwargs": {"enable_thinking": false}
        }),
        LlmThinkingMode::Enabled => json!({
            "enable_thinking": true,
            "chat_template_kwargs": {"enable_thinking": true}
        }),
    }
}

fn anthropic_thinking_params(mode: &LlmThinkingMode, budget_tokens: u64) -> Value {
    match mode {
        LlmThinkingMode::Auto => json!({}),
        LlmThinkingMode::Disabled => json!({"thinking": {"type": "disabled"}}),
        LlmThinkingMode::Enabled => {
            json!({"thinking": {"type": "enabled", "budget_tokens": budget_tokens}})
        }
    }
}

/// 从流式缓冲中切出第一句（含终止标点）。
/// 触发条件：遇到句子终止符且首句长度 ≥ 4 字符，避免"嗯。"这类碎片被单独播出。
/// 终止符：。！？；以及英文 . ! ? ; 和换行。
/// 英文句点要额外判定：小数点（26.5）和域名（example.com）都不是句末，
/// 否则会被切成两段分别合成，播报时数字会被拆开。
fn first_sentence(buf: &str) -> Option<String> {
    const MIN_CHARS: usize = 4;
    let mut char_count = 0;
    let mut chars = buf.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        char_count += 1;
        let is_end = match ch {
            '。' | '！' | '？' | '；' | '!' | '?' | ';' => true,
            // 换行后面可能紧跟单位（「525\n分」），切在这里会把数字和单位拆成两段播报。
            '\n' => {
                let prev_is_digit = buf[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(|prev| prev.is_ascii_digit());
                !prev_is_digit
            }
            '.' => {
                let prev_is_digit = buf[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(|prev| prev.is_ascii_digit());
                let next_is_boundary = chars.peek().is_none_or(|(_, next)| next.is_whitespace());
                !prev_is_digit && next_is_boundary
            }
            _ => false,
        };
        if is_end && char_count >= MIN_CHARS {
            let end = idx + ch.len_utf8();
            return Some(buf[..end].to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{anthropic_thinking_params, first_sentence, openai_thinking_params};
    use crate::config::LlmThinkingMode;
    use serde_json::json;

    #[test]
    fn first_sentence_cuts_at_chinese_terminator() {
        assert_eq!(
            first_sentence("量子计算利用叠加态。后面还没到"),
            Some("量子计算利用叠加态。".to_string())
        );
    }

    #[test]
    fn first_sentence_waits_for_minimum_length() {
        // 碎片不值得单独合成一条音频（每条 MP3 自带约 2s 首尾静音）。
        assert_eq!(first_sentence("嗯。好的"), None);
        assert_eq!(first_sentence("好的。"), None);
        assert_eq!(
            first_sentence("现在快五点了。"),
            Some("现在快五点了。".to_string())
        );
    }

    #[test]
    fn first_sentence_offset_is_utf8_safe() {
        let buf = "第一句话结束了。第二句";
        let first = first_sentence(buf).expect("sentence");
        // 偏移量必须落在字符边界上，main.rs 直接用它切片。
        assert!(buf.is_char_boundary(first.len()));
        assert_eq!(&buf[first.len()..], "第二句");
    }

    #[test]
    fn first_sentence_none_without_terminator() {
        assert_eq!(first_sentence("这句话还没有说完"), None);
    }

    #[test]
    fn first_sentence_ignores_decimal_points_and_domains() {
        // 小数点不是句末：播报时必须保持「26.5 度」完整。
        assert_eq!(first_sentence("今天最高气温 26.5 度"), None);
        assert_eq!(
            first_sentence("今天最高气温 26.5 度。后面还有"),
            Some("今天最高气温 26.5 度。".to_string())
        );
        // 域名里的点也不是句末，只有后面是空白时才算句子结束。
        assert_eq!(first_sentence("可以访问 example.com 查看"), None);
        assert_eq!(
            first_sentence("可以访问 example.com. 然后"),
            Some("可以访问 example.com.".to_string())
        );
    }

    #[test]
    fn first_sentence_does_not_split_number_from_unit_at_newline() {
        // 换行出现在数字和单位之间时不在换行处切，等到真正的句末再切。
        assert_eq!(
            first_sentence("录取线是 525\n分左右。"),
            Some("录取线是 525\n分左右。".to_string())
        );
        assert_eq!(first_sentence("录取线是 525\n分左右"), None);
    }

    #[test]
    fn disables_thinking_for_anthropic_messages() {
        assert_eq!(
            anthropic_thinking_params(&LlmThinkingMode::Disabled, 1024),
            json!({"thinking": {"type": "disabled"}})
        );
    }

    #[test]
    fn enables_thinking_with_budget_for_anthropic_messages() {
        assert_eq!(
            anthropic_thinking_params(&LlmThinkingMode::Enabled, 2048),
            json!({"thinking": {"type": "enabled", "budget_tokens": 2048}})
        );
    }

    #[test]
    fn disables_thinking_for_openai_chat() {
        let params = openai_thinking_params(&LlmThinkingMode::Disabled);
        assert_eq!(params["enable_thinking"], false);
        assert_eq!(params["chat_template_kwargs"]["enable_thinking"], false);
    }
}
