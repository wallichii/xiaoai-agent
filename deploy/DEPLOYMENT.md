# 小爱音箱 XiaoAI Agent 完整部署文档

适用机型：

| 机型 | 固件基线 | 说明 |
| --- | --- | --- |
| 小爱音箱 Pro（LX06） | 1.94.13 | 当前主力验证机型，需拆机刷入 |
| 小爱音箱（OH2P） | 1.62.2 | 最早验证机型，流程相同，仅固件包不同 |

本文覆盖从零开始到可用的完整链路：

```text
官方 OTA 固件
   │
   ├─ 1. 获取固件（小米账号 passToken）
   ├─ 2. 离线补丁：开启 SSH / 写 root 密码 / 禁用 OTA（本文的「SSH 破解」）
   ├─ 3. 拆机 + Amlogic 刷入 system0
   ├─ 4. SSH 登录验收
   ├─ 5. 交叉编译 xiaoai-agent
   ├─ 6. 推送配置与开机自启
   └─ 7. 日常运维 / 回滚 / 卸载
```

> **重要说明**
>
> 1. 「SSH 破解」在本文中指**在自己拥有的设备上**，把官方固件离线解开、移除厂商对 dropbear 的启动开关、写入自己的 root 密码，再刷回设备。它不是远程漏洞提权，也不需要设备先联网可用。
> 2. 该流程会修改固件、拆机并失去官方 OTA 升级能力。请先确认设备归属，并接受刷坏后可回滚到另一启动分区（`boot1`）的风险。
> 3. 所有密钥、密码、固件、`/data` 内容都不要提交到 git。

---

## 0. 部署阶段总览

| 阶段 | 产出 | 是否可跳过 |
| --- | --- | --- |
| 获取固件 | `assets/*.bin`、`assets/.model`、`assets/.version` | 已有同型号已补丁固件时可跳过 |
| SSH 破解 | `assets/<固件目录>/root-patched.squashfs` | 不可跳过（除非设备已开启 SSH） |
| 刷机 | system0 被替换，SSH 可登录 | 已有已破解设备时可跳过 |
| 编译 Agent | `target/.../xiaoai-agent` | 可用已有二进制 |
| 安装 Agent | `/data/open-xiaoai/` 下的配置、脚本、镜像 | 不可跳过 |
| 开机自启 | `/data/init.sh` | 可跳过（仅手动启动） |
| 控制台（可选） | Docker 容器 `xiaoai-console` | 可跳过 |

---

## 1. 前置条件

### 1.1 硬件

- 目标音箱一台（LX06 或 OH2P）。
- **可传输数据的 Micro USB 线**。纯充电线不会被 Amlogic 工具识别。
- 推荐直连电脑 USB 口，避免经过无供电的无源扩展坞。
- LX06 首次需要拆机，主板上的 Micro USB 调试口在壳体内。

### 1.2 构建机

以下命令均以 macOS 为主，Linux 同理。

```bash
# 固件处理
brew install squashfs coreutils openssl python3 node@22
# coreutils 提供 gstat，用于读取镜像实际占用大小

# Agent 交叉编译
brew install zig
rustup toolchain install 1.96.0
rustup target add --toolchain 1.96.0 armv7-unknown-linux-gnueabihf
cargo install cargo-zigbuild

# 刷机（macOS）
brew install libusb-compat
```

Windows 刷机使用 Amlogic USB Burning Tool（见第 4 章），不需要上述构建依赖。

### 1.3 账号与网络

- 小米账号（用于向官方 OTA 接口查询本账号名下设备的固件）。
- 建议使用账号数字 ID（`MI_USER`），手机号在部分接口上会返回 401。
- 构建机可访问 `api.miwifi.com`；音箱与构建机在同一局域网。

### 1.4 先做备份与记录

```bash
# 建议在仓库外保留
mkdir -p ~/xiaoai-backup
# 记录设备型号、固件版本、SN、局域网 IP、原始 root.squashfs
```

---

## 2. 第一阶段：获取官方固件

### 2.1 原理

`deploy/client-patch/src/ota.ts` 使用 `@mi-gpt/miot` 登录小米账号，读取设备的 `hardware`（型号）与 `romVersion`（版本），再请求小米路由器的灰度升级接口，得到官方固件直链并下载到 `assets/`。

### 2.2 配置账号

```bash
cd deploy/client-patch
cp .env.example .env
```

编辑 `.env`：

```ini
MI_USER=1234567890
MI_PASS=你的小米账号密码
# 二选一：账号密码或 passToken
MI_TOKEN=
MI_DID=
# 首次不知道 DID 时留空，脚本会列出账号下的设备
MI_DEBUG=true
```

说明：

- `MI_TOKEN` 是 `account.xiaomi.com` 域的 passToken，必须与 `MI_USER` 来自同一账号域，否则会提示登录验证失败。
- 只填 `MI_USER` + `MI_PASS` 也可以；长期使用建议 passToken，避免密码变更。
- `MI_DEBUG=true` 会打印设备列表，方便确认 `MI_DID`。

### 2.3 下载

```bash
npm install
npm run ota
```

首次未填 `MI_DID` 时，会先列出账号下设备，把目标音箱的 DID 填回 `.env` 后重跑。

成功后会生成：

```text
assets/<固件文件名>.bin
assets/.model     # 例如 LX06
assets/.version   # 例如 1.94.13
```

### 2.4 验收

```bash
ls -lh assets/
cat assets/.model assets/.version
```

确认 `.model` 与实际机型一致。**不同型号的固件不能互刷。**

### 2.5 常见失败

| 现象 | 处理 |
| --- | --- |
| 登录验证失败 / 401 | 检查 `MI_USER` 是否为数字 ID；passToken 是否与账号同域；重新登录获取新 token |
| 设备列表为空 | 确认音箱已绑定到该小米账号 |
| 提示无新版本 | 用 `MI_DEBUG=true` 查看当前版本；必要时设置 `DEBUG_VERSION` 查询指定版本 |
| 下载中断 | 重跑 `npm run ota`，脚本支持断点/覆盖下载 |

---

## 3. 第二阶段：SSH 破解（离线固件补丁）

### 3.1 为什么官方固件没有 SSH

官方 release 固件的 dropbear 启动脚本里有四道门，任何一道都会让 SSH 不启动：

1. `/etc/init.d/dropbear` 的 `start_service()` 检查 `/data/ssh_en`、`/data/.ssh_en`、`/tmp/ssh_en` 是否为 `1`，且 `micocfg_channel` 为 `release` 时直接 `return 0`。
2. 蓝牙工作模式下直接不启动。
3. `load_interfaces()` 只加载 `enable=1` 的配置。
4. `validate_section_dropbear` 失败时 `return 1`，整个服务不拉起。

此外：

- `/etc/config/dropbear` 默认 `PasswordAuth=1`、`RootPasswordAuth=1`，但认证走 `libmico-pam.so`，普通 root 密码会被厂商 PAM 拦截。
- `/etc/shadow` 的 root 密码是随机哈希，不知道明文。
- `/etc/inittab` 的串口 `ttyS0` 也走 `/bin/login`，同样受 PAM 限制。

所以仅靠临时创建 `/tmp/ssh_en`（rootfs 里确实存在 `/usr/bin/ssh_enable`）虽然能短时间拉起 dropbear，但没有可用的 root 密码、PAM 也会拦截，重启即失效。**本项目的做法是离线改固件，这是可复现且重启后仍生效的方式。**

### 3.2 四个补丁分别改了什么

| 补丁 | 目标文件 | 作用 |
| --- | --- | --- |
| `patches/01-ssh.patch` | `/etc/init.d/dropbear` | 删除 `/data/ssh_en`、`/tmp/ssh_en`、`release` 通道、蓝牙模式四道门；强制加载接口；启动时 `mkdir -p /data/etc/dropbear`（host key 落在可写的 `/data`） |
| `patches/02-login.patch` | `/etc/shadow`、`/etc/pam.d/common-auth`、`/etc/inittab` | 写入你的 root 密码哈希；注释 `libmico-pam.so`、启用 `pam_unix.so`；`ttyS0` 从 `/bin/login` 改为 `/bin/ash --login`（串口应急 shell） |
| `patches/03-ota.patch` | `/bin/ota`、`/bin/flash.sh`、`/etc/init.d/wireless` | 让官方 OTA / 无线升级路径直接失败，防止补丁被云端覆盖 |
| `patches/04-start.patch` | `/etc/rc.local` | 开机执行 `/data/init.sh`（用于 agent 自启） |

> `02-login.patch` 中的 `{SSH_PASSWORD}` 不是明文，而是构建时由 `patch.sh` 用
> `openssl passwd -1 -salt openxiao` 生成的 MD5-crypt 哈希。

### 3.3 设置 root 密码

在 `deploy/client-patch/.env` 中确认或修改（`.env.example` 已预置该字段）：

```ini
SSH_PASSWORD=open-xiaoai
```

密码会写进 `rootfs/etc/shadow`。**rootfs 是只读 squashfs，登录后执行 `passwd` 不会持久化**；要改密码必须重新构建并重刷固件，或在使用控制台时同步修改 `SPEAKER_PASSWORD`。

建议第一次部署就用一个足够强的密码，之后不要更换。

### 3.4 构建补丁固件

#### 方式 A：Docker（推荐，环境一致）

```bash
cd deploy/client-patch
docker build --platform linux/amd64 -t xiaoai-client-patch .

# assets 必须是目录挂载，构建产物写回宿主机
docker run --rm -it --platform linux/amd64 \
  --env-file .env \
  -v "$PWD/assets:/app/assets" \
  xiaoai-client-patch
```

Docker 镜像里 `CI=true`，仍会向 OTA 接口查询固件信息，但 `assets/` 中已存在的同名 `.bin` 会直接复用，不会重复下载。修改 `patches/` 后必须重新 `docker build`，因为镜像是 `COPY . .` 构建的。`.env` 必须包含账号信息，否则查询会失败。

#### 方式 B：本机直接构建

```bash
cd deploy/client-patch
npm install
npm run build
```

`npm run build` 的阶段：

```text
npm run ota       # 下载；已有 .bin 时直接跑下面的三步即可
npm run extract   # python3 解包 .bin -> temp/<firmware>/root.squashfs
npm run patch     # 应用 patches/ 与 patches/<MODEL>/
npm run squashfs  # mksquashfs 重新打包；LX06 用 512K 块，OH2P 沿用原厂参数
```

如果只想复用已有 `.bin`：

```bash
npm run extract && npm run patch && npm run squashfs
```

### 3.5 产物验收

产物目录名取自 OTA 的 `.bin` 文件名，不一定是「型号_版本」，先查实际路径：

```bash
PATCHED=$(ls assets/*/root-patched.squashfs | head -n 1)
echo "$PATCHED"
ls -lh "$PATCHED"
md5sum "$PATCHED"    # Linux
md5 "$PATCHED"       # macOS
```

建议先做无设备校验：解包 patched 镜像，确认补丁真的落盘。

```bash
mkdir -p /tmp/verify-rootfs
unsquashfs -d /tmp/verify-rootfs "$PATCHED"

# 1) dropbear 门禁应已消失
! grep -q 'ssh_en' /tmp/verify-rootfs/etc/init.d/dropbear && echo "ssh gate removed"
# 2) root 密码应是 $1$ 开头的哈希
grep '^root:' /tmp/verify-rootfs/etc/shadow
# 3) PAM 应启用 pam_unix
grep -n 'pam_unix\|libmico-pam' /tmp/verify-rootfs/etc/pam.d/common-auth
# 4) OTA 应已禁用
grep -q 'no upgrade' /tmp/verify-rootfs/bin/ota && echo "ota disabled"
# 5) 开机钩子存在
grep -q '/data/init.sh' /tmp/verify-rootfs/etc/rc.local && echo "init hook present"
```

### 3.6 清理敏感文件

```bash
rm -f deploy/client-patch/.env
rm -f deploy/client-patch/.mi.json
rm -rf deploy/client-patch/node_modules deploy/client-patch/temp
```

保留 `assets/` 中的原始 `.bin` 与 `root-patched.squashfs`，便于回滚和重刷。二者都已在 `.gitignore` 中排除。

---

## 4. 第三阶段：刷入音箱

### 4.1 连接与进入刷机模式

Amlogic 设备的刷机模式**只在上电瞬间开放**，操作顺序很重要：

1. 断开音箱电源。
2. 把 Micro USB 调试线接入电脑（直连，不经过无源 Hub）。
3. 执行 `./flash connect`，脚本会提示重新插电。
4. 重新插上音箱电源，脚本持续轮询 `identify`，捕获到设备后自动停止。

> 如果反复提示等待设备：换一根确认能传数据的线、换电脑 USB 口、拔电后立刻重插。错过窗口只能重来。

### 4.2 macOS 刷机

```bash
cd deploy/flash-tool
chmod +x flash macos/update

./flash connect
./flash delay 5
./flash switch boot0

# 产物目录名取自 OTA 文件名，先用 ls 确认实际路径
PATCHED=$(ls ../client-patch/assets/*/root-patched.squashfs | head -n 1)
echo "$PATCHED"
./flash system system0 "$PATCHED"
```

说明：

- `delay 5` 把 U-Boot `bootdelay` 设为 5 秒，便于异常时中断。
- `switch boot0` 把启动分区切到 `system0`，并 `saveenv`。
- `system0` 是本次刷入的分区；`system1`/`boot1` 保留原厂系统，是回滚入口。
- 路径换成本机实际固件目录。

### 4.3 Windows 刷机

1. 安装 Amlogic USB Burning Tool。
2. 打开工具，导入 `root-patched.squashfs`（按工具要求选择对应镜像类型）。
3. 拔电、接线、上电，工具识别后开始烧录。
4. 烧录完成后断开 USB，重新上电。

不同版本工具对镜像格式的要求可能不同；如导入失败，优先核对工具版本与镜像类型，而不是修改固件内容。

### 4.4 刷后验收与回滚

上电后等待 30–60 秒，确认：

```bash
# 构建机上
ping -c 3 <音箱IP>
nc -vz <音箱IP> 22
```

SSH 端口能连通即说明补丁和刷机成功。

**回滚**：重新进入刷机模式，执行

```bash
./flash switch boot1
```

或把原厂 `root.squashfs` 刷回 `system0` 后再切回 `boot0`。保留 `assets/<firmware>/root.squashfs` 就是为了这一步。

---

## 5. 第四阶段：SSH 连入

### 5.1 必须带上的三个选项

LX06 固件的 dropbear 只提供 `ssh-rsa` 主机密钥，现代 OpenSSH 默认拒绝。每次连接都要内联这三个参数：

```bash
ssh -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null \
    -o HostKeyAlgorithms=+ssh-rsa \
    root@<音箱IP>
```

密码为构建时 `SSH_PASSWORD` 的值，默认示例是 `open-xiaoai`。

后面的批量操作统一使用这个 shell 函数，避免每行重复写 `-o`：

```bash
SPEAKER=root@<音箱IP>
ssh_speaker() {
  ssh -o StrictHostKeyChecking=no \
      -o UserKnownHostsFile=/dev/null \
      -o HostKeyAlgorithms=+ssh-rsa \
      "$SPEAKER" "$@"
}
```

> 不要把三个 `-o` 放进一个字符串变量。zsh 不会对变量做单词分割，整串会变成一个参数导致连接失败；函数或数组才安全。

### 5.2 连不上时的排查顺序

| 现象 | 原因 | 处理 |
| --- | --- | --- |
| `Connection refused` | dropbear 未启动 | 确认刷的是 `root-patched.squashfs`；确认启动分区为 `boot0` |
| `no matching host key type` / `no matching key exchange` | 客户端算法策略过新 | 加 `-o HostKeyAlgorithms=+ssh-rsa`；必要时加 `-o KexAlgorithms=+diffie-hellman-group14-sha1 -o PubkeyAcceptedAlgorithms=+ssh-rsa` |
| 卡住不返回，但 `nc -vz IP 22` 能连 | 链路 MTU / IPQoS 问题 | 加 `-o IPQoS=throughput`，并尝试 `ssh -4` 强制 IPv4 |
| `Permission denied` | 密码不对或 PAM 未生效 | 重新确认 `.env` 的 `SSH_PASSWORD`；检查 patched 镜像的 `/etc/shadow` 与 `common-auth` |
| 能登录但很快断开 | 主机密钥目录不可写 | 确认 `/data` 可写且存在 `/data/etc/dropbear`（补丁会在启动时创建） |

### 5.3 登录后的检查

```bash
uname -a
cat /proc/mounts | grep -E 'squashfs|/data'
df -h /data /tmp
pidof mipns-LX06 || pidof mipns
ls -la /data /data/etc/dropbear
```

要点：

- `/data` 通常只有十几 MB 可用，**不要把日志、临时音频写进 `/data`**。
- 语音前端进程名是 `mipns-<型号>`，不是 `mipns`。
- rootfs 只读，任何持久化内容只能放 `/data` 或 `/tmp`。

### 5.4 传文件（没有 sftp-server）

dropbear 没有 `sftp-server`，`scp` 会失败。用管道：

```bash
cat local-file | ssh_speaker 'cat > /data/open-xiaoai/local-file'
```

拉回文件同理：

```bash
ssh_speaker 'cat /data/open-xiaoai/agent.yaml' > local-agent.yaml
```

---

## 6. 第五阶段：编译 Agent

### 6.1 工具链

音箱是 ARMv7 hard-float、glibc 2.25。直接 `cargo build --target armv7-unknown-linux-gnueabihf` 在缺少 `arm-linux-gnueabihf-gcc` 的机器上会失败，且不带 `.2.25` 后缀可能引入 `GLIBC_2.28+` 依赖。使用 zigbuild：

```bash
# 确保 rustup shim 优先于 Homebrew 的 cargo
export PATH="$HOME/.cargo/bin:$PATH"

cd xiaoai-agent
cargo +1.96.0 zigbuild --release \
  --target armv7-unknown-linux-gnueabihf.2.25
```

产物：

```text
xiaoai-agent/target/armv7-unknown-linux-gnueabihf/release/xiaoai-agent
```

### 6.2 校验 ELF

```bash
file xiaoai-agent/target/armv7-unknown-linux-gnueabihf/release/xiaoai-agent
```

期望：

```text
ELF 32-bit LSB pie executable, ARM, EABI5, dynamically linked,
interpreter /lib/ld-linux-armhf.so.3
```

确认没有超出 glibc 2.25 的符号：

```bash
readelf -V xiaoai-agent/target/armv7-unknown-linux-gnueabihf/release/xiaoai-agent \
  | grep -oE 'GLIBC_[0-9.]+' | sort -V | tail -3
```

最高版本应不超过 `GLIBC_2.25`。

### 6.3 压缩成部署镜像

`/data` 空间不足以放 7MB+ 的未压缩 ELF，仓库约定部署 gzip 镜像，启动脚本展开到 `/tmp`：

```bash
gzip -9 -c xiaoai-agent/target/armv7-unknown-linux-gnueabihf/release/xiaoai-agent \
  > deploy/xiaoai-agent.gz
ls -lh deploy/xiaoai-agent.gz
```

### 6.4 可选：镜像签名

`start-agent.sh` 支持校验 `xiaoai-agent.gz` 的 detached 签名。不需要时跳过；需要时把 `xiaoai-agent.sig` 与 `release.pub` 放到 `/data/open-xiaoai/` 同目录即可，脚本会自动识别。没有 `.sig` 时跳过验签，有 `.sig` 但验签失败则保留旧二进制、不展开新镜像。

---

## 7. 第六阶段：配置与安装

### 7.1 目标目录结构

```text
/data/open-xiaoai/
├── xiaoai-agent.gz          # 交叉编译产物 gzip
├── start-agent.sh           # 启动/停止/状态/日志轮转
├── agent.yaml               # 运行配置（含 ${VAR} 占位符，不含明文密钥）
├── env.sh                   # 只放密钥，chmod 600
├── tts.sh                   # LX06 必需，包装原生 ubus TTS
└── xiaoai-agent-launcher.log
```

运行时展开目录（tmpfs，重启丢失）：

```text
/tmp/xiaoai-agent/
├── xiaoai-agent
├── xiaoai-agent.log
├── tts.log
└── ...
```

### 7.2 agent.yaml

以 `xiaoai-agent/agent.example.yaml` 为模板，复制为 `xiaoai-agent/agent.yaml`（已被 gitignore），按机型调整。LX06 的最小可用片段如下（字段名与示例文件一致）：

```yaml
runtime:
  speech_socket: /tmp/mico_aivs_lab/usock/speech.usock
  session_idle_timeout_s: 20

device:
  # OH2P 用原生 tts_play.sh；LX06 必须改用仓库的 tts.sh
  tts_command: "/data/open-xiaoai/tts.sh {text}"
  # 可选：首句播放时预合成剩余文本
  # tts_synth_command: "/data/open-xiaoai/tts.sh --synth {text}"
  # tts_play_file_command: "/usr/bin/mphelper pause >/dev/null 2>&1; /usr/bin/miplayer -f {path} >/dev/null 2>&1; rm -f {path}"

capture:
  sample_rate: 16000
  threshold: 0.015
  mic_gain: 1.0
  block_ms: 100
  pre_roll_ms: 200
  silence_ms: 600
  min_speech_ms: 300
  max_utterance_s: 15.0

asr:
  provider: qwen_realtime
  qwen_realtime:
    # Token Plan 端点；若走百炼按量付费，改为 https://dashscope.aliyuncs.com
    base_url: https://token-plan.maas.qianwenaiapi.com
    api_key: ${QWEN_API_KEY}
    # 以账号实际开通的实时模型为准
    model: qwen-audio-3.0-realtime-plus
    language: zh
    server_vad:
      # 关键：必须关闭服务端 VAD，改用本地 VAD
      enabled: false

llm:
  protocol: open_ai_chat
  base_url: https://token-plan.maas.qianwenaiapi.com/compatible-mode/v1
  api_key: ${QWEN_API_KEY}
  model: deepseek-v4.1-flash-1017
```

配置原则：

- `capture.threshold`、`pre_roll_ms`、`silence_ms` 与设备麦克风增益强相关，上表是 LX06 的实测起点；环境噪声大时适当提高阈值，但不要低于 0.01。
- 永远不要在 `agent.yaml` 里写明文密钥，用 `${VAR}`。
- 需要音乐暂停/压低音量/打断时，把 `agent.example.yaml` 里的 `play_url_command`、`stop_audio_command`、`pause_audio_command`、`resume_audio_command`、`duck_audio_command`、`abort_command` 一并带上；这些命令已在 LX06 上实测可用。
- 多轮上下文只在上一轮回答结束 20 秒内保留；这是默认行为，无需额外配置。
- 大模型联网搜索默认关闭，避免与独立 `web_search` 工具冲突。

### 7.3 密钥 env.sh

```bash
ssh_speaker 'cat > /data/open-xiaoai/env.sh' <<'EOF'
export QWEN_API_KEY="sk-xxxxxxxx"
EOF
ssh_speaker 'chmod 600 /data/open-xiaoai/env.sh'
```

`start-agent.sh` 启动时会 `source env.sh`，所以 `agent.yaml` 里的 `${QWEN_API_KEY}` 才能解析。若使用其他厂商，对应变量名可自行替换，但要与 yaml 中的占位符一致。

### 7.4 LX06 的 tts.sh

LX06 原生 `tts_play.sh` 调用了本固件里不存在的 `my_log`，直接使用会静默失败。仓库提供 `deploy/tts.sh`：

```bash
# 在构建机上，先按 5.1 定义 ssh_speaker
cat deploy/tts.sh | ssh_speaker 'cat > /data/open-xiaoai/tts.sh'
ssh_speaker 'chmod +x /data/open-xiaoai/tts.sh'
```

`tts.sh` 用固件自带的 `jshn.sh` 解析 `ubus call mibrain text_to_speech` 的嵌套 JSON，支持：

- `tts.sh {text}`：合成并阻塞播放。
- `tts.sh --synth {text}`：只合成，stdout 输出音频路径。

不要用 `sed` 直接解析 ubus 返回的嵌套转义 JSON，否则路径匹配会失败。

### 7.5 推送 Agent 与启动脚本

推送（沿用 5.1 定义的 `ssh_speaker`）：

```bash
ssh_speaker 'mkdir -p /data/open-xiaoai'

cat deploy/xiaoai-agent.gz | ssh_speaker 'cat > /data/open-xiaoai/xiaoai-agent.gz'
cat xiaoai-agent/start-agent.sh | ssh_speaker 'cat > /data/open-xiaoai/start-agent.sh'
cat xiaoai-agent/agent.yaml | ssh_speaker 'cat > /data/open-xiaoai/agent.yaml'

ssh_speaker 'chmod +x /data/open-xiaoai/start-agent.sh; ls -lh /data/open-xiaoai'
```

### 7.6 手动启动与验收

```bash
ssh_speaker 'RUST_LOG=debug /data/open-xiaoai/start-agent.sh start'
ssh_speaker 'tail -f /tmp/xiaoai-agent/xiaoai-agent.log'
```

启动脚本会完成这些动作（失败自动回滚）：

1. 解压 gzip 到 `/tmp/xiaoai-agent/xiaoai-agent`（镜像不比二进制新时跳过）。
2. 复制固件 `pns` 初始化脚本到 `/tmp`，去掉 `-r opus32`，bind-mount 覆盖 `/etc/init.d/pns`，让麦克风输出 PCM。
3. 协调停止/重启 `mico_aivs_lab`，让 agent 绑定 `/tmp/mico_aivs_lab/usock/speech.usock`。
4. 对 agent socket 自 bind-mount，防止原生服务抢占。
5. 启动 agent，请求 `pnshelper` 分段拾音。

验收（从构建机远程执行）：

```bash
# agent 进程
ssh_speaker 'pidof xiaoai-agent'
# socket 归属
ssh_speaker 'ss -x | grep speech.usock'
# bind mount
ssh_speaker 'grep speech.usock /proc/mounts'
# 日志中有 ASR 连接、LLM 请求、TTS 播放
ssh_speaker 'tail -50 /tmp/xiaoai-agent/xiaoai-agent.log'
```

对着音箱唤醒并提问，确认：

- LED 进入 listening / thinking / speaking。
- 回答完整，不出现双答（双答说明原生 AIVS 链路被重新接回）。
- 追问在 20 秒内可直接说，不需要再次唤醒。

### 7.7 开机自启

`04-start.patch` 已经让 `/etc/rc.local` 执行 `/data/init.sh`。创建它：

```bash
ssh_speaker 'cat > /data/init.sh' <<'EOF'
#!/bin/sh
exec /data/open-xiaoai/start-agent.sh start
EOF
ssh_speaker 'chmod +x /data/init.sh'
```

`rc.local` 以 `sh /data/init.sh &` 的方式调用，`exec` 只替换这个子 shell，不会阻塞系统启动；启动脚本自身负责把耗时操作放到后台。

重启验收：

```bash
ssh_speaker 'reboot'
# 等待 60 秒后
ssh_speaker 'pidof xiaoai-agent && tail -5 /tmp/xiaoai-agent/xiaoai-agent.log'
```

---

## 8. 第七阶段：日常运维

### 8.1 更新 Agent

```bash
# 重新编译并 gzip 后
cat deploy/xiaoai-agent.gz | ssh_speaker 'cat > /data/open-xiaoai/xiaoai-agent.gz.new && mv /data/open-xiaoai/xiaoai-agent.gz.new /data/open-xiaoai/xiaoai-agent.gz'
ssh_speaker 'rm -f /tmp/xiaoai-agent/xiaoai-agent; /data/open-xiaoai/start-agent.sh restart'
```

**必须删除 `/tmp` 里的旧二进制**。启动脚本只在 `xiaoai-agent` 比 `xiaoai-agent.gz` 新时跳过解压；时间戳判断在多次推送后可能误判，导致「推了新包却跑旧程序」。

### 8.2 启停与状态

```bash
ssh_speaker '/data/open-xiaoai/start-agent.sh start'
ssh_speaker '/data/open-xiaoai/start-agent.sh stop'
ssh_speaker '/data/open-xiaoai/start-agent.sh restart'
ssh_speaker '/data/open-xiaoai/start-agent.sh status'
```

`stop` 会把原生 `mipns` / `mico_aivs_lab` 恢复到可用状态，不要手工 `kill` 语音进程。

### 8.3 日志与轮转

| 文件 | 内容 |
| --- | --- |
| `/tmp/xiaoai-agent/xiaoai-agent.log` | Agent 主日志（故意放 tmpfs） |
| `/tmp/xiaoai-agent/tts.log` | LX06 TTS 耗时埋点 |
| `/data/open-xiaoai/xiaoai-agent-launcher.log` | 启动器日志 |

`start-agent.sh` 每周轮转一次（时钟文件 `/data/open-xiaoai/.logrotate-last`），同时有大小上限兜底；归档为 `<log>.<timestamp>.gz`，保留 4 份。Agent 以 `O_APPEND` 持有日志 fd，所以轮转是「gzip + 原地截断」，不是 `mv`。

### 8.4 健康检查清单

```bash
# 1) 进程
ssh_speaker 'pidof mipns-LX06; pidof xiaoai-agent'
# 2) socket
ssh_speaker 'ls -l /tmp/mico_aivs_lab/usock/speech.usock'
# 3) 防抢占挂载
ssh_speaker 'grep speech.usock /proc/mounts'
# 4) /data 空间
ssh_speaker 'df -h /data'
# 5) 最近错误
ssh_speaker "grep -iE 'error|panic|failed' /tmp/xiaoai-agent/xiaoai-agent.log | tail"
```

### 8.5 卸载 Agent、恢复原生语音

```bash
ssh_speaker '/data/open-xiaoai/start-agent.sh stop'
ssh_speaker 'rm -f /data/init.sh'
ssh_speaker 'rm -rf /data/open-xiaoai /tmp/xiaoai-agent'
ssh_speaker 'reboot'
```

重启后 `rc.local` 找不到 `/data/init.sh`，原生 `mico_aivs_lab` 与 `mipns` 接管麦克风，设备回到原厂语音行为。SSH 仍然保留。

### 8.6 恢复原厂固件

```bash
cd deploy/flash-tool
./flash connect
./flash switch boot1
```

或把原始 `root.squashfs` 刷回 `system0`，再 `switch boot0`。恢复原厂后 SSH 会再次关闭，OTA 也会恢复。

---

## 9. 可选：部署 Web 控制台

控制台只通过 SSH 远程管理 `/data/open-xiaoai/`，**不碰语音链路**。

```bash
# 方式 A：直接使用发布镜像（把 compose 中的 image 指向它）
#   cheesetree123/xiaoai-console:latest

# 方式 B：从源码构建。构建上下文是仓库根目录
cd /path/to/xiaoai-agent
docker compose -f agent-console/docker-compose.yml build
```

`docker-compose.yml` 关键环境变量：

```yaml
SPEAKER_HOST: "192.168.31.227"
SPEAKER_PORT: "22"
SPEAKER_USER: "root"
SPEAKER_PASSWORD: "open-xiaoai"   # 必须等于固件 SSH_PASSWORD
CONSOLE_USER: "admin"
CONSOLE_PASSWORD: "change-me"     # 留空会关闭鉴权，仅限本机调试
volumes:
  - ./data:/data                  # 存 agent.yaml、备份、固件历史、问答历史
```

群晖 Container Manager 导入为项目后，`docker compose pull && docker compose up -d`。升级时保留 `data` 卷，否则配置和问答历史会丢失。

注意：

- `/data` 卷里有明文 API Key、SSH 密码和问答历史，`./data` 已被 gitignore。
- 控制台读取 `${VAR}` 时会先查控制台进程环境，失败再 SSH 到音箱执行 `. /data/open-xiaoai/env.sh`，所以密钥可以只放音箱。
- `static/*.html/js/css` 是 `include_str!` 嵌入的，改前端必须重新编译二进制，并同步提升 `index.html` 里两个 `?v=` 版本号。

---

## 10. 常见问题（FAQ）

| 问题 | 根因 | 解决 |
| --- | --- | --- |
| `cargo +1.96.0 ...` 报 E0463 | Homebrew 的 cargo 覆盖了 rustup shim | `export PATH="$HOME/.cargo/bin:$PATH"` 后重试 |
| 二进制在音箱上报 `GLIBC_2.28 not found` | 没带 `.2.25` 目标后缀 | 用 `armv7-unknown-linux-gnueabihf.2.25` 重新 zigbuild |
| `identify` 一直找不到设备 | 充电线 / Hub / 错过上电窗口 | 换数据线、直连 USB、拔电后立刻重插 |
| 刷完无法开机 | 分区或固件不匹配 | 重新刷 `boot1` 回滚 |
| SSH 登录提示无匹配主机密钥 | dropbear 只支持 `ssh-rsa` | 加 `-o HostKeyAlgorithms=+ssh-rsa` |
| `scp` 失败 | dropbear 无 sftp-server | 用 `cat | ssh ... 'cat > file'` 管道 |
| 重启后 agent 还是旧版本 | `/tmp` 里旧二进制时间戳更新 | 删 `/tmp/xiaoai-agent/xiaoai-agent` 再 restart |
| 对话出现双答 | 原生 AIVS 链路被重新接回 | 检查 `/proc/mounts` 是否锁住 `speech.usock`；不要恢复 `-r opus32` |
| 唤醒后没有反应 | 唤醒保护期 / 麦克风前端未启动 | 确认 `mipns-*` 在跑；确认没有开原生全双工 `dialog_continuous` |
| ASR 400 空请求 | 本地 VAD 提前结束、发送了空音频 | 属正常可恢复路径，agent 会返回空转写并结束本轮 |
| 数字与单位断句（「25 分」） | TTS 文本含空白/换行 | 已由 `normalize_for_tts` 与首句切分修复；确认跑的是新版本 |
| LX06 TTS 静默 | 原生 `tts_play.sh` 的 `my_log` 不存在 | 改用 `/data/open-xiaoai/tts.sh` |
| 控制台提示填 API Key | 占位符变量不在控制台环境 | 在音箱 `env.sh` 中定义；控制台会 SSH 读取 |
| QQ 音乐几天后失效 | 上游会话 3 天过期，只在最后 6 小时轮换 | 保持 `MusicService::spawn_qq_keepalive` 小时级刷新定时器 |

---

## 11. 附录：速查

### 11.1 关键路径

| 路径 | 用途 |
| --- | --- |
| `/data/open-xiaoai/` | 唯一持久化部署目录 |
| `/data/open-xiaoai/xiaoai-agent.gz` | gzip 部署镜像 |
| `/data/open-xiaoai/agent.yaml` | 运行配置 |
| `/data/open-xiaoai/env.sh` | 密钥注入 |
| `/data/open-xiaoai/tts.sh` | LX06 TTS 包装 |
| `/data/open-xiaoai/start-agent.sh` | 启停、轮转、socket 接管 |
| `/data/init.sh` | 开机自启钩子 |
| `/tmp/xiaoai-agent/` | 运行时展开目录与日志 |
| `/tmp/mico_aivs_lab/usock/speech.usock` | 原生 PCM 输入 socket |

### 11.2 端口与进程

| 项 | 值 |
| --- | --- |
| SSH | 22 / dropbear |
| 麦克风前端 | `mipns-LX06` / `mipns-OH2P` |
| AIVS 服务 | `mico_aivs_lab` |
| Agent | `xiaoai-agent` |
| 控制台（可选） | 8848 |

### 11.3 安全底线

- 不要把 22 端口映射到公网；控制台只在内网使用。
- 首次部署就设置强 root 密码，并同步更新控制台的 `SPEAKER_PASSWORD`。
- `env.sh` 权限 600；`agent.yaml` 只用 `${VAR}`。
- `deploy/client-patch/.env`、`.mi.json`、`node_modules`、`temp` 用完即删。
- 不在音箱上长期写 `/data` 日志，避免磨损 NAND；日志统一放 `/tmp`。

### 11.4 一次成功的最小命令序列

```bash
# 固件 + SSH 破解
cd deploy/client-patch && npm install && npm run build && cd ../..

# 刷机
cd deploy/flash-tool
./flash connect && ./flash delay 5 && ./flash switch boot0
PATCHED=$(ls ../client-patch/assets/*/root-patched.squashfs | head -n 1)
./flash system system0 "$PATCHED"

# Agent
cd ../..
(cd xiaoai-agent && cargo +1.96.0 zigbuild --release --target armv7-unknown-linux-gnueabihf.2.25)
gzip -9 -c xiaoai-agent/target/armv7-unknown-linux-gnueabihf/release/xiaoai-agent > deploy/xiaoai-agent.gz

# 推送（先按 5.1 定义 ssh_speaker，并准备好 .env 与 xiaoai-agent/agent.yaml）
ssh_speaker 'mkdir -p /data/open-xiaoai'
cat deploy/xiaoai-agent.gz | ssh_speaker 'cat > /data/open-xiaoai/xiaoai-agent.gz'
cat xiaoai-agent/start-agent.sh | ssh_speaker 'cat > /data/open-xiaoai/start-agent.sh'
cat deploy/tts.sh | ssh_speaker 'cat > /data/open-xiaoai/tts.sh'
cat xiaoai-agent/agent.yaml | ssh_speaker 'cat > /data/open-xiaoai/agent.yaml'

# 密钥
ssh_speaker 'cat > /data/open-xiaoai/env.sh' <<'EOF'
export QWEN_API_KEY="sk-xxxxxxxx"
EOF

# 开机自启（可选）
ssh_speaker 'cat > /data/init.sh' <<'EOF'
#!/bin/sh
exec /data/open-xiaoai/start-agent.sh start
EOF

# 启动
ssh_speaker 'chmod +x /data/open-xiaoai/start-agent.sh /data/open-xiaoai/tts.sh /data/init.sh; chmod 600 /data/open-xiaoai/env.sh; RUST_LOG=info /data/open-xiaoai/start-agent.sh start'
```

---

## 12. 用 AI 辅助部署

> 本节讲「让 AI 助手（Trae / Claude 等）按本文流程代为执行」。如果你要的是模型接入配置，见 7.2 的 `agent.yaml`。
> 推荐把 AI 当作「会读日志、会写命令、会校验产物」的执行助手，而不是完全接管刷机的人。

### 12.1 哪些能交给 AI，哪些必须人来做

| 环节 | AI | 人 |
| --- | --- | --- |
| 固件查询、补丁构建、产物解包校验 | 可以执行 | 提供账号、确认型号 |
| 生成刷机命令、检查分区与文件路径 | 可以执行 | 二次确认后执行 |
| 拆机、插拔电源、进入 Amlogic 窗口 | 只能指导 | 必须亲自操作 |
| SSH 登录、传文件、启动服务、读日志 | 可以执行 | 提供 IP 与密码 |
| 写入 `env.sh` 密钥 | 可以让 AI 准备命令 | 密钥值由人输入，避免留在对话里 |
| 修改根分区、恢复原生语音 | 可以让 AI 列出步骤 | 确认影响后再执行 |
| 回滚 `boot1`、恢复原厂 | 可以让 AI 生成命令 | 人执行并确认结果 |

硬性边界：

- 不要让 AI 把 `SSH_PASSWORD`、`MI_PASS`、`MI_TOKEN`、`QWEN_API_KEY` 打印到对话或日志里。
- 不要让 AI 在未确认分区名和文件路径时执行 `flash system`。
- 不要让 AI 自行「重试」刷机或连续重连；失败应先读输出和退出码。
- 不要让 AI 修改 `patches/` 里的 SSH 门禁、恢复 `opus32`、或把原生 AIVS 链路接回来。

### 12.2 先给 AI 一段项目上下文

在仓库根目录打开 AI 助手，先发这段，让它只做阅读和计划，不执行：

```text
你在我的仓库 /Users/van_lock/Workspaces/vscode/xiaoai-agent 中工作。
请先完整阅读：
1. deploy/DEPLOYMENT.md（部署主文档）
2. AGENTS.md（工程约束与设备坑）
3. xiaoai-agent/start-agent.sh（启动与 socket 接管逻辑）

然后输出一份部署计划，按「固件 -> SSH 破解 -> 刷机 -> SSH 验收 -> 编译 Agent -> 安装 -> 自启 -> 验证」分阶段。
每阶段必须写明：要执行的命令、预期输出、失败时的判断依据、需要我人工确认的动作。
现在只输出计划，不要执行任何命令，不要读取或输出 .env、.mi.json、agent.yaml 中的密钥。
```

### 12.3 分阶段提示词模板

#### 阶段 1：固件与补丁

```text
按 deploy/DEPLOYMENT.md 第 2、3 章执行。
要求：
- 先检查 deploy/client-patch/.env 是否包含 MI_USER、MI_PASS、MI_TOKEN、MI_DID、SSH_PASSWORD，
  只报告「存在/缺失」，绝不打印值。
- 执行 npm install 与构建，报告生成的 assets/*.bin、assets/.model、assets/.version。
- 构建完成后解包 root-patched.squashfs，逐项验证：
  dropbear 中无 ssh_en 门禁、shadow 的 root 为 $1$ 哈希、
  common-auth 启用 pam_unix、/bin/ota 含 no upgrade、rc.local 含 /data/init.sh。
- 不要修改 patches/。每步失败先给出错误原文，不要自行换方案重试。
```

#### 阶段 2：刷机（人机配合）

```text
按 deploy/DEPLOYMENT.md 第 4 章准备刷机。
先只输出：
- 当前工作目录
- 将要刷入的分区名（必须是 system0）
- root-patched.squashfs 的绝对路径、大小、md5
- boot 分区切换目标（boot0）
等我确认后，再给出 ./flash connect、./flash delay 5、./flash switch boot0、
./flash system system0 <镜像> 的执行顺序。

注意事项：
- connect 阶段需要我插拔电源，你执行到等待设备后必须停下来告诉我操作。
- 未看到我回复「镜像路径与分区确认无误」，不要执行 flash system。
- 失败时保留完整输出，先判断是线材、USB 口、上电窗口还是镜像问题。
```

#### 阶段 3：SSH 验收

```text
按 deploy/DEPLOYMENT.md 第 5 章连接音箱，IP 是 <IP>，密码我稍后单独提供。
要求：
- 使用文档里的 ssh_speaker 函数，带 ssh-rsa 相关参数。
- 登录后只执行只读检查：uname -a、/proc/mounts、df -h /data /tmp、
  pidof mipns-<型号>、/data/etc/dropbear 是否存在。
- 报告每一项的实际输出。
- 不要修改 /etc、不要重启、不要删除任何文件。
- 如果连不上，按文档 5.2 表格逐项排查，最多尝试两种客户端参数组合。
```

#### 阶段 4：编译与安装 Agent

```text
按 deploy/DEPLOYMENT.md 第 6、7 章执行。
要求：
- 先确认 rustup 1.96.0 与 armv7-unknown-linux-gnueabihf 目标存在，并确保 ~/.cargo/bin 在 PATH 最前。
- 使用 cargo +1.96.0 zigbuild --release --target armv7-unknown-linux-gnueabihf.2.25。
- 用 file 和 readelf 校验 ELF 与最高 GLIBC 版本不超过 2.25。
- gzip 后推送到 /data/open-xiaoai/，同时推送 start-agent.sh、tts.sh、agent.yaml。
- env.sh 由我提供密钥值；你可以生成写入命令，但不要把值回显到对话。
- 启动前删除 /tmp/xiaoai-agent/xiaoai-agent，启动后报告 pidof、socket、/proc/mounts 与日志尾部 50 行。
- 不要修改 agent.yaml 的 capture / asr / llm 结构，除非我明确要求。
```

#### 阶段 5：验收与排障

```text
按 deploy/DEPLOYMENT.md 第 8、10 章验收。
依次检查：
1. pidof mipns-<型号> 与 pidof xiaoai-agent
2. /tmp/mico_aivs_lab/usock/speech.usock 是否存在
3. /proc/mounts 中 speech.usock 的 bind mount 是否生效
4. /tmp/xiaoai-agent/xiaoai-agent.log 最近 200 行是否有 error/panic
5. 实际唤醒一次，报告是否出现双答、是否能在 20 秒内追问

排障规则：
- 先给证据（错误原文、退出码、时间点），再给假设，最后给最小验证命令。
- 同一个命令失败两次后停止重试，改为列出三种可能原因让我选择。
- 不允许为了「让它先跑起来」而绕过 socket 防护或恢复原生全双工。
```

### 12.4 给 AI 的常驻约束（可放在项目规则里）

```text
部署本设备时必须遵守：
1. 先读 deploy/DEPLOYMENT.md 与 AGENTS.md，再执行。
2. 不输出任何密钥、密码、token；.env / .mi.json / env.sh 只检查存在性。
3. flash system 前必须确认分区为 system0、镜像路径存在且非空，并等待人工确认。
4. 不修改固件 patches/，不恢复 -r opus32，不把 mipns 接回原生 AIVS socket。
5. 任何写操作前先记录：df -h /data、相关进程 pid、/proc/mounts 中的 speech.usock。
6. 失败先保留完整输出，禁止连续盲目重试；最多两次后转入原因分析。
7. 不得把 /data 日志改到持久化路径；日志统一在 /tmp。
8. 部署完成后输出一份变更清单与回滚步骤。
```

### 12.5 一次可复制的总提示词

```text
你是我的小爱音箱部署助手。目标：在 LX06（或 OH2P）上完成 XiaoAI Agent 部署。
仓库：/Users/van_lock/Workspaces/vscode/xiaoai-agent
主文档：deploy/DEPLOYMENT.md

工作方式：
- 先阅读主文档和 AGENTS.md，然后按第 0 章阶段顺序推进。
- 每次只做一个阶段；每阶段结束给出「实际输出 + 是否达标 + 下一步」。
- 需要我插拔电源、拆机、输入密码时，停下来明确告诉我做什么。
- 不打印密钥；不擅自执行 flash system；不修改 patches/。
- 遇到失败，保留原始错误，给出最多三个假设和对应验证命令，等我选择。
- 完成后给我：变更清单、验证结果、回滚步骤、下次更新命令。

现在从「阶段 0：环境预检」开始，先确认机型、固件版本、IP、串口/USB 条件与构建机依赖。
```

### 12.6 AI 部署完成后的验收清单

- [ ] `assets/.model` 与设备型号一致，且刷入的是 `root-patched.squashfs`
- [ ] SSH 可登录，`/data/etc/dropbear` 存在
- [ ] `xiaoai-agent` 进程存在，`speech.usock` 已被 bind-mount 保护
- [ ] 日志无 panic，ASR / LLM / TTS 三段都有成功记录
- [ ] 唤醒一次，无原生双答
- [ ] 20 秒内追问可直接生效
- [ ] `/data` 空间未明显下降，日志只写 `/tmp`
- [ ] 重启后 agent 自动拉起
- [ ] 已记录回滚命令：`./flash switch boot1` 或恢复原厂 `root.squashfs`
