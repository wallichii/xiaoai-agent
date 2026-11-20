use std::sync::Arc;

use anyhow::Context;
use chrono::{Datelike, TimeZone};
use chrono_tz::Tz;
use rig_core::completion::ToolDefinition;
use rig_core::tool::Tool;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::agent::AgentControl;
use crate::config::{timeout_duration, AppConfig};
use crate::music::MusicService;
use crate::weather::WeatherService;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ToolCallError(String);

impl From<anyhow::Error> for ToolCallError {
    fn from(value: anyhow::Error) -> Self {
        Self(value.to_string())
    }
}

fn definition(name: &str, description: &str, properties: Value) -> ToolDefinition {
    ToolDefinition {
        name: name.to_string(),
        description: description.to_string(),
        parameters: json!({
            "type": "object",
            "properties": properties,
        }),
    }
}

fn as_json_text(value: Value) -> String {
    serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string())
}

#[derive(Clone)]
pub struct GetCurrentTime {
    config: Arc<AppConfig>,
}

impl GetCurrentTime {
    pub fn new(config: Arc<AppConfig>) -> Self {
        Self { config }
    }
}

#[derive(Debug, Deserialize)]
pub struct TimeArgs {
    #[serde(default)]
    timezone: String,
}

impl Tool for GetCurrentTime {
    const NAME: &'static str = "get_current_time";
    type Error = ToolCallError;
    type Args = TimeArgs;
    type Output = String;

    async fn definition(&self, _: String) -> ToolDefinition {
        definition(
            Self::NAME,
            "查询当前时间。timezone 可以传 IANA 时区名，例如 Asia/Shanghai。",
            json!({"timezone": {"type": "string"}}),
        )
    }

    async fn call(&self, args: Self::Args) -> Result<Self::Output, Self::Error> {
        let tz_name = if args.timezone.trim().is_empty() {
            self.config.agent.timezone.clone()
        } else {
            args.timezone
        };
        let tz: Tz = tz_name.parse().unwrap_or(chrono_tz::Asia::Shanghai);
        let now = chrono::Utc::now().with_timezone(&tz);
        Ok(as_json_text(json!({
            "timezone": tz.name(),
            "date": now.format("%Y-%m-%d").to_string(),
            "time": now.format("%H:%M:%S").to_string(),
            "weekday": format!("{:?}", now.weekday()),
            "iso": now.to_rfc3339(),
        })))
    }
}

#[derive(Clone)]
pub struct GetWeather {
    service: WeatherService,
}

impl GetWeather {
    pub fn new(config: Arc<AppConfig>) -> Self {
        Self {
            service: WeatherService::new(config),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct WeatherArgs {
    #[serde(default)]
    location: Option<String>,
}

impl Tool for GetWeather {
    const NAME: &'static str = "get_weather";
    type Error = ToolCallError;
    type Args = WeatherArgs;
    type Output = String;

    async fn definition(&self, _: String) -> ToolDefinition {
        definition(
            Self::NAME,
            "查询天气预报。location 可传 QWeather location，例如 114.1,30.52；留空按当前 IP 定位。",
            json!({"location": {"type": ["string", "null"]}}),
        )
    }

    async fn call(&self, args: Self::Args) -> Result<Self::Output, Self::Error> {
        Ok(as_json_text(
            self.service
                .get_weather(args.location.as_deref().unwrap_or(""))
                .await,
        ))
    }
}

#[derive(Clone)]
pub struct WebSearch {
    config: Arc<AppConfig>,
    client: reqwest::Client,
}

impl WebSearch {
    pub fn new(config: Arc<AppConfig>) -> Self {
        Self {
            config,
            client: reqwest::Client::new(),
        }
    }

    /// 通过千问 Responses API 的 web_search 工具检索（Chat Completions 的
    /// enable_search 在该端点不生效，只有 Responses 协议会真正联网）。
    async fn search_with_qwen(&self, query: &str) -> Result<String, ToolCallError> {
        let settings = &self.config.agent.web_search;
        let llm = &self.config.llm;
        if llm.api_key.trim().is_empty() {
            return Err(anyhow::anyhow!("llm.api_key is empty").into());
        }

        let url = format!("{}/responses", llm.base_url.trim().trim_end_matches('/'));
        let request = json!({
            "model": settings.qwen_model.trim(),
            "input": query,
            "tools": [{"type": "web_search"}],
        });
        let response = self
            .client
            .post(url)
            .bearer_auth(llm.api_key.trim())
            .json(&request)
            .timeout(timeout_duration(settings.timeout_s))
            .send()
            .await
            .context("Qwen web search request failed")?;

        let status = response.status();
        let body = response
            .text()
            .await
            .context("failed to read Qwen web search response")?;
        if !status.is_success() {
            return Err(anyhow::anyhow!(
                "Qwen web search failed with status {status}: {}",
                truncate_chars(&body, 300)
            )
            .into());
        }
        let data: Value =
            serde_json::from_str(&body).context("invalid Qwen web search response JSON")?;
        Ok(as_json_text(summarize_qwen_response(query, data)))
    }
}

#[derive(Debug, Deserialize)]
pub struct WebSearchArgs {
    query: String,
    #[serde(default)]
    topic: String,
    #[serde(default)]
    time_range: String,
    #[serde(default)]
    max_results: Option<usize>,
}

impl Tool for WebSearch {
    const NAME: &'static str = "web_search";
    type Error = ToolCallError;
    type Args = WebSearchArgs;
    type Output = String;

    async fn definition(&self, _: String) -> ToolDefinition {
        definition(
            Self::NAME,
            "联网搜索网页信息。用于用户询问新闻、最近发生的事、实时资料，或明确要求上网搜索时。topic 可传 general 或 news；time_range 可传 day、week、month、year。",
            json!({
                "query": {"type": "string"},
                "topic": {"type": "string", "enum": ["general", "news"]},
                "time_range": {"type": "string", "enum": ["", "day", "week", "month", "year"]},
                "max_results": {"type": ["integer", "null"], "minimum": 1, "maximum": 10}
            }),
        )
    }

    async fn call(&self, args: Self::Args) -> Result<Self::Output, Self::Error> {
        let settings = &self.config.agent.web_search;
        if !settings.enabled {
            return Err(anyhow::anyhow!("agent.web_search.enabled is false").into());
        }

        let query = args.query.trim();
        if query.is_empty() {
            return Err(anyhow::anyhow!("web search query is empty").into());
        }

        if settings.backend.trim().eq_ignore_ascii_case("qwen") {
            return self.search_with_qwen(query).await;
        }

        if settings.api_key.trim().is_empty() {
            return Err(anyhow::anyhow!("agent.web_search.api_key is empty").into());
        }

        let max_results = args
            .max_results
            .unwrap_or(settings.max_results)
            .clamp(1, 10);
        let topic = match args.topic.trim() {
            "news" => "news",
            _ => "general",
        };
        let mut request = Map::new();
        request.insert("query".to_string(), json!(query));
        request.insert("topic".to_string(), json!(topic));
        request.insert(
            "search_depth".to_string(),
            json!(normalize_search_depth(&settings.search_depth)),
        );
        request.insert("max_results".to_string(), json!(max_results));
        request.insert("include_answer".to_string(), json!(true));
        request.insert("include_raw_content".to_string(), json!(false));
        request.insert("include_images".to_string(), json!(false));
        if matches!(args.time_range.trim(), "day" | "week" | "month" | "year") {
            request.insert(
                "time_range".to_string(),
                json!(args.time_range.trim().to_string()),
            );
        }

        let response = self
            .client
            .post(settings.tavily_url.trim())
            .bearer_auth(settings.api_key.trim())
            .json(&request)
            .timeout(timeout_duration(settings.timeout_s))
            .send()
            .await
            .context("Tavily search request failed")?;

        let status = response.status();
        let body = response
            .text()
            .await
            .context("failed to read Tavily search response")?;
        if !status.is_success() {
            return Err(anyhow::anyhow!(
                "Tavily search request failed with status {status}: {}",
                truncate_chars(&body, 300)
            )
            .into());
        }
        let data: Value =
            serde_json::from_str(&body).context("invalid Tavily search response JSON")?;
        Ok(as_json_text(summarize_tavily_response(
            query,
            data,
            max_results,
        )))
    }
}

fn normalize_search_depth(value: &str) -> &'static str {
    match value.trim() {
        "advanced" => "advanced",
        _ => "basic",
    }
}

fn summarize_qwen_response(query: &str, data: Value) -> Value {
    let mut answer = String::new();
    let mut sources: Vec<String> = Vec::new();
    if let Some(items) = data.get("output").and_then(Value::as_array) {
        for item in items {
            match item.get("type").and_then(Value::as_str).unwrap_or("") {
                "message" => {
                    if let Some(parts) = item.get("content").and_then(Value::as_array) {
                        for part in parts {
                            if let Some(text) = part.get("text").and_then(Value::as_str) {
                                answer.push_str(text);
                            }
                        }
                    }
                }
                "web_search_call" => {
                    if let Some(list) = item
                        .get("action")
                        .and_then(|action| action.get("sources"))
                        .and_then(Value::as_array)
                    {
                        for source in list {
                            if let Some(url) = source.as_str() {
                                if !sources.iter().any(|existing| existing == url) {
                                    sources.push(url.to_string());
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    json!({
        "query": query,
        "answer": truncate_chars(answer.trim(), 600),
        "sources": sources.into_iter().take(5).collect::<Vec<_>>(),
    })
}

fn summarize_tavily_response(query: &str, data: Value, max_results: usize) -> Value {
    let results = data
        .get("results")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(max_results)
                .map(|item| {
                    json!({
                        "title": item.get("title").and_then(Value::as_str).unwrap_or(""),
                        "url": item.get("url").and_then(Value::as_str).unwrap_or(""),
                        "content": truncate_chars(
                            item.get("content").and_then(Value::as_str).unwrap_or(""),
                            160,
                        ),
                        "score": item.get("score"),
                        "published_date": item.get("published_date"),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    json!({
        "query": query,
        "answer": data.get("answer").and_then(Value::as_str).unwrap_or(""),
        "results": results,
    })
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut output = String::new();
    for ch in text.trim().chars().take(max_chars) {
        output.push(ch);
    }
    if text.trim().chars().count() > max_chars {
        output.push_str("...");
    }
    output
}

#[derive(Clone)]
pub struct EndConversation {
    control: Arc<Mutex<AgentControl>>,
}

impl EndConversation {
    pub fn new(control: Arc<Mutex<AgentControl>>) -> Self {
        Self { control }
    }
}

#[derive(Debug, Deserialize)]
pub struct EndArgs {
    #[serde(default)]
    reason: String,
}

impl Tool for EndConversation {
    const NAME: &'static str = "end_conversation";
    type Error = ToolCallError;
    type Args = EndArgs;
    type Output = String;

    async fn definition(&self, _: String) -> ToolDefinition {
        definition(
            Self::NAME,
            "当用户表示再见、拜拜、不用帮忙了、结束对话、先这样时，结束当前音箱对话 session。",
            json!({"reason": {"type": "string"}}),
        )
    }

    async fn call(&self, args: Self::Args) -> Result<Self::Output, Self::Error> {
        let mut control = self.control.lock().await;
        control.should_end = true;
        control.end_reason = args.reason.clone();
        Ok(as_json_text(json!({
            "should_end": true,
            "reason": if args.reason.is_empty() { "user ended the conversation" } else { &args.reason },
        })))
    }
}

#[derive(Clone)]
pub struct ManageAlarm {
    config: Arc<AppConfig>,
    countdown: Arc<crate::countdown::CountdownManager>,
}

impl ManageAlarm {
    pub fn new(config: Arc<AppConfig>, countdown: Arc<crate::countdown::CountdownManager>) -> Self {
        Self { config, countdown }
    }
}

#[derive(Debug, Deserialize)]
pub struct AlarmArgs {
    #[serde(default)]
    action: String,
    #[serde(default)]
    time: Option<String>,
    #[serde(default)]
    repeat: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    volume: Option<u64>,
    #[serde(default)]
    id: Option<String>,
    /// 倒计时总秒数。设备 alarmd 用 type=timer 存倒计时，和闹钟是两套列表。
    #[serde(default)]
    seconds: Option<u64>,
}

/// 与设备 alarmd 的 circle 枚举一一对应（取自 alarmd 二进制字符串）。
fn alarm_circle_name(circle: i64) -> &'static str {
    match circle {
        0 => "once",
        1 => "everyday",
        2 => "workday",
        3 => "mon_fri",
        4 => "holiday",
        5 => "weekend",
        6 => "weekly",
        7 => "monthly",
        8 => "yearly",
        _ => "unknown",
    }
}

fn alarm_circle_value(repeat: &str) -> Option<i64> {
    Some(match repeat {
        "once" => 0,
        "everyday" => 1,
        "workday" => 2,
        "mon_fri" => 3,
        "holiday" => 4,
        "weekend" => 5,
        _ => return None,
    })
}

fn format_alarm_time(ts: i64, tz: &Tz) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(tz).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

fn format_clock(ts: i64, tz: &Tz) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(tz).format("%H:%M:%S").to_string())
        .unwrap_or_default()
}

/// 解析闹钟时间为 Unix 秒。支持 "HH:MM"、"YYYY-MM-DD HH:MM" 和纯数字时间戳。
/// 只给时刻时：一次性闹钟若今天已过则顺延到明天；重复闹钟以今天为基准，
/// 由 alarmd 推算下次触发（已实测基准时间在过去也能正确算出 next）。
fn parse_alarm_time(
    raw: &str,
    tz: &Tz,
    now: &chrono::DateTime<Tz>,
    once: bool,
) -> Result<i64, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("time 不能为空".to_string());
    }
    if raw.len() >= 9 && raw.chars().all(|c| c.is_ascii_digit()) {
        return raw
            .parse::<i64>()
            .map_err(|_| "无法解析 Unix 时间戳".to_string());
    }
    let naive = if let Ok(v) = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M") {
        v
    } else if let Ok(v) = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M") {
        v
    } else if let Ok(t) = chrono::NaiveTime::parse_from_str(raw, "%H:%M") {
        let mut naive = now.date_naive().and_time(t);
        if once && naive <= now.naive_local() {
            naive += chrono::Duration::days(1);
        }
        naive
    } else {
        return Err(format!(
            "无法解析时间 \"{raw}\"，支持 HH:MM 或 YYYY-MM-DD HH:MM"
        ));
    };
    let ts = tz
        .from_local_datetime(&naive)
        .earliest()
        .ok_or_else(|| "时间转换失败".to_string())?
        .timestamp();
    if once && ts <= now.timestamp() {
        return Err(format!("时间 {raw} 已过，请与用户确认新的时间"));
    }
    Ok(ts)
}

/// 调用设备本地 alarm ubus 服务（/bin/ubus call alarm ...）。
/// 所有方法都必须带 type 字段，否则 alarmd 返回 code=1。
async fn alarm_ubus(method: &str, payload: &Value) -> Result<Value, ToolCallError> {
    let payload = serde_json::to_string(payload)
        .map_err(|e| ToolCallError(format!("序列化参数失败: {e}")))?;
    let output = Command::new("/bin/ubus")
        .args(["call", "alarm", method, &payload])
        .output()
        .await
        .map_err(|e| ToolCallError(format!("执行 ubus 失败: {e}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value: Value = serde_json::from_str(stdout.trim()).map_err(|_| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        ToolCallError(format!(
            "ubus 输出无法解析: {} {}",
            stdout.trim(),
            stderr.trim()
        ))
    })?;
    let code = value.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        return Err(ToolCallError(format!("alarm 服务返回 code={code}")));
    }
    Ok(value)
}

/// query 在列表为空时返回 code=1002（不是错误），统一折算成空列表。
/// type=alarm 返回闹钟，type=timer 返回倒计时。
pub(crate) async fn alarm_query_list(kind: &str) -> Result<Vec<Value>, ToolCallError> {
    let payload = serde_json::to_string(&json!({ "type": kind }))
        .map_err(|e| ToolCallError(format!("序列化参数失败: {e}")))?;
    let output = Command::new("/bin/ubus")
        .args(["call", "alarm", "query", &payload])
        .output()
        .await
        .map_err(|e| ToolCallError(format!("执行 ubus 失败: {e}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value: Value = serde_json::from_str(stdout.trim())
        .map_err(|_| ToolCallError(format!("ubus 输出无法解析: {}", stdout.trim())))?;
    let code = value.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code == 1002 {
        return Ok(Vec::new());
    }
    if code != 0 {
        return Err(ToolCallError(format!("alarm 服务返回 code={code}")));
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

/// create 的返回形如 {"info": "{\"baby_course\":{\"id\":\"...\"}}"，info 是二次序列化的 JSON。
fn extract_alarm_id(value: &Value) -> Option<String> {
    fn find_id(v: &Value) -> Option<String> {
        match v {
            Value::Object(map) => {
                if let Some(id) = map.get("id").and_then(Value::as_str) {
                    return Some(id.to_string());
                }
                map.values().find_map(find_id)
            }
            Value::Array(items) => items.iter().find_map(find_id),
            _ => None,
        }
    }
    match value.get("info")? {
        Value::String(s) => find_id(&serde_json::from_str::<Value>(s).ok()?),
        other => find_id(other),
    }
}

impl Tool for ManageAlarm {
    const NAME: &'static str = "manage_alarm";
    type Error = ToolCallError;
    type Args = AlarmArgs;
    type Output = String;

    async fn definition(&self, _: String) -> ToolDefinition {
        definition(
            Self::NAME,
            "管理音箱本地闹钟和倒计时（都会真实响铃）。action=create 设置闹钟：time 支持 \
             \"HH:MM\"、\"YYYY-MM-DD HH:MM\" 或 Unix 秒级时间戳；repeat 可选 once(默认，一次性)/\
             everyday(每天)/workday(工作日)/mon_fri(周一至周五)/weekend(周末)/holiday(节假日)；\
             label 是备注；volume 音量 0-100，默认 30。\
             action=countdown 设置倒计时：seconds 是总秒数，用户说\"10分钟后提醒我\"就传 600；\
             需要当前时间时调用 get_current_time，不要自己算绝对时间。\
             action=query 列出闹钟和倒计时并返回 id。action=delete 按 id 取消（闹钟和倒计时都可）；\
             action=open/close 只用于开关闹钟。id 必须来自 query 结果，\
             不要删除或关闭用户没提到的条目。只有返回 code 0 才算成功，失败要如实告知。",
            json!({
                "action": {"type": "string", "enum": ["create", "countdown", "query", "delete", "open", "close"]},
                "time": {"type": ["string", "null"]},
                "repeat": {"type": ["string", "null"], "enum": ["once", "everyday", "workday", "mon_fri", "weekend", "holiday"]},
                "seconds": {"type": ["integer", "null"], "description": "倒计时总秒数，1-86400"},
                "label": {"type": ["string", "null"]},
                "volume": {"type": ["integer", "null"]},
                "id": {"type": ["string", "null"]}
            }),
        )
    }

    async fn call(&self, args: Self::Args) -> Result<Self::Output, Self::Error> {
        let tz: Tz = self
            .config
            .agent
            .timezone
            .parse()
            .unwrap_or(chrono_tz::Asia::Shanghai);
        let now = chrono::Utc::now().with_timezone(&tz);
        match args.action.trim().to_lowercase().as_str() {
            "create" => {
                let repeat = args.repeat.as_deref().unwrap_or("once").trim().to_lowercase();
                let circle = alarm_circle_value(&repeat).ok_or_else(|| {
                    ToolCallError(format!(
                        "repeat \"{repeat}\" 不支持，可用 once/everyday/workday/mon_fri/weekend/holiday"
                    ))
                })?;
                let raw = args
                    .time
                    .as_deref()
                    .ok_or_else(|| ToolCallError("create 需要 time 参数".into()))?;
                let timestamp =
                    parse_alarm_time(raw, &tz, &now, circle == 0).map_err(ToolCallError)?;
                let payload = json!({
                    "type": "alarm",
                    "timestamp": timestamp,
                    "circle": circle,
                    "volume": args.volume.unwrap_or(30),
                    "event": args.label.clone().unwrap_or_default(),
                    "extra": "",
                    "behavior": "",
                    "ringtone_query": "",
                    "ringtone_type": "",
                    "display_txt": "",
                    "time_reminder": "",
                });
                let value = alarm_ubus("create", &payload).await?;
                Ok(as_json_text(json!({
                    "code": 0,
                    "id": extract_alarm_id(&value),
                    "time": format_alarm_time(timestamp, &tz),
                    "repeat": repeat,
                })))
            }
            "countdown" => {
                let seconds = args.seconds.ok_or_else(|| {
                    ToolCallError("countdown 需要 seconds 参数（倒计时总秒数）".into())
                })?;
                if seconds == 0 || seconds > 86_400 {
                    return Err(ToolCallError(
                        "countdown 的 seconds 必须在 1-86400 秒之间".into(),
                    ));
                }
                let timestamp = now.timestamp() + seconds as i64;
                let payload = json!({
                    "type": "timer",
                    "timestamp": timestamp,
                    "circle": 0,
                    "volume": args.volume.unwrap_or(30),
                    "event": args.label.clone().unwrap_or_default(),
                    "extra": "",
                    "behavior": "",
                    "ringtone_query": "",
                    "ringtone_type": "",
                    "display_txt": "",
                    "time_reminder": "",
                });
                let value = alarm_ubus("create", &payload).await?;
                let id = extract_alarm_id(&value);
                let label = args.label.clone().unwrap_or_default();
                if let Some(id) = id.as_deref() {
                    self.countdown.add(id, timestamp, &label).await;
                }
                Ok(as_json_text(json!({
                    "code": 0,
                    "id": id,
                    "seconds": seconds,
                    "ends_at": format_clock(timestamp, &tz),
                })))
            }
            "query" => {
                let alarms: Vec<Value> = alarm_query_list("alarm")
                    .await?
                    .iter()
                    .map(|a| {
                        json!({
                            "id": a.get("id").cloned().unwrap_or(Value::Null),
                            "time": format_alarm_time(
                                a.get("timestamp").and_then(Value::as_i64).unwrap_or(0),
                                &tz
                            ),
                            "repeat": alarm_circle_name(
                                a.get("circle").and_then(Value::as_i64).unwrap_or(-1)
                            ),
                            "label": a.get("event").cloned().unwrap_or(json!("")),
                            "volume": a.get("volume").cloned().unwrap_or(Value::Null),
                            "status": a.get("status").cloned().unwrap_or(Value::Null),
                        })
                    })
                    .collect();
                let timers: Vec<Value> = alarm_query_list("timer")
                    .await?
                    .iter()
                    .map(|t| {
                        let ts = t.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
                        json!({
                            "id": t.get("id").cloned().unwrap_or(Value::Null),
                            "ends_at": format_clock(ts, &tz),
                            "remaining_s": (ts - now.timestamp()).max(0),
                            "label": t.get("event").cloned().unwrap_or(json!("")),
                            "volume": t.get("volume").cloned().unwrap_or(Value::Null),
                        })
                    })
                    .collect();
                Ok(as_json_text(json!({
                    "alarm_count": alarms.len(),
                    "alarms": alarms,
                    "timer_count": timers.len(),
                    "timers": timers,
                })))
            }
            action @ ("delete" | "open" | "close") => {
                let id = args
                    .id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolCallError(format!("{action} 需要 id，先用 query 获取 id"))
                    })?;
                // 闹钟和倒计时存在不同 type 下：delete 先按 id 找到归属，
                // open/close 只对闹钟有意义。
                let kind = if action == "delete" {
                    let mut found = "alarm";
                    for candidate in ["alarm", "timer"] {
                        let matched = alarm_query_list(candidate).await?.iter().any(|item| {
                            item.get("id").and_then(Value::as_str) == Some(id)
                        });
                        if matched {
                            found = candidate;
                            break;
                        }
                    }
                    found
                } else {
                    "alarm"
                };
                let value = alarm_ubus(action, &json!({"type": kind, "id": id})).await?;
                if kind == "timer" {
                    self.countdown.remove(id).await;
                }
                Ok(as_json_text(json!({
                    "code": value.get("code").cloned().unwrap_or(json!(0)),
                    "action": action,
                    "kind": kind,
                    "id": id,
                })))
            }
            other => Err(ToolCallError(format!(
                "未知 action \"{other}\"，可用 create/countdown/query/delete/open/close"
            ))),
        }
    }
}

macro_rules! music_tool {
    ($tool:ident, $args:ty, $name:literal, $desc:literal, $schema:expr, $body:expr) => {
        #[derive(Clone)]
        pub struct $tool {
            music: Arc<MusicService>,
        }

        impl $tool {
            pub fn new(music: Arc<MusicService>) -> Self {
                Self { music }
            }
        }

        impl Tool for $tool {
            const NAME: &'static str = $name;
            type Error = ToolCallError;
            type Args = $args;
            type Output = String;

            async fn definition(&self, _: String) -> ToolDefinition {
                definition(Self::NAME, $desc, $schema)
            }

            async fn call(&self, args: Self::Args) -> Result<Self::Output, Self::Error> {
                let value = ($body)(self.music.clone(), args).await;
                Ok(as_json_text(value))
            }
        }
    };
}

#[derive(Debug, Deserialize)]
pub struct SearchMusicArgs {
    query: String,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    5
}

music_tool!(
    SearchMusic,
    SearchMusicArgs,
    "search_music_library",
    "搜索音乐曲库，返回候选歌曲。用于用户问有没有某首歌、想听某歌手或需要先确认版本时。",
    json!({
        "query": {"type": "string"},
        "limit": {"type": "integer", "minimum": 1, "maximum": 20}
    }),
    |music: Arc<MusicService>, args: SearchMusicArgs| async move {
        music.search(&args.query, args.limit).await
    }
);

#[derive(Debug, Deserialize)]
pub struct EmptyArgs {}

music_tool!(
    RequestMusicLoginCode,
    EmptyArgs,
    "request_music_login_code",
    "向配置的网易云手机号发送短信验证码。用户想登录网易云、授权音乐会员或获取验证码时调用。",
    json!({}),
    |music: Arc<MusicService>, _args: EmptyArgs| async move { music.request_login_code().await }
);

#[derive(Debug, Deserialize)]
pub struct LoginCodeArgs {
    code: String,
}

music_tool!(
    SubmitMusicLoginCode,
    LoginCodeArgs,
    "submit_music_login_code",
    "提交用户报出的网易云短信验证码，完成登录；cookie 只在本次进程内保存，不写磁盘。",
    json!({"code": {"type": "string"}}),
    |music: Arc<MusicService>, args: LoginCodeArgs| async move {
        music.submit_login_code(&args.code).await
    }
);

#[derive(Debug, Deserialize)]
pub struct PlayMusicArgs {
    #[serde(default)]
    query: String,
    #[serde(default)]
    song_id: String,
}

music_tool!(
    PlayMusicQuery,
    PlayMusicArgs,
    "play_music_query",
    "替换当前队列并开始循环播放。可以传自然语言查询，例如 周杰伦 晴天；也可以传 search_music_library 返回的 song_id。",
    json!({
        "query": {"type": "string"},
        "song_id": {"type": "string"}
    }),
    |music: Arc<MusicService>, args: PlayMusicArgs| async move { music.play_query(&args.query, &args.song_id).await }
);

#[derive(Debug, Deserialize)]
pub struct AddMusicArgs {
    #[serde(default)]
    queries: String,
    #[serde(default)]
    song_ids: String,
}

music_tool!(
    AddMusicToQueue,
    AddMusicArgs,
    "add_music_to_play_queue",
    "把一个或多个指定歌曲加入当前播放队列，不打断正在播放的歌曲。queries 用换行或分号分隔；song_ids 也用换行或分号分隔。",
    json!({
        "queries": {"type": "string"},
        "song_ids": {"type": "string"}
    }),
    |music: Arc<MusicService>, args: AddMusicArgs| async move { music.add_to_queue(&args.queries, &args.song_ids).await }
);

#[derive(Debug, Deserialize)]
pub struct RandomMusicArgs {
    #[serde(default = "default_random_count")]
    count: usize,
}

fn default_random_count() -> usize {
    10
}

music_tool!(
    AddRandomMusicToQueue,
    RandomMusicArgs,
    "add_random_music_to_play_queue",
    "从当前音乐库随机选择指定数量的歌曲加入播放队列，不打断正在播放的歌曲。",
    json!({"count": {"type": "integer", "minimum": 1, "maximum": 100}}),
    |music: Arc<MusicService>, args: RandomMusicArgs| async move { music.add_random(args.count).await }
);

music_tool!(
    PlayRandomMusic,
    RandomMusicArgs,
    "play_random_music",
    "从当前音乐库随机选择歌曲，替换当前队列，并立即开始播放。用于用户说放点音乐、随便放点歌、随机播放。",
    json!({"count": {"type": "integer", "minimum": 1, "maximum": 100}}),
    |music: Arc<MusicService>, args: RandomMusicArgs| async move { music.play_random(args.count).await }
);

music_tool!(
    StopMusicPlayback,
    EmptyArgs,
    "stop_music_playback",
    "停止当前音乐播放并清空播放队列。用于用户说停止、别放了、关掉音乐、清空队列。",
    json!({}),
    |music: Arc<MusicService>, _args: EmptyArgs| async move { music.stop().await }
);

music_tool!(
    PauseMusicPlayback,
    EmptyArgs,
    "pause_music_playback",
    "暂停当前音乐播放，但保留当前歌曲和播放队列。用于用户说暂停、停一下、先暂停。",
    json!({}),
    |music: Arc<MusicService>, _args: EmptyArgs| async move { music.pause().await }
);

music_tool!(
    ResumeMusicPlayback,
    EmptyArgs,
    "resume_music_playback",
    "继续播放刚才暂停的音乐。用于用户说继续播放、恢复播放、接着放。",
    json!({}),
    |music: Arc<MusicService>, _args: EmptyArgs| async move { music.resume().await }
);

music_tool!(
    PlayNextMusic,
    EmptyArgs,
    "play_next_music",
    "播放队列里的下一首歌。用于用户说下一首、换一首、跳过这首。",
    json!({}),
    |music: Arc<MusicService>, _args: EmptyArgs| async move { music.next().await }
);

music_tool!(
    PlayPreviousMusic,
    EmptyArgs,
    "play_previous_music",
    "播放历史里的上一首歌。用于用户说上一首、回到刚才那首。",
    json!({}),
    |music: Arc<MusicService>, _args: EmptyArgs| async move { music.previous().await }
);

music_tool!(
    GetMusicStatus,
    EmptyArgs,
    "get_music_status",
    "查询当前是否正在播放音乐，以及当前歌曲信息。",
    json!({}),
    |music: Arc<MusicService>, _args: EmptyArgs| async move { music.status().await }
);

music_tool!(
    ListMusicPlaylists,
    EmptyArgs,
    "list_music_playlists",
    "列出当前 QQ 音乐账号的歌单，返回歌单 id、名称和歌曲数。id 就是歌单的 tid，播放歌单时必须把它传给 play_music_playlist 的 id 参数。仅在 music.provider 为 qq 时可用。",
    json!({}),
    |music: Arc<MusicService>, _args: EmptyArgs| async move { music.list_playlists().await }
);

#[derive(Debug, Deserialize)]
pub struct PlayMusicPlaylistArgs {
    #[serde(default)]
    name: String,
    #[serde(default)]
    id: String,
}

music_tool!(
    PlayMusicPlaylist,
    PlayMusicPlaylistArgs,
    "play_music_playlist",
    "播放 QQ 音乐里的一个歌单，替换当前队列并立即开始播放。优先传 list_music_playlists 返回的 id（tid）；用户只报了歌单名时才传 name 做模糊匹配。如果返回 candidates，说明匹配到多个歌单，必须先问用户选哪一个，不能自行猜测。仅在 music.provider 为 qq 时可用。",
    json!({
        "name": {"type": "string"},
        "id": {"type": "string"}
    }),
    |music: Arc<MusicService>, args: PlayMusicPlaylistArgs| async move {
        music.play_playlist(&args.name, &args.id).await
    }
);

music_tool!(
    PlayDailyMusic,
    EmptyArgs,
    "play_daily_music",
    "播放 QQ 音乐的每日推荐（每天 30 首），替换当前队列并立即开始播放。仅在 music.provider 为 qq 时可用。",
    json!({}),
    |music: Arc<MusicService>, _args: EmptyArgs| async move { music.play_daily().await }
);

#[allow(dead_code)]
#[derive(Debug, Serialize)]
struct ToolOutput(Value);

#[cfg(test)]
mod alarm_tests {
    use super::*;

    fn shanghai() -> Tz {
        "Asia/Shanghai".parse().unwrap()
    }

    #[test]
    fn circle_enum_matches_alarmd() {
        assert_eq!(alarm_circle_value("once"), Some(0));
        assert_eq!(alarm_circle_value("everyday"), Some(1));
        assert_eq!(alarm_circle_value("workday"), Some(2));
        assert_eq!(alarm_circle_value("weekend"), Some(5));
        assert_eq!(alarm_circle_value("bogus"), None);
        assert_eq!(alarm_circle_name(0), "once");
        assert_eq!(alarm_circle_name(2), "workday");
        assert_eq!(alarm_circle_name(99), "unknown");
    }

    #[test]
    fn time_only_once_rolls_past_to_tomorrow() {
        let tz = shanghai();
        let now = tz.with_ymd_and_hms(2026, 11, 20, 18, 0, 0).unwrap();
        let ts = parse_alarm_time("07:30", &tz, &now, true).unwrap();
        assert_eq!(format_alarm_time(ts, &tz), "2026-11-21 07:30");
    }

    #[test]
    fn explicit_past_once_is_rejected() {
        let tz = shanghai();
        let now = tz.with_ymd_and_hms(2026, 11, 20, 18, 0, 0).unwrap();
        assert!(parse_alarm_time("2026-11-20 07:00", &tz, &now, true).is_err());
        // 重复闹钟允许基准时间在过去，由 alarmd 推算下次触发。
        assert!(parse_alarm_time("2026-11-20 07:00", &tz, &now, false).is_ok());
    }

    #[test]
    fn future_datetime_and_epoch_parse() {
        let tz = shanghai();
        let now = tz.with_ymd_and_hms(2026, 11, 20, 18, 0, 0).unwrap();
        let ts = parse_alarm_time("2026-11-21 07:30", &tz, &now, true).unwrap();
        assert_eq!(format_alarm_time(ts, &tz), "2026-11-21 07:30");
        let epoch = parse_alarm_time("1795254950", &tz, &now, true).unwrap();
        assert_eq!(epoch, 1795254950);
    }
}
