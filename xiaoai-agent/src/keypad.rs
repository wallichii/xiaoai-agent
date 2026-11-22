//! LX06 触摸键（adc_keypad）监听。
//!
//! 只读 evdev，不做 EVIOCGRAB：原生 touchpad 仍然处理音量、静音和长按复位，
//! 这里只把「播放/暂停」和「静音」的按下事件送进主循环，用于播报期间打断。
//! 音量键完全交给原生处理，本模块不产生事件。

use std::io::Read;

use tokio::sync::mpsc;
use tracing::{info, warn};

const EV_KEY: u16 = 1;
/// 播放/暂停。LX06 固件实际报的是 KEY_VOLUMEDOWN(114)，按键名对应会认错。
const KEY_PLAY_PAUSE: u16 = 114;
/// 麦克风静音。LX06 固件实际报的是 KEY_HOME(102)。
const KEY_MUTE: u16 = 102;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeypadEvent {
    PlayPause,
    Mute,
}

/// 启动后台线程读取按键节点。节点不存在时只记日志，sender 随线程结束被丢弃，
/// 主循环的接收分支随之失效。
pub fn spawn(tx: mpsc::Sender<KeypadEvent>) {
    tokio::task::spawn_blocking(move || read_loop(tx));
}

fn read_loop(tx: mpsc::Sender<KeypadEvent>) {
    let Some(path) = discover_node() else {
        warn!("adc_keypad input device not found; touch keys cannot interrupt the agent");
        return;
    };
    let mut file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(err) => {
            warn!(path = %path, %err, "failed to open keypad input device");
            return;
        }
    };

    let layout = Layout::new();
    let mut buf = vec![0u8; layout.size];
    info!(path = %path, "listening for keypad presses");
    loop {
        if let Err(err) = file.read_exact(&mut buf) {
            warn!(%err, "keypad read failed; stopping keypad listener");
            return;
        }
        if let Some(event) = decode_record(&buf, layout) {
            if tx.blocking_send(event).is_err() {
                return;
            }
        }
    }
}

/// 从 /proc/bus/input/devices 找 adc_keypad 的 event 节点。
/// 不能写死 event0：节点编号取决于固件，按设备名发现更稳。
fn discover_node() -> Option<String> {
    let content = std::fs::read_to_string("/proc/bus/input/devices").ok()?;
    parse_node(&content)
}

fn parse_node(content: &str) -> Option<String> {
    let mut is_keypad = false;
    for line in content.lines() {
        if let Some(name) = line.strip_prefix("N: Name=") {
            is_keypad = name.trim().trim_matches('"').contains("adc_keypad");
        } else if let Some(handlers) = line.strip_prefix("H: Handlers=") {
            // Handlers 在同一设备块内出现在 Name 之后，例如 "kbd event0"。
            if is_keypad {
                return handlers
                    .split_whitespace()
                    .find(|handler| handler.starts_with("event"))
                    .map(|handler| format!("/dev/input/{handler}"));
            }
        }
    }
    None
}

/// `struct input_event` 的字节布局：timeval（两个机器字）后接 u16 type、
/// u16 code、i32 value。64 位主机比 32 位 ARM 多 8 字节。
#[derive(Clone, Copy)]
struct Layout {
    size: usize,
    type_offset: usize,
    code_offset: usize,
    value_offset: usize,
}

impl Layout {
    const fn new() -> Self {
        if std::mem::size_of::<usize>() == 8 {
            Self {
                size: 24,
                type_offset: 16,
                code_offset: 18,
                value_offset: 20,
            }
        } else {
            Self {
                size: 16,
                type_offset: 8,
                code_offset: 10,
                value_offset: 12,
            }
        }
    }
}

fn decode_record(buf: &[u8], layout: Layout) -> Option<KeypadEvent> {
    let ty = u16::from_le_bytes([buf[layout.type_offset], buf[layout.type_offset + 1]]);
    let code = u16::from_le_bytes([buf[layout.code_offset], buf[layout.code_offset + 1]]);
    let value = i32::from_le_bytes([
        buf[layout.value_offset],
        buf[layout.value_offset + 1],
        buf[layout.value_offset + 2],
        buf[layout.value_offset + 3],
    ]);
    decode(ty, code, value)
}

fn decode(ty: u16, code: u16, value: i32) -> Option<KeypadEvent> {
    // 只取按下（1）；松开（0）和长按自动重复（2）都忽略。
    // 音量 +/− 分别是 139/115，完全交给原生 touchpad。
    if ty != EV_KEY || value != 1 {
        return None;
    }
    match code {
        KEY_PLAY_PAUSE => Some(KeypadEvent::PlayPause),
        KEY_MUTE => Some(KeypadEvent::Mute),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICES: &str = "\
I: Bus=0000 Vendor=0000 Product=0000 Version=0000
N: Name=\"Xiaomi mico auxiliary port\"
P: Phys=
S: Sysfs=/devices/virtual/input/input1
U: Uniq=
H: Handlers=event1
B: EV=1
B: KEY=0

I: Bus=0000 Vendor=0000 Product=0000 Version=0000
N: Name=\"adc_keypad\"
P: Phys=
S: Sysfs=/devices/virtual/input/input0
U: Uniq=
H: Handlers=kbd event0
B: EV=3
B: KEY=100000000000 0
";

    const ARM_LAYOUT: Layout = Layout {
        size: 16,
        type_offset: 8,
        code_offset: 10,
        value_offset: 12,
    };

    #[test]
    fn finds_adc_keypad_node() {
        assert_eq!(parse_node(DEVICES).as_deref(), Some("/dev/input/event0"));
        assert_eq!(parse_node(""), None);
    }

    #[test]
    fn maps_press_events_only() {
        assert_eq!(decode(1, 114, 1), Some(KeypadEvent::PlayPause));
        assert_eq!(decode(1, 102, 1), Some(KeypadEvent::Mute));
        assert_eq!(decode(1, 114, 0), None);
        assert_eq!(decode(1, 114, 2), None);
        assert_eq!(decode(1, 139, 1), None);
        assert_eq!(decode(1, 115, 1), None);
        assert_eq!(decode(0, 114, 1), None);
    }

    #[test]
    fn decodes_arm_input_event_record() {
        let mut buf = [0u8; 16];
        buf[8] = 1; // EV_KEY
        buf[10] = 114; // 播放/暂停
        buf[12] = 1; // 按下
        assert_eq!(
            decode_record(&buf, ARM_LAYOUT),
            Some(KeypadEvent::PlayPause)
        );
    }
}
