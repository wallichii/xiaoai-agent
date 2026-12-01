//! 小爱音箱配置控制台：表单编辑 agent.yaml、推送并重启、管理设备闹钟。
//! 所有设备操作都通过 SSH 执行，容器本身只保存配置副本。

mod alarms;
mod config_store;
mod firmware;
mod history;
mod models;
mod radio_sync;
mod speaker;
mod speaker_settings;
mod speakers;
mod syslog;
mod validate;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use chrono::Utc;
use chrono_tz::Tz;
use serde::Deserialize;
use serde_json::{json, Value};
use serde_yaml::Value as Yaml;
use tokio::sync::Mutex;

use config_store::ConfigStore;
use firmware::FirmwareStore;
use history::{HistoryStore, SyncReport};
use speaker::Speaker;
use speaker_settings::SpeakerSettings;
use speakers::{LegacyPaths, SpeakerRegistry};

const INDEX_HTML: &str = include_str!("../static/index.html");
const APP_JS: &str = include_str!("../static/app.js");
const STYLES_CSS: &str = include_str!("../static/styles.css");

/// 自动同步的运行状态：每台音箱最近一次结果 + 全局的下次触发时间。
#[derive(Default)]
struct SyncBoard {
    reports: HashMap<String, SyncReport>,
    next_epoch: i64,
}

#[derive(Clone)]
pub struct AppState {
    /// 多台音箱的连接参数与当前选中设备。
    pub(crate) registry: Arc<SpeakerRegistry>,
    /// 镜像内自带的 agent.example.yaml，用来识别「仍是模板」。
    template: PathBuf,
    pub(crate) deploy_lock: Arc<Mutex<()>>,
    sync_board: Arc<Mutex<SyncBoard>>,
    /// 电台目录订阅同步的最近状态。
    pub(crate) radio_board: Arc<Mutex<radio_sync::RadioSyncBoard>>,
}

#[derive(Clone)]
struct AuthState {
    user: String,
    password: String,
}

struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn device(err: anyhow::Error) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, format!("{err:#}"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({ "error": self.message, "steps": [] })),
        )
            .into_response()
    }
}

type ApiResult = Result<Json<Value>, ApiError>;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,xiaoai_console=info".into()),
        )
        .init();

    let addr: SocketAddr = env_or("XIAOAI_CONSOLE_ADDR", "0.0.0.0:8848")
        .parse()
        .context("XIAOAI_CONSOLE_ADDR 不合法")?;

    let template = PathBuf::from(env_or("XIAOAI_CONSOLE_TEMPLATE", "/app/template.yaml"));
    // 旧的单机部署只有一组文件；首次启动时把它们归入第一台音箱。
    let legacy = LegacyPaths {
        settings: PathBuf::from(env_or(
            "XIAOAI_CONSOLE_SPEAKER_FILE",
            "/data/speaker.json",
        )),
        config: PathBuf::from(env_or("XIAOAI_CONSOLE_CONFIG", "/data/agent.yaml")),
        history: PathBuf::from(env_or("XIAOAI_CONSOLE_HISTORY", "/data/history.jsonl")),
        firmware: PathBuf::from(env_or(
            "XIAOAI_CONSOLE_FIRMWARE_DIR",
            "/data/firmware",
        )),
        backups: PathBuf::from(env_or("XIAOAI_CONSOLE_BACKUP_DIR", "/data/backups")),
    };
    let registry = Arc::new(SpeakerRegistry::new(
        PathBuf::from(env_or(
            "XIAOAI_CONSOLE_SPEAKERS_FILE",
            "/data/speakers.json",
        )),
        PathBuf::from(env_or("XIAOAI_CONSOLE_SPEAKERS_DIR", "/data/speakers")),
        legacy,
        SpeakerSettings::from_env(),
    ));
    let speaker_count = registry.snapshot().items.len();
    if speaker_count == 0 {
        tracing::warn!("未配置音箱地址，设备相关功能会返回错误（可在页面『设备连接』里添加）");
    } else {
        tracing::info!("已配置 {speaker_count} 台音箱");
    }

    let auth_password = env_or("CONSOLE_PASSWORD", "");
    if auth_password.is_empty() {
        tracing::warn!("CONSOLE_PASSWORD 为空，Web 页面未启用鉴权");
    }
    let auth = AuthState {
        user: env_or("CONSOLE_USER", "admin"),
        password: auth_password,
    };

    let state = AppState {
        registry,
        template,
        deploy_lock: Arc::new(Mutex::new(())),
        sync_board: Arc::new(Mutex::new(SyncBoard::default())),
        radio_board: Arc::new(Mutex::new(radio_sync::RadioSyncBoard::default())),
    };

    // 电台目录订阅：radio.subscription.enabled 时按周期刷新订阅频道并部署。
    radio_sync::spawn(state.clone());

    // 定时把所有音箱日志里的问答同步到 NAS，页面随时可以查询。
    {
        let sync_state = state.clone();
        tokio::spawn(async move {
            let interval = std::time::Duration::from_secs(history::SYNC_INTERVAL_SECS);
            let mut ticker = tokio::time::interval(interval);
            loop {
                ticker.tick().await;
                let next_epoch = (chrono::Local::now() + interval).timestamp();
                {
                    let mut board = sync_state.sync_board.lock().await;
                    board.next_epoch = next_epoch;
                }
                for settings in sync_state.registry.snapshot().items {
                    if settings.host.trim().is_empty() {
                        continue;
                    }
                    let result = sync_history_for(&sync_state, &settings).await;
                    let report = match &result {
                        Ok((added, total)) => SyncReport::ok(*added, *total, next_epoch),
                        Err(err) => SyncReport::failed(format!("{err:#}"), next_epoch),
                    };
                    sync_state
                        .sync_board
                        .lock()
                        .await
                        .reports
                        .insert(settings.id.clone(), report);
                    match result {
                        Ok((added, total)) if added > 0 => tracing::info!(
                            speaker = %settings.name,
                            "同步问答历史：新增 {added} 条，共 {total} 条"
                        ),
                        Ok(_) => {}
                        // 同步失败现在能直接在页面看到，这里也保留一条 warn 方便排查。
                        Err(err) => tracing::warn!(
                            speaker = %settings.name,
                            "同步问答历史失败: {err:#}"
                        ),
                    }
                }
            }
        });
    }

    let public = Router::new()
        .route("/", get(index))
        .route("/app.js", get(app_js))
        .route("/styles.css", get(styles_css))
        .route("/healthz", get(|| async { "ok" }));

    let api = Router::new()
        .route("/api/status", get(api_status))
        .route("/api/speaker", get(get_speaker).put(put_speaker))
        .route("/api/speakers", get(list_speakers).post(create_speaker))
        .route(
            "/api/speakers/{id}",
            put(update_speaker).delete(delete_speaker),
        )
        .route("/api/speakers/{id}/activate", post(activate_speaker))
        .route("/api/firmware", get(get_firmware).post(upload_firmware))
        .route("/api/history", get(get_history))
        .route("/api/history/sync", post(sync_history_api))
        .route("/api/models", post(models::list_models))
        .route("/api/radio/sync", get(radio_sync::get_status).post(radio_sync::trigger_now))
        .route("/api/config", get(get_config).put(put_config))
        .route("/api/config/import", post(import_config))
        .route("/api/config/clone", post(clone_config))
        .route("/api/deploy", post(redeploy))
        .route("/api/alarms", get(list_alarms).post(create_alarm))
        .route("/api/alarms/action", post(alarm_action))
        .route("/api/alarms/{kind}/{id}", delete(delete_alarm))
        .route("/api/countdowns", post(create_countdown))
        .route("/api/syslog/sources", get(syslog_sources))
        .route("/api/syslog", get(syslog_read))
        // 固件镜像走 multipart，默认 2MB 限制不够。
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .route_layer(middleware::from_fn_with_state(auth, basic_auth))
        .with_state(state);

    let app = Router::new()
        .merge(public)
        .merge(api)
        .fallback(|| async { (StatusCode::NOT_FOUND, "not found") });

    tracing::info!("xiaoai-console listening on {addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

async fn basic_auth(State(auth): State<AuthState>, req: Request<Body>, next: Next) -> Response {
    if auth.password.is_empty() {
        return next.run(req).await;
    }
    let credentials = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Basic "))
        .and_then(|encoded| STANDARD.decode(encoded).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok());
    if let Some(credentials) = credentials {
        if let Some((user, password)) = credentials.split_once(':') {
            if user == auth.user && password == auth.password {
                return next.run(req).await;
            }
        }
    }
    let mut response = (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"xiaoai-console\""),
    );
    response
}

async fn index() -> Response {
    // 前端资源都嵌在二进制里，换镜像时 URL 不变；禁止缓存避免浏览器继续用旧样式。
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(INDEX_HTML),
    )
        .into_response()
}

async fn app_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        APP_JS,
    )
        .into_response()
}

async fn styles_css() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        STYLES_CSS,
    )
        .into_response()
}

fn read_timezone(store: &ConfigStore) -> Tz {
    std::fs::read_to_string(store.path())
        .ok()
        .and_then(|text| serde_yaml::from_str::<Yaml>(&text).ok())
        .and_then(|yaml| serde_json::to_value(yaml).ok())
        .and_then(|json| {
            json.get("agent")
                .and_then(|agent| agent.get("timezone"))
                .and_then(Value::as_str)
                .map(|tz| tz.trim().to_string())
        })
        .and_then(|tz| tz.parse::<Tz>().ok())
        .unwrap_or_else(|| "Asia/Shanghai".parse().unwrap())
}

fn config_timezone(state: &AppState) -> Tz {
    let settings = state.registry.active().unwrap_or_else(SpeakerSettings::blank);
    read_timezone(&store_for(state, &settings.id))
}

pub(crate) fn store_for(state: &AppState, id: &str) -> ConfigStore {
    let paths = state.registry.paths(id);
    ConfigStore::new(paths.config, state.template.clone(), paths.backups)
}

fn history_for(state: &AppState, id: &str) -> HistoryStore {
    HistoryStore::new(state.registry.paths(id).history)
}

fn firmware_for(state: &AppState, id: &str) -> FirmwareStore {
    FirmwareStore::new(state.registry.paths(id).firmware)
}

/// 取当前选中音箱的连接参数。
async fn current_speaker(state: &AppState) -> Speaker {
    state
        .registry
        .active()
        .unwrap_or_else(SpeakerSettings::blank)
        .to_speaker()
}

async fn get_speaker(State(state): State<AppState>) -> Json<Value> {
    let settings = state.registry.active().unwrap_or_else(SpeakerSettings::blank);
    Json(json!({ "settings": settings }))
}

async fn list_speakers(State(state): State<AppState>) -> Json<Value> {
    let snapshot = state.registry.snapshot();
    Json(json!({ "active": snapshot.active, "items": snapshot.items }))
}

/// 把页面提交的字段合并进设置。只覆盖请求里出现的键。
fn merge_settings(settings: &mut SpeakerSettings, patch: &Value) -> Result<(), ApiError> {
    let text = |key: &str, slot: &mut String, label: &str| -> Result<(), ApiError> {
        if let Some(value) = patch.get(key) {
            let value = value.as_str().ok_or_else(|| {
                ApiError::new(StatusCode::BAD_REQUEST, format!("{label} 必须是字符串"))
            })?;
            *slot = value.trim().to_string();
        }
        Ok(())
    };
    text("name", &mut settings.name, "设备名称")?;
    text("host", &mut settings.host, "音箱地址")?;
    text("user", &mut settings.user, "用户名")?;
    text("password", &mut settings.password, "SSH 口令")?;
    text("config_path", &mut settings.config_path, "配置路径")?;
    text("launcher", &mut settings.launcher, "启动脚本路径")?;
    text("image_path", &mut settings.image_path, "固件镜像路径")?;
    text("log_path", &mut settings.log_path, "日志路径")?;
    if let Some(value) = patch.get("port") {
        let port = value
            .as_u64()
            .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "端口必须是数字"))?;
        if !(1..=65535).contains(&port) {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "端口需在 1..65535"));
        }
        settings.port = port as u16;
    }
    if let Some(value) = patch.get("extra_args") {
        settings.extra_args = match value {
            Value::String(raw) => raw.split_whitespace().map(str::to_string).collect(),
            Value::Array(items) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            _ => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "额外参数必须是字符串或字符串数组",
                ))
            }
        };
    }
    Ok(())
}

fn validate_settings(settings: &SpeakerSettings) -> Result<(), ApiError> {
    if settings.host.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "音箱地址不能为空"));
    }
    if settings.user.is_empty()
        || settings.config_path.is_empty()
        || settings.launcher.is_empty()
        || settings.image_path.is_empty()
        || settings.log_path.is_empty()
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "用户名、配置路径、启动脚本、镜像路径与日志路径不能为空",
        ));
    }
    Ok(())
}

fn save_settings(state: &AppState, settings: SpeakerSettings) -> Result<SpeakerSettings, ApiError> {
    state.registry.upsert(settings).map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("保存连接参数失败: {err:#}"),
        )
    })
}

/// 保存当前选中音箱的连接参数。
async fn put_speaker(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult {
    let _guard = state.deploy_lock.lock().await;
    let mut settings = state.registry.active().unwrap_or_else(SpeakerSettings::blank);
    let patch = body.get("settings").unwrap_or(&body);
    merge_settings(&mut settings, patch)?;
    validate_settings(&settings)?;
    let settings = save_settings(&state, settings)?;
    Ok(Json(json!({ "ok": true, "settings": settings })))
}

/// 新增一台音箱。
async fn create_speaker(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult {
    let _guard = state.deploy_lock.lock().await;
    let mut settings = SpeakerSettings::blank();
    let patch = body.get("settings").unwrap_or(&body);
    merge_settings(&mut settings, patch)?;
    validate_settings(&settings)?;
    let settings = save_settings(&state, settings)?;
    Ok(Json(json!({ "ok": true, "settings": settings })))
}

/// 更新指定音箱（不只是当前选中的那台）。
async fn update_speaker(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    let _guard = state.deploy_lock.lock().await;
    let mut settings = state
        .registry
        .snapshot()
        .items
        .into_iter()
        .find(|item| item.id == id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "没有这台音箱"))?;
    let patch = body.get("settings").unwrap_or(&body);
    merge_settings(&mut settings, patch)?;
    validate_settings(&settings)?;
    let settings = save_settings(&state, settings)?;
    Ok(Json(json!({ "ok": true, "settings": settings })))
}

async fn activate_speaker(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult {
    let _guard = state.deploy_lock.lock().await;
    state.registry.set_active(&id).map_err(|err| {
        ApiError::new(StatusCode::NOT_FOUND, format!("切换音箱失败: {err:#}"))
    })?;
    Ok(Json(json!({ "ok": true, "active": id })))
}

async fn delete_speaker(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult {
    let _guard = state.deploy_lock.lock().await;
    state.registry.remove(&id).map_err(|err| {
        ApiError::new(StatusCode::NOT_FOUND, format!("删除音箱失败: {err:#}"))
    })?;
    let snapshot = state.registry.snapshot();
    Ok(Json(json!({ "ok": true, "active": snapshot.active, "items": snapshot.items })))
}

async fn get_firmware(State(state): State<AppState>) -> Json<Value> {
    let settings = state.registry.active().unwrap_or_else(SpeakerSettings::blank);
    let firmware = firmware_for(&state, &settings.id);
    Json(json!({
        "current": firmware.info(),
        "previous": firmware.previous_info(),
        "signed": firmware.current_sig().is_some(),
        "image_path": settings.image_path,
        "host": settings.host,
        "dir": firmware.dir().display().to_string(),
    }))
}

/// 上传 xiaoai-agent.gz：存到 NAS → 推到音箱 → 重启 → 确认；失败自动回滚上一版。
async fn upload_firmware(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> ApiResult {
    let _guard = state.deploy_lock.lock().await;
    let settings = state.registry.active().unwrap_or_else(SpeakerSettings::blank);
    let firmware = firmware_for(&state, &settings.id);
    let mut bytes: Option<Vec<u8>> = None;
    let mut name = String::from("xiaoai-agent.gz");
    while let Some(field) = multipart.next_field().await.map_err(|err| {
        ApiError::new(StatusCode::BAD_REQUEST, format!("解析上传内容失败: {err}"))
    })? {
        let field_name = field.name().unwrap_or_default().to_string();
        if field_name != "file" {
            continue;
        }
        if let Some(file_name) = field.file_name().filter(|value| !value.trim().is_empty()) {
            name = sanitize_file_name(file_name);
        }
        let data = field
            .bytes()
            .await
            .map_err(|err| ApiError::new(StatusCode::BAD_REQUEST, format!("读取上传文件失败: {err}")))?;
        bytes = Some(data.to_vec());
    }
    let bytes = bytes
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "请求里没有 file 字段"))?;
    firmware::validate_gzip(&bytes)
        .map_err(|err| ApiError::new(StatusCode::BAD_REQUEST, err))?;
    if bytes.len() > 32 * 1024 * 1024 {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "固件超过 32MB，请确认上传的是 xiaoai-agent.gz",
        ));
    }

    let mut steps = Vec::new();
    let info = firmware.stage(&name, &bytes).map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("保存固件到 NAS 失败: {err:#}"),
        )
    })?;
    push_step(
        &mut steps,
        "保存到 NAS",
        true,
        format!(
            "{}（{:.1} MB）",
            info.name,
            info.size as f64 / 1_048_576.0
        ),
    );

    // 用 NAS 卷里的私钥对镜像签名，签名与公钥稍后随镜像一起推给音箱，
    // 启动脚本会用旧二进制对新镜像验签。
    let (sig_b64, pub_b64) = match firmware.sign(&bytes) {
        Ok(pair) => pair,
        Err(err) => {
            push_step(&mut steps, "固件签名", false, format!("{err:#}"));
            return Ok(Json(json!({
                "ok": false,
                "defined": false,
                "steps": steps,
                "info": firmware.info(),
            })));
        }
    };
    if let Err(err) = firmware.write_current_sig(&sig_b64) {
        push_step(&mut steps, "固件签名", false, format!("{err:#}"));
        return Ok(Json(json!({
            "ok": false,
            "defined": false,
            "steps": steps,
            "info": firmware.info(),
        })));
    }
    push_step(
        &mut steps,
        "固件签名",
        true,
        format!("Ed25519 公钥 {}", short_pubkey(&pub_b64)),
    );

    let speaker = current_speaker(&state).await;
    if speaker.host.trim().is_empty() {
        push_step(&mut steps, "推送设备", false, "未配置音箱地址，请先到『设备连接』填写");
        return Ok(Json(json!({
            "ok": false,
            "defined": false,
            "steps": steps,
            "info": firmware.info(),
        })));
    }

    // 推送前对设备做预检：连通、架构、/data 空间是否放得下这版镜像。
    let checks = speaker.preflight(bytes.len() as u64).await;
    push_checks(&mut steps, &checks);
    if !checks.first().map(|check| check.ok).unwrap_or(false) {
        push_step(&mut steps, "部署预检", false, "音箱不可达，已中止固件推送");
        return Ok(Json(json!({
            "ok": false,
            "defined": false,
            "steps": steps,
            "info": firmware.info(),
        })));
    }

    if let Err(err) = speaker.write_bytes(&speaker.image_path, &bytes).await {
        push_step(&mut steps, "推送设备", false, format!("{err:#}"));
        let rolled_back = rollback_firmware(&firmware, &speaker, &mut steps).await;
        return Ok(Json(json!({
            "ok": false,
            "defined": false,
            "rolled_back": rolled_back,
            "steps": steps,
            "info": firmware.info(),
        })));
    }
    push_step(
        &mut steps,
        "推送设备",
        true,
        format!("已写入 {}", speaker.image_path),
    );

    // 推送签名与公钥到镜像同目录，启动脚本据此验签新镜像。
    let (sig_path, pub_path) = signature_paths(&speaker.image_path);
    let push_sig = async {
        speaker.write_bytes(&sig_path, sig_b64.trim().as_bytes()).await?;
        speaker.write_bytes(&pub_path, pub_b64.trim().as_bytes()).await?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    match &push_sig {
        Ok(()) => push_step(
            &mut steps,
            "推送签名",
            true,
            format!("{sig_path} + {pub_path}"),
        ),
        Err(err) => push_step(&mut steps, "推送签名", false, format!("{err:#}")),
    }
    if push_sig.is_err() {
        let rolled_back = rollback_firmware(&firmware, &speaker, &mut steps).await;
        return Ok(Json(json!({
            "ok": false,
            "defined": false,
            "rolled_back": rolled_back,
            "steps": steps,
            "info": firmware.info(),
        })));
    }

    let restart = speaker.restart_agent().await;
    let (restart_ok, restart_detail) = match &restart {
        Ok(out) if out.code == 0 => (true, last_line(&out.stdout)),
        Ok(out) => (false, format!("退出码 {}：{}", out.code, last_line(&out.stderr))),
        Err(err) => (false, format!("{err:#}")),
    };
    push_step(&mut steps, "重启 agent", restart_ok, restart_detail);
    if !restart_ok {
        let rolled_back = rollback_firmware(&firmware, &speaker, &mut steps).await;
        return Ok(Json(json!({
            "ok": false,
            "defined": false,
            "rolled_back": rolled_back,
            "steps": steps,
            "info": firmware.info(),
        })));
    }

    let status = speaker.agent_status().await;
    let running = status.map(|out| out.code == 0).unwrap_or(false);
    push_step(
        &mut steps,
        "确认状态",
        running,
        if running {
            "agent 已运行".to_string()
        } else {
            "启动脚本报告 agent 未运行".to_string()
        },
    );
    if !running {
        let rolled_back = rollback_firmware(&firmware, &speaker, &mut steps).await;
        return Ok(Json(json!({
            "ok": false,
            "defined": false,
            "rolled_back": rolled_back,
            "steps": steps,
            "info": firmware.info(),
        })));
    }

    Ok(Json(json!({
        "ok": true,
        "defined": true,
        "steps": steps,
        "info": firmware.info(),
    })))
}

/// 固件回滚：把 NAS 上的上一版重新推到音箱并重启。
async fn rollback_firmware(
    firmware: &FirmwareStore,
    speaker: &Speaker,
    steps: &mut Vec<Value>,
) -> bool {
    let Some(previous) = firmware.previous_bytes() else {
        push_step(steps, "自动回滚", false, "没有可用的上一版固件");
        return false;
    };
    if let Err(err) = speaker.write_bytes(&speaker.image_path, &previous).await {
        push_step(steps, "自动回滚", false, format!("回滚推送失败: {err:#}"));
        return false;
    }
    // 上一版镜像配套的签名也一并回推，避免启动脚本用新 .sig 验旧镜像而失败。
    if let Some(prev_sig) = firmware.previous_sig() {
        let (sig_path, _) = signature_paths(&speaker.image_path);
        let _ = speaker.write_bytes(&sig_path, prev_sig.trim().as_bytes()).await;
    }
    let restored = speaker.restart_agent().await;
    let ok = restored.as_ref().map(|out| out.code == 0).unwrap_or(false);
    if ok {
        let _ = firmware.restore_previous();
    }
    push_step(
        steps,
        "自动回滚",
        ok,
        if ok {
            "已恢复上一版固件并重启".to_string()
        } else {
            format!(
                "{:#}",
                restored
                    .err()
                    .unwrap_or_else(|| anyhow::anyhow!("重启失败"))
            )
        },
    );
    ok
}

/// 从镜像路径推出签名与公钥路径，二者与镜像同目录（即 /data/open-xiaoai）。
fn signature_paths(image_path: &str) -> (String, String) {
    let path = image_path.trim();
    let dir = path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("/data/open-xiaoai");
    (
        format!("{dir}/xiaoai-agent.sig"),
        format!("{dir}/release.pub"),
    )
}

/// 公钥展示用短指纹，避免把完整 base64 塞进部署步骤。
fn short_pubkey(pub_b64: &str) -> String {
    let trimmed = pub_b64.trim();
    if trimmed.len() <= 12 {
        return trimmed.to_string();
    }
    format!("{}…{}", &trimmed[..6], &trimmed[trimmed.len() - 6..])
}

fn sanitize_file_name(raw: &str) -> String {
    let name = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    if name.is_empty() {
        "xiaoai-agent.gz".to_string()
    } else {
        name.to_string()
    }
}

#[derive(Deserialize)]
struct HistoryQuery {
    #[serde(default)]
    q: String,
    from: Option<i64>,
    to: Option<i64>,
    page: Option<usize>,
    page_size: Option<usize>,
}

async fn get_history(
    State(state): State<AppState>,
    Query(params): Query<HistoryQuery>,
) -> ApiResult {
    let page_size = params.page_size.unwrap_or(20).clamp(1, 100);
    let settings = state.registry.active().unwrap_or_else(SpeakerSettings::blank);
    let history = history_for(&state, &settings.id);
    // 先查一次总数，页码越界时再夹回最后一页，避免前端停在空白页。
    let (_, total) = history
        .query(&params.q, params.from, params.to, 0, 0)
        .map_err(|err| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取问答历史失败: {err:#}"),
            )
        })?;
    let pages = total.div_ceil(page_size).max(1);
    let page = params.page.unwrap_or(1).clamp(1, pages);
    let (items, _) = history
        .query(&params.q, params.from, params.to, (page - 1) * page_size, page_size)
        .map_err(|err| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取问答历史失败: {err:#}"),
            )
        })?;
    let (report, next_epoch) = {
        let board = state.sync_board.lock().await;
        (
            board.reports.get(&settings.id).cloned(),
            board.next_epoch,
        )
    };
    Ok(Json(json!({
        "items": items,
        "total": total,
        "page": page,
        "page_size": page_size,
        "pages": pages,
        "store": history.path().display().to_string(),
        "sync": report,
        "next_epoch": next_epoch,
        "interval_s": history::SYNC_INTERVAL_SECS,
    })))
}

async fn sync_history_api(State(state): State<AppState>) -> ApiResult {
    let settings = state.registry.active().unwrap_or_else(SpeakerSettings::blank);
    if settings.host.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "未配置音箱地址，请先在『设备连接』里填写",
        ));
    }
    let next_epoch = state.sync_board.lock().await.next_epoch;
    let result = sync_history_for(&state, &settings).await;
    let report = match &result {
        Ok((added, total)) => SyncReport::ok(*added, *total, next_epoch),
        Err(err) => SyncReport::failed(format!("{err:#}"), next_epoch),
    };
    state
        .sync_board
        .lock()
        .await
        .reports
        .insert(settings.id.clone(), report);
    let (added, total) = result.map_err(ApiError::device)?;
    Ok(Json(json!({ "ok": true, "added": added, "total": total })))
}

async fn sync_history_for(
    state: &AppState,
    settings: &SpeakerSettings,
) -> anyhow::Result<(usize, usize)> {
    let speaker = settings.to_speaker();
    let log = speaker.fetch_log_tail(4 * 1024 * 1024).await?;
    let turns = history::parse_log(&log);
    history_for(state, &settings.id).sync(turns)
}

async fn api_status(State(state): State<AppState>) -> Json<Value> {
    let speaker = current_speaker(&state).await;
    let host = speaker.host.clone();
    if host.trim().is_empty() {
        return Json(json!({
            "reachable": false,
            "agent_running": false,
            "message": "未配置音箱地址，请在『设备连接』里填写",
        }));
    }
    match speaker.agent_status().await {
        Ok(out) => Json(json!({
            "reachable": true,
            "agent_running": out.code == 0,
            "message": out.stdout.trim(),
        })),
        Err(err) => Json(json!({
            "reachable": false,
            "agent_running": false,
            "message": format!("{err:#}"),
        })),
    }
}

async fn get_config(State(state): State<AppState>) -> ApiResult {
    let settings = state.registry.active().unwrap_or_else(SpeakerSettings::blank);
    let store = store_for(&state, &settings.id);
    let speaker = settings.to_speaker();
    let existed = store.exists();
    // 首次打开且 NAS 上还没有主副本时，优先用音箱现有配置初始化；
    // 设备不可达或内容不合法再退回镜像内的模板。
    if !existed {
        import_from_speaker(&store, &speaker).await;
    }
    let yaml_text = store.read().map_err(|err| ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("读取配置失败: {err:#}"),
    ))?;
    let template = store.template_text();
    // 内容还是模板说明从未导入过设备配置，前端据此提示「首次运行」。
    let source = if yaml_text.trim() == template.trim() {
        "template"
    } else if !existed {
        "speaker"
    } else {
        "nas"
    };
    let parsed: Yaml = serde_yaml::from_str(&yaml_text).unwrap_or(Yaml::Null);
    let values = serde_json::to_value(&parsed).unwrap_or(Value::Null);
    Ok(Json(json!({
        "yaml": yaml_text,
        "values": values,
        "source": source,
        "path": store.path().display().to_string(),
        "backups": store.backup_count(),
        "speaker": {
            "id": settings.id,
            "name": settings.name,
            "host": speaker.host,
            "config_path": speaker.config_path,
        },
    })))
}

/// 从音箱拉取配置并覆盖 NAS 主副本（旧副本自动备份）。
async fn import_config(State(state): State<AppState>) -> ApiResult {
    let _guard = state.deploy_lock.lock().await;
    let settings = state.registry.active().unwrap_or_else(SpeakerSettings::blank);
    let store = store_for(&state, &settings.id);
    let speaker = settings.to_speaker();
    if speaker.host.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "未配置音箱地址，请先在『设备连接』里填写",
        ));
    }
    let text = speaker
        .fetch_config()
        .await
        .map_err(|err| ApiError::new(StatusCode::BAD_GATEWAY, format!("从音箱读取配置失败: {err:#}")))?;
    ensure_yaml_mapping(&text)
        .map_err(|err| ApiError::new(StatusCode::BAD_GATEWAY, format!("音箱上的配置无法使用: {err}")))?;
    store
        .save(&text)
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("写入 NAS 副本失败: {err:#}")))?;
    Ok(Json(json!({
        "ok": true,
        "path": store.path().display().to_string(),
        "backups": store.backup_count(),
    })))
}

/// 从另一台已配置好的音箱克隆 agent.yaml，写入当前音箱的 NAS 主副本。
/// 只落 NAS，不立即推送；用户随后点部署即可应用到当前设备。
async fn clone_config(State(state): State<AppState>, Json(body): Json<Value>) -> ApiResult {
    let _guard = state.deploy_lock.lock().await;
    let active = state.registry.active().unwrap_or_else(SpeakerSettings::blank);
    let from = body.get("from").and_then(Value::as_str).unwrap_or("").trim();
    if from.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "请选择要克隆的音箱"));
    }
    if from == active.id {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "不能从当前音箱自身克隆"));
    }
    let snapshot = state.registry.snapshot();
    let source = snapshot
        .items
        .iter()
        .find(|item| item.id == from)
        .cloned()
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "没有这台音箱"))?;
    let speaker = source.to_speaker();
    if speaker.host.trim().is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "源音箱未配置地址"));
    }
    let text = speaker.fetch_config().await.map_err(|err| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("从 {} 读取配置失败: {err:#}", source.name),
        )
    })?;
    ensure_yaml_mapping(&text).map_err(|err| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("{} 上的配置无法使用: {err}", source.name),
        )
    })?;
    let store = store_for(&state, &active.id);
    store.save(&text).map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("写入 NAS 副本失败: {err:#}"),
        )
    })?;
    Ok(Json(json!({
        "ok": true,
        "from": source.name,
        "path": store.path().display().to_string(),
        "backups": store.backup_count(),
    })))
}

/// 音箱配置作为主副本的前置条件：必须是 YAML 映射，避免把空文件或半截内容固化下来。
fn ensure_yaml_mapping(text: &str) -> Result<(), String> {
    match serde_yaml::from_str::<Yaml>(text) {
        Ok(Yaml::Mapping(_)) => Ok(()),
        Ok(_) => Err("顶层不是映射".into()),
        Err(err) => Err(err.to_string()),
    }
}

async fn import_from_speaker(store: &ConfigStore, speaker: &Speaker) {
    if speaker.host.trim().is_empty() {
        return;
    }
    match speaker.fetch_config().await {
        Ok(text) => {
            if let Err(reason) = ensure_yaml_mapping(&text) {
                tracing::warn!("音箱配置不可用（{reason}），改用模板");
                return;
            }
            match store.save(&text) {
                Ok(_) => tracing::info!("已从音箱导入 {}", speaker.config_path),
                Err(err) => tracing::warn!("写入 NAS 副本失败，改用模板: {err:#}"),
            }
        }
        Err(err) => tracing::warn!("读取音箱配置失败，改用模板: {err:#}"),
    }
}

fn push_step(steps: &mut Vec<Value>, name: &str, ok: bool, detail: impl Into<String>) {
    steps.push(json!({ "name": name, "ok": ok, "detail": detail.into() }));
}

/// 把预检/健康检查的检查项批量转成部署步骤。
fn push_checks(steps: &mut Vec<Value>, checks: &[speaker::Check]) {
    for check in checks {
        push_step(steps, &check.name, check.ok, check.detail.clone());
    }
}

async fn put_config(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let _guard = state.deploy_lock.lock().await;
    let settings = state.registry.active().unwrap_or_else(SpeakerSettings::blank);
    let store = store_for(&state, &settings.id);
    let mut steps = Vec::new();

    let patch = body.get("values").cloned().unwrap_or(Value::Null);
    if !patch.is_object() {
        push_step(&mut steps, "校验", false, "请求缺少 values 对象");
        return Json(json!({ "ok": false, "steps": steps }));
    }

    let previous = match store.read() {
        Ok(text) => text,
        Err(err) => {
            push_step(&mut steps, "读取配置", false, format!("{err:#}"));
            return Json(json!({ "ok": false, "steps": steps }));
        }
    };

    let mut config: Yaml = match serde_yaml::from_str(&previous) {
        Ok(value) => value,
        Err(err) => {
            push_step(&mut steps, "校验", false, format!("现有 YAML 无法解析: {err}"));
            return Json(json!({ "ok": false, "steps": steps }));
        }
    };
    if let Err(err) = validate::merge(&mut config, &patch) {
        push_step(&mut steps, "校验", false, format!("{err:#}"));
        return Json(json!({ "ok": false, "steps": steps }));
    }
    if let Err(err) = validate::validate(&config) {
        push_step(&mut steps, "校验", false, format!("{err:#}"));
        return Json(json!({ "ok": false, "steps": steps }));
    }
    let new_yaml = match serde_yaml::to_string(&config) {
        Ok(text) => text,
        Err(err) => {
            push_step(&mut steps, "校验", false, format!("生成 YAML 失败: {err}"));
            return Json(json!({ "ok": false, "steps": steps }));
        }
    };
    push_step(&mut steps, "校验", true, "YAML 结构与枚举检查通过");

    let backup = match store.save(&new_yaml) {
        Ok(backup) => backup,
        Err(err) => {
            push_step(&mut steps, "写入 NAS", false, format!("{err:#}"));
            return Json(json!({ "ok": false, "steps": steps }));
        }
    };
    push_step(
        &mut steps,
        "写入 NAS",
        true,
        backup
            .map(|path| format!("已备份到 {}", path.display()))
            .unwrap_or_else(|| "已保存".to_string()),
    );

    let speaker = settings.to_speaker();
    let result = deploy(&store, &speaker, &new_yaml, &previous, &mut steps).await;
    Json(json!({
        "ok": result.ok,
        "steps": steps,
        "rolled_back": result.rolled_back,
    }))
}

async fn redeploy(State(state): State<AppState>) -> ApiResult {
    let _guard = state.deploy_lock.lock().await;
    let settings = state.registry.active().unwrap_or_else(SpeakerSettings::blank);
    let store = store_for(&state, &settings.id);
    let speaker = settings.to_speaker();
    if speaker.host.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "未配置音箱地址，请先在『设备连接』里填写",
        ));
    }
    let yaml_text = store
        .read()
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{err:#}")))?;
    let mut steps = Vec::new();
    let result = deploy(&store, &speaker, &yaml_text, &yaml_text, &mut steps).await;
    Ok(Json(json!({
        "ok": result.ok,
        "steps": steps,
        "rolled_back": result.rolled_back,
    })))
}

#[derive(Default)]
pub(crate) struct DeployOutcome {
    pub ok: bool,
    pub rolled_back: bool,
}

/// 部署前把音箱上正在运行的配置存一份到 NAS 备份目录，覆盖前留好退路。
/// 读取失败不阻断部署：设备配置坏掉时，页面部署正是修复手段。
async fn backup_device_config(store: &ConfigStore, speaker: &Speaker, steps: &mut Vec<Value>) {
    match speaker.fetch_config().await {
        Ok(text) => match store.backup_snapshot("speaker", &text) {
            Ok(path) => push_step(
                steps,
                "备份设备配置",
                true,
                format!("已备份到 {}", path.display()),
            ),
            Err(err) => push_step(steps, "备份设备配置", false, format!("{err:#}")),
        },
        Err(err) => push_step(
            steps,
            "备份设备配置",
            false,
            format!("读取音箱配置失败: {err:#}"),
        ),
    }
}

/// 推送 → 重启 → 确认进程存活；失败则回滚到 previous 再重启一次。
pub(crate) async fn deploy(
    store: &ConfigStore,
    speaker: &Speaker,
    new_yaml: &str,
    previous: &str,
    steps: &mut Vec<Value>,
) -> DeployOutcome {
    let mut outcome = DeployOutcome::default();
    if speaker.host.trim().is_empty() {
        push_step(steps, "推送设备", false, "未配置音箱地址");
        return outcome;
    }
    // 部署预检：SSH 不可达直接中止；其余告警照常部署（设备配置坏掉时正是修复时机）。
    let checks = speaker.preflight(0).await;
    push_checks(steps, &checks);
    let reachable = checks.first().map(|check| check.ok).unwrap_or(false);
    if !reachable {
        push_step(steps, "部署预检", false, "音箱不可达，已中止部署");
        return outcome;
    }
    backup_device_config(store, speaker, steps).await;
    if let Err(err) = speaker.push_config(new_yaml).await {
        push_step(steps, "推送设备", false, format!("{err:#}"));
        return outcome;
    }
    push_step(
        steps,
        "推送设备",
        true,
        format!("已写入 {}", speaker.config_path),
    );

    let restart = speaker.restart_agent().await;
    let (restart_ok, restart_detail) = match &restart {
        Ok(out) if out.code == 0 => (true, last_line(&out.stdout)),
        Ok(out) => (
            false,
            format!("退出码 {}：{}", out.code, last_line(&out.stderr)),
        ),
        Err(err) => (false, format!("{err:#}")),
    };
    push_step(steps, "重启 agent", restart_ok, restart_detail);
    if !restart_ok {
        rollback(store, speaker, previous, steps).await;
        outcome.rolled_back = true;
        return outcome;
    }

    let status = speaker.agent_status().await;
    let running = status.map(|out| out.code == 0).unwrap_or(false);
    push_step(
        steps,
        "确认状态",
        running,
        if running {
            "agent 已运行".to_string()
        } else {
            "启动脚本报告 agent 未运行".to_string()
        },
    );
    if !running {
        rollback(store, speaker, previous, steps).await;
        outcome.rolled_back = true;
        return outcome;
    }
    // 进程已起来，再做一轮健康检查：原生前端、语音 socket、TTS 与日志心跳。
    let health = speaker.health_check().await;
    push_checks(steps, &health);
    outcome.ok = true;
    outcome
}

async fn rollback(
    store: &ConfigStore,
    speaker: &Speaker,
    previous: &str,
    steps: &mut Vec<Value>,
) {
    if previous.trim().is_empty() {
        push_step(steps, "自动回滚", false, "没有可用的上一版配置");
        return;
    }
    if let Err(err) = store.restore(previous) {
        push_step(steps, "自动回滚", false, format!("恢复 NAS 副本失败: {err:#}"));
        return;
    }
    if let Err(err) = speaker.push_config(previous).await {
        push_step(steps, "自动回滚", false, format!("回滚推送失败: {err:#}"));
        return;
    }
    let restored = speaker.restart_agent().await;
    let ok = restored.as_ref().map(|out| out.code == 0).unwrap_or(false);
    push_step(
        steps,
        "自动回滚",
        ok,
        if ok {
            "已恢复上一版配置并重启".to_string()
        } else {
            format!("{:#}", restored.err().unwrap_or_else(|| anyhow::anyhow!("重启失败")))
        },
    );
}

fn last_line(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .last()
        .unwrap_or("")
        .to_string()
}

async fn list_alarms(State(state): State<AppState>) -> ApiResult {
    let speaker = current_speaker(&state).await;
    if speaker.host.trim().is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "未配置音箱地址"));
    }
    let tz = config_timezone(&state);
    let (raw_alarms, raw_timers) = speaker.query_alarms().await.map_err(ApiError::device)?;
    let now = Utc::now().timestamp();
    Ok(Json(json!({
        "timezone": tz.name(),
        "alarms": raw_alarms.iter().map(|item| alarms::format_alarm(item, &tz)).collect::<Vec<_>>(),
        "timers": raw_timers.iter().map(|item| alarms::format_timer(item, &tz, now)).collect::<Vec<_>>(),
        "now": now,
    })))
}

async fn create_alarm(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult {
    create_scheduled(&state, &body).await
}

async fn create_countdown(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult {
    let seconds = body
        .get("seconds")
        .and_then(Value::as_i64)
        .filter(|value| (1..=86400).contains(value))
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "seconds 需在 1..86400"))?;
    let label = body
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or("倒计时")
        .trim()
        .to_string();
    let volume = volume_of(&body);
    let timestamp = Utc::now().timestamp() + seconds;
    let payload = alarms::payload("timer", timestamp, 0, &label, volume);
    current_speaker(&state)
        .await
        .create_alarm(&payload)
        .await
        .map_err(ApiError::device)?;
    Ok(Json(json!({ "ok": true })))
}

/// 固件日志的可选来源：固定路径 + 固件与本项目各自的轮转归档。
async fn syslog_sources(State(state): State<AppState>) -> ApiResult {
    let speaker = current_speaker(&state).await;
    if speaker.host.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "未配置音箱地址，请先在『设备连接』里填写",
        ));
    }
    let archives = syslog::archives(&speaker).await.map_err(ApiError::device)?;
    Ok(Json(json!({ "sources": syslog::sources(), "rotated": archives })))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SyslogQuery {
    path: String,
    q: String,
    lines: Option<usize>,
}

/// 读取（并按需过滤）远端日志尾部，返回纯文本供页面展示与导出。
async fn syslog_read(
    State(state): State<AppState>,
    Query(params): Query<SyslogQuery>,
) -> ApiResult {
    let speaker = current_speaker(&state).await;
    if speaker.host.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "未配置音箱地址，请先在『设备连接』里填写",
        ));
    }
    if let Err(err) = syslog::check_path(&params.path) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, err.to_string()));
    }
    let lines = params.lines.unwrap_or(500).clamp(1, 20000);
    let text = syslog::read(&speaker, &params.path, &params.q, lines, 2 * 1024 * 1024)
        .await
        .map_err(ApiError::device)?;
    Ok(Json(json!({
        "path": params.path,
        "text": text,
        "bytes": text.len(),
        "lines": text.lines().count(),
    })))
}

async fn create_scheduled(state: &AppState, body: &Value) -> ApiResult {
    let tz = config_timezone(state);
    let now = Utc::now().with_timezone(&tz);
    let repeat = body
        .get("repeat")
        .and_then(Value::as_str)
        .unwrap_or("once")
        .trim();
    let circle = alarms::circle_value(repeat)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "repeat 取值不合法"))?;
    let time = body
        .get("time")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "缺少 time"))?;
    let once = circle == 0;
    let timestamp = alarms::parse_time(time, &tz, &now, once)
        .map_err(|err| ApiError::new(StatusCode::BAD_REQUEST, err))?;
    let label = body
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let volume = volume_of(body);
    let payload = alarms::payload("alarm", timestamp, circle, &label, volume);
    current_speaker(state)
        .await
        .create_alarm(&payload)
        .await
        .map_err(ApiError::device)?;
    Ok(Json(json!({ "ok": true, "timestamp": timestamp })))
}

fn volume_of(body: &Value) -> u64 {
    body.get("volume")
        .and_then(Value::as_u64)
        .map(|value| value.min(100))
        .unwrap_or(50)
}

async fn alarm_action(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult {
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if !matches!(action.as_str(), "open" | "close" | "delete") {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "action 只能是 open / close / delete",
        ));
    }
    let id = body
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "缺少 id"))?
        .to_string();
    let kind = body
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("alarm")
        .to_string();
    if !matches!(kind.as_str(), "alarm" | "timer") {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "kind 只能是 alarm / timer"));
    }
    let speaker = current_speaker(&state).await;
    if action == "delete" {
        speaker
            .delete_alarm(&kind, &id)
            .await
            .map_err(ApiError::device)?;
    } else {
        speaker
            .set_alarm_enabled(&action, &kind, &id)
            .await
            .map_err(ApiError::device)?;
    }
    Ok(Json(json!({ "ok": true })))
}

async fn delete_alarm(
    State(state): State<AppState>,
    Path((kind, id)): Path<(String, String)>,
) -> ApiResult {
    if !matches!(kind.as_str(), "alarm" | "timer") {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "kind 只能是 alarm / timer"));
    }
    current_speaker(&state)
        .await
        .delete_alarm(&kind, &id)
        .await
        .map_err(ApiError::device)?;
    Ok(Json(json!({ "ok": true })))
}
