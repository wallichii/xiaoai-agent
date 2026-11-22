//! 音箱固件运行日志：通过 SSH 只读查看、搜索与导出。
//!
//! LX06 固件的 syslog-ng 写入 /var/log/messages（/var 是指向 /tmp 的软链，
//! 所以实时日志在 tmpfs 上）；`easy_logcut` 每 5 分钟检查一次，超过 1MB 就压缩
//! 轮转到 /data/log/messages.<N>.gz，/data/log 总量由脚本兜底裁剪，不会写满闪存。
//! 本项目的 Agent/TTS/启动器日志由 `start-agent.sh` 按一周轮转成同目录下的
//! `<日志>.<时间戳>.gz`，各保留最近 4 份，另有体积兜底上限。
//! 本模块只负责读取这些文件，不在音箱上写任何东西。

use std::time::Duration;

use anyhow::bail;
use serde_json::{json, Value};

use crate::speaker::{sh_quote, Speaker};

/// (目录, 种类)：firmware = 固件 easy_logcut 归档，weekly = 本项目一周轮转归档。
const ARCHIVE_DIRS: [(&str, &str); 3] = [
    ("/data/log", "firmware"),
    ("/tmp/xiaoai-agent", "weekly"),
    ("/data/open-xiaoai", "weekly"),
];

/// 页面下拉框里的固定日志源。
pub fn sources() -> Vec<Value> {
    vec![
        json!({"path": "/var/log/messages", "label": "固件 syslog（实时，重启后清空）"}),
        json!({"path": "/tmp/xiaoai-agent/xiaoai-agent.log", "label": "Agent 运行日志（实时，一周轮转）"}),
        json!({"path": "/tmp/xiaoai-agent/tts.log", "label": "TTS 播报日志（一周轮转）"}),
        json!({"path": "/data/open-xiaoai/xiaoai-agent-launcher.log", "label": "启动器日志（/data，一周轮转）"}),
    ]
}

/// 校验请求的文件路径：/var/log、/data/log 下的任意文件（固件 syslog 及其归档），
/// 或 /tmp/xiaoai-agent、/data/open-xiaoai 下的日志文件与一周轮转档。
/// 后两个目录混放着二进制等其他文件，所以只放行 `.log` 与 `.log.<时间戳>.gz`。
pub fn check_path(path: &str) -> anyhow::Result<()> {
    let trimmed = path.trim();
    let log_named = trimmed.ends_with(".log") || is_log_archive(trimmed);
    let ok = trimmed.starts_with("/var/log/")
        || trimmed.starts_with("/data/log/")
        || (trimmed.starts_with("/tmp/xiaoai-agent/") || trimmed.starts_with("/data/open-xiaoai/"))
            && log_named;
    if trimmed.is_empty() || !trimmed.starts_with('/') || trimmed.contains("..") || !ok {
        bail!(
            "只允许读取 /var/log、/data/log 下的文件，\
             或 /tmp/xiaoai-agent、/data/open-xiaoai 下的 .log / .log.<时间戳>.gz"
        );
    }
    Ok(())
}

/// 一周轮转档的命名：`<日志文件>.log.<YYYYmmddHHMMSS>.gz`。
fn is_log_archive(path: &str) -> bool {
    let Some(stem) = path.strip_suffix(".gz") else {
        return false;
    };
    match stem.rsplit_once('.') {
        Some((base, stamp)) => {
            base.ends_with(".log")
                && !stamp.is_empty()
                && stamp.bytes().all(|byte| byte.is_ascii_digit())
        }
        None => false,
    }
}

/// 读取远端日志尾部：先按关键词过滤，再取尾部 N 行，并限制最大字节数。
/// 关键词按字面量匹配（grep -F），避免用户输入被当成正则。
pub async fn read(
    speaker: &Speaker,
    path: &str,
    query: &str,
    lines: usize,
    max_bytes: u64,
) -> anyhow::Result<String> {
    check_path(path)?;
    let lines = lines.clamp(1, 20000);
    let reader = if path.ends_with(".gz") {
        format!("zcat {}", sh_quote(path))
    } else {
        format!("cat {}", sh_quote(path))
    };
    let query = query.trim();
    let script = if query.is_empty() {
        format!("{reader} 2>&1 | tail -n {lines}")
    } else {
        format!(
            "{reader} 2>&1 | grep -F -- {} | tail -n {lines}",
            sh_quote(query)
        )
    };
    let out = speaker
        .run_with_timeout(&script, Duration::from_secs(60))
        .await?;
    // grep 没有命中时退出码为 1，这是正常空结果。
    if out.code != 0 && out.code != 1 && out.stdout.trim().is_empty() {
        bail!("读取 {path} 失败: {}", out.stderr.trim());
    }
    let mut text = clean(&out.stdout);
    if text.len() as u64 > max_bytes {
        let mut start = text.len() - max_bytes as usize;
        // 按整行截断，避免开头出现半行。
        if let Some(pos) = text[start..].find('\n') {
            start += pos + 1;
        }
        text = text[start..].to_string();
    }
    Ok(text)
}

/// 去掉 ANSI 颜色码（agent 日志带 tracing 调色板），并把 CRLF 归一成 LF。
fn clean(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            continue;
        }
        if ch == '\u{1b}' {
            // ESC [ ... m
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if next == 'm' {
                        break;
                    }
                }
                continue;
            }
            continue;
        }
        out.push(ch);
    }
    out
}

/// 列出轮转归档：固件 syslog 的 `/data/log/messages.N.gz`（约 48 小时），
/// 以及本项目按一周轮转出来的 `*.log.<时间戳>.gz`（就放在各自日志旁边）。
pub async fn archives(speaker: &Speaker) -> anyhow::Result<Vec<Value>> {
    let script = ARCHIVE_DIRS
        .iter()
        .map(|(dir, _)| format!("ls -l {} 2>/dev/null", sh_quote(dir)))
        .collect::<Vec<_>>()
        .join("; printf '\\n@@SPLIT@@\\n'; ");
    let out = speaker
        .run_with_timeout(&script, Duration::from_secs(30))
        .await?;
    Ok(parse_archives(&out.stdout))
}

fn parse_archives(text: &str) -> Vec<Value> {
    let mut firmware = Vec::new();
    let mut weekly = Vec::new();
    for (index, block) in text.split("@@SPLIT@@").enumerate() {
        let Some((dir, kind)) = ARCHIVE_DIRS.get(index) else {
            continue;
        };
        for line in block.lines() {
            // busybox ls -l: "-rw-r--r-- 1 root root 160955 Nov 22 19:15 messages.0.gz"
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 9 {
                continue;
            }
            let Ok(size) = cols[4].parse::<u64>() else {
                continue;
            };
            let name = cols[8];
            let keep = if *kind == "firmware" {
                name.starts_with("messages") && name.ends_with(".gz")
            } else {
                is_log_archive(name)
            };
            if !keep {
                continue;
            }
            let item = json!({
                "path": format!("{dir}/{name}"),
                "name": name,
                "kind": kind,
                "size": size,
                "mtime": format!("{} {} {}", cols[5], cols[6], cols[7]),
            });
            if *kind == "firmware" {
                firmware.push(item);
            } else {
                weekly.push(item);
            }
        }
    }
    // 固件档 0 是最新一档，按序号排；每周归档按档名里的时间戳倒序（新的在前）。
    firmware.sort_by_key(|item| {
        item["name"]
            .as_str()
            .and_then(|name| {
                name.trim_start_matches("messages.")
                    .trim_end_matches(".gz")
                    .parse::<u32>()
                    .ok()
            })
            .unwrap_or(u32::MAX)
    });
    weekly.sort_by(|a, b| archive_stamp(&b["name"]).cmp(&archive_stamp(&a["name"])));
    firmware.extend(weekly);
    firmware
}

/// 取一周轮转档名末尾的时间戳；解析不出来记为 0（排在最后）。
fn archive_stamp(name: &Value) -> u64 {
    name.as_str()
        .and_then(|name| name.strip_suffix(".gz"))
        .and_then(|stem| stem.rsplit_once('.'))
        .and_then(|(_, stamp)| stamp.parse::<u64>().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{check_path, clean, parse_archives};

    #[test]
    fn allows_only_log_directories() {
        assert!(check_path("/var/log/messages").is_ok());
        assert!(check_path("/data/log/messages.0.gz").is_ok());
        assert!(check_path("/tmp/xiaoai-agent/xiaoai-agent.log").is_ok());
        assert!(check_path("/data/open-xiaoai/xiaoai-agent-launcher.log").is_ok());
        assert!(check_path("/data/open-xiaoai/xiaoai-agent-launcher.log.20261122.gz").is_ok());
        assert!(check_path("/tmp/xiaoai-agent/tts.log.20261122.gz").is_ok());
        assert!(check_path("/data/open-xiaoai/agent.yaml").is_err());
        assert!(check_path("/data/open-xiaoai/env.sh").is_err());
        // /tmp 不再整目录放行：运行时目录里的二进制和 tmpfs 上的其他文件都拒绝。
        assert!(check_path("/tmp/xiaoai-agent/xiaoai-agent").is_err());
        assert!(check_path("/tmp/xiaoai-agent/pns").is_err());
        assert!(check_path("/tmp/other.log").is_err());
        assert!(check_path("/tmp/mico_aivs_lab/usock/speech.usock").is_err());
        assert!(check_path("").is_err());
        assert!(check_path("messages").is_err());
        assert!(check_path("/etc/passwd").is_err());
        assert!(check_path("/tmp/../../etc/shadow").is_err());
    }

    #[test]
    fn parses_both_archive_kinds() {
        let text = concat!(
            "total 200\n",
            "-rw-r--r-- 1 root root 160955 Nov 22 19:15 messages.0.gz\n",
            "-rw-r--r-- 1 root root 90123 Nov 21 03:10 messages.14.gz\n",
            "@@SPLIT@@\n",
            "total 60\n",
            "-rw------- 1 root root 1512345 Nov 22 20:00 xiaoai-agent.log\n",
            "-rw-r--r-- 1 root root 60123 Nov 15 20:00 xiaoai-agent.log.20261115200000.gz\n",
            "-rw-r--r-- 1 root root 512 Nov 22 20:03 tts.log.20261122200302.gz\n",
            "@@SPLIT@@\n",
            "total 8\n",
            "-rw-r--r-- 1 root root 1300 Nov 22 20:00 xiaoai-agent-launcher.log\n",
            "-rw-r--r-- 1 root root 240 Nov 15 20:00 xiaoai-agent-launcher.log.20261115200002.gz\n",
            "-rw-r--r-- 1 root root 7000000 Nov 22 10:00 xiaoai-agent.gz\n",
        );
        let items = parse_archives(text);
        let paths: Vec<&str> = items
            .iter()
            .map(|item| item["path"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(
            paths,
            vec![
                "/data/log/messages.0.gz",
                "/data/log/messages.14.gz",
                "/tmp/xiaoai-agent/tts.log.20261122200302.gz",
                "/data/open-xiaoai/xiaoai-agent-launcher.log.20261115200002.gz",
                "/tmp/xiaoai-agent/xiaoai-agent.log.20261115200000.gz",
            ]
        );
        assert_eq!(items[0]["kind"], "firmware");
        assert_eq!(items[2]["kind"], "weekly");
    }

    #[test]
    fn strips_ansi_and_cr() {
        assert_eq!(
            clean("\u{1b}[2m2026\u{1b}[0m INFO ok\r\n"),
            "2026 INFO ok\n"
        );
    }
}
