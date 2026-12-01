use std::sync::Arc;
use std::time::Duration;

use reqwest::Client;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tracing::warn;

use crate::config::{AppConfig, RadioStation};
use crate::device::Device;

/// 当前电台状态。一期以直播边缘续播为核心语义：
/// interruption=true 表示唤醒打断已经停播，等待对话结束后重新开播。
#[derive(Default)]
struct RadioState {
    current: Option<RadioStation>,
    interruption: bool,
}

pub struct RadioService {
    config: Arc<AppConfig>,
    device: Device,
    client: Client,
    state: Mutex<RadioState>,
}

impl RadioService {
    pub fn new(config: Arc<AppConfig>, device: Device) -> Self {
        Self {
            config,
            device,
            client: Client::new(),
            state: Mutex::new(RadioState::default()),
        }
    }

    pub async fn play(&self, query: &str) -> Value {
        match self.play_inner(query.trim()).await {
            Ok(station) => json!({
                "playing": true,
                "station": station,
            }),
            Err(err) => json!({"error": err.to_string()}),
        }
    }

    async fn play_inner(&self, query: &str) -> anyhow::Result<RadioStation> {
        let stations = self.config.radio.stations.clone();
        anyhow::ensure!(!stations.is_empty(), "当前没有配置可播放的电台频道");
        let target = if query.is_empty() {
            let state = self.state.lock().await;
            state.current.clone().unwrap_or_else(|| stations[0].clone())
        } else {
            pick_station(&stations, query)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("没有找到匹配的电台频道：{}", query))?
        };
        if target.url.trim().is_empty() {
            anyhow::bail!("频道 {} 未配置播放地址", target.name);
        }
        self.ensure_stream_reachable(&target.url).await?;
        self.device.play_url(&target.url).await?;
        let mut state = self.state.lock().await;
        state.current = Some(target.clone());
        state.interruption = false;
        Ok(target)
    }

    pub async fn next(&self) -> Value {
        match self.next_inner().await {
            Ok(station) => json!({
                "playing": true,
                "station": station,
            }),
            Err(err) => json!({"error": err.to_string()}),
        }
    }

    async fn next_inner(&self) -> anyhow::Result<RadioStation> {
        let stations = self.config.radio.stations.clone();
        anyhow::ensure!(!stations.is_empty(), "当前没有配置可播放的电台频道");
        let current = {
            let state = self.state.lock().await;
            state.current.clone()
        };
        let target = if let Some(ref current) = current {
            let pos = stations
                .iter()
                .position(|station| station.url == current.url && station.name == current.name)
                .unwrap_or(0);
            stations[(pos + 1) % stations.len()].clone()
        } else {
            stations[0].clone()
        };
        self.play_inner(&target.name).await?;
        Ok(target)
    }

    pub async fn stop(&self) -> Value {
        self.restore_after_interruption().await;
        let stopped = self.device.stop_audio().await;
        let mut state = self.state.lock().await;
        state.current = None;
        state.interruption = false;
        match stopped {
            Ok(()) => json!({"stopped": true}),
            Err(err) => json!({"stopped": false, "error": err.to_string()}),
        }
    }

    pub async fn list(&self) -> Value {
        // 目录订阅后可能有数百台，全量返回会撑爆模型上下文；
        // 只回名称/频率类字段并截断，播放匹配本来就在代码侧做全量。
        const MAX_RETURNED: usize = 80;
        let all = &self.config.radio.stations;
        let stations: Vec<Value> = all
            .iter()
            .take(MAX_RETURNED)
            .map(|s| {
                json!({
                    "name": s.name,
                    "genre": s.genre,
                    "region": s.region,
                })
            })
            .collect();
        json!({
            "total": all.len(),
            "returned": stations.len(),
            "stations": stations,
        })
    }

    /// 预留：二期控制台展示电台播放状态时接入。
    #[allow(dead_code)]
    pub async fn status(&self) -> Value {
        let state = self.state.lock().await;
        json!({
            "playing": state.current.is_some(),
            "interrupted": state.interruption,
            "current": state.current,
            "station_count": self.config.radio.stations.len(),
        })
    }

    pub async fn interrupt_for_wake(&self) -> bool {
        let mut state = self.state.lock().await;
        if state.current.is_none() {
            return false;
        }
        if state.interruption {
            return true;
        }
        if let Err(err) = self.device.stop_audio().await {
            warn!("failed to stop radio for wake interruption: {err:?}");
            return false;
        }
        state.interruption = true;
        true
    }

    pub async fn restore_after_interruption(&self) {
        let target = {
            let state = self.state.lock().await;
            if !state.interruption {
                return;
            }
            state.current.clone()
        };
        let Some(station) = target else {
            let mut state = self.state.lock().await;
            state.interruption = false;
            return;
        };
        if let Err(err) = self.device.play_url(&station.url).await {
            warn!("failed to resume radio after wake interruption: {err:?}");
            return;
        }
        let mut state = self.state.lock().await;
        state.interruption = false;
    }

    async fn ensure_stream_reachable(&self, url: &str) -> anyhow::Result<()> {
        let timeout = Duration::from_secs_f64(self.config.radio.timeout_s.max(0.5));
        let response = tokio::time::timeout(timeout, self.client.get(url).send())
            .await
            .map_err(|_| anyhow::anyhow!("电台流连接超时，地址可能不可达"))?
            .map_err(|err| anyhow::anyhow!("电台流连接失败: {err}"))?;
        if !response.status().is_success() {
            anyhow::bail!("电台流地址返回非成功状态: {}", response.status());
        }
        Ok(())
    }
}

fn pick_station<'a>(stations: &'a [RadioStation], query: &str) -> Option<&'a RadioStation> {
    let normalized_query = normalize_station_name(query);
    if normalized_query.is_empty() {
        return stations.first();
    }
    let mut exact = stations
        .iter()
        .filter(|station| normalize_station_name(&station.name) == normalized_query);
    if let Some(station) = exact.next() {
        return Some(station);
    }
    let mut contains = stations.iter().filter(|station| {
        let name = normalize_station_name(&station.name);
        name.contains(&normalized_query)
    });
    if let Some(station) = contains.next() {
        return Some(station);
    }
    if let Some(query_frequency) = parse_frequency(&normalized_query) {
        return stations.iter().find(|station| {
            let name_frequency = parse_frequency(&normalize_station_name(&station.name));
            let url_frequency = parse_frequency(&normalize_station_name(&station.url));
            name_frequency == Some(query_frequency) || url_frequency == Some(query_frequency)
        });
    }
    None
}

fn normalize_station_name(name: &str) -> String {
    name.chars()
        .filter(|ch| !ch.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn parse_frequency(input: &str) -> Option<f32> {
    let bytes = input.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        if !bytes[idx].is_ascii_digit() {
            idx += 1;
            continue;
        }
        let start = idx;
        let mut dot = None;
        while idx < bytes.len() && (bytes[idx].is_ascii_digit() || bytes[idx] == b'.') {
            if bytes[idx] == b'.' {
                if dot.is_some() {
                    break;
                }
                dot = Some(idx);
            }
            idx += 1;
        }
        let candidate = &input[start..idx];
        // 必须带小数点且小数点后有数字，避免把普通整数（年份、编号）或残缺输入
        // 误识别为频率（Rust 的 parse 会接受 "97."）。
        if dot.is_some() && !candidate.ends_with('.') {
            if let Some(value) = candidate.parse::<f32>().ok() {
                if (76.0..=108.0).contains(&value) {
                    return Some(value);
                }
            }
        }
        if let Some(dot_pos) = dot {
            if dot_pos + 1 == idx {
                idx += 1;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn station(name: &str, url: &str) -> RadioStation {
        RadioStation {
            name: name.to_string(),
            url: url.to_string(),
            genre: None,
            region: None,
            synced: false,
            source: None,
        }
    }

    #[test]
    fn normalizes_station_name() {
        assert_eq!(normalize_station_name(" Central Radio "), "centralradio");
        assert_eq!(normalize_station_name("交通 频率"), "交通频率");
    }

    #[test]
    fn parses_fm_frequency() {
        assert_eq!(parse_frequency("fm97.4"), Some(97.4));
        assert_eq!(parse_frequency("频率97.4mhz"), Some(97.4));
        assert_eq!(parse_frequency("97"), None);
        assert_eq!(parse_frequency("97."), None);
    }

    #[test]
    fn prefers_exact_then_contains_then_frequency() {
        let stations = vec![
            station("中国之声", "http://example.com/cnr.m3u8"),
            station("北京交通广播", "http://example.com/bjtraffic.m3u8"),
            station("Music Radio FM97.4", "http://example.com/fm974.m3u8"),
        ];
        assert_eq!(
            pick_station(&stations, "中国之声").map(|s| s.name.as_str()),
            Some("中国之声")
        );
        assert_eq!(
            pick_station(&stations, "交通").map(|s| s.name.as_str()),
            Some("北京交通广播")
        );
        assert_eq!(
            pick_station(&stations, "fm 97.4").map(|s| s.name.as_str()),
            Some("Music Radio FM97.4")
        );
    }

    #[test]
    fn picks_first_station_for_blank_query() {
        let stations = vec![station("第一个", "u1"), station("第二个", "u2")];
        assert_eq!(pick_station(&stations, "").unwrap().name, "第一个");
    }
}
