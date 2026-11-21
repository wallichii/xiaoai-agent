use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Context;
use rand::seq::SliceRandom;
use rand::RngCore;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tracing::{error, info, warn};
use url::Url;

use crate::config::{require_music_enabled, timeout_duration, AppConfig};
use crate::device::Device;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Song {
    pub id: String,
    pub name: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration_ms: Option<u64>,
    pub fee: Option<Value>,
}

/// 队列只保存歌曲信息，播放链接在真正播放前才解析，避免一次性换取大量会过期的地址。
#[derive(Debug, Clone, Serialize)]
struct QueueItem {
    song: Song,
}

/// 歌单摘要，id 对应服务端的歌单 tid。
#[derive(Debug, Clone, Serialize)]
struct PlaylistSummary {
    id: String,
    name: String,
    song_count: u64,
}

#[derive(Debug, Default)]
struct MusicState {
    current: Option<QueueItem>,
    queue: Vec<QueueItem>,
    history: Vec<QueueItem>,
    paused: bool,
    interruption: Option<InterruptionAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InterruptionAction {
    Pause,
    Duck,
    None,
}

pub struct MusicService {
    config: Arc<AppConfig>,
    device: Device,
    client: Client,
    state: Mutex<MusicState>,
    netease_cookie: Mutex<Option<String>>,
    /// 已解析的播放链接缓存，按歌曲 id 保存；播放失败时会失效并重新解析一次。
    url_cache: Mutex<HashMap<String, String>>,
}

impl MusicService {
    pub fn new(config: Arc<AppConfig>, device: Device) -> anyhow::Result<Self> {
        Ok(Self {
            config,
            device,
            client: Client::new(),
            state: Mutex::new(MusicState::default()),
            netease_cookie: Mutex::new(None),
            url_cache: Mutex::new(HashMap::new()),
        })
    }

    pub async fn search(&self, query: &str, limit: usize) -> Value {
        match self.search_inner(query.trim(), limit.clamp(1, 20)).await {
            Ok(songs) => json!(songs),
            Err(err) => json!({"error": err.to_string()}),
        }
    }

    pub async fn request_login_code(&self) -> Value {
        match self
            .netease_request("/captcha/sent", &[("phone", self.netease_phone())])
            .await
        {
            Ok(data) => data,
            Err(err) => json!({"error": err.to_string()}),
        }
    }

    pub async fn submit_login_code(&self, code: &str) -> Value {
        let phone = self.netease_phone();
        let verified = self
            .netease_request(
                "/captcha/verify",
                &[("phone", phone.clone()), ("captcha", code.to_string())],
            )
            .await;
        if let Err(err) = verified {
            return json!({"error": err.to_string(), "verified": false});
        }
        let data = self
            .netease_request(
                "/login/cellphone",
                &[("phone", phone), ("captcha", code.to_string())],
            )
            .await;
        match data {
            Ok(data) => {
                self.remember_cookie_from_response(&data).await;
                data
            }
            Err(err) => json!({"error": err.to_string(), "verified": true}),
        }
    }

    pub async fn play_query(&self, query: &str, song_id: &str) -> Value {
        match self.resolve_one(query, song_id).await {
            Ok(item) => match self.play_item(&item).await {
                Ok(()) => {
                    let mut state = self.state.lock().await;
                    state.current = Some(item.clone());
                    state.queue.clear();
                    state.history.clear();
                    state.paused = false;
                    json!({"playing": true, "song": item.song, "queue_size": state.queue.len()})
                }
                Err(err) => json!({"error": err.to_string(), "song": item.song}),
            },
            Err(err) => json!({"error": err.to_string()}),
        }
    }

    pub async fn add_to_queue(&self, queries: &str, song_ids: &str) -> Value {
        let mut added = Vec::new();
        for id in split_many(song_ids) {
            if let Ok(item) = self.resolve_one("", &id).await {
                added.push(item);
            }
        }
        for query in split_many(queries) {
            if let Ok(item) = self.resolve_one(&query, "").await {
                added.push(item);
            }
        }
        if added.is_empty() {
            return json!({"error": "no playable songs resolved"});
        }
        let start_now;
        {
            let mut state = self.state.lock().await;
            start_now = state.current.is_none();
            state.queue.extend(added.clone());
        }
        if start_now {
            if let Err(err) = self.play_next_from_queue().await {
                return json!({"error": err.to_string()});
            }
        }
        json!({"added": added.iter().map(|item| &item.song).collect::<Vec<_>>()})
    }

    pub async fn add_random(&self, count: usize) -> Value {
        match self.random_queue_items(count).await {
            Ok(items) => {
                let mut state = self.state.lock().await;
                let start_now = state.current.is_none();
                state.queue.extend(items.clone());
                drop(state);
                if start_now {
                    if let Err(err) = self.play_next_from_queue().await {
                        return json!({"error": err.to_string()});
                    }
                }
                json!({"added": items.iter().map(|item| &item.song).collect::<Vec<_>>()})
            }
            Err(err) => json!({"error": err.to_string()}),
        }
    }

    pub async fn play_random(&self, count: usize) -> Value {
        match self.random_queue_items(count).await {
            Ok(items) => {
                {
                    let mut state = self.state.lock().await;
                    state.current = None;
                    state.history.clear();
                    state.queue = items;
                    state.paused = false;
                }

                match self.play_next_from_queue().await {
                    Ok(item) => {
                        let state = self.state.lock().await;
                        json!({
                            "playing": true,
                            "song": item.song,
                            "queue_size": state.queue.len(),
                        })
                    }
                    Err(err) => json!({"error": err.to_string()}),
                }
            }
            Err(err) => json!({"error": err.to_string()}),
        }
    }

    pub async fn next(&self) -> Value {
        match self.play_next_from_queue().await {
            Ok(item) => json!({"playing": true, "song": item.song}),
            Err(err) => json!({"error": err.to_string()}),
        }
    }

    pub async fn previous(&self) -> Value {
        match self.play_previous_from_history().await {
            Ok(item) => json!({"playing": true, "song": item.song}),
            Err(err) => json!({"error": err.to_string()}),
        }
    }

    pub async fn pause(&self) -> Value {
        if !self.has_current().await {
            return json!({"paused": false, "error": "no current song"});
        }
        let paused = self.device.pause_audio().await;
        match paused {
            Ok(()) => {
                self.state.lock().await.paused = true;
                json!({"paused": true})
            }
            Err(err) => json!({"paused": false, "error": err.to_string()}),
        }
    }

    pub async fn resume(&self) -> Value {
        if !self.has_current().await {
            return json!({"playing": false, "error": "no current song"});
        }
        let resumed = self.device.resume_audio().await;
        match resumed {
            Ok(()) => {
                self.state.lock().await.paused = false;
                json!({"playing": true})
            }
            Err(err) => json!({"playing": false, "error": err.to_string()}),
        }
    }

    pub async fn stop(&self) -> Value {
        self.restore_after_interruption().await;
        let stopped = self.device.stop_audio().await;
        let mut state = self.state.lock().await;
        state.current = None;
        state.queue.clear();
        state.history.clear();
        state.paused = false;
        state.interruption = None;
        match stopped {
            Ok(()) => json!({"stopped": true}),
            Err(err) => json!({"stopped": false, "error": err.to_string()}),
        }
    }

    pub async fn interrupt_for_wake(&self) -> bool {
        let mode = self.interruption_mode();
        {
            let state = self.state.lock().await;
            if state.interruption.is_some() {
                return true;
            }
            if state.current.is_none() || state.paused {
                return false;
            }
        }

        match mode {
            InterruptionAction::Pause => {
                if let Err(err) = self.device.pause_audio().await {
                    warn!("failed to pause music for wake interruption: {err:?}");
                    return false;
                }
            }
            InterruptionAction::Duck => {
                if let Err(err) = self.device.duck_audio().await {
                    warn!("failed to duck music for wake interruption: {err:?}");
                    return false;
                }
            }
            InterruptionAction::None => {}
        }

        let mut state = self.state.lock().await;
        if state.current.is_none() {
            return false;
        }
        if mode == InterruptionAction::Pause {
            state.paused = true;
        }
        state.interruption = Some(mode);
        true
    }

    pub async fn restore_after_interruption(&self) {
        let action = {
            let mut state = self.state.lock().await;
            state.interruption.take()
        };
        match action {
            Some(InterruptionAction::Pause) => {
                if let Err(err) = self.device.resume_audio().await {
                    warn!("failed to resume music after wake interruption: {err:?}");
                    return;
                }
                let mut state = self.state.lock().await;
                if state.current.is_some() {
                    state.paused = false;
                }
            }
            Some(InterruptionAction::Duck) => {
                if let Err(err) = self.device.unduck_audio().await {
                    warn!("failed to restore music volume after wake interruption: {err:?}");
                }
            }
            Some(InterruptionAction::None) | None => {}
        }
    }

    pub async fn status(&self) -> Value {
        let state = self.state.lock().await;
        json!({
            "playing": state.current.is_some(),
            "paused": state.paused,
            "interrupted": state.interruption.is_some(),
            "current": state.current.as_ref().map(|item| &item.song),
            "queue_size": state.queue.len(),
            "queue": state.queue.iter().take(10).map(|item| &item.song).collect::<Vec<_>>(),
        })
    }

    pub async fn list_playlists(&self) -> Value {
        match self.list_playlists_inner().await {
            Ok(playlists) => json!({"playlists": playlists}),
            Err(err) => json!({"error": err.to_string()}),
        }
    }

    pub async fn play_playlist(&self, name: &str, id: &str) -> Value {
        match self.play_playlist_inner(name, id).await {
            Ok(value) => value,
            Err(err) => json!({"error": err.to_string()}),
        }
    }

    pub async fn play_daily(&self) -> Value {
        match self.play_daily_inner().await {
            Ok(value) => value,
            Err(err) => json!({"error": err.to_string()}),
        }
    }

    fn ensure_qq_provider(&self) -> anyhow::Result<()> {
        require_music_enabled(&self.config)?;
        anyhow::ensure!(
            self.config.music.provider.trim() == "qq",
            "歌单功能仅在 music.provider 为 qq 时可用，当前 provider 是 {}",
            self.config.music.provider
        );
        Ok(())
    }

    async fn list_playlists_inner(&self) -> anyhow::Result<Vec<PlaylistSummary>> {
        self.ensure_qq_provider()?;
        self.qq_playlists().await
    }

    async fn play_playlist_inner(&self, name: &str, id: &str) -> anyhow::Result<Value> {
        self.ensure_qq_provider()?;
        let (tid, playlist) = if !id.trim().is_empty() {
            (id.trim().to_string(), None)
        } else {
            let query = normalize_playlist_name(name);
            anyhow::ensure!(!query.is_empty(), "请提供要播放的歌单名称或歌单 id（tid）");
            let playlists = self.qq_playlists().await?;
            anyhow::ensure!(!playlists.is_empty(), "当前 QQ 音乐账号下没有歌单");
            let mut matched = playlists
                .iter()
                .filter(|playlist| normalize_playlist_name(&playlist.name) == query)
                .collect::<Vec<_>>();
            if matched.is_empty() {
                matched = playlists
                    .iter()
                    .filter(|playlist| normalize_playlist_name(&playlist.name).contains(&query))
                    .collect();
            }
            if matched.is_empty() {
                let names = playlists
                    .iter()
                    .take(10)
                    .map(|playlist| playlist.name.as_str())
                    .collect::<Vec<_>>()
                    .join("、");
                anyhow::bail!(
                    "没有找到名称包含「{}」的歌单，现有歌单有：{}",
                    name.trim(),
                    names
                );
            }
            if matched.len() > 1 {
                let candidates = matched
                    .iter()
                    .map(|playlist| {
                        json!({
                            "id": playlist.id,
                            "name": playlist.name,
                            "song_count": playlist.song_count,
                        })
                    })
                    .collect::<Vec<_>>();
                return Ok(json!({
                    "error": "找到多个同名的歌单，请让用户确认要播放哪一个，再用 id 重新调用",
                    "candidates": candidates,
                }));
            }
            (matched[0].id.clone(), Some(matched[0].clone()))
        };

        let songs = self.qq_playlist_songs(&tid).await?;
        let items = songs
            .into_iter()
            .map(|song| QueueItem { song })
            .collect::<Vec<_>>();
        let played = self.start_queue(items).await?;
        let queue_size = self.state.lock().await.queue.len();
        Ok(json!({
            "playing": true,
            "song": played.song,
            "playlist": playlist.map(|playlist| json!({
                "id": playlist.id,
                "name": playlist.name,
                "song_count": playlist.song_count,
            })),
            "queue_size": queue_size,
        }))
    }

    async fn play_daily_inner(&self) -> anyhow::Result<Value> {
        self.ensure_qq_provider()?;
        let songs = self.qq_daily_songs().await?;
        let items = songs
            .into_iter()
            .map(|song| QueueItem { song })
            .collect::<Vec<_>>();
        let played = self.start_queue(items).await?;
        let queue_size = self.state.lock().await.queue.len();
        Ok(json!({"playing": true, "song": played.song, "queue_size": queue_size}))
    }

    async fn resolve_one(&self, query: &str, song_id: &str) -> anyhow::Result<QueueItem> {
        let song = if !song_id.trim().is_empty() {
            self.song_detail(song_id.trim()).await?
        } else {
            self.search_inner(query, 1)
                .await?
                .into_iter()
                .next()
                .context("no songs found")?
        };
        Ok(QueueItem { song })
    }

    async fn search_inner(&self, query: &str, limit: usize) -> anyhow::Result<Vec<Song>> {
        require_music_enabled(&self.config)?;
        match self.config.music.provider.as_str() {
            "netease" => self.search_netease(query, limit).await,
            "navidrome" => self.search_navidrome(query, limit).await,
            "qq" => self.search_qq(query, limit).await,
            other => anyhow::bail!("Unsupported music provider: {other}"),
        }
    }

    async fn random_songs(&self, limit: usize) -> anyhow::Result<Vec<Song>> {
        require_music_enabled(&self.config)?;
        match self.config.music.provider.as_str() {
            "navidrome" => {
                let data = self
                    .navidrome_request("/rest/getRandomSongs.view", &[("size", limit.to_string())])
                    .await?;
                let songs = data
                    .get("randomSongs")
                    .and_then(|value| value.get("song"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                Ok(songs.iter().map(parse_navidrome_song).collect())
            }
            "qq" => self.random_qq(limit).await,
            _ => self.search_netease("", limit).await,
        }
    }

    async fn random_queue_items(&self, count: usize) -> anyhow::Result<Vec<QueueItem>> {
        let songs = self.random_songs(count.clamp(1, 100)).await?;
        let items = songs
            .into_iter()
            .map(|song| QueueItem { song })
            .collect::<Vec<_>>();
        if items.is_empty() {
            anyhow::bail!("没有可播放的歌曲，请稍后再试");
        }
        Ok(items)
    }

    async fn song_detail(&self, song_id: &str) -> anyhow::Result<Song> {
        match self.config.music.provider.as_str() {
            "navidrome" => {
                let data = self
                    .navidrome_request("/rest/getSong.view", &[("id", song_id.to_string())])
                    .await?;
                let item = data.get("song").context("song detail not found")?;
                Ok(parse_navidrome_song(item))
            }
            "qq" => self.qq_song_detail(song_id).await,
            _ => Ok(Song {
                id: song_id.to_string(),
                name: song_id.to_string(),
                artists: vec![],
                album: String::new(),
                duration_ms: None,
                fee: None,
            }),
        }
    }

    async fn song_url(&self, song_id: &str) -> anyhow::Result<String> {
        match self.config.music.provider.as_str() {
            "navidrome" => self.navidrome_stream_url(song_id),
            "qq" => self.qq_song_url(song_id).await,
            _ => {
                let data = self
                    .netease_request(
                        "/song/url/v1",
                        &[
                            ("id", song_id.to_string()),
                            ("level", self.config.music.netease.default_level.clone()),
                        ],
                    )
                    .await?;
                data.get("data")
                    .and_then(Value::as_array)
                    .and_then(|items| items.first())
                    .and_then(|item| item.get("url"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .context("song has no playable url")
            }
        }
    }

    /// 播放队列/搜索得到的一首歌。链接按需解析并缓存；缓存链接播放失败时重新解析一次再试。
    async fn play_item(&self, item: &QueueItem) -> anyhow::Result<()> {
        let cached = { self.url_cache.lock().await.get(&item.song.id).cloned() };
        let had_cache = cached.is_some();
        let url = match cached {
            Some(url) => url,
            None => self.resolve_song_url(&item.song).await?,
        };
        match self.device.play_url(&url).await {
            Ok(()) => Ok(()),
            Err(_) if had_cache => {
                // 缓存的链接可能已过期，重新取一次再试。
                self.url_cache.lock().await.remove(&item.song.id);
                let url = self.resolve_song_url(&item.song).await?;
                self.device.play_url(&url).await?;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    async fn resolve_song_url(&self, song: &Song) -> anyhow::Result<String> {
        let url = self.song_url(&song.id).await?;
        let mut cache = self.url_cache.lock().await;
        // 缓存只按歌曲 id 增条目，换队列不清理，长跑进程会无上限增长。
        // 直链本身几小时就过期，撑满就整表清空——丢的只是命中率，不丢正确性，
        // 设备内存总共才 118MB。
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(song.id.clone(), url.clone());
        Ok(url)
    }

    /// 用给定歌曲替换当前队列并立即播放第一首。
    async fn start_queue(&self, items: Vec<QueueItem>) -> anyhow::Result<QueueItem> {
        anyhow::ensure!(!items.is_empty(), "没有可播放的歌曲");
        {
            let mut state = self.state.lock().await;
            state.current = None;
            state.history.clear();
            state.queue = items;
            state.paused = false;
        }
        self.play_next_from_queue().await
    }

    async fn play_next_from_queue(&self) -> anyhow::Result<QueueItem> {
        let item = {
            let mut state = self.state.lock().await;
            let item = state.queue.first().cloned().context("queue is empty")?;
            state.queue.remove(0);
            if let Some(current) = state.current.take() {
                state.history.push(current);
            }
            state.current = Some(item.clone());
            state.paused = false;
            item
        };
        self.play_item(&item).await?;
        Ok(item)
    }

    async fn has_current(&self) -> bool {
        self.state.lock().await.current.is_some()
    }

    async fn play_previous_from_history(&self) -> anyhow::Result<QueueItem> {
        let item = {
            let mut state = self.state.lock().await;
            let item = state.history.pop().context("history is empty")?;
            if let Some(current) = state.current.take() {
                state.queue.insert(0, current);
            }
            state.current = Some(item.clone());
            state.paused = false;
            item
        };
        self.play_item(&item).await?;
        Ok(item)
    }

    fn interruption_mode(&self) -> InterruptionAction {
        match self.config.music.interruption.mode.trim() {
            "duck" | "lower_volume" | "volume" => InterruptionAction::Duck,
            "none" | "keep_playing" => InterruptionAction::None,
            _ => InterruptionAction::Pause,
        }
    }

    async fn search_netease(&self, query: &str, limit: usize) -> anyhow::Result<Vec<Song>> {
        let data = self
            .netease_request(
                "/cloudsearch",
                &[
                    ("keywords", query.to_string()),
                    ("limit", limit.to_string()),
                ],
            )
            .await?;
        let songs = data
            .get("result")
            .and_then(|value| value.get("songs"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(songs.iter().map(parse_netease_song).collect())
    }

    async fn search_navidrome(&self, query: &str, limit: usize) -> anyhow::Result<Vec<Song>> {
        let data = self
            .navidrome_request(
                "/rest/search3.view",
                &[
                    ("query", query.to_string()),
                    ("songCount", limit.to_string()),
                    ("artistCount", "3".to_string()),
                    ("albumCount", "3".to_string()),
                ],
            )
            .await?;
        let songs = data
            .get("searchResult3")
            .and_then(|value| value.get("song"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(songs.iter().map(parse_navidrome_song).collect())
    }

    async fn qq_request(&self, path: &str, params: &[(&str, String)]) -> anyhow::Result<Value> {
        require_music_enabled(&self.config)?;
        let base = self.config.music.qq.api_base_url.trim_end_matches('/');
        let mut url = Url::parse(base)
            .with_context(|| format!("music.qq.api_base_url 不是合法地址：{base}"))?;
        url.set_path(path);
        {
            let mut pairs = url.query_pairs_mut();
            for (key, value) in params {
                pairs.append_pair(key, value);
            }
        }
        let mut request = self
            .client
            .get(url)
            .timeout(timeout_duration(self.config.music.qq.timeout_s));
        let session = self.config.music.qq.session.trim();
        if !session.is_empty() {
            request = request.header("x-qq-session", session);
        }
        let response = request.send().await.with_context(|| {
            format!("无法连接 QQ 音乐服务 {base}，请检查 music.qq.api_base_url")
        })?;
        let status = response.status();
        let body = response.json::<Value>().await.unwrap_or(Value::Null);
        if status == reqwest::StatusCode::UNAUTHORIZED {
            anyhow::bail!("QQ 音乐登录已失效，请在服务端重新扫码登录");
        }
        if status == reqwest::StatusCode::BAD_REQUEST || status == reqwest::StatusCode::BAD_GATEWAY
        {
            let message = body
                .get("message")
                .or_else(|| body.get("data").and_then(|data| data.get("message")))
                .and_then(Value::as_str)
                .unwrap_or("上游服务返回错误");
            anyhow::bail!(
                "QQ 音乐服务请求失败（HTTP {}）：{message}，请稍后再试",
                status.as_u16()
            );
        }
        if !status.is_success() {
            anyhow::bail!(
                "QQ 音乐服务返回异常状态（HTTP {}），请检查服务端日志",
                status.as_u16()
            );
        }
        if let Some(code) = body.get("code").and_then(Value::as_i64) {
            if code == 401 {
                anyhow::bail!("QQ 音乐登录已失效，请在服务端重新扫码登录");
            }
            if code != 0 && code != 200 {
                let message = body
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("请求失败");
                anyhow::bail!("QQ 音乐服务返回错误 {code}：{message}");
            }
        }
        Ok(body)
    }

    async fn search_qq(&self, query: &str, limit: usize) -> anyhow::Result<Vec<Song>> {
        let data = self
            .qq_request(
                "/search",
                &[
                    ("keyword", query.to_string()),
                    ("type", "song".to_string()),
                    ("page", "1".to_string()),
                    ("limit", limit.clamp(1, 20).to_string()),
                ],
            )
            .await?;
        let songs = parse_qq_songs(&data, "items");
        if songs.is_empty() && !query.trim().is_empty() {
            anyhow::bail!("没有搜到相关歌曲，请换个关键词试试");
        }
        Ok(songs)
    }

    async fn random_qq(&self, limit: usize) -> anyhow::Result<Vec<Song>> {
        let limit = limit.clamp(1, 100);
        let data = self
            .qq_request(
                "/recommend/toplist",
                &[("id", "26".to_string()), ("limit", limit.to_string())],
            )
            .await?;
        let mut songs = parse_qq_songs(&data, "songs");
        if songs.is_empty() {
            anyhow::bail!("QQ 音乐热歌榜暂时没有可播放的歌曲，请稍后再试");
        }
        songs.shuffle(&mut rand::thread_rng());
        songs.truncate(limit);
        Ok(songs)
    }

    async fn qq_song_detail(&self, song_id: &str) -> anyhow::Result<Song> {
        let data = self
            .qq_request(&format!("/getSongInfo/{song_id}"), &[])
            .await?;
        let track = data
            .get("response")
            .and_then(|response| response.get("songinfo"))
            .and_then(|songinfo| songinfo.get("data"))
            .and_then(|data| data.get("track_info"));
        let mut song = track.map(parse_qq_song).unwrap_or_else(|| Song {
            id: String::new(),
            name: String::new(),
            artists: Vec::new(),
            album: String::new(),
            duration_ms: None,
            fee: None,
        });
        // 详情只是元数据，缺失时仍可凭 mid 取播放链接。
        if song.id.is_empty() {
            song.id = song_id.to_string();
        }
        if song.name.is_empty() {
            song.name = song_id.to_string();
        }
        Ok(song)
    }

    async fn qq_song_url(&self, song_id: &str) -> anyhow::Result<String> {
        let configured = self.config.music.qq.quality.trim();
        let configured = if configured.is_empty() {
            "320"
        } else {
            configured
        };
        let mut qualities = vec![configured.to_string()];
        if configured != "128" {
            // 配置的音质不可用时退到 128K 再试一次。
            qualities.push("128".to_string());
        }
        let mut hint = None;
        for quality in qualities {
            let data = self
                .qq_request(&format!("/getMusicPlay/{song_id}"), &[("quality", quality)])
                .await?;
            if let Some(url) = qq_play_url(&data, song_id) {
                return Ok(url);
            }
            if hint.is_none() {
                hint = qq_play_hint(&data, song_id);
            }
        }
        match hint {
            Some(hint) => anyhow::bail!("这首歌曲当前无法播放：{hint}，可以换一首试试"),
            None => anyhow::bail!("这首歌曲暂时无法播放，可能受版权或会员限制，可以换一首试试"),
        }
    }

    async fn qq_playlists(&self) -> anyhow::Result<Vec<PlaylistSummary>> {
        let data = self.qq_request("/user/playlist", &[]).await?;
        let playlists = data
            .get("playlist")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let playlists = playlists
            .iter()
            .map(parse_qq_playlist)
            .filter(|playlist| !playlist.id.is_empty())
            .collect::<Vec<_>>();
        Ok(playlists)
    }

    async fn qq_playlist_songs(&self, tid: &str) -> anyhow::Result<Vec<Song>> {
        // 单页上限 100 首，按需翻页；上限防止异常响应导致无限请求。
        const PAGE_SIZE: usize = 100;
        const MAX_SONGS: usize = 500;
        let mut songs = Vec::new();
        let mut offset = 0_usize;
        loop {
            let data = self
                .qq_request(
                    "/user/playlist-detail",
                    &[
                        ("tid", tid.to_string()),
                        ("offset", offset.to_string()),
                        ("limit", PAGE_SIZE.to_string()),
                    ],
                )
                .await?;
            let page = parse_qq_songs(&data, "songs");
            let received = data
                .get("songs")
                .and_then(Value::as_array)
                .map(|items| items.len())
                .unwrap_or(0);
            let page_len = page.len();
            songs.extend(page);
            let more = data.get("more").and_then(Value::as_bool).unwrap_or(false);
            let total = data
                .get("total")
                .and_then(value_u64)
                .map(|total| total as usize)
                .unwrap_or(songs.len());
            if page_len == 0 || !more || songs.len() >= total || songs.len() >= MAX_SONGS {
                break;
            }
            offset += received.max(page_len);
        }
        if songs.is_empty() {
            anyhow::bail!("这个歌单里没有可播放的歌曲");
        }
        Ok(songs)
    }

    async fn qq_daily_songs(&self) -> anyhow::Result<Vec<Song>> {
        let data = self.qq_request("/user/daily-songs", &[]).await?;
        let songs = parse_qq_songs(&data, "songs");
        if songs.is_empty() {
            anyhow::bail!("今天的每日推荐暂时没有歌曲，请稍后再试");
        }
        Ok(songs)
    }

    /// 主动续期 QQ 服务端会话。会话真实 TTL 由上游决定（实测 3 天），只有进入
    /// 到期前几小时才会真正轮换，其余调用是 200 空操作。会话一旦过期就会被服务
    /// 端清理，只能人工重新扫码，所以必须后台定时保活，不能只在播放请求时顺带做。
    pub async fn refresh_qq_session(&self) -> anyhow::Result<()> {
        let base = self.config.music.qq.api_base_url.trim_end_matches('/');
        let mut url = Url::parse(base)
            .with_context(|| format!("music.qq.api_base_url 不是合法地址：{base}"))?;
        url.set_path("/login/refresh");
        let session = self.config.music.qq.session.trim();
        let mut request = self
            .client
            .post(url)
            .timeout(timeout_duration(self.config.music.qq.timeout_s));
        if !session.is_empty() {
            request = request.header("x-qq-session", session);
        }
        let response = request.send().await.with_context(|| {
            format!("无法连接 QQ 音乐服务 {base}，请检查 music.qq.api_base_url")
        })?;
        let status = response.status();
        let body = response.json::<Value>().await.unwrap_or(Value::Null);
        if status == reqwest::StatusCode::UNAUTHORIZED
            || body.get("code").and_then(Value::as_i64) == Some(401)
        {
            anyhow::bail!(
                "QQ 会话已过期，需要在 QQ 音乐服务上重新扫码登录并更新 agent.yaml 的 music.qq.session"
            );
        }
        anyhow::ensure!(
            status.is_success(),
            "QQ 会话续期返回异常状态（HTTP {}）",
            status.as_u16()
        );
        let code = body.get("code").and_then(Value::as_i64).unwrap_or(200);
        if code != 0 && code != 200 {
            let message = body
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("请求失败");
            anyhow::bail!("QQ 会话续期失败 {code}：{message}");
        }
        let data = body.get("data").cloned().unwrap_or(Value::Null);
        let rotated = data
            .get("rotated")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        match data.get("expiresAt").and_then(|value| value.as_i64()) {
            Some(expires_at_ms) => {
                let expires_at =
                    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(expires_at_ms)
                        .map(|moment| {
                            moment
                                .with_timezone(&chrono::Local)
                                .format("%Y-%m-%d %H:%M")
                                .to_string()
                        })
                        .unwrap_or_else(|| expires_at_ms.to_string());
                info!(expires_at = %expires_at, rotated, "QQ 会话保活成功");
            }
            None => info!(rotated, "QQ 会话保活成功"),
        }
        Ok(())
    }

    /// 每小时保活一次 QQ 会话，启动时立即执行一次。未启用 qq provider 或未配置
    /// session 时不启动。续期失败只记录日志，等下一轮重试，不影响其它功能。
    pub fn spawn_qq_keepalive(self: Arc<Self>) {
        let music = &self.config.music;
        if !music.enabled || music.provider.trim() != "qq" || music.qq.session.trim().is_empty() {
            return;
        }
        let service = Arc::clone(&self);
        tokio::spawn(async move {
            // interval 的第一次 tick 立即返回，因此启动时就完成一次续期检查。
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(3600));
            loop {
                ticker.tick().await;
                if let Err(err) = service.refresh_qq_session().await {
                    error!("QQ 会话保活失败：{err:#}");
                }
            }
        });
    }

    async fn netease_request(
        &self,
        path: &str,
        params: &[(&str, String)],
    ) -> anyhow::Result<Value> {
        require_music_enabled(&self.config)?;
        self.ensure_netease_server().await?;
        let cookie = self.read_cookie().await;
        let mut url = Url::parse(&self.config.music.netease.api_base_url)?;
        url.set_path(path);
        {
            let mut pairs = url.query_pairs_mut();
            for (key, value) in params {
                if !value.is_empty() {
                    pairs.append_pair(key, value);
                }
            }
            if let Some(cookie) = cookie {
                pairs.append_pair("cookie", &cookie);
            }
        }
        Ok(self
            .client
            .get(url)
            .timeout(timeout_duration(self.config.music.netease.timeout_s))
            .send()
            .await?
            .json::<Value>()
            .await?)
    }

    async fn navidrome_request(
        &self,
        path: &str,
        params: &[(&str, String)],
    ) -> anyhow::Result<Value> {
        let mut url = Url::parse(&self.config.music.navidrome.base_url)?;
        url.set_path(path);
        let (salt, token) = subsonic_token(&self.config.music.navidrome.password);
        {
            let mut pairs = url.query_pairs_mut();
            pairs
                .append_pair("u", &self.config.music.navidrome.username)
                .append_pair("t", &token)
                .append_pair("s", &salt)
                .append_pair("v", &self.config.music.navidrome.api_version)
                .append_pair("c", "xiaoai-agent")
                .append_pair("f", "json");
            for (key, value) in params {
                pairs.append_pair(key, value);
            }
        }
        let data = self
            .client
            .get(url)
            .timeout(timeout_duration(self.config.music.navidrome.timeout_s))
            .send()
            .await?
            .json::<Value>()
            .await?;
        let response = data
            .get("subsonic-response")
            .context("Invalid Navidrome response")?;
        if response.get("status").and_then(Value::as_str) != Some("ok") {
            anyhow::bail!(
                "{}",
                response
                    .get("error")
                    .and_then(|err| err.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Navidrome request failed")
            );
        }
        Ok(response.clone())
    }

    fn navidrome_stream_url(&self, song_id: &str) -> anyhow::Result<String> {
        let mut url = Url::parse(&self.config.music.navidrome.base_url)?;
        url.set_path("/rest/stream.view");
        let (salt, token) = subsonic_token(&self.config.music.navidrome.password);
        url.query_pairs_mut()
            .append_pair("u", &self.config.music.navidrome.username)
            .append_pair("t", &token)
            .append_pair("s", &salt)
            .append_pair("v", &self.config.music.navidrome.api_version)
            .append_pair("c", "xiaoai-agent")
            .append_pair("f", "json")
            .append_pair("id", song_id);
        Ok(url.to_string())
    }

    async fn ensure_netease_server(&self) -> anyhow::Result<()> {
        if self
            .client
            .get(format!(
                "{}/login/status",
                self.config.music.netease.api_base_url.trim_end_matches('/')
            ))
            .timeout(timeout_duration(3.0))
            .send()
            .await
            .is_ok()
        {
            return Ok(());
        }
        anyhow::bail!(
            "Netease API is not reachable at {}; run the API service externally and set music.netease.api_base_url",
            self.config.music.netease.api_base_url
        );
    }

    async fn read_cookie(&self) -> Option<String> {
        if let Some(cookie) = self.netease_cookie.lock().await.clone() {
            return Some(cookie);
        }
        let path = self.config.music.netease.cookie_file.as_ref()?;
        let text = tokio::fs::read_to_string(path).await.ok()?;
        serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| {
                value
                    .get("cookie")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
            })
            .or_else(|| Some(text.trim().to_string()))
            .filter(|text| !text.is_empty())
    }

    async fn remember_cookie_from_response(&self, data: &Value) {
        let Some(cookie) = data.get("cookie").and_then(Value::as_str) else {
            return;
        };
        *self.netease_cookie.lock().await = Some(cookie.to_string());
    }

    fn netease_phone(&self) -> String {
        if !self.config.music.netease.phone.trim().is_empty() {
            self.config.music.netease.phone.trim().to_string()
        } else {
            self.config.music.netease.account.trim().to_string()
        }
    }
}

fn split_many(text: &str) -> Vec<String> {
    text.split(['\n', ';', '；'])
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// QQ 音乐各接口返回的歌曲字段名不完全一致，这里按别名统一读取。
fn parse_qq_song(item: &Value) -> Song {
    Song {
        id: first_text(item, &["mid", "songmid", "songMid"]),
        name: first_text(item, &["name", "title", "songname", "songName"]),
        artists: qq_artists(item),
        album: qq_album(item),
        duration_ms: first_u64(item, &["interval", "duration"]).map(|value| {
            // interval 是秒；duration 可能是毫秒，按数值大小粗略区分。
            if value > 10_000 {
                value
            } else {
                value * 1000
            }
        }),
        fee: item.get("fee").cloned(),
    }
}

fn qq_album(item: &Value) -> String {
    match item.get("album") {
        Some(Value::String(album)) => album.clone(),
        Some(album) if album.is_object() => first_text(album, &["name", "title"]),
        _ => first_text(item, &["albumname", "album_name"]),
    }
}

fn qq_artists(item: &Value) -> Vec<String> {
    let Some(value) = item
        .get("singer")
        .or_else(|| item.get("singer_list"))
        .or_else(|| item.get("singers"))
    else {
        return Vec::new();
    };
    match value {
        Value::Array(list) => list
            .iter()
            .filter_map(|artist| match artist {
                Value::String(name) => Some(name.clone()),
                _ => {
                    let name = artist.get("name").and_then(Value::as_str)?;
                    Some(name.to_string())
                }
            })
            .filter(|name| !name.is_empty())
            .collect(),
        Value::String(name) if !name.is_empty() => vec![name.clone()],
        _ => Vec::new(),
    }
}

fn parse_qq_songs(data: &Value, key: &str) -> Vec<Song> {
    data.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(parse_qq_song)
                .filter(|song| !song.id.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn parse_qq_playlist(item: &Value) -> PlaylistSummary {
    PlaylistSummary {
        id: first_text(item, &["tid", "disstid", "dissid"]),
        name: first_text(
            item,
            &[
                "dissname", "title", "dirname", "dirName", "dir_name", "name",
            ],
        ),
        song_count: first_u64(
            item,
            &[
                "songnum",
                "song_num",
                "song_cnt",
                "songNum",
                "total_song_num",
            ],
        )
        .unwrap_or(0),
    }
}

/// 从 /getMusicPlay 响应中取出播放地址；歌曲 key 缺失时退化为第一条。
fn qq_play_url(data: &Value, song_mid: &str) -> Option<String> {
    let play_url = data.get("data")?.get("playUrl")?;
    if let Some(url) = play_url.get(song_mid).and_then(qq_entry_url) {
        return Some(url);
    }
    play_url.as_object()?.values().find_map(qq_entry_url)
}

fn qq_entry_url(entry: &Value) -> Option<String> {
    entry
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(ToString::to_string)
}

/// 取不到链接时的上游提示，可能是字符串或 `{ message }` 对象。
fn qq_play_hint(data: &Value, song_mid: &str) -> Option<String> {
    let play_url = data.get("data")?.get("playUrl")?;
    let entry = play_url
        .get(song_mid)
        .or_else(|| play_url.as_object()?.values().next())?;
    let restriction = entry.get("restriction")?;
    let hint = restriction.get("hint")?;
    match hint {
        Value::String(message) => Some(message.clone()),
        _ => hint
            .get("message")
            .and_then(Value::as_str)
            .map(ToString::to_string),
    }
}

fn normalize_playlist_name(name: &str) -> String {
    name.chars()
        .filter(|ch| !ch.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn first_text(item: &Value, keys: &[&str]) -> String {
    for key in keys {
        let Some(value) = item.get(*key) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let text = value_string(value);
        if !text.trim().is_empty() && text != "null" {
            return text;
        }
    }
    String::new()
}

fn first_u64(item: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|key| item.get(*key).and_then(value_u64))
}

fn value_u64(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        value
            .as_str()
            .and_then(|text| text.trim().parse::<u64>().ok())
    })
}

fn parse_netease_song(item: &Value) -> Song {
    Song {
        id: value_string(&item["id"]),
        name: value_string(&item["name"]),
        artists: item
            .get("ar")
            .or_else(|| item.get("artists"))
            .and_then(Value::as_array)
            .map(|artists| {
                artists
                    .iter()
                    .filter_map(|artist| artist.get("name").and_then(Value::as_str))
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        album: item
            .get("al")
            .or_else(|| item.get("album"))
            .and_then(|album| album.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        duration_ms: item
            .get("dt")
            .or_else(|| item.get("duration"))
            .and_then(Value::as_u64),
        fee: item.get("fee").cloned(),
    }
}

fn parse_navidrome_song(item: &Value) -> Song {
    let mut artists = item
        .get("artists")
        .and_then(Value::as_array)
        .map(|artists| {
            artists
                .iter()
                .filter_map(|artist| artist.get("name").and_then(Value::as_str))
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if artists.is_empty() {
        if let Some(artist) = item.get("artist").and_then(Value::as_str) {
            artists.push(artist.to_string());
        }
    }
    Song {
        id: value_string(&item["id"]),
        name: item
            .get("title")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        artists,
        album: item
            .get("album")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        duration_ms: item
            .get("duration")
            .and_then(Value::as_u64)
            .map(|seconds| seconds * 1000),
        fee: None,
    }
}

fn value_string(value: &Value) -> String {
    value
        .as_str()
        .map(ToString::to_string)
        .unwrap_or_else(|| value.to_string().trim_matches('"').to_string())
}

fn subsonic_token(password: &str) -> (String, String) {
    let mut bytes = [0_u8; 8];
    rand::thread_rng().fill_bytes(&mut bytes);
    let salt = bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let token = format!("{:x}", md5::compute(format!("{password}{salt}")));
    (salt, token)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        normalize_playlist_name, parse_qq_playlist, parse_qq_songs, qq_play_hint, qq_play_url,
    };

    #[test]
    fn parses_qq_search_response() {
        let data = json!({
            "code": 200,
            "type": "song",
            "page": 1,
            "total": 2,
            "more": false,
            "items": [
                {
                    "mid": "001abc",
                    "name": "晴天",
                    "singer": [{"mid": "002", "name": "周杰伦"}],
                    "album": {"mid": "003", "name": "叶惠美"},
                    "interval": 269,
                    "fee": 1
                },
                {
                    "songmid": "004def",
                    "title": "夜曲",
                    "singer": "周杰伦",
                    "album": "十一月的萧邦",
                    "duration": 227
                }
            ]
        });
        let songs = parse_qq_songs(&data, "items");
        assert_eq!(songs.len(), 2);
        assert_eq!(songs[0].id, "001abc");
        assert_eq!(songs[0].name, "晴天");
        assert_eq!(songs[0].artists, ["周杰伦"]);
        assert_eq!(songs[0].album, "叶惠美");
        assert_eq!(songs[0].duration_ms, Some(269_000));
        assert_eq!(songs[0].fee, Some(json!(1)));
        assert_eq!(songs[1].id, "004def");
        assert_eq!(songs[1].name, "夜曲");
        assert_eq!(songs[1].artists, ["周杰伦"]);
        assert_eq!(songs[1].album, "十一月的萧邦");
        assert_eq!(songs[1].duration_ms, Some(227_000));
    }

    #[test]
    fn parses_qq_play_url_when_available() {
        let data = json!({
            "data": {
                "playUrl": {
                    "001abc": {
                        "url": "https://dl.stream.qqmusic.qq.com/001abc.mp3",
                        "error": false,
                        "source": {"kind": "full", "protocol": "android-vkey"}
                    }
                }
            }
        });
        assert_eq!(
            qq_play_url(&data, "001abc").as_deref(),
            Some("https://dl.stream.qqmusic.qq.com/001abc.mp3")
        );
        assert!(qq_play_hint(&data, "001abc").is_none());
    }

    #[test]
    fn reports_qq_play_hint_when_url_is_empty() {
        let data = json!({
            "data": {
                "playUrl": {
                    "001abc": {
                        "url": "",
                        "error": "暂无播放链接",
                        "restriction": {
                            "key": "url_unavailable",
                            "hint": {
                                "key": "playback.reason-unconfirmed",
                                "message": "This song can't be played right now."
                            }
                        }
                    }
                }
            }
        });
        assert!(qq_play_url(&data, "001abc").is_none());
        assert_eq!(
            qq_play_hint(&data, "001abc").as_deref(),
            Some("This song can't be played right now.")
        );
    }

    #[test]
    fn parses_qq_user_playlists() {
        let data = json!({
            "code": 200,
            "playlist": [
                {"tid": 70001, "dirId": 10, "dirName": "通勤歌单", "songNum": 42},
                {"tid": "70002", "title": "收藏的歌单", "song_cnt": 7}
            ],
            "total": 2,
            "more": false
        });
        let playlists = data["playlist"]
            .as_array()
            .unwrap()
            .iter()
            .map(parse_qq_playlist)
            .collect::<Vec<_>>();
        assert_eq!(playlists.len(), 2);
        assert_eq!(playlists[0].id, "70001");
        assert_eq!(playlists[0].name, "通勤歌单");
        assert_eq!(playlists[0].song_count, 42);
        assert_eq!(playlists[1].id, "70002");
        assert_eq!(playlists[1].name, "收藏的歌单");
        assert_eq!(playlists[1].song_count, 7);
    }

    #[test]
    fn parses_qq_playlist_detail_songs() {
        let data = json!({
            "code": 200,
            "songs": [
                {
                    "mid": "song-a",
                    "name": "歌 A",
                    "singer": [{"name": "歌手一"}, {"name": "歌手二"}],
                    "album": {"name": "专辑"},
                    "interval": 180
                }
            ],
            "total": 1,
            "more": false
        });
        let songs = parse_qq_songs(&data, "songs");
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].id, "song-a");
        assert_eq!(songs[0].name, "歌 A");
        assert_eq!(songs[0].artists, ["歌手一", "歌手二"]);
        assert_eq!(songs[0].album, "专辑");
        assert_eq!(songs[0].duration_ms, Some(180_000));
    }

    #[test]
    fn normalizes_playlist_names_for_matching() {
        assert_eq!(normalize_playlist_name(" My Playlist "), "myplaylist");
        assert_eq!(normalize_playlist_name("通勤 歌单"), "通勤歌单");
    }
}
