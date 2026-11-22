# XiaoAI Agent Notes

This file complements [README.md](README.md). The README is the user-facing
entry point; this document records engineering notes and invariants for future
coding agents working on this repository.

## Native Speech Frontend Invariant

The agent does not open an ALSA capture device and does not load `libvpm.so` or
`libaivs_sdk.so`. The firmware's device-specific `mipns-*` process remains the
sole owner of the real microphone path and continues to provide the matched
microphone-array processing, wake word, AEC, beamforming, and VAD. It sends wake
events and 16 kHz mono `S16_LE` PCM to the agent over the native
`speech.usock` datagram protocol.

The agent binds the standard path:

```text
/tmp/mico_aivs_lab/usock/speech.usock
```

The runtime launcher copies the firmware's `pns` init script to `/tmp`, removes
`-r opus32`, and bind-mounts that copy over `/etc/init.d/pns` for the current
boot. This makes the socket receive PCM rather than Opus without changing the
rootfs. Do not bypass `start-agent.sh` or restore `-r opus32` unless the agent
also gains a packet-preserving Opus decoder.

`mico_aivs_lab` must run during normal operation because its `common.usock`
services are used by the system TTS path. The launcher briefly stops it while
installing the takeover, lets the agent bind the standard speech path, and
self-bind-mounts that socket before restarting `mico_aivs_lab`. The mount point
makes native attempts to unlink the Agent socket fail with `EBUSY`; native
speech binding then fails while `common.usock` starts normally. Keep this
fail-closed protection in place whenever the real microphone frontend is
running.

The native `/data/mipns/dialog_continuous` mode is deliberately disabled. After
each answer, the agent finishes the current native dialog and requests the next
capture through `pnshelper`'s public `ubus` event. This segmented sequence is
required for reliable follow-up turns; restoring the native full-duplex marker
can make the LED turn off and prevent the next utterance from reaching the
agent.

Keep this ownership boundary intact:

```text
real microphone -> native mipns-* -> speech.usock -> xiaoai-agent -> external ASR
```

Supporting another model should normally reuse that model's own `mipns-*`
frontend instead of linking the agent directly to model-specific shared
libraries. Compatibility still depends on the firmware providing a compatible
`mipns` executable, socket protocol, PCM mode, and `pnshelper` control path.

## Cross Compilation

Do not assume this project cannot be cross-compiled locally.

The local workspace already has a working Rust cross-build path for the speaker
target, and `xiaoai-agent` has successfully produced an ARMv7 hard-float Linux
binary:

```bash
cargo +1.96.0 zigbuild --release --target armv7-unknown-linux-gnueabihf.2.25
```

This host uses `cargo-zigbuild` plus `zig` for the ARMv7 Linux native build and
link steps. A plain `cargo +1.96.0 build --release --target
armv7-unknown-linux-gnueabihf` may fail in shells where
`arm-linux-gnueabihf-gcc` is not present on `PATH`, because dependencies such
as `ring` and `aws-lc-sys` compile C/assembly during their `build.rs` scripts.
In that case, use the `zigbuild` command above rather than assuming cross
compilation is broken.

The speaker firmware uses glibc 2.25. Building with
`--target armv7-unknown-linux-gnueabihf` without the `.2.25` suffix can still
produce a valid ARMv7 hard-float ELF locally, but that binary may fail on the
speaker with missing symbols such as `GLIBC_2.28`, `GLIBC_2.29`,
`GLIBC_2.32`, `GLIBC_2.33`, or `GLIBC_2.34`. For binaries intended to run on
the speaker, keep the `armv7-unknown-linux-gnueabihf.2.25` target suffix.

Known-good output:

```text
xiaoai-agent/target/armv7-unknown-linux-gnueabihf/release/xiaoai-agent
```

The resulting binary is expected to be:

```text
ELF 32-bit LSB pie executable, ARM, EABI5, dynamically linked,
interpreter /lib/ld-linux-armhf.so.3
```

That ABI matches the speaker userland. The agent has no direct dependency on
model-specific Xiaomi shared libraries; its expected ELF dependencies are the
standard glibc runtime libraries `libc`, `libm`, `libpthread`, and `libdl`. If a
future shell cannot find a bare `arm-linux-gnueabihf-gcc`, inspect the existing
Rust target/build setup and the `cargo-zigbuild` glibc 2.25 path before rewriting
the toolchain assumptions.

## LX06 Target Notes

The current target device is the 小爱音箱 Pro (**LX06**), firmware `1.94.13`.
OH2P `1.62.2` remains supported and was the originally verified model. Both
share the same userland ABI (ARMv7 hard-float, glibc 2.25), so one `zigbuild`
binary serves both; the firmware repack differs, see
[deploy/client-patch/README.md](deploy/client-patch/README.md).

Reaching LX06 the first time requires opening the enclosure: the board exposes a
Micro-USB debug socket and the case has no external debug port. Teardown and
flashing steps live in [deploy/README.md](deploy/README.md). After the patched
firmware is flashed, everything else is done over network SSH.

Connection constraints on LX06, all of which cost real debugging time:

- The firmware's dropbear only offers `ssh-rsa` host keys, which current OpenSSH
  clients reject by default. Every `ssh` invocation must inline all three
  options: `-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null
  -o HostKeyAlgorithms=+ssh-rsa`. Do not collect the `-o` flags in a shell
  variable: zsh does not word-split variables, so the whole string becomes one
  argument and the command fails.
- dropbear has no `sftp-server`, so `scp` fails. Transfer files with a pipe:
  `cat local | ssh <options> root@host 'cat > /remote/path'`.
- The rootfs is a read-only squashfs, so `/etc/dropbear/authorized_keys` cannot
  be written and passwordless login cannot be persisted. Only `/data` (about
  13MB free) and `/tmp` are writable.
- Never assume `pidof mipns` finds the speech frontend; the process name is
  `mipns-<model>`.

Deployment layout: the repository keeps a gzip image
`/data/open-xiaoai/xiaoai-agent.gz` because the 7MB+ ELF does not fit the free
`/data` budget, and `start-agent.sh` expands it into `/tmp/xiaoai-agent/` at
boot. The expansion is skipped while the image is not newer than the extracted
binary (`[ "$AGENT_BIN" -nt "$AGENT_IMAGE" ]`), so when a freshly pushed binary
appears not to run, delete `/tmp/xiaoai-agent/xiaoai-agent` before restarting.
Logs: agent at `/tmp/xiaoai-agent/xiaoai-agent.log` (deliberately on tmpfs),
launcher at `/data/open-xiaoai/xiaoai-agent-launcher.log`. `start-agent.sh`
rotates the agent, TTS and launcher logs once a week (clock in
`/data/open-xiaoai/.logrotate-last`, size caps as a fallback) into
`<log>.<timestamp>.gz` beside each log, keeping the 4 newest archives; because
the agent holds its log fd open with `O_APPEND`, rotation must gzip plus truncate
in place and never `mv` the current file. The firmware's own `/data/log` rotation
(`easy_logcut`) is untouched.

LX06's stock `tts_play.sh` calls a `my_log` function that does not exist in this
firmware, so `device.tts_command` points at `/data/open-xiaoai/tts.sh`, a
wrapper around the native ubus playback interface that parses the reply with the
firmware's own `jshn.sh`. That wrapper currently exists only on the device and is
not in the repository; a rebuilt device needs it recreated.

`MusicService::spawn_qq_keepalive` refreshes the QQ Music session hourly because
the upstream session really expires after 3 days and the server only rotates it
inside the final 6 hours; once expired it is deleted and only a manual QR re-scan
recovers it. Refreshing opportunistically during a playback request cannot cover
the case that matters (several days without any music). Do not replace the timer
with request-time refresh.

Credentials must never reach git: `agent.yaml`, `deploy/client-patch/.env` and
the cached Xiaomi account state `deploy/client-patch/.mi.json` are ignored, and
committed config must stay sanitized (`agent.example.yaml`).

## Agent Console

`agent-console/` builds a separate axum binary (`xiaoai-console`) that edits
`agent.yaml`, pushes it to the speaker over SSH, and reads alarms, status, logs and
Q&A history back. It is a remote operations UI for `/data/open-xiaoai/` only; it never
touches the speech path, and it must not grow any microphone, `speech.usock` or
`mipns` logic.

Invariants that cost real debugging time:

- `static/index.html`, `static/app.js` and `static/styles.css` are embedded with
  `include_str!`. Editing them does nothing until the binary is rebuilt, and browsers
  keep executing the old script unless the `?v=` query on both asset links in
  `index.html` is bumped in the same change.
- Provider-conditional fields are declarative: a view declares `provPath` and
  `provDefault`, and each field declares `prov` (a string, or an array when one
  backend is reachable under several names such as `aliyun`/`iqs`). `provMatch` filters
  the rendered markup and `bindForm` re-renders the panel when that key changes.
  Hidden fields keep their values in `state.values`, so switching providers must never
  drop another provider's configuration. Add new backends through this mechanism
  instead of special-casing a view.
- `list: true` on a model field renders the fetch button and dropdown driven by
  `fetchModelList(path, button)`, which reuses the sibling `base_url`/`api_key` of the
  same group against `POST /api/models`. Only the `llm` group still passes
  `llm.provider`/`llm.protocol`; ASR groups fall back to backend presets when the base
  URL is empty.
- An empty ASR `api_key` intentionally falls back to `llm.api_key`; keep it optional
  rather than adding required-field validation.
- The image is cross-compiled with the default toolchain:
  `cargo zigbuild --release --target x86_64-unknown-linux-gnu.2.25`. Do not copy the
  `+1.96.0` pin from the speaker build here; that toolchain only has the armv7 target
  installed and fails with E0463.
- Published image is `cheesetree123/xiaoai-console`. Its tags (`latest` plus a
  release-style number) are managed independently of `version` in
  `agent-console/Cargo.toml`. `Dockerfile.runtime` header comment is the build recipe;
  `Dockerfile` compiles from source with the repository root as context, which is why
  `.dockerignore` must keep `target/` out.
- The `/data` volume holds plaintext API keys, SSH passwords and conversation history,
  and `docker-compose.yml` mounts it at `./data`. That path is gitignored; committed
  console defaults must stay placeholders.

## Runtime Safety

- Avoid NAND writes on the speaker whenever possible; prefer `/tmp` for logs,
  probes, PID files, and temporary audio.
- Do not commit real `agent.yaml` secrets. Use sanitized examples for committed
  config.
- Do not reconnect `mipns` to the native AIVS speech socket; that can bring back
  double answers and cloud-side control actions.
- Stop `mico_aivs_lab` only inside the launcher's coordinated transition. The
  launcher must protect the Agent socket before restarting it, and must restore
  native speech before leaving `mipns` running without the Agent.
- When testing `speech.usock` protocol changes, prefer `xiaoai_asr_probe` first,
  then wire the validated behavior into the main agent.
