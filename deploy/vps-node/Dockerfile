# MeshBot Standalone VPS Image (Zero SaaS coupling; single binary + browser + ffmpeg + tunnel)
FROM rust:1.86-bookworm AS rust-builder
WORKDIR /src

# Build Vite Web UI first if Node/Bun is installed or reuse prebuilt dist/
COPY package.json bun.lock* package-lock.json* ./
COPY src ./src
COPY index.html vite.config.ts tsconfig.json ./
RUN apt-get update && apt-get install -y --no-install-recommends curl unzip ca-certificates \
    && curl -fsSL https://bun.sh/install | bash \
    && /root/.bun/bin/bun install \
    && /root/.bun/bin/bun run build

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY src-tauri ./src-tauri
RUN cargo build --release --bin meshbot --bin agentmux

FROM ubuntu:24.04 AS runtime
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl gnupg git sqlite3 ffmpeg xvfb xdotool imagemagick \
    chromium chromium-driver procps tini \
    && rm -rf /var/lib/apt/lists/*

# Install cloudflared for permanent <random-id>.meshbot.dev tunnel ingress
RUN curl -fsSL https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-amd64 -o /usr/local/bin/cloudflared \
    && chmod +x /usr/local/bin/cloudflared

COPY --from=rust-builder /src/target/release/meshbot /usr/local/bin/meshbot
COPY --from=rust-builder /src/target/release/agentmux /usr/local/bin/agentmux
COPY --from=rust-builder /src/dist /opt/meshbot/dist

ENV MESHBOT_HOME=/var/lib/meshbot \
    MESHBOT_WEB=1 \
    MESHBOT_BIND_ALL=1 \
    MESHBOT_WEB_DIST=/opt/meshbot/dist \
    MESHBOT_CHROME_BIN=/usr/bin/chromium \
    MESHBOT_FFMPEG_BIN=/usr/bin/ffmpeg

VOLUME ["/var/lib/meshbot"]
EXPOSE 4317

ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["meshbot", "daemon", "--web", "--bind-all"]
