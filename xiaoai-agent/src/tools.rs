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
use tracing::info;

use crate::agent::AgentControl;
use crate::config::{timeout_duration, AppConfig, WEB_SEARCH_BACKENDS};
use crate::music::MusicService;
use crate::radio::RadioService;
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

    /// 通过千问 Responses API 的 web_search 工具检索。Chat Completions 的
    /// enable_search 其实也受支持，但是否联网由模型自行决定（强制搜索要额外的
    /// search_options.forced_search，Responses 反而不支持该参数），且开启搜索后必须
    /// 流式，因此固定走 Responses。实测单次搜索 15-22s，timeout_s 不宜低于 30。
    async fn search_with_qwen(&self, query: &str) -> Result<String, ToolCallError> {
        let settings = &self.config.agent.web_search;
        let llm = &self.config.llm;
        if llm.api_key.trim().is_empty() {
            return Err(anyhow::anyhow!("llm.api_key is empty").into());
        }

        let url = format!("{}/responses", llm.base_url.trim().trim_end_matches('/'));
        // qwen3.7-plus 是混合思考模型，这里只要求它检索并复述事实，不需要推理链；
        // 默认带思考时单次搜索实测 21.8s。关掉思考并限制输出长度，摘要长度也刚好
        // 落在下面 600 字符的截断预算内，避免为了长答案多等一轮生成。
        let request = json!({
            "model": settings.qwen_model.trim(),
            "input": query,
            "tools": [{"type": "web_search"}],
            "enable_thinking": false,
            "max_output_tokens": 256,
        });
        let started = std::time::Instant::now();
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
        let summary = summarize_qwen_response(query, data);
        // 搜索是否真的发生、查询词是什么、耗时多久，只能靠这行日志判断；
        // 排查「答了旧年份」时需要区分「没搜」「查询词没带年份」「召回结果本身是旧的」。
        // 计数要在宏外算：tracing 宏内的 Value 会解析成 tracing::Value trait。
        let source_count = summary
            .get("sources")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        // 必须把搜索返回的正文一起记下来：只有 sources 计数时无法判断召回的内容
        // 属于哪一届（例如查询写的是 2026，结果里其实是 2025 届的宣讲数据）。
        // 压掉换行，避免一条日志被拆成多行。
        let answer_preview = truncate_chars(
            &summary
                .get("answer")
                .and_then(Value::as_str)
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            200,
        );
        info!(
            query,
            elapsed_ms = started.elapsed().as_millis() as u64,
            sources = source_count,
            answer = %answer_preview,
            "WEB_SEARCH_QWEN"
        );
        Ok(as_json_text(summary))
    }

    /// 豆包搜索 Custom 版（原名「联网搜索」/「融合信息搜索」），API Key 走 Bearer，
    /// 无需签名。与 qwen 后端的根本区别：这里只返回原始网页条目，不由子模型先总结，
    /// 所以耗时是纯检索；代价是要由主模型自己读 Summary 并组织答案。
    /// 每条结果带 PublishTime（发文时间）和 AuthInfoDes（权威度），
    /// 「问 2026 答 2025」这类年份归属问题终于可以靠发布时间核对，而不是猜。
    /// 接口有调用频率和每月免费额度限制，具体数值以火山控制台/文档为准。
    async fn search_with_volc(
        &self,
        query: &str,
        time_range: &str,
    ) -> Result<String, ToolCallError> {
        let settings = &self.config.agent.web_search;
        if settings.api_key.trim().is_empty() {
            return Err(anyhow::anyhow!("agent.web_search.api_key is empty").into());
        }

        // Count 允许 1-50、接口默认 10。这个后端没有服务端总结，条数太少时
        // 很容易 5 条里没有一个带正文的官方来源，所以给一个下限。
        let mut request = json!({
            "Query": query,
            "SearchType": "web",
            "Count": settings.max_results.clamp(5, 10),
            // 只要带原文链接的结果，否则无法向用户交代来源。
            "Filter": {"NeedUrl": true},
        });
        if let Some(range) = web_time_range(time_range) {
            request["TimeRange"] = json!(range);
        }

        let started = std::time::Instant::now();
        let response = self
            .client
            .post(settings.volc_url.trim())
            .bearer_auth(settings.api_key.trim())
            .json(&request)
            .timeout(timeout_duration(settings.timeout_s))
            .send()
            .await
            .context("Volcengine web search request failed")?;

        let status = response.status();
        let body = response
            .text()
            .await
            .context("failed to read Volcengine web search response")?;
        if !status.is_success() {
            return Err(anyhow::anyhow!(
                "Volcengine web search failed with status {status}: {}",
                truncate_chars(&body, 300)
            )
            .into());
        }
        let data: Value =
            serde_json::from_str(&body).context("invalid Volcengine web search response JSON")?;

        // HTTP 200 也可能带接口层错误（此时 Result 为 null），
        // 不单独判就会把鉴权/额度问题当成「搜不到内容」。
        if let Some(error) = data
            .get("ResponseMetadata")
            .and_then(|meta| meta.get("Error"))
        {
            return Err(anyhow::anyhow!(
                "Volcengine web search error {}: {}",
                error.get("Code").and_then(Value::as_str).unwrap_or("?"),
                truncate_chars(
                    error.get("Message").and_then(Value::as_str).unwrap_or(""),
                    200
                )
            )
            .into());
        }

        let summary = summarize_volc_response(query, data);
        let results = summary
            .get("results")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        // 首条结果的发布时间是判断「搜回来的是哪一届/哪一年」的关键证据。
        let first_published = summary
            .get("results")
            .and_then(Value::as_array)
            .and_then(|items| items.first().cloned())
            .and_then(|item| {
                item.get("published_date")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        info!(
            query,
            backend = "volc",
            elapsed_ms = started.elapsed().as_millis() as u64,
            results,
            first_published = %first_published,
            "WEB_SEARCH_VOLC"
        );
        Ok(as_json_text(summary))
    }

    /// 阿里云 IQS 通用搜索（UnifiedSearch）。和豆包一样只返回原始网页条目，
    /// 不做服务端总结，所以耗时是纯检索；接口侧服务端超时固定 5s。
    /// 默认只要 `snippet`（不可空的动态摘要）：`contents.summary` 是收费选项，
    /// `mainText` 单条最长 3000 字，几条就会把主模型的上下文撑满。
    /// 条数也不写 `advancedParams.numResults`：文档的类型表写 map<string,string>、
    /// 官方示例却传数字，两者对不上，而 Generic 默认返回 10 条已经够用。
    async fn search_with_aliyun(
        &self,
        query: &str,
        time_range: &str,
    ) -> Result<String, ToolCallError> {
        let settings = &self.config.agent.web_search;
        if settings.api_key.trim().is_empty() {
            return Err(anyhow::anyhow!(
                "agent.web_search.api_key is empty (backend aliyun needs an IQS API Key, not an AccessKey)"
            )
            .into());
        }

        let mut request = json!({
            "query": query,
            "engineType": settings.aliyun_engine.trim(),
        });
        if let Some(range) = web_time_range(time_range) {
            request["timeRange"] = json!(range);
        }

        let started = std::time::Instant::now();
        let response = self
            .client
            .post(settings.aliyun_url.trim())
            .bearer_auth(settings.api_key.trim())
            .json(&request)
            .timeout(timeout_duration(settings.timeout_s))
            .send()
            .await
            .context("Aliyun IQS web search request failed")?;

        let status = response.status();
        let body = response
            .text()
            .await
            .context("failed to read Aliyun IQS web search response")?;
        if !status.is_success() {
            return Err(anyhow::anyhow!(
                "Aliyun IQS web search failed with status {status}: {}",
                truncate_chars(&body, 300)
            )
            .into());
        }
        let data: Value =
            serde_json::from_str(&body).context("invalid Aliyun IQS web search response JSON")?;

        let summary = summarize_web_response(query, &data, "pageItems", aliyun_item);
        log_search_results("WEB_SEARCH_ALIYUN", query, &summary, started.elapsed());
        Ok(as_json_text(summary))
    }

    /// DeepSeek 自研搜索引擎的 Search 接口。注意不是 Responses API 的 `web_search`
    /// 工具——那条路径会在服务端把结果直接喂回模型继续生成，拿不到原始条目，
    /// 也就没法让主模型自己核对年份。
    /// 这几个后端里它信息最全：同时给 `summary`（600-800 字，官方标注适合模型阅读）、
    /// 统一为 UTC RFC3339 的 `date`、`authority`（0-4，≥3 极权威）和 `rerank_score`
    /// （≥1.5 为优质结果）。按成功请求计费，搜不到结果不计费。
    async fn search_with_deepseek(
        &self,
        query: &str,
        time_range: &str,
    ) -> Result<String, ToolCallError> {
        let settings = &self.config.agent.web_search;
        if settings.api_key.trim().is_empty() {
            return Err(anyhow::anyhow!(
                "agent.web_search.api_key is empty (backend deepseek needs a DeepSeek API Key)"
            )
            .into());
        }

        // query 上限 128 个 Unicode 字符（含追加的日期子句），超了接口直接 400。
        // 子句本身占位，所以先拼子句、再按剩余预算截主查询；先截 query 再拼会超限。
        const QUERY_MAX_CHARS: usize = 128;
        let clause = deepseek_time_clause(time_range, &self.config.agent.timezone);
        let budget = match clause.as_ref() {
            Some(clause) => QUERY_MAX_CHARS.saturating_sub(clause.chars().count() + 1),
            None => QUERY_MAX_CHARS,
        };
        let mut full_query: String = query.chars().take(budget).collect();
        if let Some(clause) = clause {
            full_query.push(' ');
            full_query.push_str(&clause);
        }

        let request = json!({
            "query": full_query,
            "count": settings.max_results.clamp(5, 50),
            // content 是整页正文，会撑爆给主模型的上下文；summary 已经够用。
            "need_content": false,
        });

        let started = std::time::Instant::now();
        let response = self
            .client
            .post(settings.deepseek_url.trim())
            .bearer_auth(settings.api_key.trim())
            .json(&request)
            .timeout(timeout_duration(settings.timeout_s))
            .send()
            .await
            .context("DeepSeek web search request failed")?;

        let status = response.status();
        let body = response
            .text()
            .await
            .context("failed to read DeepSeek web search response")?;
        if !status.is_success() {
            // 错误体是 OpenAI 兼容格式，402（余额不足）和 429（超 QPS）的
            // message 必须原样带出来，否则只会看到一句 status code。
            let message = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|data| {
                    data.get("error")
                        .and_then(|error| error.get("message"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_else(|| truncate_chars(&body, 300));
            return Err(anyhow::anyhow!(
                "DeepSeek web search failed with status {status}: {message}"
            )
            .into());
        }
        let data: Value =
            serde_json::from_str(&body).context("invalid DeepSeek web search response JSON")?;

        let summary = summarize_web_response(query, &data, "results", deepseek_item);
        log_search_results("WEB_SEARCH_DEEPSEEK", query, &summary, started.elapsed());
        Ok(as_json_text(summary))
    }
}

/// 把后端的条目统一成主模型读得到的形状。`key` 是结果数组在响应里的字段名，
/// `map` 负责单条字段改名。`published_date` 这个键名必须保留：
/// instructions 依赖它核对年份。条数与豆包后端保持一致。
fn summarize_web_response(query: &str, data: &Value, key: &str, map: fn(&Value) -> Value) -> Value {
    let results = data
        .get(key)
        .and_then(Value::as_array)
        .map(|list| list.iter().take(5).map(map).collect::<Vec<_>>())
        .unwrap_or_default();
    json!({
        "query": query,
        "results": results,
    })
}

fn aliyun_item(item: &Value) -> Value {
    json!({
        "title": item.get("title").and_then(Value::as_str).unwrap_or(""),
        "url": item.get("link").and_then(Value::as_str).unwrap_or(""),
        "site": item.get("hostname").and_then(Value::as_str).unwrap_or(""),
        "published_date": item
            .get("publishedTime")
            .and_then(Value::as_str)
            .unwrap_or(""),
        // 静态权威分只由站点决定；hostAuthorityScore 会和 query 相关性混在一起。
        "authority": item
            .get("websiteAuthorityScore")
            .cloned()
            .unwrap_or(Value::Null),
        "content": truncate_chars(
            item.get("summary")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
                .unwrap_or_else(|| item.get("snippet").and_then(Value::as_str).unwrap_or("")),
            400,
        ),
    })
}

fn deepseek_item(item: &Value) -> Value {
    json!({
        "title": item.get("title").and_then(Value::as_str).unwrap_or(""),
        "url": item.get("url").and_then(Value::as_str).unwrap_or(""),
        "site": item.get("site_name").and_then(Value::as_str).unwrap_or(""),
        "published_date": item.get("date").and_then(Value::as_str).unwrap_or(""),
        "authority": item.get("authority").cloned().unwrap_or(Value::Null),
        "rerank_score": item.get("rerank_score").cloned().unwrap_or(Value::Null),
        // summary 是给模型读的长摘要，缺失时退回前端展示用的 snippet。
        "content": truncate_chars(
            item.get("summary")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
                .unwrap_or_else(|| item.get("snippet").and_then(Value::as_str).unwrap_or("")),
            400,
        ),
    })
}

/// 搜索是否真的发生、召回的是哪一年的内容，全靠这一行日志判断。
/// 事件名由调用方以 `&'static str` 传入，grep 时和 WEB_SEARCH_VOLC 同格式。
/// 计数要在宏外算：tracing 宏内的 Value 会解析成 tracing::Value trait。
fn log_search_results(
    event: &'static str,
    query: &str,
    summary: &Value,
    elapsed: std::time::Duration,
) {
    let results = summary
        .get("results")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    // 首条结果的发布时间是判断「搜回来的是哪一届/哪一年」的关键证据。
    let first_published = summary
        .get("results")
        .and_then(Value::as_array)
        .and_then(|items| items.first().cloned())
        .and_then(|item| {
            item.get("published_date")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    info!(
        query,
        elapsed_ms = elapsed.as_millis() as u64,
        results,
        first_published = %first_published,
        "{event}"
    );
}

/// 豆包搜索与阿里云 IQS 的 `timeRange` 用的是同一组字面量，所以两个后端共用。
/// DeepSeek 没有这种枚举，只能靠 query 里的 `after:` 语法，见 `deepseek_time_clause`。
fn web_time_range(value: &str) -> Option<&'static str> {
    match value.trim() {
        "day" => Some("OneDay"),
        "week" => Some("OneWeek"),
        "month" => Some("OneMonth"),
        "year" => Some("OneYear"),
        _ => None,
    }
}

/// DeepSeek 的搜索接口只接受 query 内嵌的日期语法（`after:YYYY-MM-DD`），
/// 没有独立的时间范围字段。返回要追加到 query 末尾的子句。
/// 日期按配置时区换算，否则跨时区部署时 `after:` 会偏一天。
fn deepseek_time_clause(value: &str, timezone: &str) -> Option<String> {
    let days = match value.trim() {
        "day" => 1,
        "week" => 7,
        "month" => 30,
        "year" => 365,
        _ => return None,
    };
    let tz: Tz = timezone.trim().parse().unwrap_or(chrono_tz::Asia::Shanghai);
    let since = chrono::Utc::now().with_timezone(&tz) - chrono::Duration::days(days);
    Some(format!("after:{}", since.format("%Y-%m-%d")))
}

fn summarize_volc_response(query: &str, data: Value) -> Value {
    let results = data
        .get("Result")
        .and_then(|result| result.get("WebResults"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(5)
                .map(|item| {
                    json!({
                        "title": item.get("Title").and_then(Value::as_str).unwrap_or(""),
                        "url": item.get("Url").and_then(Value::as_str).unwrap_or(""),
                        "site": item.get("SiteName").and_then(Value::as_str).unwrap_or(""),
                        // 键名与 tavily 后端对齐，方便回答时统一按发布日期核对年份。
                        "published_date": item
                            .get("PublishTime")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                        "authority": item
                            .get("AuthInfoDes")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                        // Summary 是 500-1000 字的正文片段，官方明确推荐用于大模型场景；
                        // Snippet 只有约 200 字且会截掉关键信息，不适合喂给模型。
                        "content": truncate_chars(
                            item.get("Summary").and_then(Value::as_str).unwrap_or(""),
                            400,
                        ),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    json!({
        "query": query,
        "results": results,
    })
}

#[derive(Debug, Deserialize)]
pub struct WebSearchArgs {
    query: String,
    #[serde(default)]
    time_range: String,
}

impl Tool for WebSearch {
    const NAME: &'static str = "web_search";
    type Error = ToolCallError;
    type Args = WebSearchArgs;
    type Output = String;

    async fn definition(&self, _: String) -> ToolDefinition {
        definition(
            Self::NAME,
            concat!(
                "联网搜索网页信息。用于用户询问新闻、最近发生的事、实时资料，或明确要求上网搜索时。",
                "query 写成「城市+机构全称+主题」的短实体词，不要写成整句话；",
                "问本地学校、医院、地方部门时必须带城市名前缀，否则同名外地机构会挤掉真正的目标。",
                "query 里必须写完整四位年份（例如用户说「26年」，要写成 2026年），不要只写两位数简写。",
                "time_range 可传 day、week、month、year，",
                "问某一年/最近的消息时同时传 time_range（支持该参数的后端会按发布时间过滤）。",
            ),
            json!({
                "query": {"type": "string"},
                "time_range": {"type": "string", "enum": ["", "day", "week", "month", "year"]},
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

        // 错误约定：后端 429/5xx、鉴权和网络故障一律返回 Err，让 rig 记录成工具失败，
        // 模型据此换措辞说明；「搜到 0 条」仍返回 Ok 的空结果，由模型判断是否算没搜到。
        // 不要为了「有结果可读」把接口故障包成 Ok({"error"})，那会让重试和日志都失真。
        let backend = settings.backend.trim();
        info!(query, backend = %backend, "WEB_SEARCH_CALL");

        if backend.eq_ignore_ascii_case("volc") {
            return self.search_with_volc(query, args.time_range.trim()).await;
        }

        if backend.eq_ignore_ascii_case("aliyun") || backend.eq_ignore_ascii_case("iqs") {
            return self.search_with_aliyun(query, args.time_range.trim()).await;
        }

        if backend.eq_ignore_ascii_case("deepseek") {
            return self
                .search_with_deepseek(query, args.time_range.trim())
                .await;
        }

        if backend.eq_ignore_ascii_case("qwen") {
            return self.search_with_qwen(query).await;
        }

        // 未识别的后端以前会静默落进下面的 Tavily 分支，配置里把 qwen 拼错
        // 就成了「api_key is empty」这种莫名其妙的报错。
        if !backend.eq_ignore_ascii_case("tavily") {
            return Err(anyhow::anyhow!(
                "unknown agent.web_search.backend {backend}, expected one of: {}",
                WEB_SEARCH_BACKENDS.join(", ")
            )
            .into());
        }

        if settings.api_key.trim().is_empty() {
            return Err(anyhow::anyhow!("agent.web_search.api_key is empty").into());
        }

        // 模型侧的 topic/max_results 参数已从 schema 移除：五个后端里只有 tavily 认它们，
        // 其余后端静默忽略，等于持续误导模型。统一改用配置侧 web_search.max_results；
        // topic 固定 general，新闻时效场景由 time_range 表达。
        let mut request = Map::new();
        request.insert("query".to_string(), json!(query));
        request.insert("topic".to_string(), json!("general"));
        request.insert(
            "search_depth".to_string(),
            json!(normalize_search_depth(&settings.search_depth)),
        );
        request.insert(
            "max_results".to_string(),
            json!(settings.max_results.clamp(1, 10)),
        );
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
            settings.max_results.clamp(1, 10),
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
                            // 平台返回的是 {"type":"url","url":"..."} 对象，且 url 值外面还包着
                            // 反引号；旧的 as_str() 分支匹配不上，来源会被全部丢弃。
                            let url = source
                                .get("url")
                                .and_then(Value::as_str)
                                .or_else(|| source.as_str())
                                .unwrap_or("")
                                .trim()
                                .trim_matches('`')
                                .trim();
                            if url.is_empty() || sources.iter().any(|existing| existing == url) {
                                continue;
                            }
                            sources.push(url.to_string());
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
                let repeat = args
                    .repeat
                    .as_deref()
                    .unwrap_or("once")
                    .trim()
                    .to_lowercase();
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
                if let Some(id) = id.as_deref() {
                    self.countdown.add(id, timestamp).await;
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
                        let matched = alarm_query_list(candidate)
                            .await?
                            .iter()
                            .any(|item| item.get("id").and_then(Value::as_str) == Some(id));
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

macro_rules! radio_tool {
    ($tool:ident, $args:ty, $name:literal, $desc:literal, $schema:expr, $body:expr) => {
        #[derive(Clone)]
        pub struct $tool {
            radio: Arc<RadioService>,
        }

        impl $tool {
            pub fn new(radio: Arc<RadioService>) -> Self {
                Self { radio }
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
                let value = ($body)(self.radio.clone(), args).await;
                Ok(as_json_text(value))
            }
        }
    };
}

#[derive(Debug, Deserialize)]
pub struct PlayRadioArgs {
    #[serde(default)]
    query: String,
}

radio_tool!(
    PlayRadioStation,
    PlayRadioArgs,
    "play_radio_station",
    "播放电台直播频道。query 传频道名（如 中国之声）或频率（如 FM97.4）做模糊匹配；留空则继续当前频道或播放列表第一个。电台是直播流，播放后会一直播下去，直到用户要求停止或换台。",
    json!({"query": {"type": "string"}}),
    |radio: Arc<RadioService>, args: PlayRadioArgs| async move { radio.play(&args.query).await }
);

radio_tool!(
    ListRadioStations,
    EmptyArgs,
    "list_radio_stations",
    "列出已配置的电台频道，返回名称、流派、地区等信息，用于回答「有哪些电台」。",
    json!({}),
    |radio: Arc<RadioService>, _args: EmptyArgs| async move { radio.list().await }
);

radio_tool!(
    StopRadio,
    EmptyArgs,
    "stop_radio",
    "停止当前正在播放的电台直播。用户说停止电台、关闭广播时使用；不要用音乐停止工具代替。",
    json!({}),
    |radio: Arc<RadioService>, _args: EmptyArgs| async move { radio.stop().await }
);

radio_tool!(
    NextRadioStation,
    EmptyArgs,
    "next_radio_station",
    "切换到配置列表中的下一个电台频道（按列表顺序循环）。用户说换台、下一个电台时使用。",
    json!({}),
    |radio: Arc<RadioService>, _args: EmptyArgs| async move { radio.next().await }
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

#[cfg(test)]
mod web_search_tests {
    use super::*;

    // published_date 是主模型核对年份的唯一依据，字段改名错位就会又答旧年份。
    #[test]
    fn aliyun_items_keep_publish_time() {
        let data = json!({
            "pageItems": [{
                "title": "标题",
                "link": "https://example.com/a",
                "snippet": "动态摘要",
                "publishedTime": "2026-04-18T10:03:00+08:00",
                "hostname": "示例站",
                "summary": null,
                "websiteAuthorityScore": 2,
            }]
        });
        let summary = summarize_web_response("q", &data, "pageItems", aliyun_item);
        let item = &summary["results"][0];
        assert_eq!(item["published_date"], "2026-04-18T10:03:00+08:00");
        // summary 为 null（收费选项未开）时必须退回 snippet，不能给空正文。
        assert_eq!(item["content"], "动态摘要");
    }

    #[test]
    fn deepseek_items_keep_date_and_summary() {
        let data = json!({
            "results": [{
                "title": "标题",
                "url": "https://example.com/b",
                "snippet": "短摘要",
                "summary": "长摘要",
                "date": "2026-06-01T00:00:00+00:00",
                "site_name": "示例站",
                "authority": 3,
            }]
        });
        let summary = summarize_web_response("q", &data, "results", deepseek_item);
        let item = &summary["results"][0];
        assert_eq!(item["published_date"], "2026-06-01T00:00:00+00:00");
        assert_eq!(item["content"], "长摘要");
        assert_eq!(item["authority"], 3);
    }

    #[test]
    fn missing_result_array_yields_empty_list() {
        let summary = summarize_web_response("q", &json!({}), "pageItems", aliyun_item);
        assert_eq!(summary["results"], json!([]));
    }

    #[test]
    fn time_range_maps_for_volc_and_aliyun_only() {
        assert_eq!(web_time_range("week"), Some("OneWeek"));
        assert_eq!(web_time_range(""), None);
        // DeepSeek 用 query 内嵌日期，不能套用 timeRange 枚举；日期按配置时区算。
        assert!(deepseek_time_clause("week", "Asia/Shanghai")
            .unwrap()
            .starts_with("after:"));
        assert_eq!(deepseek_time_clause("", "Asia/Shanghai"), None);
        // 配置的时区不合法时退回上海，而不是 panic 或丢掉日期过滤。
        assert!(deepseek_time_clause("day", "not-a-timezone").is_some());
    }
}
