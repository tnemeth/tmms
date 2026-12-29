ARG BASE_IMAGE=debian:testing

# Compiles, tests and packages. The source tree is mounted on /src, not copied.
FROM ${BASE_IMAGE}
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential \
        ca-certificates \
        cargo \
        debhelper \
        ffmpeg \
        libncurses-dev \
        lintian \
        pkgconf \
        rustc \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
