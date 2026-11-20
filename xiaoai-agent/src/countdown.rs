//! 倒计时的阶段性播报。
//!
//! alarmd 的 `type=timer` 只负责到点响铃，中途不会提醒。这里在 agent 侧维护一份
//! 倒计时列表（以 `/data/timer` 为持久化来源，进程重启后 restore 重建），
//! 按剩余时间主动 TTS 播报：长倒计时提醒一半与 10 分钟节点，最后一分钟每 10 秒
//! 报一次剩余秒数。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

use crate::device::Device;

/// 最后一分钟按该间隔播报剩余秒数。
const FINAL_MINUTE_STEP: i64 = 10;

struct Entry {
    id: String,
    deadline: i64,
    /// 设定时的总时长，提醒点由它推导，避免随剩余时间漂移。
    total: i64,
    label: String,
    /// 已经播报过的提醒点，避免同一次提醒重复触发。
    announced: HashSet<i64>,
}

#[derive(Clone)]
pub struct CountdownManager {
    entries: Arc<Mutex<Vec<Entry>>>,
    device: Device,
}

impl CountdownManager {
    pub fn new(device: Device) -> Self {
        Self {
            entries: Arc::new(Mutex::new(Vec::new())),
            device,
        }
    }

    /// 启动守护任务。500ms 轮询一次，误差不超过半秒，开销可忽略。
    pub fn spawn(self: &Arc<Self>) {
        let this = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(500));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                this.step().await;
            }
        });
    }

    pub async fn add(&self, id: &str, deadline: i64, label: &str) {
        if id.is_empty() {
            return;
        }
        let mut entries = self.entries.lock().await;
        entries.retain(|entry| entry.id != id);
        entries.push(Entry {
            id: id.to_string(),
            deadline,
            total: (deadline - unix_now()).max(0),
            label: label.to_string(),
            announced: HashSet::new(),
        });
    }

    pub async fn remove(&self, id: &str) {
        let mut entries = self.entries.lock().await;
        entries.retain(|entry| entry.id != id);
    }

    /// 从设备恢复现存倒计时（进程重启、OOM 后自愈时用）。
    pub async fn restore(&self) {
        match crate::tools::alarm_query_list("timer").await {
            Ok(items) => {
                for item in items {
                    let id = item.get("id").and_then(Value::as_str).unwrap_or("");
                    let deadline = item.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
                    let label = item.get("event").and_then(Value::as_str).unwrap_or("");
                    if deadline > unix_now() {
                        self.add(id, deadline, label).await;
                    }
                }
                debug!("countdown restored");
            }
            Err(err) => warn!(%err, "failed to restore countdowns"),
        }
    }

    async fn step(&self) {
        let now = unix_now();
        let mut announcements: Vec<i64> = Vec::new();
        {
            let mut entries = self.entries.lock().await;
            // 到点后交给 alarmd 的 timer 响铃，这里只负责提前提醒。
            entries.retain(|entry| entry.deadline > now);
            for entry in entries.iter_mut() {
                let remaining = entry.deadline - now;
                for milestone in milestones(entry.total) {
                    if remaining <= milestone && entry.announced.insert(milestone) {
                        announcements.push(milestone);
                    }
                }
            }
        }
        for milestone in announcements {
            let text = if milestone >= 60 {
                format!("还有{}分钟", milestone / 60)
            } else {
                format!("还有{}秒", milestone)
            };
            info!(milestone, %text, "COUNTDOWN_ANNOUNCE");
            let _ = self.device.speak(&text).await;
        }
    }
}

/// 提醒点（剩余秒数，降序）：
/// - 长倒计时在一半处提醒，超过 10 分钟的再加一次 10 分钟提醒；
/// - 最后一分钟每 10 秒报一次（60、50……10 秒）。
fn milestones(total: i64) -> Vec<i64> {
    let mut points = Vec::new();
    if total >= 300 {
        let half = ((total / 2 + 30) / 60) * 60;
        if half > 90 {
            points.push(half);
        }
    }
    if total > 600 {
        points.push(600);
    }
    let mut step = FINAL_MINUTE_STEP;
    while step <= 60 {
        points.push(step);
        step += FINAL_MINUTE_STEP;
    }
    // 总时长本来就不足某个提醒点时不要报（例如 5 秒倒计时不该说"还有10秒"）。
    points.retain(|point| *point <= total);
    points.sort_unstable_by(|a, b| b.cmp(a));
    points.dedup();
    points
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_countdown_announces_half_ten_minutes_and_final_minute() {
        // 30 分钟：15 分钟、10 分钟，然后 60/50/…/10 秒。
        let points = milestones(1800);
        assert!(points.contains(&900), "half of 30min is 15min: {points:?}");
        assert!(points.contains(&600), "10min mark missing: {points:?}");
        assert!(points.contains(&60));
        assert!(points.contains(&10));
        assert_eq!(points.iter().filter(|p| **p <= 60).count(), 6);
    }

    #[test]
    fn final_minute_is_announced_every_ten_seconds() {
        // 90 秒：没有一半提醒，只有 60/50/…/10 秒。
        let points = milestones(90);
        assert_eq!(points, vec![60, 50, 40, 30, 20, 10]);
    }

    #[test]
    fn short_countdown_skips_points_longer_than_itself() {
        // 25 秒：只报 20/10 秒。
        assert_eq!(milestones(25), vec![20, 10]);
        // 5 秒：什么都不报，直接到点响铃。
        assert!(milestones(5).is_empty());
    }
}
