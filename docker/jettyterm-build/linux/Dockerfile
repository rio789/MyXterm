FROM rust:1.100-bookworm

RUN apt-get update \
    && apt-get install --no-install-recommends -y \
        clang \
        libclang-dev \
        libfontconfig1-dev \
        libfreetype6-dev \
        libssl-dev \
        libx11-xcb-dev \
        libxcb1-dev \
        libxkbcommon-dev \
        libxkbcommon-x11-dev \
        pkg-config \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /workspace

COPY docker/jettyterm-build/linux/build.sh /usr/local/bin/jettyterm-linux-build
RUN chmod +x /usr/local/bin/jettyterm-linux-build

ENTRYPOINT ["/usr/local/bin/jettyterm-linux-build"]
