FROM rust:1.100.1-trixie@sha256:df62ac7989cb1de3fe91497ed50fdb5148534baafcb75bdabef0a5f7b965f7a2 AS toolchain
ARG RUST_VERSION
# cargo chef cook runs before rust-toolchain.toml is copied in, so the image's Rust must match it.
RUN test "$(rustc --version | cut -d ' ' -f 2)" = "${RUST_VERSION:?build arg required}" || \
    { echo "image has $(rustc --version), rust-toolchain.toml wants ${RUST_VERSION}" >&2; exit 1; }

FROM toolchain AS chef
ARG CARGO_CHEF_VERSION
RUN cargo install cargo-chef --locked --version "${CARGO_CHEF_VERSION:?build arg required}" && \
    rm -rf "$CARGO_HOME/registry"
WORKDIR /build

# Built from toolchain, not chef, so bumping either tool leaves the other's layer cached.
FROM toolchain AS auditable
ARG CARGO_AUDITABLE_VERSION
RUN cargo install cargo-auditable --locked --version "${CARGO_AUDITABLE_VERSION:?build arg required}" && \
    rm -rf "$CARGO_HOME/registry"

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json
ARG FETCH=false
# The planner uses a token to fetch private Cargo dependencies when FETCH is enabled.
RUN --mount=type=secret,id=git_token,env=FETCH_TOKEN \
    mkdir -p "$CARGO_HOME/git" "$CARGO_HOME/registry" && \
    if [ "$FETCH" = true ]; then bash ./fetch_cargo_dependencies.sh; fi

FROM chef AS builder
SHELL ["/bin/bash", "-c"]
ARG PROFILE=release
COPY --from=planner /build/recipe.json recipe.json
COPY --from=planner /usr/local/cargo/git /usr/local/cargo/git
COPY --from=planner /usr/local/cargo/registry /usr/local/cargo/registry
ARG FETCH=false
# Offline builds fail if the planner missed a dependency.
ENV CARGO_NET_OFFLINE=$FETCH
# Same package and features as the build below, so cargo reuses every dependency compiled here.
RUN cargo chef cook -p midnight-indexer --locked --profile $PROFILE --recipe-path recipe.json
# The git commit, for `--version` and the startup journal, as .git is not in the build context.
# Declared after cargo chef cook, so a new commit leaves the cached dependencies alone.
ARG MIDNIGHT_INDEXER_GIT_SHA
COPY --from=auditable /usr/local/cargo/bin/cargo-auditable /usr/local/cargo/bin/
COPY . .
RUN : "${MIDNIGHT_INDEXER_GIT_SHA:?build arg required}" && \
    cargo auditable build -p midnight-indexer --locked \
        --profile $PROFILE && \
    if ! readelf -S "./target/${PROFILE/dev/debug}/midnight-indexer" | grep -q '\.dep-v0'; then \
        echo "midnight-indexer binary lacks the .dep-v0 section embedded by cargo auditable" >&2; exit 1; \
    fi && \
    mkdir -p /runtime/usr/local/bin && \
    mv "./target/${PROFILE/dev/debug}/midnight-indexer" /runtime/usr/local/bin && \
    mv /build/midnight-indexer/bin/entrypoint.sh /runtime/usr/local/bin && \
    mkdir -p /runtime/opt/midnight-indexer && \
    mv /build/midnight-indexer/config.yaml /runtime/opt/midnight-indexer

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS runtime
# Debian publishes security fixes to trixie-security weeks before it republishes trixie-slim.
# A new APT_UPGRADE_RUN_ID misses BuildKit's cache for the upgrade below, so CI passes its run ID.
ARG APT_UPGRADE_RUN_ID
RUN apt-get update && \
    apt-get upgrade -y --no-install-recommends && \
    apt-get install -y --no-install-recommends ca-certificates=20250419+deb13u1 && \
    rm -rf /var/lib/apt/lists/*
RUN useradd -u 10001 -d /nonexistent -s /usr/sbin/nologin -M -c "" appuser && \
    passwd -l appuser && \
    mkdir /var/run/midnight-indexer && \
    chown appuser:appuser /var/run/midnight-indexer && \
    mkdir /data && \
    chown appuser:appuser /data
# Root-owned, so the service can run and read these but not replace them; it only writes
# to the directories created for it above.
COPY --from=builder /runtime /
# appuser, by UID: Kubernetes runAsNonRoot can only verify a numeric user.
USER 10001
WORKDIR /opt/midnight-indexer
ENTRYPOINT ["entrypoint.sh"]
EXPOSE 8088
# entrypoint.sh creates this file on start and removes it on exit.
HEALTHCHECK --interval=5s --timeout=2s --start-period=30s --start-interval=2s --retries=2 \
    CMD ["cat", "/var/run/midnight-indexer/running"]
