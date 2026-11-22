#!/bin/sh
# LX06 TTS: 用固件自带 jshn 解析 mibrain 返回的嵌套 JSON，始终返回 0。
# 用法：tts.sh {text}            合成并播放，阻塞到播放结束
#       tts.sh --synth {text}    只合成，stdout 输出音频文件路径（供 agent 预合成剩余文本）
# 临时埋点：把 speak 阻塞时长拆成 合成 / 准备 / 播放 三段（原版备份 /tmp/tts.sh.orig）。
. /usr/share/libubox/jshn.sh

LOG=/tmp/xiaoai-agent/tts.log
now() { cut -d' ' -f1 /proc/uptime; }

mode=play
if [ "$1" = "--synth" ]; then
  mode=synth
  shift
fi

text=$(printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g')
t0=$(now)
res=$(ubus call mibrain text_to_speech "{\"text\":\"$text\",\"save\":1}" 2>/dev/null)
t1=$(now)
[ -n "$res" ] || { echo "TTS_TIMING t0=$t0 t1=$t1 empty=1" >> "$LOG"; exit 0; }

json_init
json_load "$res"
json_get_var info info
json_cleanup

json_init
json_load "$info"
json_get_var path path
json_cleanup

if [ -z "$path" ]; then
  echo "TTS_TIMING t0=$t0 t1=$t1 nopath=1" >> "$LOG"
  exit 0
fi

if [ "$mode" = synth ]; then
  awk -v t0="$t0" -v t1="$t1" \
    'BEGIN{printf "TTS_SYNTH synth_ms=%.0f\n", (t1-t0)*1000}' >> "$LOG"
  echo "$path"
  exit 0
fi

t2=$(now)
bytes=$(wc -c < "$path" 2>/dev/null)
/usr/bin/mphelper pause >/dev/null 2>&1
/usr/bin/miplayer -f "$path" >/dev/null 2>&1
t3=$(now)
rm -f "$path" >/dev/null 2>&1
awk -v t0="$t0" -v t1="$t1" -v t2="$t2" -v t3="$t3" -v b="$bytes" \
  'BEGIN{printf "TTS_TIMING synth_ms=%.0f prep_ms=%.0f play_ms=%.0f bytes=%d at32k=%.2fs\n", (t1-t0)*1000, (t2-t1)*1000, (t3-t2)*1000, b, b/32000}' \
  >> "$LOG"
exit 0
