//! 问答历史：音箱 agent 只把问答写进 /tmp 日志，这里解析日志并持久化到 NAS。
//!
//! 日志由 tracing_subscriber 输出，关键事件是：
//! - `USER_ASR text=用户问题`
//! - `LLM_PROMPT ... reply=完整回答`
//! - `TURN_LATENCY ... total_ms=整轮耗时`
//! 字段顺序随 tracing 版本可能变化，因此解析时按标记查找而不是固定列位置。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

/// 历史保留条数，避免 NAS 上无限增长。
const KEEP: usize = 2000;

/// 后台自动同步间隔，页面用它展示“下次同步”。
pub const SYNC_INTERVAL_SECS: u64 = 60;

/// 一次同步的结果，供页面展示最近一次同步情况和下次同步时间。
#[derive(Clone, Debug, Serialize)]
pub struct SyncReport {
    /// 本地时区的完成时间，直接展示。
    pub at: String,
    pub epoch: i64,
    pub added: usize,
    pub total: usize,
    pub ok: bool,
    pub error: Option<String>,
    pub next_epoch: i64,
    pub interval_s: u64,
}

impl SyncReport {
    pub fn ok(added: usize, total: usize, next_epoch: i64) -> Self {
        Self::new(true, added, total, None, next_epoch)
    }

    pub fn failed(error: String, next_epoch: i64) -> Self {
        Self::new(false, 0, 0, Some(error), next_epoch)
    }

    fn new(ok: bool, added: usize, total: usize, error: Option<String>, next_epoch: i64) -> Self {
        let now = chrono::Local::now();
        Self {
            at: now.format("%Y-%m-%d %H:%M:%S").to_string(),
            epoch: now.timestamp(),
            added,
            total,
            ok,
            error,
            next_epoch,
            interval_s: SYNC_INTERVAL_SECS,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    /// 时间戳 + 序号，用于跨次同步去重。
    pub id: String,
    /// 日志里的原始时间戳。
    pub ts: String,
    /// 秒级时间戳，前端按本地时区显示。
    #[serde(default)]
    pub epoch: i64,
    pub user: String,
    pub reply: String,
    #[serde(default)]
    pub total_ms: u64,
}

pub struct HistoryStore {
    path: PathBuf,
}

impl HistoryStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 合并新解析出的问答，按 id 去重后落盘。返回（新增数，总数）。
    pub fn sync(&self, turns: Vec<Turn>) -> anyhow::Result<(usize, usize)> {
        let mut all = self.load_all()?;
        let mut ids: HashSet<String> = all.iter().map(|turn| turn.id.clone()).collect();
        let mut added = 0;
        for turn in turns {
            if ids.insert(turn.id.clone()) {
                all.push(turn);
                added += 1;
            }
        }
        let overflow = all.len().saturating_sub(KEEP);
        if overflow > 0 {
            all.drain(0..overflow);
        }
        if added > 0 || overflow > 0 {
            self.write_all(&all)?;
        }
        Ok((added, all.len()))
    }

    /// 按时间倒序查询，`q` 同时匹配问题与回答；`from`/`to` 为闭区间的秒级时间戳。
    /// 返回（当前页数据，筛选后的总数）。
    pub fn query(
        &self,
        q: &str,
        from: Option<i64>,
        to: Option<i64>,
        offset: usize,
        limit: usize,
    ) -> anyhow::Result<(Vec<Turn>, usize)> {
        let mut all = self.load_all()?;
        all.sort_by(|a, b| b.epoch.cmp(&a.epoch).then_with(|| b.ts.cmp(&a.ts)));
        let needle = q.trim().to_lowercase();
        let mut out = Vec::new();
        let mut total = 0;
        for turn in all {
            if from.is_some_and(|from| turn.epoch < from) {
                continue;
            }
            if to.is_some_and(|to| turn.epoch > to) {
                continue;
            }
            if !needle.is_empty()
                && !turn.user.to_lowercase().contains(&needle)
                && !turn.reply.to_lowercase().contains(&needle)
            {
                continue;
            }
            total += 1;
            if total > offset && out.len() < limit {
                out.push(turn);
            }
        }
        Ok((out, total))
    }

    pub fn load_all(&self) -> anyhow::Result<Vec<Turn>> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(err).with_context(|| format!("读取 {} 失败", self.path.display()))
            }
        };
        Ok(text.lines().filter_map(|line| parse_line(line)).collect())
    }

    fn write_all(&self, turns: &[Turn]) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("创建目录 {} 失败", parent.display()))?;
        }
        let mut text = String::new();
        for turn in turns {
            text.push_str(&serde_json::to_string(turn)?);
            text.push('\n');
        }
        let tmp = PathBuf::from(format!("{}.tmp", self.path.display()));
        fs::write(&tmp, text).with_context(|| format!("写入 {} 失败", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // 对话内容可能涉及隐私，只给运行用户读。
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &self.path)
            .with_context(|| format!("替换 {} 失败", self.path.display()))?;
        Ok(())
    }
}

fn parse_line(line: &str) -> Option<Turn> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    serde_json::from_str(line).ok()
}

/// 把 agent 日志解析成问答。多行回答会以续行形式出现在日志里，
/// 因此先按时间戳行首把事件合并成完整块。
pub fn parse_log(text: &str) -> Vec<Turn> {
    // agent 用 tracing_subscriber 默认格式写日志，时间戳和级别外面有 ANSI 颜色码。
    // 不先剥掉的话行首是 ESC 而不是数字，looks_like_head 会把每行都判成续行。
    let cleaned = strip_ansi(text);
    let mut events = Vec::new();
    let mut current: Option<String> = None;
    for line in cleaned.lines() {
        if looks_like_head(line) {
            if let Some(prev) = current.take() {
                events.push(prev);
            }
            current = Some(line.to_string());
        } else if let Some(buffer) = current.as_mut() {
            buffer.push('\n');
            buffer.push_str(line);
        }
        // 日志文件被 tail 截断时，开头可能是不完整事件，直接忽略即可。
    }
    if let Some(prev) = current {
        events.push(prev);
    }

    let mut turns: Vec<Turn> = Vec::new();
    let mut pending: Option<Turn> = None;
    let mut sequence = 0usize;

    for event in &events {
        let (ts, body) = split_head(event);
        if let Some(pos) = body.find("USER_ASR text=") {
            let user = body[pos + "USER_ASR text=".len()..].trim().to_string();
            if user.is_empty() {
                continue;
            }
            sequence += 1;
            pending = Some(Turn {
                id: format!("{ts}-{sequence}"),
                epoch: parse_epoch(&ts),
                ts,
                user,
                reply: String::new(),
                total_ms: 0,
            });
        } else if body.contains("LLM_PROMPT") {
            if let Some(mut turn) = pending.take() {
                if let Some(reply) = take_value(body, "reply=", "LLM_PROMPT") {
                    turn.reply = reply;
                    turns.push(turn);
                }
            }
        } else if body.contains("TURN_LATENCY") {
            if let Some(last) = turns.last_mut() {
                if let Some(total) = take_value(body, "total_ms=", "TURN_LATENCY") {
                    last.total_ms = total.parse().unwrap_or(0);
                }
            }
        }
    }
    turns
}

/// 去掉 CSI 转义序列（`ESC [ ... 终止字节`）。日志里的颜色码只在这里需要处理。
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
        }
    }
    out
}

/// tracing 默认时间戳形如 `2026-11-22T05:29:00.123456Z`。
fn looks_like_head(line: &str) -> bool {
    let bytes = line.as_bytes();
    bytes.len() > 20
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
}

fn split_head(event: &str) -> (String, &str) {
    match event.find(' ') {
        Some(index) => (event[..index].to_string(), &event[index..]),
        None => (String::new(), event),
    }
}

fn parse_epoch(ts: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(ts)
        .map(|dt| dt.timestamp())
        .unwrap_or(0)
}

/// 取字段值。tracing 可能把 message 放在字段前或字段后，尾部标记按需剥掉。
fn take_value(body: &str, key: &str, trailer: &str) -> Option<String> {
    let pos = body.find(key)?;
    let raw = body[pos + key.len()..].trim();
    let cleaned = raw.strip_suffix(trailer).unwrap_or(raw).trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fields_after_message() {
        let log = "\
2026-11-22T05:29:00.100000Z  INFO xiaoai_agent: USER_ASR text=今天天气怎么样
2026-11-22T05:29:03.200000Z  INFO xiaoai_agent::agent: LLM_PROMPT llm_ms=2100 history_len=1 first_sentence_len=8 reply=今天晴，最高 22 度
2026-11-22T05:29:09.300000Z  INFO xiaoai_agent: turn_id=1 capture_ms=100 total_ms=9000 TURN_LATENCY
";
        let turns = parse_log(log);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].user, "今天天气怎么样");
        assert_eq!(turns[0].reply, "今天晴，最高 22 度");
        assert_eq!(turns[0].total_ms, 9000);
        assert!(turns[0].epoch > 0);
    }

    #[test]
    fn parses_ansi_colored_log_and_local_offset_timestamp() {
        // 音箱上的实际格式：本地时区 + ANSI 颜色码。
        let log = "\
\u{1b}[2m2026-11-22T13:29:00.123456+08:00\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m \u{1b}[2mxiaoai_agent\u{1b}[0m\u{1b}[2m:\u{1b}[0m USER_ASR text=今天天气怎么样
\u{1b}[2m2026-11-22T13:29:03.200000+08:00\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m \u{1b}[2mxiaoai_agent::agent\u{1b}[0m\u{1b}[2m:\u{1b}[0m llm_ms=2100 reply=今天晴，最高 22 度 LLM_PROMPT
\u{1b}[2m2026-11-22T13:29:09.300000+08:00\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m \u{1b}[2mxiaoai_agent\u{1b}[0m\u{1b}[2m:\u{1b}[0m turn_id=1 total_ms=9000 TURN_LATENCY
";
        let turns = parse_log(log);
        assert_eq!(turns.len(), 1, "带颜色码的日志也要能解析");
        assert_eq!(turns[0].user, "今天天气怎么样");
        assert_eq!(turns[0].reply, "今天晴，最高 22 度");
        assert_eq!(turns[0].total_ms, 9000);
        assert!(turns[0].epoch > 0);
    }

    #[test]
    fn parses_message_before_fields_and_multiline_reply() {
        let log = "\
2026-11-22T05:30:00.100000Z  INFO xiaoai_agent: USER_ASR text=讲个笑话
2026-11-22T05:30:01.200000Z  INFO xiaoai_agent::agent: LLM_PROMPT reply=第一行
第二行 LLM_PROMPT
";
        let turns = parse_log(log);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].reply, "第一行\n第二行");
    }

    #[test]
    fn ignores_unrelated_lines_and_orphans() {
        let log = "\
noise
2026-11-22T05:31:00.100000Z  INFO xiaoai_agent: USER_ASR text=喂
2026-11-22T05:31:00.200000Z  INFO xiaoai_agent: LLM_PROMPT reply=  LLM_PROMPT
";
        let turns = parse_log(log);
        assert!(turns.is_empty());
    }

    #[test]
    fn dedupes_across_syncs() {
        let dir = std::env::temp_dir().join(format!("xc-history-{}", std::process::id()));
        let _ = fs::remove_file(&dir);
        let store = HistoryStore::new(dir.clone());
        let turn = Turn {
            id: "t-1".into(),
            ts: "2026-11-22T05:29:00Z".into(),
            epoch: 1,
            user: "你好".into(),
            reply: "你好".into(),
            total_ms: 0,
        };
        assert_eq!(store.sync(vec![turn.clone()]).unwrap(), (1, 1));
        assert_eq!(store.sync(vec![turn]).unwrap(), (0, 1));
        assert_eq!(store.query("你好", None, None, 0, 10).unwrap().0.len(), 1);
        let _ = fs::remove_file(&dir);
    }

    #[test]
    fn filters_by_time_and_pages() {
        let dir = std::env::temp_dir().join(format!("xc-history-page-{}", std::process::id()));
        let _ = fs::remove_file(&dir);
        let store = HistoryStore::new(dir.clone());
        let turns = (0..5)
            .map(|index| Turn {
                id: format!("t-{index}"),
                ts: format!("2026-11-22T0{index}:00:00Z"),
                epoch: 1_000 + index * 100,
                user: format!("问题 {index}"),
                reply: format!("回答 {index}"),
                total_ms: 0,
            })
            .collect();
        store.sync(turns).unwrap();
        // 倒序 + 分页：第 1 页两条，第 2 页两条。
        let (first, total) = store.query("", None, None, 0, 2).unwrap();
        assert_eq!(total, 5);
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].user, "问题 4");
        let (second, _) = store.query("", None, None, 2, 2).unwrap();
        assert_eq!(second[0].user, "问题 2");
        // 时间闭区间筛选。
        let (window, total) = store.query("", Some(1_100), Some(1_300), 0, 10).unwrap();
        assert_eq!(total, 3);
        assert_eq!(window.len(), 3);
        assert_eq!(window.last().unwrap().user, "问题 1");
        let _ = fs::remove_file(&dir);
    }
}
