# 构建上下文是仓库根目录：群晖上的 compose 文件里 context: ..
FROM rust:1.96-bookworm AS builder
WORKDIR /src
COPY agent-console/Cargo.toml agent-console/Cargo.lock ./
COPY agent-console/src ./src
# main.rs 用 include_str!("../static/...") 内嵌前端，builder 阶段必须带上
COPY agent-console/static ./static
RUN cargo build --release

FROM debian:bookworm-slim

# ssh 客户端用于连音箱执行 ubus；dropbear 只做密码登录，所以需要 sshpass。
# ca-certificates 供以后可能的 HTTPS 出站使用。
RUN apt-get update \
    && apt-get install -y --no-install-recommends openssh-client sshpass ca-certificates \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /src/target/release/xiaoai-console /usr/local/bin/xiaoai-console
COPY xiaoai-agent/agent.example.yaml /app/template.yaml

ENV XIAOAI_CONSOLE_ADDR=0.0.0.0:8848 \
    XIAOAI_CONSOLE_CONFIG=/data/agent.yaml \
    XIAOAI_CONSOLE_TEMPLATE=/app/template.yaml \
    XIAOAI_CONSOLE_BACKUP_DIR=/data/backups \
    REMOTE_CONFIG_PATH=/data/open-xiaoai/agent.yaml \
    REMOTE_LAUNCHER=/data/open-xiaoai/start-agent.sh

VOLUME ["/data"]
EXPOSE 8848
CMD ["xiaoai-console"]
