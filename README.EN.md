# XiaoAI Agent

> **中文文档：[README.md](README.md)**

![](https://forthebadge.com/images/badges/built-with-love.svg)
![](https://forthebadge.com/images/badges/made-with-rust.svg)
![](https://forthebadge.com/images/badges/powered-by-electricity.svg)
![](https://forthebadge.com/images/badges/makes-people-smile.svg)

An independent voice Agent that runs directly on XiaoAI speakers. With external ASR and LLM service API configuration, the speaker can handle wake word detection, ASR, LLM conversation, tool calls, and TTS replies on device.
Unlike Open-XiaoAI and [MiGPT](https://github.com/idootop/mi-gpt), XiaoAI Agent does not require a dedicated server for running the Agent, does not compete with the native XiaoAI assistant for microphone input or answers, and does not trigger Xiaomi cloud-side device control.
At the moment, it has only been successfully tested on Xiaomi Smart Speaker Pro (OH2P) firmware `1.62.2`. Other models and firmware versions require your own adaptation and are used at your own risk.

https://github.com/user-attachments/assets/9e82b9a4-459a-468e-83ea-0707c245daf3

https://github.com/user-attachments/assets/70464c9e-1f92-4b79-8163-bfa6983fd820

## Features

- Fully takes over the voice conversation flow: to avoid competing with the native XiaoAI assistant for microphone input, answers, or Xiaomi cloud-side control, this project mutes the native XiaoAI microphone input. Real microphone audio is handled by `xiaoai-agent`, and replies are spoken through the speaker's system TTS command.
- No separate server required: the Agent runs directly on the speaker and no longer depends on an independent WebSocket message bridge.
- Reuses native device audio capabilities: it uses the firmware's built-in resident wake word and VPM audio callback mechanism for a polished audio experience; continuous conversation, VAD, interruption, echo cancellation, and recording during playback are supported.
- Supports tools and device control: it uses a modern Agent framework and includes built-in time, weather, web search, and Navidrome music playback tools, and can control smart home devices through Home Assistant MCP.
- Supports AirPlay audio output: the speaker can act as an AirPlay audio receiver and play audio streams from iPhone, iPad, Mac, and other devices.
- Ships with a web configuration console: `agent-console/` moves editing, pushing, and restarting `agent.yaml` into the browser, and adds multi-speaker management, alarms and countdowns, Q&A history, firmware log viewing/search/export, and `xiaoai-agent.gz` deployment with automatic rollback. It runs as a Docker image on a NAS.
- Preserves other system capabilities of the speaker: microphone input is taken over by `xiaoai-agent`, but non-voice-conversation services such as the Bluetooth gateway are not affected, and LED indicator animations can be customized.

## Repository Structure

```text
.
├── xiaoai-agent/              # Speaker-side Agent written in Rust
├── agent-console/             # Web configuration console (Rust + axum, Docker image for NAS)
├── deploy/client-patch/       # Patch firmware files for SSH and startup hooks
├── deploy/flash-tool/         # macOS flashing helper tool
├── deploy/OH2P_1.62.2_BUILD_NOTES.md # OH2P build notes and pitfalls
├── upstream-open-xiaoai/      # Upstream Open-XiaoAI snapshot notes and licenses
└── AGENTS.md                  # Engineering supplement to the README
```

`deploy/client-patch/`, `deploy/flash-tool/`, and `upstream-open-xiaoai/` mainly come from other open-source projects.

## Usage Flow

### 1. Clone the Repository

```bash
git clone https://github.com/stevenjoezhang/xiaoai-agent.git
cd xiaoai-agent
```

### 2. Repack the Patched Firmware

To run XiaoAI Agent on the speaker, you need to use this repository to repack the patched firmware yourself, then flash a rootfs with SSH and the startup hook. Do not directly use the upstream Open-XiaoAI prebuilt patched firmware; voice-path adjustments are applied at runtime by the Agent launcher.

- Building the patched firmware and flashing: see [deploy/README.md](deploy/README.md)
- The author's OH2P 1.62.2 build notes: see [deploy/OH2P_1.62.2_BUILD_NOTES.md](deploy/OH2P_1.62.2_BUILD_NOTES.md)

The patched firmware provides SSH and the `/data/init.sh` startup hook; voice-path takeover is not written into the firmware.

### 3. Build the Speaker-Side Agent

You can use the `xiaoai-agent` binary automatically built by GitHub Actions and download it from [Releases](https://github.com/stevenjoezhang/xiaoai-agent/releases).

You can also build it locally. Since the speaker is ARMv7 Linux, cross-compilation is usually required. First install the build toolchain:

```bash
rustup toolchain install 1.96.0
rustup target add armv7-unknown-linux-gnueabihf --toolchain 1.96.0
cargo install cargo-zigbuild
```

`cargo-zigbuild` also requires Zig. On macOS, install it with Homebrew:

```bash
brew install zig
```

When building the ARMv7 Linux binary for OH2P, use the fixed Rust version and the glibc 2.25 target:

```bash
(cd xiaoai-agent && cargo +1.96.0 zigbuild --release --target armv7-unknown-linux-gnueabihf.2.25)
```

For more cross-compilation and ABI notes, see [AGENTS.md](AGENTS.md).

### 4. Create the Runtime Configuration

To use the project normally, prepare API keys for the ASR service and the LLM service. For smart home control, HA-MCP is recommended; you do not need to create a separate Home Assistant long-lived token for the speaker.

```bash
cp xiaoai-agent/agent.example.yaml xiaoai-agent/agent.yaml
```

> Every key below can also be filled in through the web configuration console instead of editing YAML by hand; the console only shows the fields belonging to the selected provider and pushes the result to the speaker on save (see "Web Configuration Console"). This section stays as the reference for what those fields mean.

Then edit `xiaoai-agent/agent.yaml`:

- `asr.provider`: external ASR backend. Available values are `open_ai` and `openai_realtime`. `open_ai` uses OpenAI-compatible HTTP ASR configuration; `openai_realtime` uses the OpenAI Realtime transcription WebSocket event protocol.
- `asr.open_ai.base_url`, `asr.open_ai.api_key`, `asr.open_ai.model`: OpenAI-compatible ASR service configuration
- `asr.openai_realtime.base_url`, `asr.openai_realtime.api_key`, `asr.openai_realtime.model`: OpenAI Realtime transcription service configuration. When `openai_realtime` is selected, `server_vad` is enabled by default: the client continuously sends enhanced VPM PCM, and the server's `speech_started` / `speech_stopped` events determine user utterance boundaries and automatically commit the final text. For FunASR, `target_sample_rate` must remain `16000`; compatible services that do not support server-side VAD can set `asr.openai_realtime.server_vad.enabled` to `false` to fall back to local energy endpoint detection.
- `llm.protocol`, `llm.base_url`, `llm.api_key`, `llm.model`: LLM service configuration. `protocol` can be `open_ai_chat` or `anthropic`; Anthropic-compatible services can control reasoning through `thinking.mode`.
- `mcp.servers`: generic MCP server list. Each server can independently configure URL, token, timeout, and tool allowlist.
- `music`: music service configuration. Navidrome is recommended; keep `music.enabled: false` if music is not needed.
- `runtime` / `capture`: wake word and recording parameters. Usually start with the example values.
- `airplay`: AirPlay audio output configuration. Disabled by default.

#### Home Assistant MCP (HA-MCP Recommended)

It is recommended to use the HA-MCP Custom Component from [homeassistant-ai/ha-mcp](https://github.com/homeassistant-ai/ha-mcp), rather than Home Assistant's built-in MCP Server. HA-MCP provides structured tools such as `ha_search`, `ha_get_state`, and `ha_call_service`: the Agent can first find the real `entity_id` by room and natural-language name, then call services according to the actual `domain`, avoiding cases where device display names or space-separated words are mistakenly treated as control parameters.

In Home Assistant, add the custom repository `https://github.com/homeassistant-ai/ha-mcp-integration` through HACS (category: Integration), install it, then restart Home Assistant. After that, go to "Settings -> Devices & services" and add HA-MCP Custom Component, choose HA-MCP Server, and copy the webhook connection URL from its "Configure" page. For a speaker on the same network, the URL looks like `http://<ha-host>:8123/api/webhook/<webhook-id>`.

In `agent.yaml`, configure only this generic MCP server:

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

The webhook URL itself is an access credential. Do not commit it to the repository. `mcp.home_assistant` is the old Home Assistant built-in MCP Server configuration and is kept only for compatibility; do not enable it at the same time as the HA-MCP server above.

### 5. Install on the Speaker

After flashing and confirming SSH works, install the `xiaoai-agent` binary and configuration to a persistent directory:

```bash
ssh root@<speaker-ip> 'mkdir -p /data/open-xiaoai'

scp -O xiaoai-agent/target/armv7-unknown-linux-gnueabihf/release/xiaoai-agent \
  root@<speaker-ip>:/data/open-xiaoai/xiaoai-agent

scp -O xiaoai-agent/agent.yaml \
  root@<speaker-ip>:/data/open-xiaoai/agent.yaml

scp -O xiaoai-agent/start-agent.sh \
  root@<speaker-ip>:/data/open-xiaoai/start-agent.sh

ssh root@<speaker-ip> \
  'chmod +x /data/open-xiaoai/xiaoai-agent /data/open-xiaoai/start-agent.sh'
```

After logging into the speaker through SSH, run it manually first and confirm that wake word detection, recording, ASR, LLM replies, and TTS all work correctly:

```sh
RUST_LOG=debug /data/open-xiaoai/start-agent.sh start
```

After confirmation, write `/data/init.sh` on the speaker for startup:

```sh
cat >/data/init.sh <<'EOF'
#!/bin/sh
exec /data/open-xiaoai/start-agent.sh start
EOF
chmod +x /data/init.sh
```

## Web Configuration Console

`agent-console/` is a standalone Rust (axum) program that moves routine speaker operations into the browser. It does not touch the speech path at all: it only reads and writes the configuration and `xiaoai-agent.gz` under `/data/open-xiaoai/`, calls `start-agent.sh` and the device `ubus` interface over the SSH access provided by the patched firmware, and keeps configuration and history on a NAS volume.

The pages are grouped by function:

- **LLM / ASR / Web search / Weather / MCP / Music / AirPlay / Advanced**: form editing of the matching `agent.yaml` keys, validated before saving, then written to the NAS and pushed to the active speaker. Each group only shows the fields of the current provider — switching `asr.provider`, `agent.web_search.backend`, or `music.provider` swaps the visible parameters immediately, while hidden values stay in the configuration and are never lost.
- **Model list fetching**: the LLM and ASR model fields have a fetch button that lists the models currently available from that service and fills the field in. Leaving an ASR `api_key` empty reuses the key from the LLM configuration.
- **Speakers**: manage several devices with their own address and SSH password and switch the active one at any time. Each device keeps its own configuration, history, firmware, and backups under `/data/speakers/<id>/`.
- **Alarms**: list alarms and countdowns through the device ubus interface and create, delete, or stop them without logging into the speaker.
- **Q&A history**: the Agent only writes conversations to the speaker's `/tmp` log (cleared on reboot), so the console parses that log every 60 seconds and persists the history on the NAS, with keyword and time-range filters plus pagination.
- **Firmware logs**: read-only view of the speaker's firmware syslog (`/var/log/messages`), the Agent runtime log, the TTS log, the launcher log on `/data`, and both kinds of rotated archives: `messages.N.gz` produced by the firmware's `easy_logcut` under `/data/log`, plus this project's weekly `*.log.<timestamp>.gz` archives kept next to each log. Supports literal keyword filtering with highlighting, a tail size of 200-10000 lines, and exporting the result as a `.log` file. The console never writes to the device and only allows paths inside those log directories.
- **Firmware deployment**: upload the cross-compiled, gzipped `xiaoai-agent.gz` (gzip only, up to 32 MB), keep the previous build on the NAS, restart the Agent after pushing, and roll back automatically on failure.
- **Deploy**: push the NAS `agent.yaml` to the active speaker and restart the Agent. The configuration currently running on the device is backed up to the NAS first, failures roll back automatically, and status plus the log tail are read back.

### Run it on a NAS

The image is published on Docker Hub:

```bash
docker run -d --name xiaoai-console --restart unless-stopped \
  -p 8848:8848 \
  -v /volume1/docker/xiaoai-console:/data \
  -e CONSOLE_USER=admin \
  -e CONSOLE_PASSWORD='your-password' \
  -e SPEAKER_HOST=192.168.31.227 \
  -e SPEAKER_PASSWORD='open-xiaoai' \
  cheesetree123/xiaoai-console:latest
```

Then open `http://<nas-ip>:8848`. On Synology, import [agent-console/docker-compose.yml](agent-console/docker-compose.yml) as a Container Manager project; the defaults are already in the file (replace `./data` with the actual NAS directory).

Main environment variables:

| Variable | Default | Description |
| --- | --- | --- |
| `XIAOAI_CONSOLE_ADDR` | `0.0.0.0:8848` | Listen address |
| `CONSOLE_USER` / `CONSOLE_PASSWORD` | `admin` / empty | Basic Auth for the pages; an empty `CONSOLE_PASSWORD` disables authentication, which is only suitable for local debugging |
| `SPEAKER_HOST` / `SPEAKER_PORT` / `SPEAKER_USER` / `SPEAKER_PASSWORD` | empty / `22` / `root` / empty | Speaker address and SSH password; the default password is the `SSH_PASSWORD` used when building `client-patch` |
| `REMOTE_CONFIG_PATH` / `REMOTE_LAUNCHER` | `/data/open-xiaoai/agent.yaml` / `/data/open-xiaoai/start-agent.sh` | Paths on the speaker |
| `REMOTE_AGENT_IMAGE` / `REMOTE_AGENT_LOG` | `/data/open-xiaoai/xiaoai-agent.gz` / `/tmp/xiaoai-agent/xiaoai-agent.log` | Binary image and log paths on the speaker |
| `XIAOAI_CONSOLE_CONFIG` / `XIAOAI_CONSOLE_HISTORY` / `XIAOAI_CONSOLE_BACKUP_DIR` | `/data/agent.yaml` / `/data/history.jsonl` / `/data/backups` | Configuration, history, and pre-push backups on the NAS |
| `XIAOAI_CONSOLE_SPEAKERS_FILE` / `XIAOAI_CONSOLE_SPEAKERS_DIR` | `/data/speakers.json` / `/data/speakers` | Speaker inventory and per-device data directories |
| `XIAOAI_CONSOLE_TEMPLATE` | `/app/template.yaml` | Template used on first start, taken from `xiaoai-agent/agent.example.yaml` |

> `/data` is the only persistent volume and contains plaintext API keys and SSH passwords. Map it to a private NAS directory only, never commit it, and do not rely on the page authentication in place of volume access control.

### Run it locally

```bash
(cd agent-console && cargo run --release)
```

Open `http://127.0.0.1:8848`. Without `CONSOLE_PASSWORD` the pages are unauthenticated, which is fine only for local debugging.

### Build the image

Cross-compile the x86_64 binary with the default toolchain — do not reuse the `+1.96.0` from the speaker build, that toolchain only has the armv7 target installed:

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

`Dockerfile.runtime` packages the prebuilt binary; `Dockerfile` builds from source inside the container (its context is the repository root, and `.dockerignore` excludes `target/` and other large directories).

> `index.html`, `app.js`, and `styles.css` are embedded into the binary with `include_str!`, so any static asset change requires a rebuild and a bump of the `?v=` query in `index.html`; otherwise the browser keeps running the cached script.

## How It Works

After startup, the Agent runs as a resident process:

1. It uses the firmware's native `mipns-*` speech frontend to listen for the wake word.
2. Each wake-up interrupts the current voice output or music playback and resets the current conversation turn.
3. It receives 16 kHz mono PCM audio through the native `speech.usock` protocol.
4. It recognizes text with the configured external ASR backend, either OpenAI-compatible HTTP ASR or OpenAI Realtime transcription.
5. It passes the recognized text to the on-device Rig Agent and calls MCP, weather, music, and other tools as needed.
6. It speaks the reply using the XiaoAI speaker system TTS command.

## Layered Design

The project separates the boot entry point, firmware adaptation, and Agent runtime into three layers:

1. `/data/init.sh` is the common boot entry point. The patched firmware invokes it through `rc.local`; the example provided by this project only starts `start-agent.sh` and contains no model-specific or application logic.
2. `xiaoai-agent/start-agent.sh` is the system and firmware adaptation layer. It manages native services, configures the PNS PCM mode, protects `speech.usock`, checks startup, rolls back failures, and restores the native speech path. Differences in process names, paths, or startup behavior should be adapted here first.
3. The Rust program is the common Agent runtime. It implements the audio protocol, conversation state, ASR, LLM, MCP, music, TTS, and related features; orchestration of firmware services and the runtime environment belongs to the launcher in principle.

The same Rust program can therefore potentially be reused when a target firmware provides compatible `mipns`/`speech.usock` audio interfaces, with most device differences handled by the launcher. A different underlying audio protocol still requires a corresponding Rust input adapter. This reuse scope currently covers XiaoAI speaker Linux firmware with compatible interfaces; it does not mean that the program runs unchanged on arbitrary systems.

## Disable or Uninstall

This project is under rapid development, and some features may be unstable. The launcher takes over the speech path at runtime, so disabling or uninstalling `xiaoai-agent` and restoring native XiaoAI voice functionality does not require reflashing. Log into the speaker through SSH and run:

```sh
/data/open-xiaoai/start-agent.sh stop
```

On a successful stop, the launcher removes the takeover and restarts the native speech services. To keep using native XiaoAI after a reboot, remove or comment out `exec /data/open-xiaoai/start-agent.sh start` in `/data/init.sh`, preserving any other custom startup commands. To re-enable the Agent, run `/data/open-xiaoai/start-agent.sh start` and restore automatic startup if needed.

To uninstall, first stop the Agent and disable automatic startup as described above, then delete `xiaoai-agent` and `start-agent.sh` from `/data/open-xiaoai/`. Keep or delete `agent.yaml` and the logs as needed; other programs in that directory do not need to be removed.

The patched firmware provides SSH and the general-purpose `/data/init.sh` boot hook. It can also start other custom programs and does not require `xiaoai-agent` to run. These capabilities and firmware patches such as disabling OTA remain in place after the Agent is disabled or uninstalled.

## TODO

- [ ] Support speaker button control

## Disclaimer

This project is an unofficial technical research project and has no affiliation, cooperation, authorization, approval, or endorsement from Xiaomi or any of its affiliates.

Users are responsible for confirming that their use complies with applicable laws and regulations, platform rules, device vendor policies, and relevant service agreements, and they assume all risks and responsibilities arising from downloading, installing, configuring, modifying, distributing, or using this project.

For the full disclaimer, see [DISCLAIMER.md](./DISCLAIMER.md). The license and distribution terms are governed by the [LICENSE](./LICENSE) file in this repository.

## License and Sources

This repository contains this project's self-developed `xiaoai-agent/`, as well as deployment helper materials from projects such as Open-XiaoAI. The sources and licenses of upstream materials are documented in [upstream-open-xiaoai/](upstream-open-xiaoai/).
