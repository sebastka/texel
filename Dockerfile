# syntax=docker/dockerfile:1.29.0@sha256:572cebbc2b15e6f84c077742952674889cb63cd5e9b80abdffcbe587b6f19183

# All images are pinned by multi-arch index digest; Renovate keeps them up
# to date.

# --- Rust: the server (static binary) and the WebAssembly core ------------
FROM docker.io/library/rust:1.100.1-alpine3.24@sha256:18f976945a72e7862f00f6aa3b3c96e4abb0db4316dbb098498b0eb1b936c915 AS rust

RUN apk add --no-cache binaryen \
 && rustup target add wasm32-unknown-unknown
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY .cargo ./.cargo
COPY crates ./crates

# wasm-bindgen-cli must be exactly the version of the wasm-bindgen crate.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    version="$(sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\(.*\)"$/\1/p;}' Cargo.lock)" \
 && cargo install --locked --root /opt/wasm-bindgen wasm-bindgen-cli --version "$version"

# An explicit --target keeps RUSTFLAGS away from proc-macros, which must
# stay dynamic.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,sharing=locked \
    target="$(rustc -vV | sed -n 's/^host: //p')" \
 && RUSTFLAGS="-C target-feature=+crt-static" cargo build --release --locked --target "$target" -p texel-server \
 && cp "target/$target/release/texel" /texel \
 && cargo build --profile wasm --locked --target wasm32-unknown-unknown -p texel-web -p texel-web-ps2 -p texel-web-files \
 && for m in texel_web texel_web_ps2 texel_web_files; do \
      /opt/wasm-bindgen/bin/wasm-bindgen --target web --out-dir /wasm "target/wasm32-unknown-unknown/wasm/$m.wasm" \
      && wasm-opt -O3 --enable-simd --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
           -o "/wasm/${m}_bg.wasm" "/wasm/${m}_bg.wasm"; \
    done

# --- The web app -----------------------------------------------------------
FROM docker.io/library/node:26.15.0-alpine3.24@sha256:5ad993aa6dbdfde1ee44f2e9d3cfba127e9985815965d4269b7ade77b54a8392 AS web

WORKDIR /src/frontend
COPY frontend/package.json frontend/pnpm-lock.yaml ./
RUN --mount=type=cache,target=/root/.cache/pnpm,sharing=locked \
    npm install --global --no-fund --no-audit "pnpm@$(sed -n 's/.*"packageManager": "pnpm@\(.*\)".*/\1/p' package.json)" \
 && pnpm install --frozen-lockfile
COPY frontend ./
COPY --from=rust /wasm ./src/wasm
# The commit and repository for the pages' footer (the context has no git).
ARG TEXEL_COMMIT=""
ARG TEXEL_REPOSITORY=""
RUN pnpm run build

# --- Runtime: a static binary, CA certificates, a non-root user -------------
FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5

LABEL org.opencontainers.image.title="Texel" \
      org.opencontainers.image.description="PlayStation and PlayStation 2 emulators for the browser, with a self-hosted game library" \
      org.opencontainers.image.licenses="MIT"

COPY --from=rust --chmod=0755 /texel /usr/local/bin/texel
COPY --from=web /src/frontend/dist /usr/share/texel/web

USER 65532:65532
ENV TEXEL_STATE=/state \
    TEXEL_WEB=/usr/share/texel/web
VOLUME ["/state"]
EXPOSE 8080
# Netplay's datagrams (WebTransport), when TEXEL_WEBTRANSPORT_LISTEN is set.
EXPOSE 4433/udp
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s \
    CMD ["/usr/local/bin/texel", "--healthcheck"]
ENTRYPOINT ["/usr/local/bin/texel"]
