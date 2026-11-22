# XiaoAI Agent

> **English documentation: [README.EN.md](README.EN.md)**

![](https://forthebadge.com/images/badges/built-with-love.svg)
![](https://forthebadge.com/images/badges/made-with-rust.svg)
![](https://forthebadge.com/images/badges/powered-by-electricity.svg)
![](https://forthebadge.com/images/badges/makes-people-smile.svg)

运行在小爱音箱端侧的独立语音 Agent。仅需配置外部 ASR 与大模型服务 API，即可在音箱端侧完成唤醒、ASR、LLM 对话、工具调用和 TTS 回复。
与 Open-XiaoAI 和 [MiGPT](https://github.com/idootop/mi-gpt) 项目不同，XiaoAI Agent 无需部署专门的服务端运行 Agent，也不会与原生小爱同学抢麦、抢答或触发小米云端控制。
当前目标机型是 **小爱音箱 Pro（LX06）**，在本仓库开发并在固件 `1.94.13` 上实机验证；上游验证过的 Xiaomi 智能音箱 Pro（OH2P）固件 `1.62.2` 同样可用。其他型号和固件版本需要自行适配并承担风险。

https://github.com/user-attachments/assets/9e82b9a4-459a-468e-83ea-0707c245daf3

https://github.com/user-attachments/assets/70464c9e-1f92-4b79-8163-bfa6983fd820

## 特性

- 完全接管语音对话流程：为了避免和原生小爱同学抢麦、抢答或触发小米云端控制，本项目会将原生小爱的麦克风输入静音，真实麦克风音频由 `xiaoai-agent` 接管，使用音箱系统 TTS 命令播报回复。
- 无需单独搭建服务器：Agent 直接运行在音箱上，不再依赖独立的 WebSocket 消息桥接层。
- 复用设备原生音频能力：使用固件内置的常驻唤醒和 VPM 音频回调机制，音频体验完美；支持连续对话、VAD、中途打断、回声消除、播放时录音。
- 低时延对话：ASR 支持边录边识的实时 WebSocket 后端，回复按首句切分，第一句识别完成即开始播报，不必等整段回答生成。
- 支持工具和设备控制：使用现代 Agent 框架支撑，内置时间、天气、网络搜索、闹钟与倒计时工具；音乐支持 Navidrome、QQ 音乐和网易云，并可通过 Home Assistant MCP 控制智能家居。
- 支持 AirPlay 音频输出：音箱可以作为 AirPlay 音频接收端，播放来自 iPhone、iPad、Mac 等设备的音频流。
- 配套 Web 配置控制台：`agent-console/` 把 `agent.yaml` 的编辑、推送、重启搬进浏览器，还支持多音箱管理、闹钟与倒计时、问答历史、固件运行日志查看搜索导出、`xiaoai-agent.gz` 上传回滚，以 Docker 镜像跑在 NAS 上。
- 针对 118MB 内存设备的稳定性处理：原生语音前端加入 OOM 保护、抬高内核低水位、启动前先释放空间，避免唤醒通路被内核献祭。
- 保留音箱其它系统能力：麦克风输入会被 `xiaoai-agent` 接管，但蓝牙网关等非语音对话服务不受到影响，且 LED 指示灯动态可以自定义控制。

## 本项目更新内容

上游快照之后，本仓库围绕实机可用的 LX06 做了如下迭代（提交号见括号）。

**语音时延**

- 流式 ASR 与首句即播：识别边录边提交，回复按首句切分后立即播报（`8d23963`）。
- 唤醒保护窗口按能量门限放行，不再整段丢弃音频；Native 应答音被拦下，真实人声不会被吞（`69cfdf9`、`fd8e982`）。

**稳定性（118MB 内存设备实测）**

- 抬高 `vm.min_free_kbytes` 低水位，并给原生 `mipns-*` 最低的 OOM 权重。此前 43 小时内内核 27 次选中 RSS 最大的 `mipns`，表现为「喊小爱同学没反应」（`a51f989`、`b003b66`）。
- mipns 反复注册时保持当前对话轮次存活；mipns 短暂下线时重试下行发送（`543424a`、`07adb3f`）。
- 展开 Agent 镜像前先停掉空闲的固件服务腾出内存；API Key 改由环境变量注入，启动脚本加固（`9bdaeeb`、`7706a95`）。

**工具能力**

- 本地闹钟工具，直接走设备 `alarmd` 的 ubus 接口（`85bd1b2`）；倒计时支持分阶段提醒和最后一分钟滴答（`e5ee15f`、`121bbdf`、`97e656d`）。
- Home Assistant MCP 设备控制修复首轮即可用（`cb87595`）。

**音乐**

- 新增 QQ 音乐 provider：搜索、歌单、随机播放（`bef69e1`、`ceaa557`）。
- QQ 会话每小时后台续期。上游会话真实 TTL 只有 3 天，只在播放请求时顺带刷新无法覆盖「连续几天没放歌」这一最需要保护的场景（`5cedab7`）。

**固件与部署**

- client-patch 支持 LX06：机型白名单、squashfs 打包参数与体积上限（`a812e77`）。
- 缓存小米账号凭据的 `.mi.json` 纳入 ignore，避免被 `git add -A` 带进仓库（`cd2a504`）。

**配置控制台**

- 新增 `agent-console/`：浏览器表单编辑 `agent.yaml` 并推送重启，支持多音箱、闹钟与倒计时、问答历史、固件运行日志查看搜索导出、Agent 镜像上传与回滚，交付为 NAS 上的 Docker 镜像，详见「Web 配置控制台」。

机型差异与运行时约束集中在 [AGENTS.md](AGENTS.md)。

## 代码结构

```text
.
├── xiaoai-agent/              # Rust 编写的音箱端 Agent
├── agent-console/             # Web 配置控制台（Rust + axum，NAS Docker 镜像）
├── deploy/client-patch/       # 用于制作带 SSH 和启动钩子的补丁固件（OH2P / LX06）
├── deploy/flash-tool/         # macOS 刷机辅助工具
├── deploy/OH2P_1.62.2_BUILD_NOTES.md # OH2P 构建踩坑记录
├── upstream-open-xiaoai/      # 上游 Open-XiaoAI 快照说明和许可证
└── AGENTS.md                  # README 的工程补充说明
```

`deploy/client-patch/`、`deploy/flash-tool/` 和 `upstream-open-xiaoai/` 主要来自其它开源项目。

## 使用流程

### 1. 克隆仓库

```bash
git clone https://github.com/stevenjoezhang/xiaoai-agent.git
cd xiaoai-agent
```

### 2. 重新打包补丁固件

为了在音箱上运行 XiaoAI Agent 程序，需要自行使用本仓库重新打包补丁固件，并刷入带 SSH 和启动脚本的 rootfs。不要直接使用上游 Open-XiaoAI 预构建的 patched 固件；语音链路调整由 Agent 启动脚本在运行时完成。

- 生成补丁固件和刷机：见 [deploy/README.md](deploy/README.md)，其中包含 LX06 的拆机与 SSH 连入步骤
- 作者自己 OH2P 1.62.2 构建踩坑记录：见 [deploy/OH2P_1.62.2_BUILD_NOTES.md](deploy/OH2P_1.62.2_BUILD_NOTES.md)

补丁固件会提供 SSH 和 `/data/init.sh` 启动钩子；语音链路接管不写入固件。

> LX06 机身没有对外的调试接口，必须拆开外壳才能接触到主板上的 Micro-USB 调试口，具体见 [deploy/README.md](deploy/README.md) 的拆机章节。

### 3. 构建音箱端 Agent

可以直接使用 GitHub Actions 自动构建的 `xiaoai-agent` 程序，从 [Releases](https://github.com/stevenjoezhang/xiaoai-agent/releases) 下载即可。

也可以自行在本地构建。由于音箱端是 ARMv7 Linux，通常需交叉编译。先安装构建工具链：

```bash
rustup toolchain install 1.96.0
rustup target add armv7-unknown-linux-gnueabihf --toolchain 1.96.0
cargo install cargo-zigbuild
```

`cargo-zigbuild` 还需要 Zig。macOS 可以使用 Homebrew 安装：

```bash
brew install zig
```

LX06 与 OH2P 同为 ARMv7 hard-float 用户态、glibc `2.25`，一份产物两个机型通用。构建时固定 Rust 版本并带上 glibc 目标后缀，否则设备上会出现 `GLIBC_2.28` 之类的缺失符号：

```bash
(cd xiaoai-agent && cargo +1.96.0 zigbuild --release --target armv7-unknown-linux-gnueabihf.2.25)
```

> 不要用不带 `.2.25` 后缀的普通 `cargo build --target armv7-unknown-linux-gnueabihf`：本机的 `ring`、`aws-lc-sys` 等依赖需要在 `build.rs` 里编译 C/汇编，PATH 上没有 `arm-linux-gnueabihf-gcc` 时会直接失败，`zigbuild` 可以绕开这个前提。

产物有 7MB 以上，而 LX06 的 `/data` 只剩 13MB 左右，因此推送前先压成 gzip 镜像，由启动脚本在运行时展开到 `/tmp`：

```bash
gzip -9 -c xiaoai-agent/target/armv7-unknown-linux-gnueabihf/release/xiaoai-agent > /tmp/xiaoai-agent.gz
```

更多交叉编译和 ABI 注意事项见 [AGENTS.md](AGENTS.md)。

### 4. 创建运行配置

为了正常使用，需要准备 ASR 服务和大模型服务 API Key。智能家居控制推荐连接
HA-MCP，不需要为音箱单独创建 Home Assistant long-lived token。

```bash
cp xiaoai-agent/agent.example.yaml xiaoai-agent/agent.yaml
```

> 下面这些键都可以交给 Web 配置控制台填，不必手改 YAML：控制台会按当前提供商只展示相关字段，保存后自动推送到音箱并重启（见「Web 配置控制台」）。本节保留完整的字段说明，也是控制台表单背后的语义参考。

然后编辑 `xiaoai-agent/agent.yaml`：

- `asr.provider`：外部 ASR 后端，可选 `open_ai`、`openai_realtime`、`dashscope`、`qwen_realtime`。
  `open_ai` 使用 OpenAI-compatible HTTP ASR 配置；`openai_realtime` 使用
  OpenAI Realtime transcription WebSocket 事件协议；`dashscope` 整段上传，
  `qwen_realtime` 走千问实时 WebSocket 边录边识别。
- `asr.open_ai.base_url`、`asr.open_ai.api_key`、`asr.open_ai.model`：
  OpenAI-compatible ASR 服务配置
- `asr.openai_realtime.base_url`、`asr.openai_realtime.api_key`、
  `asr.openai_realtime.model`：OpenAI Realtime transcription 服务配置；选择
  `openai_realtime` 时默认启用 `server_vad`：客户端持续发送增强后的 VPM PCM，
  服务端的 `speech_started` / `speech_stopped` 决定用户语句边界并自动提交最终文本。
  对 FunASR，`target_sample_rate` 必须保持 `16000`；不支持服务端 VAD 的兼容服务可将
  `asr.openai_realtime.server_vad.enabled` 设为 `false`，退回本地 energy 端点检测
- `llm.protocol`、`llm.base_url`、`llm.api_key`、`llm.model`：大模型服务配置。
  `protocol` 可选 `open_ai_chat` 或 `anthropic`；Anthropic-compatible 服务可通过
  `thinking.mode` 控制推理。
- `llm.provider`：厂商预设，只用于填 `base_url` 的默认值；显式写了 `base_url` 时以显式值为准，
  所以预设可以和自建网关、代理混用。未识别的名字会在启动时直接报错，不会静默退回默认地址。
  目前支持 `dashscope`（别名 `qwen`/`tongyi`/`bailian`）、`deepseek`、`moonshot`（`kimi`）、
  `zhipu`（`glm`/`bigmodel`）、`ark`（`volc`/`volces`/`doubao`/`volcengine`）、
  `hunyuan`（`tencent`）、`qianfan`（`baidu`）、`minimax`。其中 `deepseek`、`zhipu`、`minimax`
  另有 Anthropic 端点，`protocol: anthropic` 时自动切换；没有该端点的厂商必须显式写 `base_url`。
  模型 ID 变化太快，预设不代填，一律显式配置 `model`。完整接入点对照见
  `xiaoai-agent/agent.example.yaml`。
- `mcp.servers`：通用 MCP server 列表；每个 server 可独立配置 URL、token、timeout 和工具 allowlist
- `music.enabled` / `music.provider`：音乐功能开关与后端，`provider` 可选
  `navidrome`、`qq`、`netease`；不需要时保持 `music.enabled: false`
- `music.navidrome`：自建 Navidrome 的地址与账号，支持搜索与随机播放
- `music.qq`：QQ 音乐服务的 `api_base_url`、扫码后的 `session`、音质 `quality`
  （`320`/`128`/`192`/`740`）和 `timeout_s`。支持搜索、用户歌单和随机播放
- `music.interruption.mode`：唤醒时对正在播放的音乐做 `pause` 还是 `duck`
- `agent.web_search.enabled` / `agent.web_search.backend`：联网搜索后端，可选 `tavily`、
  `qwen`、`volc`、`aliyun`、`deepseek`。`qwen` 复用 `llm.base_url` 与 `llm.api_key`，
  由子模型先总结，实测单次 15-22s，是最慢的一个；`volc`（豆包搜索 Custom 版）、
  `aliyun`（阿里云 IQS，用的是 IQS 控制台 API Key，不是阿里云 AccessKey）和 `deepseek`
  只返回原始网页条目，由主模型自己组织答案，通常 1s 内返回，且带发布日期便于核对年份；
  `tavily` 走 `tavily_url`。除 `qwen` 外都从 `agent.web_search.api_key` 取密钥。
  未识别的 `backend` 会在工具调用时报错，不会静默退回 `tavily`。
- `agent.web_search.timeout_s`：请求超时。`qwen` 最慢，不宜低于 30；`aliyun` 的服务端超时
  固定 5s，`volc`/`deepseek` 通常 1s 内返回。
- `agent.web_search.max_results`：配置侧统一条数，但各后端解释不同——`volc` 会 clamp 到
  5-10，`deepseek` clamp 到 5-50，`tavily` clamp 到 1-10；`aliyun` 完全不读这个值，
  条数由 `agent.web_search.aliyun_engine` 决定（`Generic` 默认返回 10 条，
  `CNLiteBasic` 支持 1-50 条）。所以填 3 在 `volc`/`deepseek` 上实际会拿到 5 条。
  模型侧不再暴露该参数。
- `runtime` / `capture`：唤醒和录音参数
- `airplay`：AirPlay 音频输出配置，默认关闭

#### 密钥注入

`agent.yaml` 里不能留真实 Key（仓库通过 `.gitignore` 排除它，但设备上的文件也不该提交）。
配置加载阶段会展开 `${VAR}` 形式的环境变量引用，`OPENAI_API_KEY`、`ANTHROPIC_API_KEY`、
`DASHSCOPE_API_KEY` 三个变量在未显式引用时会被自动兜底。因此推荐写成：

```yaml
llm:
  api_key: ${QWEN_API_KEY}
```

再由 `start-agent.sh` 注入：它会在启动前 source `/data/open-xiaoai/env.sh`（如果存在），
把 Key 写在这个文件里即可，`agent.yaml` 本身永远只有 `${VAR}` 占位符。

#### LX06 实机调参

`agent.example.yaml` 保留的是保守默认值，LX06 麦克风上的实机结果如下，可直接照抄：

```yaml
capture:
  threshold: 0.015      # 0.006 会把环境噪声误判成语音，导致 ASR 收到空音频并返回 400
  pre_roll_ms: 200
  silence_ms: 800       # 1500 会让每轮多等近 1 秒
asr:
  provider: qwen_realtime
  qwen_realtime:
    server_vad:
      enabled: false    # 千问服务端 VAD 在真实麦克风上中途就 speech_stopped，改由本地 energy VAD 断句
```

`device.tts_command` 也建议改成 `"/data/open-xiaoai/tts.sh {text}"`：LX06 的 `tts_play.sh`
依赖一个固件里并不存在的 `my_log` 函数，直接调用会静默失败。该包装脚本走 ubus 原生播报接口，
解析返回值时使用固件自带的 `jshn.sh`（早期用 `sed` 匹配嵌套 JSON 会解析失败并跳过播放）。
目前这个脚本只存在于设备上，尚未收进仓库，换新设备需要重新创建。

#### QQ 音乐会话

`music.qq.session` 就是 QQ 音乐服务扫码登录后签发的会话（浏览器里对应 `x-qq-session`）。
它真实 TTL 只有 3 天，且服务端只会在到期前 6 小时内才向上游轮换；一旦过期，会话会被服务端
清理掉，只能重新扫码。因此 Agent 每小时调用一次 `POST /login/refresh` 续期，开机后立即执行
第一次。失效在日志里表现为明确的 error，而不是播放失败：

```bash
grep -a 'QQ 会话' /tmp/xiaoai-agent/xiaoai-agent.log
```

#### Home Assistant MCP（推荐 HA-MCP）

推荐使用 [homeassistant-ai/ha-mcp](https://github.com/homeassistant-ai/ha-mcp) 的
HA-MCP Custom Component，而不是 Home Assistant 内置 MCP Server。HA-MCP 提供
`ha_search`、`ha_get_state`、`ha_call_service` 等结构化工具：Agent 能先按房间和
自然语言名称找到真实 `entity_id`，再按实际 `domain` 调用服务，避免把设备显示名称
或空格分词误当成控制参数。

在 Home Assistant 中通过 HACS 添加自定义仓库
`https://github.com/homeassistant-ai/ha-mcp-integration`（类别选 Integration），安装后
重启 Home Assistant。随后在“设置 → 设备与服务”添加 HA-MCP Custom Component，选择
HA-MCP Server，并从其“配置”页面复制 webhook 连接地址。对同一网络内的音箱，地址形如
`http://<ha-host>:8123/api/webhook/<webhook-id>`。

在 `agent.yaml` 中仅配置这个通用 MCP server：

```yaml
mcp:
  servers:
    - name: home_assistant
      enabled: true
      url: http://<ha-host>:8123/api/webhook/<webhook-id>
      token: ""
      timeout_s: 10
      tools:
        - ha_search
        - ha_get_state
        - ha_call_service
        - ha_bulk_control
        - ha_get_operation_status
```

webhook URL 本身是访问凭据，勿提交到仓库。`mcp.home_assistant` 是旧版的 Home
Assistant 内置 MCP Server 配置，仅为兼容保留；不要与上述 HA-MCP server 同时启用。

### 5. 连入音箱（SSH）

补丁固件默认开启 SSH，`root` 密码就是构建 `client-patch` 时 `.env` 里的 `SSH_PASSWORD`（示例值 `open-xiaoai`）。

LX06 上有两个限制会挡住常规连接：

- 固件里的 dropbear 只提供 `ssh-rsa` 主机密钥，而较新的 OpenSSH 客户端默认已不再接受 `ssh-rsa` 签名，直接连接会在算法协商阶段失败；
- rootfs 是只读 squashfs，`/etc/dropbear/authorized_keys` 写不进去，因此免密登录在 LX06 上固化不了，只能每次输密码（或交给 `sshpass`）。

所以每条到音箱的 `ssh` 都必须逐条内联这三个选项：

```bash
ssh -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null \
    -o HostKeyAlgorithms=+ssh-rsa \
    root@<speaker-ip>
```

> 不要把 `-o ...` 塞进 shell 变量再展开：zsh 不会对变量做词分割，整串会被当成一个参数而失败。下面所有非交互命令同理。

### 6. 安装到音箱

`/data` 只剩 13MB 左右，放不下 7MB 以上的未压缩 ELF，因此仓库约定：`/data/open-xiaoai/` 里保存 gzip 镜像 `xiaoai-agent.gz`，由 `start-agent.sh` 在开机时展开到 `/tmp/xiaoai-agent/`。

LX06 的 dropbear 没有 `sftp-server`，`scp` 会失败，改用管道写入：

```bash
SSH='root@<speaker-ip>'   # 主机地址可以放变量，`-o` 选项不行，见下一条

ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o HostKeyAlgorithms=+ssh-rsa \
    $SSH 'mkdir -p /data/open-xiaoai'

cat /tmp/xiaoai-agent.gz \
  | ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o HostKeyAlgorithms=+ssh-rsa \
      $SSH 'cat > /data/open-xiaoai/xiaoai-agent.gz'

cat xiaoai-agent/agent.yaml \
  | ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o HostKeyAlgorithms=+ssh-rsa \
      $SSH 'cat > /data/open-xiaoai/agent.yaml'

cat xiaoai-agent/start-agent.sh \
  | ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o HostKeyAlgorithms=+ssh-rsa \
      $SSH 'cat > /data/open-xiaoai/start-agent.sh && chmod +x /data/open-xiaoai/start-agent.sh'
```

> `$SSH` 只是主机地址，放变量可以安全展开；不能放变量的是上面步骤 5 提到的那三个 `-o` 选项。

推送后核对大小是否与本地一致：

```bash
ls -l /tmp/xiaoai-agent.gz xiaoai-agent/agent.yaml xiaoai-agent/start-agent.sh
ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o HostKeyAlgorithms=+ssh-rsa \
    root@<speaker-ip> 'ls -l /data/open-xiaoai'
```

通过 SSH 登录音箱后，先手动运行，确认唤醒、录音、ASR、大模型回复和 TTS 都正常：

```sh
RUST_LOG=debug /data/open-xiaoai/start-agent.sh start
```

确认后，在音箱上写入 `/data/init.sh` 开机自启：

```sh
cat >/data/init.sh <<'EOF'
#!/bin/sh
exec /data/open-xiaoai/start-agent.sh start
EOF
chmod +x /data/init.sh
```

### 7. 日常更新与运维

日常只需要重新推 `xiaoai-agent.gz`，然后重启：

```sh
/data/open-xiaoai/start-agent.sh restart
```

注意 `start-agent.sh` 展开镜像时会跳过「gzip 文件不比 `/tmp` 里的二进制更新」的情况，重启脚本本身带看门狗、可能保留旧进程。推完新镜像若怀疑没生效，先删掉 `/tmp` 里的旧二进制再重启：

```sh
rm -f /tmp/xiaoai-agent/xiaoai-agent
/data/open-xiaoai/start-agent.sh restart
```

排查用的位置：

- Agent 日志：`/tmp/xiaoai-agent/xiaoai-agent.log`。刻意放在 `/tmp`，避免在 NAND 上写日志；重启即清空。
- 启动脚本日志：`/data/open-xiaoai/xiaoai-agent-launcher.log`，记录原生服务接管、回滚和 PID 变化。
- 本项目三份日志（Agent、TTS 播报、启动脚本）由 `start-agent.sh` 按一周轮转成同目录下的 `<日志>.<时间戳>.gz`，各保留最近 4 份；轮转时钟存在 `/data/open-xiaoai/.logrotate-last`，跨重启保持周期。未满一周但撞到体积上限（Agent 5MB、TTS 2MB、启动脚本 128KB，可用 `XIAOAI_*_LOG_MAX_BYTES` 覆盖）时也会提前轮转。固件自己的 `/data/log/messages.N.gz` 由固件的 `easy_logcut` 管理，不受这里影响。
- 运行状态：`/data/open-xiaoai/start-agent.sh status`；进程用 `pidof xiaoai-agent` 查。
- 原生语音前端的进程名是 `mipns-*`（例如 `mipns-xiaomi`），`pidof mipns` 查不到属于正常现象。
- 麦克风通路是否已交给 Agent：`grep speech.usock /proc/mounts`，能看到这条 bind 挂载说明保护已生效；再用 `ps | grep -v grep | grep mipns` 确认原生前端进程仍然存活。

## Web 配置控制台

`agent-console/` 是一个独立的 Rust（axum）程序，把音箱的日常运维搬进浏览器。它不碰语音链路，只是通过补丁固件提供的 SSH 远程读写 `/data/open-xiaoai/` 下的配置和 `xiaoai-agent.gz`、调用 `start-agent.sh` 与设备 `ubus` 接口，并把配置和历史存到 NAS 卷上。

页面按功能分组：

- **大模型 / 语音识别 / 联网搜索 / 天气与时区 / MCP 服务 / 音乐 / AirPlay / 高级**：表单编辑 `agent.yaml` 对应字段，保存前先校验，再写入 NAS 并推送到当前音箱。每组只展示当前提供商相关的字段——切换 `asr.provider`、`agent.web_search.backend`、`music.provider` 会立刻换一批参数，隐藏字段的值仍保留在配置里，不会因切换提供商而丢失。
- **模型列表拉取**：大模型和语音识别的模型字段可以点「拉取」直接列出该服务当前可用的模型并回填；ASR 各组的 `api_key` 留空时复用大模型配置里的密钥。
- **设备连接**：管理多台音箱的地址与 SSH 口令，随时切换当前操作对象。每台音箱的配置、历史、固件和备份各自存放在 `/data/speakers/<id>/`。
- **闹钟**：列出并通过设备 ubus 接口增删闹钟、启停倒计时，不必登录音箱。
- **问答历史**：Agent 只把问答写在音箱的 `/tmp` 日志里（重启即清空），控制台每 60 秒解析一次并持久化到 NAS，页面支持关键词、时间区间筛选和分页。
- **固件日志**：只读查看音箱上的固件 syslog（`/var/log/messages`）、Agent 运行日志、TTS 播报日志、`/data` 上的启动器日志，以及两类轮转归档——固件 `easy_logcut` 产出的 `/data/log/messages.N.gz` 和本项目按一周轮转出来的 `*.log.<时间戳>.gz`；支持关键词过滤（字面量匹配、命中高亮）、尾部行数（200～10000 行）和导出成 `.log` 文件。控制台不写设备上的任何文件，路径也有白名单限制，只能读这些日志目录。
- **固件部署**：上传交叉编译并 gzip 过的 `xiaoai-agent.gz`（只接受 gzip，最大 32 MB），暂存到 NAS 并保留上一版，推送后重启 Agent，失败自动回滚。
- **部署**：把 NAS 上的 `agent.yaml` 推送到当前音箱并重启，推送前先把设备上正在运行的配置备份到 NAS，失败自动回滚，同时回读运行状态和日志尾部。

### 在 NAS 上运行

镜像已发布到 Docker Hub：

```bash
docker run -d --name xiaoai-console --restart unless-stopped \
  -p 8848:8848 \
  -v /volume1/docker/xiaoai-console:/data \
  -e CONSOLE_USER=admin \
  -e CONSOLE_PASSWORD='你的密码' \
  -e SPEAKER_HOST=192.168.31.227 \
  -e SPEAKER_PASSWORD='open-xiaoai' \
  cheesetree123/xiaoai-console:latest
```

浏览器打开 `http://<nas-ip>:8848`。群晖可以在 Container Manager 里把 [agent-console/docker-compose.yml](agent-console/docker-compose.yml) 作为项目导入，默认参数已经写在里面（把 `./data` 换成 NAS 上的实际目录）。

常用环境变量：

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `XIAOAI_CONSOLE_ADDR` | `0.0.0.0:8848` | 监听地址 |
| `CONSOLE_USER` / `CONSOLE_PASSWORD` | `admin` / 空 | 页面 Basic Auth；`CONSOLE_PASSWORD` 留空等于关闭鉴权，只适合本机调试 |
| `SPEAKER_HOST` / `SPEAKER_PORT` / `SPEAKER_USER` / `SPEAKER_PASSWORD` | 空 / `22` / `root` / 空 | 音箱地址与 SSH 口令，默认口令就是构建 `client-patch` 时的 `SSH_PASSWORD` |
| `SPEAKER_SSH_EXTRA` | 空 | 追加到 `ssh` 命令行上的额外参数 |
| `REMOTE_CONFIG_PATH` / `REMOTE_LAUNCHER` | `/data/open-xiaoai/agent.yaml` / `/data/open-xiaoai/start-agent.sh` | 音箱上的配置与启动脚本路径 |
| `REMOTE_AGENT_IMAGE` / `REMOTE_AGENT_LOG` | `/data/open-xiaoai/xiaoai-agent.gz` / `/tmp/xiaoai-agent/xiaoai-agent.log` | 音箱上的镜像与日志路径 |
| `XIAOAI_CONSOLE_CONFIG` | `/data/agent.yaml` | NAS 上保存的配置 |
| `XIAOAI_CONSOLE_HISTORY` | `/data/history.jsonl` | 问答历史 |
| `XIAOAI_CONSOLE_BACKUP_DIR` | `/data/backups` | 每次推送前的配置备份 |
| `XIAOAI_CONSOLE_SPEAKERS_FILE` / `XIAOAI_CONSOLE_SPEAKERS_DIR` | `/data/speakers.json` / `/data/speakers` | 多音箱清单与各自的数据目录 |
| `XIAOAI_CONSOLE_TEMPLATE` | `/app/template.yaml` | 首次启动使用的模板，来自 `xiaoai-agent/agent.example.yaml` |

> `/data` 是唯一的持久卷，里面会有明文 API Key 和 SSH 口令。只把它映射到 NAS 上的私有目录，不要提交到仓库，也不要放进公开共享文件夹；控制台页面上的鉴权只用于挡住误访问，不能替代卷本身的访问控制。

### 本地运行

```bash
(cd agent-console && cargo run --release)
```

浏览器打开 `http://127.0.0.1:8848`。未设置 `CONSOLE_PASSWORD` 时页面没有鉴权，仅适合本机调试。

### 构建镜像

x86_64 产物用默认工具链交叉编译即可，注意不要沿用音箱端那条 `+1.96.0`——那个工具链只装了 armv7 目标：

```bash
cd agent-console
cargo zigbuild --release --target x86_64-unknown-linux-gnu.2.25
mkdir -p /tmp/xc-image
cp target/x86_64-unknown-linux-gnu/release/xiaoai-console /tmp/xc-image/
cp ../xiaoai-agent/agent.example.yaml /tmp/xc-image/template.yaml
cp Dockerfile.runtime /tmp/xc-image/Dockerfile
docker buildx build --platform linux/amd64 -f /tmp/xc-image/Dockerfile \
  -t cheesetree123/xiaoai-console:latest /tmp/xc-image --load
```

`Dockerfile.runtime` 打包预编译二进制，`Dockerfile` 则在容器内从源码构建（构建上下文是仓库根目录，`.dockerignore` 已排除 `target/` 等大目录）。

> 页面的 `index.html`、`app.js`、`styles.css` 通过 `include_str!` 内嵌进二进制，改完静态资源必须重新构建，并同步 `index.html` 里的 `?v=` 版本号，否则浏览器仍会执行旧脚本。

## 运行原理

Agent 启动后会常驻运行：

1. 使用固件原生 `mipns-*` 语音前端监听唤醒词。
2. 每次唤醒都会中断当前语音输出或音乐播放，并重置当前对话轮次。
3. 通过原生 `speech.usock` 协议接收 16 kHz 单声道 PCM 音频。
4. 使用配置的外部 ASR 后端识别文本，可选 OpenAI-compatible HTTP ASR、OpenAI
   Realtime transcription、DashScope 整段上传，或千问实时 WebSocket 边录边识别。
5. 把识别文本交给端侧 Rig Agent，并按需调用 MCP、天气、音乐、倒计时等工具。
6. 使用小爱音箱系统 TTS 命令朗读回复。

## 分层设计

项目将开机入口、固件适配和 Agent 运行逻辑分为三层：

1. `/data/init.sh` 是统一的开机入口。补丁固件通过 `rc.local` 调用它；本项目提供的示例只负责启动 `start-agent.sh`，不包含型号或业务逻辑。
2. `xiaoai-agent/start-agent.sh` 是系统和固件适配层，负责管理原生服务、设置 PNS PCM 模式、保护 `speech.usock`，以及启动检查、故障回滚和原生链路恢复。不同固件的进程名称、路径或启动方式存在差异时，应优先在这一层适配。
3. Rust 主程序是统一的 Agent 运行层，负责音频协议、对话状态、ASR、LLM、MCP、音乐和 TTS 等功能；固件服务和运行环境的编排原则上由启动脚本承担。

因此，只要目标固件提供兼容的 `mipns`/`speech.usock` 音频接口，同一套 Rust 程序就有机会直接复用，设备差异主要由启动脚本吸收。如果底层音频协议本身不同，则仍需为 Rust 主程序增加相应的输入适配。目前这种复用范围指兼容接口的小爱音箱 Linux 固件，并不表示程序可以在任意系统上原样运行。

## 停用与卸载

本项目正在快速开发迭代，部分功能可能不稳定。语音链路接管由启动脚本在运行时完成，因此停用或卸载 `xiaoai-agent`、恢复原生小爱语音功能无需重新刷机。通过 SSH 登录音箱后执行：

```sh
/data/open-xiaoai/start-agent.sh stop
```

停止成功后，脚本会解除接管并重新启动原生语音服务。若要在重启后继续使用原生小爱，请删除或注释 `/data/init.sh` 中的 `exec /data/open-xiaoai/start-agent.sh start`，保留其他自定义启动内容。需要重新启用时，执行 `/data/open-xiaoai/start-agent.sh start`，并按需恢复开机自启。

如需卸载，先完成上述停止和关闭自启操作，再删除 `/data/open-xiaoai/` 中的 `xiaoai-agent` 和 `start-agent.sh`；`agent.yaml` 与日志可按需保留或删除，不必删除整个目录中的其他程序。

本项目使用的补丁固件提供 SSH 和 `/data/init.sh` 通用开机入口，也可以用于启动其他自定义程序，并不要求运行 `xiaoai-agent`。停用或卸载 Agent 后，这些能力和禁用 OTA 等固件补丁仍然保留。

## TODO

- [ ] 支持音箱按键控制

## 免责声明

本项目为非官方技术研究项目，与小米及其关联公司不存在任何隶属、合作、授权、认可或背书关系。

使用者应自行确认其使用行为符合适用法律法规、平台规则、设备厂商政策及相关服务协议，并自行承担由下载、安装、配置、修改、传播或使用本项目所产生的全部风险与责任。

详细免责声明请见 [DISCLAIMER.md](./DISCLAIMER.md)。项目授权与分发条件以仓库中的 [LICENSE](./LICENSE) 文件为准。

## 许可证和来源

本仓库包含本项目自研的 `xiaoai-agent/`，也包含来自 Open-XiaoAI 等项目的部署辅助材料。上游材料的来源和许可证见 [upstream-open-xiaoai/](upstream-open-xiaoai/)。
