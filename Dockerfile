FROM rust:1.100-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS builder
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
COPY prompts ./prompts
RUN cargo build --locked --release

FROM node:24-bookworm-slim@sha256:f3690d9da7fcdea20facb2f14f08cbd0f6e442164d8b4bae44f11e850597b48f AS runtime
ARG OPENCODE_VERSION=2.4.3
ARG ROUTER_VERSION=0.5.123
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && npm install -g --allow-scripts=@opencode/cli @opencode/cli@${OPENCODE_VERSION} \
    && npm install -g --allow-scripts=9router 9router@${ROUTER_VERSION} \
    && npm cache clean --force
WORKDIR /app
COPY --from=builder /build/target/release/mezd-panel /usr/local/bin/mezd-panel
COPY migrations ./migrations
COPY prompts ./prompts
COPY seed ./seed
COPY ai-sandbox ./ai-sandbox
COPY --chmod=0444 ai-sandbox/opencode.jsonc /etc/opencode/opencode.jsonc
RUN mkdir -p /home/node/.local/share/opencode /home/node/.config/opencode /home/node/.cache /home/node/.9router \
    && chown -R node:node /app /home/node/.local /home/node/.config /home/node/.cache /home/node/.9router
USER node
ENV APP_BIND=0.0.0.0:8080 AI_WORKDIR=/app/ai-sandbox
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 CMD curl -fsS http://127.0.0.1:8080/healthz || exit 1
CMD ["/usr/local/bin/mezd-panel"]
