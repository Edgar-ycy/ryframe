# syntax=docker/dockerfile:1.7
ARG SOURCE_COMMIT
ARG RUST_IMAGE=rust:1.100.1-alpine3.24@sha256:8dff9d92dbf2ec89a5f1dca2cc9f1e8fff245268023e8697a1c219c5c175f31d
ARG RUNTIME_IMAGE=gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5

FROM ${RUST_IMAGE} AS builder
ARG SOURCE_COMMIT

RUN rustup toolchain install 1.101.0 --profile minimal --no-self-update \
    && rustup default 1.101.0

WORKDIR /workspace
COPY . .
RUN test -n "${SOURCE_COMMIT}" \
    && printf '%s\n' "${SOURCE_COMMIT}" | grep -Eq '^[0-9a-f]{40}$' \
    && mkdir -p /workspace/.local-tests/build \
    && printf '%s\n' "${SOURCE_COMMIT}" > /workspace/.local-tests/build/source-commit
RUN --mount=type=cache,id=ryframe-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=ryframe-cargo-git,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=ryframe-target,target=/workspace/target,sharing=locked \
    target="$(rustc --print host-tuple)" \
    && test "${target##*-}" = musl \
    && export RUSTFLAGS="-Ctarget-feature=+crt-static" \
    && cargo build --locked --release --target "$target" --no-default-features -p ryframe \
    --features bin-api,runtime-swagger-ui --bin ryframe \
    && cargo build --locked --release --target "$target" --no-default-features -p ryframe \
    --features bin-migrate --bin ryframe-migrate \
    && cargo build --locked --release --target "$target" --no-default-features -p ryframe \
    --features bin-worker --bin ryframe-worker \
    && rm /workspace/.local-tests/build/source-commit \
    && mkdir -p /workspace/out /workspace/runtime-data/uploads \
    && cp "target/$target/release/ryframe" "target/$target/release/ryframe-migrate" "target/$target/release/ryframe-worker" /workspace/out/ \
    && chmod 0755 /workspace/out/ryframe /workspace/out/ryframe-migrate /workspace/out/ryframe-worker \
    && readelf -W -l -d /workspace/out/ryframe /workspace/out/ryframe-migrate /workspace/out/ryframe-worker > /workspace/elf.txt \
    && test "$(grep -c '^Elf file type is ' /workspace/elf.txt)" -eq 3 \
    && test "$(grep -Ec '^[[:space:]]*INTERP[[:space:]]|\(NEEDED\)' /workspace/elf.txt)" -eq 0

FROM ${RUNTIME_IMAGE} AS runtime
ARG SOURCE_COMMIT

LABEL org.opencontainers.image.revision="${SOURCE_COMMIT}"

WORKDIR /opt/ryframe
COPY --from=builder /workspace/out/ryframe /usr/local/bin/ryframe
COPY --from=builder /workspace/out/ryframe-migrate /usr/local/bin/ryframe-migrate
COPY --from=builder /workspace/out/ryframe-worker /usr/local/bin/ryframe-worker
COPY --from=builder --chown=10001:10001 /workspace/runtime-data/ /var/lib/ryframe/
COPY --chown=10001:10001 config ./config
COPY --chown=10001:10001 locales ./locales

EXPOSE 8080
USER 10001:10001

HEALTHCHECK --interval=30s --timeout=3s --start-period=10s --retries=3 \
    CMD ["/usr/local/bin/ryframe", "--healthcheck"]

ENTRYPOINT ["/usr/local/bin/ryframe"]
