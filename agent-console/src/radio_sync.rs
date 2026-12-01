//! 电台目录订阅同步（多来源）。
//!
//! 控制台按 `radio.subscriptions` 列表调度：每个来源定时从 radio-browser
//! （国家 + 可选 tag 过滤）抓取电台目录，逐条实测流地址可达性，清洗去重后
//! 整体替换 `radio.stations` 中 `source` 等于该来源名的订阅频道；手动频道
//! （无 synced 标记）与其它来源的频道原样保留。内容有变化时走控制台既有
//! 的部署链路（写 NAS → SSH 推送 → 重启 agent → 健康检查）。
//!
//! 来源参数由维护页编辑并保存到 NAS 的 agent.yaml；页面「同步」按钮可以
//! 直接携带未保存的来源定义触发一次（inline），调度循环则只读已保存配置。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::Json;
use chrono::{Local, TimeZone};
use serde_json::{json, Value};
use serde_yaml::Value as Yaml;
use tokio::sync::{Mutex, Semaphore};
use tracing::{info, warn};

use crate::speaker::Speaker;
use crate::{deploy, store_for, AppState};

/// 循环本身每分钟醒来一次，真正的同步节奏由每个来源的 interval_hours 决定。
const TICK_SECS: u64 = 60;
/// radio-browser 官方要求带可识别的 User-Agent。
const USER_AGENT: &str = "xiaoai-console/0.1 (radio directory sync)";
/// 目录服务器轮询顺序：de1/de2 是主力，all 是全局入口兜底。
const RB_SERVERS: [&str; 3] = [
    "de1.api.radio-browser.info",
    "de2.api.radio-browser.info",
    "all.api.radio-browser.info",
];
/// 探活并发与单条超时。音箱与 NAS 同网段出站，8s 足够判死。
const PROBE_CONCURRENCY: usize = 16;
const PROBE_TIMEOUT_SECS: u64 = 8;
/// 探活最多处理这么多候选，防止 limit 被填大后失控。
const PROBE_CAP: usize = 500;

#[derive(Debug, Clone)]
pub struct Subscription {
    name: String,
    country: String,
    tag: String,
    enabled: bool,
    interval_hours: f64,
    limit: u32,
}

/// 单个来源的最近一次同步结果；next_run_epoch 为 0 表示尚未运行过。
#[derive(Debug, Clone, Default)]
struct SourceState {
    last_run_epoch: Option<i64>,
    last_ok: bool,
    last_message: String,
    next_run_epoch: i64,
}

#[derive(Default)]
pub struct RadioSyncBoard {
    /// 正在同步的来源名；同一时刻只跑一个来源，避免并发写配置。
    running: Option<String>,
    sources: HashMap<String, SourceState>,
}

fn sub_defaults_name(name: String) -> Subscription {
    Subscription {
        name,
        country: "CN".to_string(),
        tag: String::new(),
        enabled: true,
        interval_hours: 24.0,
        limit: 400,
    }
}

/// 从 YAML 映射解析一个来源；名称为空丢弃，参数越界回落默认值。
fn sub_from_yaml(item: &Yaml) -> Option<Subscription> {
    let name = item
        .get("name")
        .and_then(Yaml::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let mut sub = sub_defaults_name(name);
    sub.enabled = item.get("enabled").and_then(Yaml::as_bool).unwrap_or(true);
    sub.country = item
        .get("country")
        .and_then(Yaml::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("CN")
        .to_uppercase();
    sub.tag = item
        .get("tag")
        .and_then(Yaml::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    sub.interval_hours = item
        .get("interval_hours")
        .and_then(Yaml::as_f64)
        .filter(|v| *v >= 1.0)
        .unwrap_or(24.0);
    sub.limit = item
        .get("limit")
        .and_then(Yaml::as_i64)
        .filter(|v| (1..=500).contains(v))
        .unwrap_or(400) as u32;
    Some(sub)
}

/// 页面「同步」按钮可以直接把未保存的来源定义放进来（JSON）。
fn sub_from_value(body: &Value) -> Option<Subscription> {
    let yaml = serde_yaml::to_value(body).ok()?;
    sub_from_yaml(&yaml).filter(|s| !s.name.trim().is_empty())
}

fn subscriptions_from(config: &Yaml) -> Vec<Subscription> {
    config
        .get("radio")
        .and_then(|r| r.get("subscriptions"))
        .and_then(Yaml::as_sequence)
        .map(|list| list.iter().filter_map(sub_from_yaml).collect())
        .unwrap_or_default()
}

/// GET /api/radio/sync
pub async fn get_status(State(state): State<AppState>) -> Json<Value> {
    Json(status(&state).await)
}

/// POST /api/radio/sync：body 可选 `{"subscription": {...}}`（按定义同步一次）
/// 或 `{"source": "名称"}`（同步某个已保存来源），都不传则同步全部已启用来源。
pub async fn trigger_now(State(state): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let inline_provided = body.get("subscription").is_some_and(Value::is_object);
    let inline = body.get("subscription").and_then(sub_from_value);
    if inline_provided && inline.is_none() {
        return Json(json!({"ok": false, "error": "订阅来源缺少名称"}));
    }
    let source = body
        .get("source")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Json(trigger(state, inline, source).await)
}

/// 入口：由 main 在服务启动时 spawn 一次。
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let board = state.radio_board.clone();
        let mut ticker = tokio::time::interval(Duration::from_secs(TICK_SECS));
        loop {
            ticker.tick().await;
            let due = match current_plan(&state, &board).await {
                Some(list) if !list.is_empty() => list,
                _ => continue,
            };
            // 每个 tick 只处理一个到期来源，多个来源依次错峰同步。
            let sub = due[0].clone();
            {
                let mut b = board.lock().await;
                if b.running.is_some() {
                    continue;
                }
                b.running = Some(sub.name.clone());
            }
            let result = run_once(&state, &sub).await;
            record(&board, &sub, result).await;
        }
    });
}

/// 返回本轮到期的已启用来源（可能为空）。
async fn current_plan(state: &AppState, board: &Arc<Mutex<RadioSyncBoard>>) -> Option<Vec<Subscription>> {
    let settings = state.registry.active()?;
    if settings.host.trim().is_empty() {
        return None;
    }
    let store = store_for(state, &settings.id);
    let Ok(text) = store.read() else { return None };
    let Ok(config) = serde_yaml::from_str::<Yaml>(&text) else { return None };
    let enabled: Vec<Subscription> = subscriptions_from(&config)
        .into_iter()
        .filter(|s| s.enabled)
        .collect();
    if enabled.is_empty() {
        return None;
    }
    let now = Local::now().timestamp();
    let b = board.lock().await;
    if b.running.is_some() {
        return None;
    }
    let due = enabled
        .into_iter()
        .filter(|s| now >= b.sources.get(&s.name).map(|st| st.next_run_epoch).unwrap_or(0))
        .collect();
    Some(due)
}

/// 手动触发（页面按钮）。已有任务在跑时返回提示。
async fn trigger(state: AppState, inline: Option<Subscription>, source: Option<String>) -> Value {
    let targets: Vec<Subscription> = if let Some(sub) = inline {
        vec![sub]
    } else {
        let settings = match state.registry.active() {
            Some(s) => s,
            None => return json!({"ok": false, "error": "未配置音箱"}),
        };
        let store = store_for(&state, &settings.id);
        let config = match store.read().ok().and_then(|t| serde_yaml::from_str::<Yaml>(&t).ok()) {
            Some(c) => c,
            None => return json!({"ok": false, "error": "无法读取 NAS 上的 agent.yaml"}),
        };
        let all = subscriptions_from(&config);
        match &source {
            Some(name) => all.into_iter().filter(|s| &s.name == name).collect(),
            None => all.into_iter().filter(|s| s.enabled).collect(),
        }
    };
    if targets.is_empty() {
        return json!({"ok": false, "error": if source.is_some() { "未找到该订阅来源，请先保存配置" } else { "没有已启用的订阅来源" }});
    }
    {
        let mut b = state.radio_board.lock().await;
        if let Some(current) = &b.running {
            return json!({"ok": false, "error": format!("来源「{current}」正在同步")});
        }
        b.running = Some(targets[0].name.clone());
    }
    let names: Vec<String> = targets.iter().map(|s| s.name.clone()).collect();
    tokio::spawn(async move {
        for sub in targets {
            {
                let mut b = state.radio_board.lock().await;
                b.running = Some(sub.name.clone());
            }
            let result = run_once(&state, &sub).await;
            record(&state.radio_board, &sub, result).await;
        }
    });
    json!({"ok": true, "started": true, "sources": names})
}

async fn record(board: &Arc<Mutex<RadioSyncBoard>>, sub: &Subscription, result: anyhow::Result<String>) {
    let now = Local::now().timestamp();
    let mut b = board.lock().await;
    b.running = None;
    let st = b.sources.entry(sub.name.clone()).or_default();
    st.last_run_epoch = Some(now);
    match &result {
        Ok(message) => {
            st.last_ok = true;
            st.last_message = message.clone();
            st.next_run_epoch = now + (sub.interval_hours as i64) * 3600;
            info!("电台目录同步[{}]完成: {message}", sub.name);
        }
        Err(err) => {
            st.last_ok = false;
            st.last_message = format!("{err:#}");
            // 失败固定 1 小时后重试，不等满整周期。
            st.next_run_epoch = now + 3600;
            warn!("电台目录同步[{}]失败: {err:#}", sub.name);
        }
    }
}

async fn status(state: &AppState) -> Value {
    let board = state.radio_board.lock().await;
    let settings = state.registry.active();
    let (subs, stations) = match &settings {
        Some(s) => {
            let store = store_for(state, &s.id);
            match store.read().ok().and_then(|t| serde_yaml::from_str::<Yaml>(&t).ok()) {
                Some(config) => (
                    subscriptions_from(&config),
                    config
                        .get("radio")
                        .and_then(|r| r.get("stations"))
                        .and_then(Yaml::as_sequence)
                        .cloned()
                        .unwrap_or_default(),
                ),
                None => (Vec::new(), Vec::new()),
            }
        }
        None => (Vec::new(), Vec::new()),
    };
    let manual = stations.iter().filter(|s| !is_synced(s)).count();
    let fmt = |ts: i64| {
        Local
            .timestamp_opt(ts, 0)
            .single()
            .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
    };
    let sources: Vec<Value> = subs
        .iter()
        .map(|s| {
            let st = board.sources.get(&s.name);
            json!({
                "name": s.name,
                "country": s.country,
                "tag": s.tag,
                "enabled": s.enabled,
                "interval_hours": s.interval_hours,
                "limit": s.limit,
                "running": board.running.as_deref() == Some(s.name.as_str()),
                "last_ok": st.map(|x| x.last_ok),
                "last_message": st.map(|x| x.last_message.clone()).unwrap_or_default(),
                "last_run": st.and_then(|x| x.last_run_epoch).and_then(fmt),
                "next_run": if !s.enabled {
                    "已停用".to_string()
                } else {
                    match st {
                        None => "启用后立即执行".to_string(),
                        Some(x) if x.next_run_epoch <= 0 => "立即执行".to_string(),
                        Some(x) => fmt(x.next_run_epoch).unwrap_or_default(),
                    }
                },
                "station_count": stations
                    .iter()
                    .filter(|item| is_synced(item) && source_of(item) == s.name)
                    .count(),
            })
        })
        .collect();
    json!({
        "sources": sources,
        "running": board.running,
        "manual_stations": manual,
        "synced_stations": stations.iter().filter(|s| is_synced(s)).count(),
    })
}

fn is_synced(station: &Yaml) -> bool {
    station.get("synced").and_then(Yaml::as_bool).unwrap_or(false)
}

fn source_of(station: &Yaml) -> String {
    station
        .get("source")
        .and_then(Yaml::as_str)
        .unwrap_or("")
        .to_string()
}

async fn run_once(state: &AppState, sub: &Subscription) -> anyhow::Result<String> {
    let settings = state
        .registry
        .active()
        .ok_or_else(|| anyhow::anyhow!("未配置音箱"))?;
    let store = store_for(state, &settings.id);
    let speaker: Speaker = settings.to_speaker();

    // 同一时刻只允许一个部署进行（与页面保存共用锁）。
    let _guard = state.deploy_lock.lock().await;

    let previous = store.read()?;
    let mut config: Yaml = serde_yaml::from_str(&previous)
        .map_err(|e| anyhow::anyhow!("现有 agent.yaml 无法解析: {e}"))?;

    let candidates = fetch_directory(sub).await?;
    if candidates.is_empty() {
        anyhow::bail!("目录返回 0 条候选，放弃本次更新（防止误清空）");
    }
    let candidate_count = candidates.len();
    let alive = probe_all(candidates).await;
    if alive.is_empty() {
        anyhow::bail!("全部候选探活失败，放弃本次更新");
    }
    // 可达率异常低多半是目录服务器或本机网络问题，宁可不更新。
    if alive.len() * 4 < candidate_count {
        anyhow::bail!(
            "可达率过低({}/{})，疑似目录或网络异常，放弃本次更新",
            alive.len(),
            candidate_count
        );
    }
    let curated = curate(alive);

    // 只回收本来源的旧频道；手动与其它来源的保留，并按 URL 去重。
    let all: Vec<Yaml> = config
        .get("radio")
        .and_then(|r| r.get("stations"))
        .and_then(Yaml::as_sequence)
        .cloned()
        .unwrap_or_default();
    let kept: Vec<Yaml> = all
        .into_iter()
        .filter(|s| !(is_synced(s) && source_of(s) == sub.name))
        .collect();
    let manual_count = kept.iter().filter(|s| !is_synced(s)).count();
    let other_count = kept.len() - manual_count;
    let kept_urls: Vec<String> = kept
        .iter()
        .filter_map(|s| s.get("url").and_then(Yaml::as_str))
        .map(str::to_string)
        .collect();

    let mut stations = kept;
    for item in &curated {
        if kept_urls.iter().any(|u| u == &item.url) {
            continue;
        }
        stations.push(station_yaml(item, &sub.name));
    }

    let new_yaml = {
        set_stations(&mut config, stations);
        serde_yaml::to_string(&config).unwrap_or_default()
    };
    if new_yaml == previous {
        return Ok(format!(
            "无变化（手动 {manual_count}，本来源 {}），跳过部署",
            curated.len()
        ));
    }

    store.save(&new_yaml)?;
    let mut steps = Vec::new();
    let outcome = deploy(&store, &speaker, &new_yaml, &previous, &mut steps).await;
    let added = curated.len();
    if !outcome.ok {
        let failed = steps
            .iter()
            .filter_map(|s| {
                let ok = s.get("ok").and_then(Value::as_bool).unwrap_or(true);
                if ok { None } else { s.get("detail").and_then(Value::as_str).map(String::from) }
            })
            .collect::<Vec<_>>()
            .join("；");
        anyhow::bail!("部署失败已回滚: {failed}");
    }
    Ok(format!(
        "更新 {added} 个订阅频道（保留手动 {manual_count}、其它来源 {other_count}），已推送音箱"
    ))
}

#[derive(Debug)]
struct Station {
    name: String,
    url: String,
    genre: Option<String>,
    region: Option<String>,
}

fn station_yaml(item: &Station, source: &str) -> Yaml {
    let mut m = serde_yaml::Mapping::new();
    m.insert(Yaml::String("name".into()), Yaml::String(item.name.clone()));
    m.insert(Yaml::String("url".into()), Yaml::String(item.url.clone()));
    if let Some(g) = &item.genre {
        m.insert(Yaml::String("genre".into()), Yaml::String(g.clone()));
    }
    if let Some(r) = &item.region {
        m.insert(Yaml::String("region".into()), Yaml::String(r.clone()));
    }
    m.insert(Yaml::String("synced".into()), Yaml::Bool(true));
    m.insert(Yaml::String("source".into()), Yaml::String(source.to_string()));
    Yaml::Mapping(m)
}

fn set_stations(config: &mut Yaml, stations: Vec<Yaml>) {
    let root = config
        .as_mapping_mut()
        .expect("agent.yaml 根节点必须是 mapping");
    let radio = root
        .entry(Yaml::String("radio".into()))
        .or_insert_with(|| Yaml::Mapping(serde_yaml::Mapping::new()));
    if !radio.is_mapping() {
        *radio = Yaml::Mapping(serde_yaml::Mapping::new());
    }
    radio
        .as_mapping_mut()
        .unwrap()
        .insert(Yaml::String("stations".into()), Yaml::Sequence(stations));
}

async fn fetch_directory(sub: &Subscription) -> anyhow::Result<Vec<Value>> {
    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(20))
        .build()?;
    let mut last_err = String::new();
    for server in RB_SERVERS {
        let mut query: Vec<(&str, String)> = vec![
            ("countrycode", sub.country.clone()),
            ("order", "clickcount".to_string()),
            ("reverse", "true".to_string()),
            ("hidebroken", "true".to_string()),
            ("limit", sub.limit.to_string()),
        ];
        if !sub.tag.trim().is_empty() {
            query.push(("tag", sub.tag.trim().to_string()));
        }
        let url = format!("https://{server}/json/stations/search");
        match client.get(&url).query(&query).send().await {
            Ok(resp) if resp.status().is_success() => match resp.json::<Vec<Value>>().await {
                Ok(list) => return Ok(list),
                Err(err) => last_err = format!("{server} 响应解析失败: {err}"),
            },
            Ok(resp) => last_err = format!("{server} HTTP {}", resp.status()),
            Err(err) => last_err = format!("{server}: {err}"),
        }
    }
    anyhow::bail!("radio-browser 目录获取失败: {last_err}")
}

/// 逐条 GET 首块判断真实可达；只看 HEAD 会被 404 页与假 200 骗过。
async fn probe_all(candidates: Vec<Value>) -> Vec<Value> {
    let client = Arc::new(
        reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(PROBE_TIMEOUT_SECS))
            .danger_accept_invalid_certs(true)
            .build()
            .expect("reqwest client"),
    );
    let semaphore = Arc::new(Semaphore::new(PROBE_CONCURRENCY));
    let mut set = tokio::task::JoinSet::new();
    for item in candidates.into_iter().take(PROBE_CAP) {
        let client = client.clone();
        let permit = semaphore.clone().acquire_owned().await.expect("semaphore");
        set.spawn(async move {
            let _permit = permit;
            let url = item.get("url_resolved").and_then(Value::as_str).unwrap_or("").trim();
            if url.is_empty() || !url.starts_with("http") {
                return None;
            }
            let resp = client
                .get(url)
                .header(reqwest::header::RANGE, "bytes=0-2047")
                .send()
                .await
                .ok()?;
            if !resp.status().eq(&reqwest::StatusCode::OK)
                && !resp.status().eq(&reqwest::StatusCode::PARTIAL_CONTENT)
            {
                return None;
            }
            let ct = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_lowercase();
            let bytes = resp.bytes().await.ok()?;
            let head = &bytes[..bytes.len().min(16)];
            let magic = head.starts_with(b"#EXTM3U")
                || head.starts_with(b"ID3")
                || head.starts_with(b"\xff\xfb")
                || head.starts_with(b"OggS")
                || head.starts_with(b"fLaC");
            let typed = ct.contains("audio")
                || ct.contains("mpegurl")
                || ct.contains("octet-stream");
            if !magic && !typed {
                return None;
            }
            // HLS 还要确认列表内容合法
            if (ct.contains("mpegurl") || url.contains(".m3u8")) && !head.starts_with(b"#EXTM3U") {
                let text = String::from_utf8_lossy(&bytes);
                if !text.contains("#EXTM3U") {
                    return None;
                }
            }
            Some(item)
        });
    }
    let mut alive = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok(Some(item)) = res {
            alive.push(item);
        }
    }
    alive
}

fn curate(items: Vec<Value>) -> Vec<Station> {
    let mut seen: std::collections::HashSet<String> = Default::default();
    let mut out: Vec<Station> = Vec::new();
    for item in &items {
        let raw = item.get("name").and_then(Value::as_str).unwrap_or("").trim();
        let url = item.get("url_resolved").and_then(Value::as_str).unwrap_or("").trim();
        let name = clean_name(raw);
        if name.is_empty() || url.is_empty() {
            continue;
        }
        // 归一化名称去重：目录里同名多码率/多镜像很常见
        let norm: String = name
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_lowercase();
        if !seen.insert(norm) {
            continue;
        }
        let tags = item.get("tags").and_then(Value::as_str).unwrap_or("");
        let state = item.get("state").and_then(Value::as_str).unwrap_or("").trim();
        out.push(Station {
            name,
            url: url.to_string(),
            genre: genre_of(&format!("{raw} {tags}")),
            region: if state.is_empty() { None } else { Some(state.to_string()) },
        });
    }
    out
}

fn clean_name(raw: &str) -> String {
    let mut name = raw.trim().to_string();
    // 去掉 "·英文名"/"- English Name" 对照后缀与括号备注
    if let Some(pos) = name.find(|c: char| c == '·') {
        let tail = &name[pos + '·'.len_utf8()..];
        if tail.chars().all(|c| c.is_ascii() || c.is_whitespace() || "-–—()/".contains(c))
            && !tail.trim().is_empty()
        {
            name.truncate(pos);
        }
    }
    let re_split = |s: &String| -> String {
        // "CCTV-13 新闻（伴音）"这类保留，只压缩多余空白
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    name = re_split(&name);
    name.trim_matches(|c: char| "-–—,，".contains(c)).to_string()
}

fn genre_of(text: &str) -> Option<String> {
    let rules: [(&str, &[&str]); 9] = [
        ("交通", &["交通", "路况", "行车"]),
        ("新闻", &["新闻", "资讯", "时政"]),
        ("财经", &["财经", "经济", "金融", "第一财经"]),
        ("音乐", &["音乐", "music", "古典", "爵士", "摇滚", "流行", "歌曲"]),
        ("曲艺故事", &["相声", "评书", "戏曲", "故事", "小说", "广播剧", "人文"]),
        ("体育", &["体育", "赛事"]),
        ("农村", &["农村", "乡村", "农业", "致富"]),
        ("少儿", &["儿童", "少儿", "亲子", "校园"]),
        ("旅游", &["旅游", "文旅", "自驾"]),
    ];
    rules
        .iter()
        .find(|(_, keys)| keys.iter().any(|k| text.to_lowercase().contains(k)))
        .map(|(g, _)| (*g).to_string())
}
