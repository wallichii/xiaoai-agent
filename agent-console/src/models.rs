//! 拉取大模型服务商支持的模型 ID，供页面「模型 ID」下拉选择。
//!
//! 只走 OpenAI 兼容的 `/models` 接口；千问、DeepSeek 等国内厂商都提供该路径。

use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::speaker::sh_quote;
use crate::{ApiError, ApiResult, AppState};

#[derive(Deserialize)]
pub struct ModelsRequest {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub protocol: String,
}

pub async fn list_models(
    State(state): State<AppState>,
    Json(body): Json<ModelsRequest>,
) -> ApiResult {
    if body.protocol == "anthropic" {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Anthropic 协议没有统一的模型列表接口，请手动填写模型 ID",
        ));
    }
    let base = if body.base_url.trim().is_empty() {
        preset_base_url(&body.provider)
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "请先填写 Base URL，或选择带预设的厂商",
                )
            })?
            .to_string()
    } else {
        body.base_url.trim().trim_end_matches('/').to_string()
    };
    let key = resolve_api_key(&state, &body.api_key)
        .await
        .map_err(|message| ApiError::new(StatusCode::BAD_REQUEST, message))?;

    let url = format!("{base}/models");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|err| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("初始化 HTTP 客户端失败: {err}"),
            )
        })?;
    let response = client
        .get(&url)
        .bearer_auth(&key)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|err| ApiError::new(StatusCode::BAD_GATEWAY, format!("请求 {url} 失败: {err}")))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail: String = text.chars().take(200).collect();
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("{url} 返回 {status}: {detail}"),
        ));
    }
    let value: Value = serde_json::from_str(&text).map_err(|err| {
        ApiError::new(StatusCode::BAD_GATEWAY, format!("返回内容不是 JSON: {err}"))
    })?;
    let models = extract_ids(&value);
    if models.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "接口没有返回可识别的模型列表",
        ));
    }
    Ok(Json(json!({ "base_url": base, "models": models })))
}

fn preset_base_url(provider: &str) -> Option<&'static str> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "dashscope" | "qwen" | "tongyi" | "bailian" => {
            Some("https://dashscope.aliyuncs.com/compatible-mode/v1")
        }
        "deepseek" => Some("https://api.deepseek.com"),
        "moonshot" | "kimi" => Some("https://api.moonshot.cn/v1"),
        "zhipu" | "glm" | "bigmodel" => Some("https://open.bigmodel.cn/api/paas/v4"),
        "ark" | "volc" | "doubao" => Some("https://ark.cn-beijing.volces.com/api/v3"),
        "hunyuan" | "tencent" => Some("https://tokenhub.tencentmaas.com/v1"),
        "qianfan" | "baidu" => Some("https://qianfan.baidubce.com/v2"),
        "minimax" => Some("https://api.minimax.cn/v1"),
        _ => None,
    }
}

/// 解析密钥：请求里为空就回落到 NAS 上的配置；`${VAR}` 先查控制台环境，
/// 再回音箱的 env.sh 取（按约定真正的密钥只放在音箱上，不落盘到 agent.yaml）。
async fn resolve_api_key(state: &AppState, requested: &str) -> Result<String, String> {
    let raw = if requested.trim().is_empty() {
        stored_llm_key(state).unwrap_or_default()
    } else {
        requested.trim().to_string()
    };
    if raw.is_empty() {
        return Err("请先填写 API Key".into());
    }
    let Some(name) = env_name(&raw) else {
        return Ok(raw);
    };
    let from_console = resolve_secret(&raw);
    if !from_console.trim().is_empty() {
        return Ok(from_console);
    }
    if let Some(value) = key_from_speaker(state, name).await {
        return Ok(value);
    }
    Err(format!(
        "API Key 引用的是环境变量 ${{{name}}}，但控制台容器和音箱上都没取到；请在音箱 /data/open-xiaoai/env.sh 里设置，或直接填写密钥"
    ))
}

/// NAS 主副本里的 `llm.api_key`，用于前端没带上密钥时兜底。
fn stored_llm_key(state: &AppState) -> Option<String> {
    let settings = state.registry.active()?;
    let store = crate::store_for(state, &settings.id);
    let text = store.read().ok()?;
    let config: serde_yaml::Value = serde_yaml::from_str(&text).ok()?;
    config
        .get("llm")
        .and_then(|llm| llm.get("api_key"))
        .and_then(serde_yaml::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// 从音箱的 env.sh 里取环境变量。音箱离线或没有该变量时返回 None。
async fn key_from_speaker(state: &AppState, name: &str) -> Option<String> {
    let settings = state.registry.active()?;
    if settings.host.trim().is_empty() {
        return None;
    }
    let speaker = settings.to_speaker();
    let env_file = speaker
        .launcher
        .rsplit_once('/')
        .map(|(dir, _)| format!("{dir}/env.sh"))
        .unwrap_or_else(|| "/data/open-xiaoai/env.sh".to_string());
    let script = format!(
        "if [ -f {file} ]; then . {file} 2>/dev/null; fi; printf %s \"${{{name}:-}}\"",
        file = sh_quote(&env_file),
    );
    let output = speaker
        .run_with_timeout(&script, Duration::from_secs(8))
        .await
        .ok()?;
    let value = output.stdout.trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// 兼容 `${ENV}` 形式的环境变量引用。
fn resolve_secret(value: &str) -> String {
    let trimmed = value.trim();
    match env_name(trimmed) {
        Some(name) => std::env::var(name).unwrap_or_default(),
        None => trimmed.to_string(),
    }
}

/// 只接受合法的 shell 变量名，避免把占位符内容拼进远端脚本。
fn env_name(value: &str) -> Option<&str> {
    let name = value.trim().strip_prefix("${")?.strip_suffix('}')?;
    let mut chars = name.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    if !chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
        return None;
    }
    Some(name)
}

fn extract_ids(value: &Value) -> Vec<String> {
    let arrays = [
        value.get("data").and_then(Value::as_array),
        value.get("models").and_then(Value::as_array),
        value
            .get("data")
            .and_then(|data| data.get("models"))
            .and_then(Value::as_array),
    ];
    let mut ids = Vec::new();
    for array in arrays.into_iter().flatten() {
        for item in array {
            if let Some(id) = item
                .get("id")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .or_else(|| item.as_str())
            {
                ids.push(id.to_string());
            }
        }
        if !ids.is_empty() {
            break;
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_openai_style_model_list() {
        let value: Value = serde_json::from_str(
            r#"{"object":"list","data":[{"id":"qwen-max"},{"id":"qwen-plus"},{"id":"qwen-max"}]}"#,
        )
        .unwrap();
        assert_eq!(extract_ids(&value), vec!["qwen-max", "qwen-plus"]);
    }

    #[test]
    fn extracts_plain_name_list() {
        let value: Value = serde_json::from_str(r#"{"models":[{"name":"glm-4"}]}"#).unwrap();
        assert_eq!(extract_ids(&value), vec!["glm-4"]);
    }

    #[test]
    fn resolves_env_placeholder() {
        std::env::set_var("XC_TEST_MODEL_KEY", "sk-test");
        assert_eq!(resolve_secret("${XC_TEST_MODEL_KEY}"), "sk-test");
        assert_eq!(resolve_secret("sk-plain"), "sk-plain");
        assert_eq!(env_name("${XC_TEST_MODEL_KEY}"), Some("XC_TEST_MODEL_KEY"));
        assert_eq!(env_name("${1BAD}"), None);
        assert_eq!(env_name("${A;rm -rf}"), None);
        assert_eq!(env_name("sk-plain"), None);
    }
}
