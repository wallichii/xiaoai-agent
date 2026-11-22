#!/bin/sh
# LX06 按键探测：确认触摸键来自哪个 /dev/input/eventN、键名和键值。
#
# 只读 evdev，不做 EVIOCGRAB，原生 touchpad 行为（音量调节、静音、长按复位）完全不受影响；
# 日志写在 /tmp/key-probe/，不碰 NAND。
#
# 用法：sh key-probe.sh [每个键按几次，默认 1] [最长等待秒数，默认 60]
#
# 说明：getevent 的 stdout 重定向到文件时是块缓冲，被 kill 掉会丢缓冲内容。
# 所以这里用 getevent -c 计数退出：凑满 4*按键次数 条事件后自行退出并刷盘。
# 每个键按一次会产生 4 行（按下 KEY、SYN、松开 KEY、SYN）。
#
# 建议从本机推送运行：
#   cat deploy/key-probe.sh | ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
#     -o HostKeyAlgorithms=+ssh-rsa root@<speaker> 'cat > /tmp/key-probe.sh && sh /tmp/key-probe.sh'

set -u

PRESSES=${1:-1}
DURATION=${2:-60}
# 4 个键 x 每次按键 4 条事件（KEY 按下、SYN、KEY 松开、SYN）
COUNT=$((PRESSES * 16))
OUT=/tmp/key-probe

rm -rf "$OUT"
mkdir -p "$OUT"

echo "== 输入设备 =="
awk '/^N: Name=/ {name=$0} /^H: Handlers=/ {print name " | " $0}' /proc/bus/input/devices

node=$(awk '
    /^N: Name=/ {name=$2}
    /^H: Handlers=/ {
        if (name ~ /adc_keypad/)
            for (i = 1; i <= NF; i++)
                if ($i ~ /^event/) print "/dev/input/" $i
    }' /proc/bus/input/devices | head -1)

if [ -z "$node" ]; then
    echo "没有找到 adc_keypad 的 event 节点"
    exit 1
fi

echo
echo "== 按键节点：$node（采集 $COUNT 条事件后自动结束） =="
echo "请依次按下：播放/暂停(play) -> 静音(mute) -> 音量+(volume_up) -> 音量-(volume_down)"
[ "$PRESSES" -gt 1 ] && echo "每个键按 ${PRESSES} 次"

getevent -lt -c "$COUNT" "$node" > "$OUT/label.log" 2>&1 &
pid_label=$!
getevent -t -c "$COUNT" "$node" > "$OUT/raw.log" 2>&1 &
pid_raw=$!

elapsed=0
while [ "$elapsed" -lt "$DURATION" ]; do
    kill -0 "$pid_label" 2>/dev/null || kill -0 "$pid_raw" 2>/dev/null || break
    sleep 1
    elapsed=$((elapsed + 1))
    [ "$elapsed" = 20 ] && echo "（还剩 ${DURATION} 秒左右，继续按）"
done

if kill -0 "$pid_label" 2>/dev/null || kill -0 "$pid_raw" 2>/dev/null; then
    echo "事件数没凑够，终止采集（这次日志可能不完整）"
    kill "$pid_label" "$pid_raw" 2>/dev/null
fi
wait 2>/dev/null

echo
echo "== 键名（getevent -l） =="
cat "$OUT/label.log"
echo
echo "== 键值（原始 code） =="
awk '{for (i = 1; i <= NF; i++) if ($i == "0001") print $(i + 1), $(i + 2)}' "$OUT/raw.log" \
    | while read -r code value; do
        printf 'code 0x%s (%d) value 0x%s\n' "$code" "$((0x$code))" "$value"
    done
echo
echo "== 去重统计 =="
awk '{for (i = 1; i <= NF; i++) if ($i == "EV_KEY") print $(i + 1), $(i + 2)}' "$OUT/label.log" \
    | sort | uniq -c
echo
echo "把上面三段结果贴回来即可确定 keypad 映射。"
