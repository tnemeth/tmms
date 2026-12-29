ARG BASE_IMAGE=debian:testing

# Compiles, tests and packages. The source tree is mounted on /src, not copied.
# The build context is debian/: its control file tells what to install.
FROM ${BASE_IMAGE}
COPY control /tmp/tmms/debian/control
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential \
        ca-certificates \
        lintian \
    && apt-get build-dep -y --no-install-recommends /tmp/tmms \
    && rm -rf /tmp/tmms /var/lib/apt/lists/*
WORKDIR /src
