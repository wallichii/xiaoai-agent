//! 前端提交的是 JSON 补丁，这里合并进 NAS 上的 YAML 并按 agent 的 fail-fast
//! 规则做一轮语义检查，避免把明显错误的枚举推上设备后才发现。

use anyhow::bail;
use serde_json::Value as Json;
use serde_yaml::Value as Yaml;

const LLM_PROVIDERS: [&str; 8] = [
    "dashscope",
    "deepseek",
    "moonshot",
    "zhipu",
    "ark",
    "hunyuan",
    "qianfan",
    "minimax",
];
const LLM_PROVIDER_ALIASES: [(&str, &str); 7] = [
    ("qwen", "dashscope"),
    ("tongyi", "dashscope"),
    ("bailian", "dashscope"),
    ("kimi", "moonshot"),
    ("glm", "zhipu"),
    ("bigmodel", "zhipu"),
    ("volc", "ark"),
];
const WEB_SEARCH_BACKENDS: [&str; 6] = ["tavily", "qwen", "volc", "aliyun", "iqs", "deepseek"];
const ALIYUN_ENGINES: [&str; 6] = [
    "Generic",
    "GenericAdvanced",
    "CNLiteBasic",
    "CNAuto",
    "GlobalBasic",
    "GlobalAdvanced",
];
const ASR_PROVIDERS: [&str; 8] = [
    "open_ai",
    "openai",
    "openai_realtime",
    "open_ai_realtime",
    "dashscope",
    "qwen",
    "qianwen",
    "qwen_realtime",
];

/// 把 JSON 补丁转成 YAML 后递归合并：对象逐键合并，数组与标量整体替换。
pub fn merge(base: &mut Yaml, patch: &Json) -> anyhow::Result<()> {
    let patch_yaml: Yaml = serde_yaml::from_str(&serde_yaml::to_string(patch)?)?;
    merge_yaml(base, patch_yaml);
    Ok(())
}

fn merge_yaml(base: &mut Yaml, patch: Yaml) {
    match (base, patch) {
        (Yaml::Mapping(base_map), Yaml::Mapping(patch_map)) => {
            for (key, value) in patch_map {
                match base_map.get_mut(&key) {
                    Some(existing) => merge_yaml(existing, value),
                    None => {
                        base_map.insert(key, value);
                    }
                }
            }
        }
        (slot, value) => *slot = value,
    }
}

/// 语义校验。只覆盖 agent 启动阶段会直接报错的项目以及闹钟依赖的时区。
pub fn validate(config: &Yaml) -> anyhow::Result<()> {
    if !matches!(config, Yaml::Mapping(_)) {
        bail!("配置根节点必须是映射（key: value）");
    }
    let json: Json = serde_json::to_value(config)?;

    if let Some(provider) = get(&json, &["llm", "provider"]).and_then(Json::as_str) {
        let name = provider.trim().to_ascii_lowercase();
        if !name.is_empty() && !known_llm_provider(&name) {
            bail!(
                "llm.provider \"{provider}\" 不支持，可选：{}",
                LLM_PROVIDERS.join(", ")
            );
        }
    }

    if let Some(protocol) = get(&json, &["llm", "protocol"]).and_then(Json::as_str) {
        if !matches!(
            protocol.trim(),
            "open_ai_chat" | "openai" | "chat_completions" | "anthropic"
        ) {
            bail!("llm.protocol \"{protocol}\" 不支持，可选 open_ai_chat / anthropic");
        }
    }

    if let Some(provider) = get(&json, &["asr", "provider"]).and_then(Json::as_str) {
        if !ASR_PROVIDERS.contains(&provider.trim().to_ascii_lowercase().as_str()) {
            bail!("asr.provider \"{provider}\" 不支持");
        }
    }

    if let Some(tz) = get(&json, &["agent", "timezone"]).and_then(Json::as_str) {
        if tz.trim().parse::<chrono_tz::Tz>().is_err() {
            bail!("agent.timezone \"{tz}\" 不是合法时区，例如 Asia/Shanghai");
        }
    }

    let search = get(&json, &["agent", "web_search"]);
    if let Some(search) = search {
        let enabled = search
            .get("enabled")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        if enabled {
            let backend = search
                .get("backend")
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !WEB_SEARCH_BACKENDS.contains(&backend.as_str()) {
                bail!(
                    "agent.web_search.backend \"{backend}\" 不支持，可选：{}",
                    WEB_SEARCH_BACKENDS.join(", ")
                );
            }
            let api_key = search
                .get("api_key")
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim();
            if backend != "qwen" && api_key.is_empty() {
                bail!("联网搜索使用 {backend} 时必须填写 agent.web_search.api_key");
            }
            if backend == "aliyun" || backend == "iqs" {
                let engine = search
                    .get("aliyun_engine")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .trim();
                if !ALIYUN_ENGINES.contains(&engine) {
                    bail!(
                        "aliyun_engine \"{engine}\" 不支持，可选：{}",
                        ALIYUN_ENGINES.join(", ")
                    );
                }
            }
        }
    }

    if let Some(servers) = get(&json, &["mcp", "servers"]).and_then(Json::as_array) {
        for (index, server) in servers.iter().enumerate() {
            let name = server
                .get("name")
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim();
            if name.is_empty() {
                bail!("mcp.servers[{index}].name 不能为空");
            }
            let enabled = server
                .get("enabled")
                .and_then(Json::as_bool)
                .unwrap_or(false);
            let url = server.get("url").and_then(Json::as_str).unwrap_or("");
            if enabled && url.trim().is_empty() {
                bail!("mcp.servers[{index}]（{name}）已启用但 url 为空");
            }
        }
    }

    // 电台频道数组整体由维护页编辑；空行会在保存时拦住，
    // 避免部署后 agent 侧匹配到无名频道。
    if let Some(stations) = get(&json, &["radio", "stations"]).and_then(Json::as_array) {
        for (index, station) in stations.iter().enumerate() {
            let name = station
                .get("name")
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim();
            if name.is_empty() {
                bail!("radio.stations[{index}].name 不能为空");
            }
            let url = station.get("url").and_then(Json::as_str).unwrap_or("");
            if url.trim().is_empty() {
                bail!("radio.stations[{index}]（{name}）未填写流地址");
            }
        }
    }
    if let Some(subs) = get(&json, &["radio", "subscriptions"]).and_then(Json::as_array) {
        let mut seen: std::collections::HashSet<String> = Default::default();
        for (index, sub) in subs.iter().enumerate() {
            let name = sub.get("name").and_then(Json::as_str).unwrap_or("").trim();
            if name.is_empty() {
                bail!("radio.subscriptions[{index}] 必须填写来源名称");
            }
            if !seen.insert(name.to_string()) {
                bail!("订阅来源名称「{name}」重复，频道归属会互相覆盖");
            }
            if sub
                .get("interval_hours")
                .and_then(Json::as_f64)
                .is_some_and(|v| v < 1.0)
            {
                bail!("radio.subscriptions[{index}]（{name}）interval_hours 不能小于 1");
            }
            if sub
                .get("limit")
                .and_then(Json::as_i64)
                .is_some_and(|v| !(1..=500).contains(&v))
            {
                bail!("radio.subscriptions[{index}]（{name}）limit 取值范围 1-500");
            }
        }
    }

    Ok(())
}

fn known_llm_provider(name: &str) -> bool {
    LLM_PROVIDERS.contains(&name)
        || LLM_PROVIDER_ALIASES.iter().any(|(alias, _)| *alias == name)
        || ["tencent", "baidu", "volces", "doubao", "volcengine"].contains(&name)
}

fn get<'a>(value: &'a Json, path: &[&str]) -> Option<&'a Json> {
    let mut cursor = value;
    for key in path {
        cursor = cursor.get(*key)?;
    }
    Some(cursor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config(json: Json) -> Yaml {
        serde_yaml::from_str(&serde_yaml::to_string(&json).unwrap()).unwrap()
    }

    #[test]
    fn merge_keeps_untouched_sections() {
        let mut base = config(json!({"device": {"led_enabled": true}, "llm": {"model": "a"}}));
        merge(&mut base, &json!({"llm": {"model": "b", "api_key": "k"}})).unwrap();
        let out: Json = serde_json::to_value(&base).unwrap();
        assert_eq!(out["device"]["led_enabled"], true);
        assert_eq!(out["llm"]["model"], "b");
        assert_eq!(out["llm"]["api_key"], "k");
    }

    #[test]
    fn rejects_unknown_provider() {
        let cfg = config(json!({"llm": {"provider": "xunfei"}}));
        assert!(validate(&cfg).unwrap_err().to_string().contains("不支持"));
    }

    #[test]
    fn rejects_aliyun_without_key() {
        let cfg = config(
            json!({"agent": {"web_search": {"enabled": true, "backend": "aliyun", "aliyun_engine": "Generic", "api_key": ""}}}),
        );
        let err = validate(&cfg).unwrap_err().to_string();
        assert!(err.contains("api_key"), "{err}");
    }

    #[test]
    fn accepts_qwen_search_without_own_key() {
        let cfg = config(json!({"agent": {"web_search": {"enabled": true, "backend": "qwen"}}}));
        assert!(validate(&cfg).is_ok());
    }

    #[test]
    fn rejects_bad_timezone() {
        let cfg = config(json!({"agent": {"timezone": "Mars/Base"}}));
        assert!(validate(&cfg).is_err());
    }

    #[test]
    fn rejects_radio_station_without_url() {
        let cfg = config(json!({"radio": {"stations": [{"name": "中国之声", "url": ""}]}}));
        let err = validate(&cfg).unwrap_err().to_string();
        assert!(err.contains("流地址"), "{err}");
    }

    #[test]
    fn rejects_radio_station_without_name() {
        let cfg = config(json!({"radio": {"stations": [{"name": " ", "url": "http://a"}]}}));
        let err = validate(&cfg).unwrap_err().to_string();
        assert!(err.contains("name 不能为空"), "{err}");
    }
}
