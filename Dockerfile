# syntax=docker/dockerfile:1.29.0@sha256:572cebbc2b15e6f84c077742952674889cb63cd5e9b80abdffcbe587b6f19183

# All images are pinned by multi-arch index digest; Renovate keeps them up
# to date.

# --- Rust: the server (static binary) and the WebAssembly core ------------
# The dependencies are built in a layer of their own (cargo-chef), rebuilt
# only when a manifest or Cargo.lock changes: a commit builds the
# workspace's crates and links. The CI runners start with no cache mounts,
# so only layers carry work over from one build to the next; the last step
# drops its target directory, keeping the layer it adds (exported to the
# cache on every commit) to its outputs.
FROM docker.io/library/rust:1.101.0-alpine3.24@sha256:35e1d77c3d3b5ba76e45a220f399bb331f6fdec5542b902bbbf76f4cd5c925ac AS chef

ARG CARGO_CHEF_VERSION=0.1.78
RUN apk add --no-cache binaryen \
 && rustup target add wasm32-unknown-unknown \
 && cargo install --locked cargo-chef --version "$CARGO_CHEF_VERSION" \
 && rm -rf /usr/local/cargo/registry
WORKDIR /src

# wasm-bindgen-cli must be exactly the version of the wasm-bindgen crate:
# installed in a layer keyed by that version alone, not by Cargo.lock.
FROM chef AS wasm-bindgen-version
COPY Cargo.lock ./
RUN sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\(.*\)"$/\1/p;}' Cargo.lock > /wasm-bindgen-version \
 && test -s /wasm-bindgen-version

FROM chef AS wasm-bindgen
COPY --from=wasm-bindgen-version /wasm-bindgen-version /wasm-bindgen-version
RUN cargo install --locked --root /opt/wasm-bindgen wasm-bindgen-cli --version "$(cat /wasm-bindgen-version)" \
 && rm -rf /usr/local/cargo/registry

# The workspace's manifests, without its code (the recipe changes only with
# them).
FROM chef AS planner
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY .cargo ./.cargo
COPY crates ./crates
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS rust
COPY --from=wasm-bindgen /opt/wasm-bindgen /opt/wasm-bindgen
COPY rust-toolchain.toml ./
COPY .cargo ./.cargo
COPY --from=planner /src/recipe.json ./
# The same profiles, targets and flags as the builds below. An explicit
# --target keeps RUSTFLAGS away from proc-macros, which must stay dynamic.
RUN target="$(rustc -vV | sed -n 's/^host: //p')" \
 && RUSTFLAGS="-C target-feature=+crt-static" cargo chef cook --release --locked --target "$target" -p texel-server --recipe-path recipe.json \
 && cargo chef cook --profile wasm --locked --target wasm32-unknown-unknown -p texel-web -p texel-web-ps2 -p texel-web-files -p texel-web-cartridge -p texel-web-n64 --recipe-path recipe.json

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN target="$(rustc -vV | sed -n 's/^host: //p')" \
 && RUSTFLAGS="-C target-feature=+crt-static" cargo build --release --locked --target "$target" -p texel-server \
 && cp "target/$target/release/texel" /texel \
 && cargo build --profile wasm --locked --target wasm32-unknown-unknown -p texel-web -p texel-web-ps2 -p texel-web-files -p texel-web-cartridge -p texel-web-n64 \
 && for m in texel_web texel_web_ps2 texel_web_files texel_web_cartridge texel_web_n64; do \
      /opt/wasm-bindgen/bin/wasm-bindgen --target web --out-dir /wasm "target/wasm32-unknown-unknown/wasm/$m.wasm" \
      && wasm-opt -O3 --enable-simd --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
           -o "/wasm/${m}_bg.wasm" "/wasm/${m}_bg.wasm"; \
    done \
 && rm -rf target

# --- The web app -----------------------------------------------------------
FROM docker.io/library/node:26.15.1-alpine3.24@sha256:dd6f241b9c59c6b93629e3b597f4581a834bce342b9834a68cd6cb264abe113f AS web

WORKDIR /src/frontend
COPY frontend/package.json frontend/pnpm-lock.yaml ./
RUN --mount=type=cache,target=/root/.cache/pnpm,sharing=locked \
    npm install --global --no-fund --no-audit "pnpm@$(sed -n 's/.*"packageManager": "pnpm@\(.*\)".*/\1/p' package.json)" \
 && pnpm install --frozen-lockfile
COPY frontend ./
# Words the web app shares with the desktop's.
COPY crates/library/src/bios-notes.json /src/crates/library/src/bios-notes.json
COPY --from=rust /wasm ./src/wasm
# The commit and repository for the pages' footer (the context has no git).
ARG TEXEL_COMMIT=""
ARG TEXEL_REPOSITORY=""
RUN pnpm run build

# --- Runtime: a static binary, CA certificates, a non-root user -------------
FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5

LABEL org.opencontainers.image.title="Texel" \
      org.opencontainers.image.description="PlayStation, PlayStation 2, NES, Super Nintendo and Game Boy emulators for the browser, with a self-hosted game library" \
      org.opencontainers.image.licenses="MIT"

COPY --from=rust --chmod=0755 /texel /usr/local/bin/texel
COPY --from=web /src/frontend/dist /usr/share/texel/web

USER 65532:65532
ENV TEXEL_STATE=/state \
    TEXEL_WEB=/usr/share/texel/web
# Which build it is, for assistants (`mcp.rs`).
ARG TEXEL_COMMIT=""
ENV TEXEL_COMMIT=$TEXEL_COMMIT
VOLUME ["/state"]
EXPOSE 8080
# Netplay's datagrams (WebTransport), when TEXEL_WEBTRANSPORT_LISTEN is set.
EXPOSE 4433/udp
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s \
    CMD ["/usr/local/bin/texel", "--healthcheck"]
ENTRYPOINT ["/usr/local/bin/texel"]
