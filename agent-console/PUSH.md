# xiaoai-console 镜像构建与推送记录

发布目标：`cheesetree123/xiaoai-console`，标签 = `latest` + 递增版本号
（当前 0.1.11）。版本号与 `Cargo.toml` 的 `version` 独立维护，
以 Docker Hub 上已有最大号 +1 为准。

## 1. 构建二进制（必须宿主机交叉编译，容器内 Rust 会走 Rosetta，慢且不稳）

```sh
cd agent-console
cargo zigbuild --release --target x86_64-unknown-linux-gnu.2.25   # 默认工具链，勿加 +1.96.0
```

## 2. 组装并构建镜像

```sh
rm -rf /tmp/xc-image && mkdir -p /tmp/xc-image
cp target/x86_64-unknown-linux-gnu/release/xiaoai-console /tmp/xc-image/
cp ../xiaoai-agent/agent.example.yaml /tmp/xc-image/template.yaml
cp Dockerfile.runtime /tmp/xc-image/Dockerfile
docker buildx build --platform linux/amd64 -f /tmp/xc-image/Dockerfile \
  -t cheesetree123/xiaoai-console:latest -t cheesetree123/xiaoai-console:<新版本号> \
  /tmp/xc-image --load
```

本地冒烟（可选但推荐）：

```sh
docker run -d --name xc-verify -p 18877:8848 cheesetree123/xiaoai-console:<新版本号>
curl -s http://127.0.0.1:18877/ | grep -o 'app.js?v=[0-9]*'   # 应为 index.html 里的当前 ?v=
docker rm -f xc-verify
```

## 3. 推送（本机的坑：Docker Desktop 守护进程走 IPv6 到 Docker Hub 时断时续）

故障特征（出现即说明 IPv6 链路坏了，重试无用）：

```text
failed to authorize: ... https://auth.docker.io/token...: EOF
Get "https://registry-1.docker.io/v2/": ... connection reset by peer
```

判定命令：`curl -4 https://auth.docker.io/token` 通、`curl -6` 不通即为该故障。

### 方案 A：docker push（链路正常时首选）

```sh
docker login -u cheesetree123          # 交互式，用 Docker Hub Personal Access Token
docker push cheesetree123/xiaoai-console:<新版本号>
docker push cheesetree123/xiaoai-console:latest
```

### 方案 B：crane（A 失败时，2026-11 多次实测有效）

crane 走宿主机网络栈，绕开 Docker Desktop VM 的 IPv6 链路。登录必须由人工在
终端完成（token 不落盘到仓库、不出现在自动化命令记录里）：

```sh
mkdir -p /tmp/xc-cfg
printf '%s' '<PAT>' | DOCKER_CONFIG=/tmp/xc-cfg \
  crane auth login docker.io -u cheesetree123 --password-stdin
```

随后导出并推送：

```sh
docker save cheesetree123/xiaoai-console:<新版本号> -o /tmp/xc.tar
DOCKER_CONFIG=/tmp/xc-cfg crane push /tmp/xc.tar cheesetree123/xiaoai-console:<新版本号>
DOCKER_CONFIG=/tmp/xc-cfg crane push /tmp/xc.tar cheesetree123/xiaoai-console:latest
```

若 crane 也报 EOF，用一次性 IPv4 CONNECT 代理（把 host 解析强制为 A 记录后
转发），`export HTTPS_PROXY=http://127.0.0.1:<port>` 再执行上述 crane 命令。

## 4. 校验与清理

```sh
crane digest cheesetree123/xiaoai-console:<新版本号>   # 与 docker images 本地 ID 对应的 digest 一致
rm -rf /tmp/xc-cfg /tmp/xc.tar /tmp/xc-image
```

## 5. 群晖侧升级

```sh
cd /volume1/docker/xiaoai-console && docker compose pull && docker compose up -d
```

保留 `./data` 卷（内含 agent.yaml、speakers.json、问答历史，均为明文，
该目录权限必须收紧且不进共享备份）。

## 安全红线

- PAT/密码永远不写进仓库文件、命令历史可复制的脚本或聊天记录；
  聊天里贴过的 token 用后立即在 hub.docker.com → Personal Access Tokens 吊销重发。
- `docker-compose.yml` 里的 `CONSOLE_PASSWORD=change-me` 只是占位，
  正式部署必须改强口令（console 无口令时 API 全开放，等于交出音箱 root）。
