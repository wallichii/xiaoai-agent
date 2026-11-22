//! 闹钟时间换算与展示。设备端 alarmd 才是唯一事实来源，这里只负责把
//! Web 表单值换算成它要的 Unix 时间戳和 circle 枚举。

use chrono::TimeZone;
use chrono_tz::Tz;
use serde_json::{json, Value};

pub fn parse_time(
    raw: &str,
    tz: &Tz,
    now: &chrono::DateTime<Tz>,
    once: bool,
) -> Result<i64, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("时间不能为空".into());
    }
    if raw.len() >= 9 && raw.chars().all(|c| c.is_ascii_digit()) {
        return raw.parse::<i64>().map_err(|_| "时间戳格式错误".to_string());
    }
    let naive = if let Ok(v) = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M") {
        v
    } else if let Ok(v) = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M") {
        v
    } else if let Ok(t) = chrono::NaiveTime::parse_from_str(raw, "%H:%M") {
        let mut naive = now.date_naive().and_time(t);
        // 一次性闹钟如果今天的时刻已经过去，顺延到明天；重复闹钟由 alarmd 推算下次。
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
        return Err(format!("时间 {raw} 已过"));
    }
    Ok(ts)
}

pub fn circle_value(repeat: &str) -> Option<i64> {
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

pub fn circle_name(circle: i64) -> &'static str {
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

pub fn payload(kind: &str, timestamp: i64, circle: i64, label: &str, volume: u64) -> Value {
    json!({
        "type": kind,
        "timestamp": timestamp,
        "circle": circle,
        "volume": volume,
        "event": label,
        "extra": "",
        "behavior": "",
        "ringtone_query": "",
        "ringtone_type": "",
        "display_txt": "",
        "time_reminder": "",
    })
}

fn format_time(ts: i64, tz: &Tz) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(tz).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// 统一成前端直接渲染的结构，附带格式化后的时间和下次触发说明。
pub fn format_alarm(item: &Value, tz: &Tz) -> Value {
    let ts = item.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
    let circle = item.get("circle").and_then(Value::as_i64).unwrap_or(-1);
    json!({
        "id": item.get("id").cloned().unwrap_or(Value::Null),
        "time": format_time(ts, tz),
        "timestamp": ts,
        "repeat": circle_name(circle),
        "label": item.get("event").cloned().unwrap_or(json!("")),
        "volume": item.get("volume").cloned().unwrap_or(Value::Null),
        "status": item.get("status").cloned().unwrap_or(Value::Null),
    })
}

pub fn format_timer(item: &Value, tz: &Tz, now: i64) -> Value {
    let ts = item.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
    json!({
        "id": item.get("id").cloned().unwrap_or(Value::Null),
        "ends_at": format_time(ts, tz),
        "remaining_s": (ts - now).max(0),
        "label": item.get("event").cloned().unwrap_or(json!("")),
        "volume": item.get("volume").cloned().unwrap_or(Value::Null),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> chrono::DateTime<Tz> {
        use chrono::TimeZone;
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let naive = chrono::NaiveDate::from_ymd_opt(2026, 3, 11)
            .unwrap()
            .and_hms_opt(23, 30, 0)
            .unwrap();
        tz.from_local_datetime(&naive).unwrap()
    }

    #[test]
    fn once_rolls_to_tomorrow_when_past() {
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let now = now().with_timezone(&tz);
        let ts = parse_time("07:30", &tz, &now, true).unwrap();
        assert_eq!(format_time(ts, &tz), "2026-03-12 07:30");
    }

    #[test]
    fn repeat_keeps_today_as_base() {
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let now = now().with_timezone(&tz);
        let ts = parse_time("07:30", &tz, &now, false).unwrap();
        assert_eq!(format_time(ts, &tz), "2026-03-11 07:30");
    }

    #[test]
    fn circle_maps_both_ways() {
        assert_eq!(circle_value("everyday"), Some(1));
        assert_eq!(circle_name(1), "everyday");
        assert_eq!(circle_value("weekly"), None);
    }
}
