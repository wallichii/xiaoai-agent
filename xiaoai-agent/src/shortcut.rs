//! 高频播控口令的快捷通道。
//!
//! 「停止播放 / 下一首 / 换台」这类短命令不需要模型决策：ASR 文本整句精确
//! 命中词表时直接调用播控，跳过 LLM 的一到两次往返，把这类轮次的响应从
//! 秒级压到毫秒级。
//!
//! 刻意只做**整句精确匹配**（归一化去标点后全等），不做包含匹配——
//! 「帮我播放下一首周杰伦的歌」必须留给模型去搜歌，而不是被当成换一首。

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Shortcut {
    /// 停止播放：音乐和电台一起停（用户不区分当前是哪个源）。
    StopAll,
    /// 明确针对电台的停止。
    StopRadio,
    Pause,
    Resume,
    NextSong,
    NextStation,
}

/// 归一化：去掉空白与标点、转小写、剥离句尾语气词。
/// 注意不剥「了」——「不播了」里它是命令语义的一部分。
fn normalize(text: &str) -> String {
    let mut collapsed: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .filter(|c| {
            !matches!(
                c,
                '。' | '，' | ',' | '、' | '！' | '!' | '？' | '?' | '~' | '～' | '；' | ';' | '：' | ':' | '.'
            )
        })
        .flat_map(char::to_lowercase)
        .collect();
    loop {
        let Some(stripped) = collapsed.strip_suffix(['吧', '呀', '啊', '呗', '呢', '嘛']) else {
            break;
        };
        let trimmed = stripped.to_string();
        collapsed = trimmed;
    }
    collapsed
}

pub fn match_shortcut(text: &str) -> Option<Shortcut> {
    let key = normalize(text);
    if key.is_empty() {
        return None;
    }
    let shortcut = match key.as_str() {
        "停止播放" | "别播放了" | "不播放了" | "别播了" | "不播了" | "停掉播放" | "关闭播放"
        | "退出播放" | "停止音乐播放" | "关掉音乐" | "关闭音乐" => Shortcut::StopAll,
        "停止电台" | "关闭电台" | "关掉电台" | "退出电台" | "不播电台" | "不听电台了"
        | "电台停止" | "把电台关了" | "关掉广播" | "停止广播" => Shortcut::StopRadio,
        "暂停" | "暂停播放" | "先暂停" | "暂停一下" | "暂停音乐" | "音乐暂停" => Shortcut::Pause,
        "继续播放" | "恢复播放" | "接着播" | "接着放" | "继续放歌" | "继续放" => Shortcut::Resume,
        "下一首" | "下一首歌" | "切歌" | "换一首" | "换首歌" | "换一首歌" | "放下一首"
        | "跳过这首" => Shortcut::NextSong,
        "换台" | "换电台" | "下一个电台" | "下一台" | "电台换台" | "下一个频道"
        | "听下一个电台" | "换个电台" => Shortcut::NextStation,
        _ => return None,
    };
    Some(shortcut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_punctuation_and_particles() {
        assert_eq!(match_shortcut("停止播放。"), Some(Shortcut::StopAll));
        assert_eq!(match_shortcut("下一首，吧！"), Some(Shortcut::NextSong));
        assert_eq!(match_shortcut("  换台  "), Some(Shortcut::NextStation));
    }

    #[test]
    fn long_sentences_fall_through_to_llm() {
        // 包含关键词但整句不等：必须交给模型处理。
        assert_eq!(match_shortcut("帮我播放下一首周杰伦的歌"), None);
        assert_eq!(match_shortcut("继续讲刚才的故事"), None);
        assert_eq!(match_shortcut("暂停一下，我想打电话"), None);
    }

    #[test]
    fn radio_and_music_stop_are_distinct() {
        assert_eq!(match_shortcut("关闭电台"), Some(Shortcut::StopRadio));
        assert_eq!(match_shortcut("关闭音乐"), Some(Shortcut::StopAll));
    }

    #[test]
    fn empty_and_noise_never_hit() {
        assert_eq!(match_shortcut(""), None);
        assert_eq!(match_shortcut("。。。"), None);
        assert_eq!(match_shortcut("嗯"), None);
    }
}
