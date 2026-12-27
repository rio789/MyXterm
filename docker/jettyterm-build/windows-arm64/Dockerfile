FROM debian:bookworm-slim

ARG RUST_VERSION=1.100.0
ARG LLVM_MINGW_VERSION=20251216

RUN apt-get update \
    && apt-get install --no-install-recommends -y \
        ca-certificates \
        curl \
        build-essential \
        git \
        pkg-config \
        xz-utils \
    && rm -rf /var/lib/apt/lists/*

RUN curl -fsSL "https://github.com/mstorsjo/llvm-mingw/releases/download/${LLVM_MINGW_VERSION}/llvm-mingw-${LLVM_MINGW_VERSION}-ucrt-ubuntu-22.04-x86_64.tar.xz" \
    | tar -xJ --strip-components=1 -C /opt

ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:/opt/bin:$PATH \
    CC_aarch64_pc_windows_gnullvm=/opt/bin/aarch64-w64-mingw32-clang \
    CXX_aarch64_pc_windows_gnullvm=/opt/bin/aarch64-w64-mingw32-clang++ \
    AR_aarch64_pc_windows_gnullvm=/opt/bin/aarch64-w64-mingw32-ar \
    CARGO_TARGET_AARCH64_PC_WINDOWS_GNULLVM_LINKER=/opt/bin/aarch64-w64-mingw32-clang

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain ${RUST_VERSION} \
    && rustup target add aarch64-pc-windows-gnullvm

WORKDIR /workspace

COPY docker/jettyterm-build/windows-arm64/build.sh /usr/local/bin/jettyterm-windows-arm64-build
RUN chmod +x /usr/local/bin/jettyterm-windows-arm64-build

ENTRYPOINT ["/usr/local/bin/jettyterm-windows-arm64-build"]
