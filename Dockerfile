# arkw container image: FROM scratch: the image is the arkw binary and
# nothing else (no shell, no libc, no package manager), running as an
# unprivileged user.
#
#   docker build -t arkw .
#   docker run -p 8080:8080 -v /path/to/zims:/zims:ro arkw
#
# Stages:
#   builder  — Alpine + Rust. Alpine's toolchain is musl, so everything links
#              statically: libxapian (built by the same script as local dev
#              and CI), libstdc++, zlib, liblzma, zstd, mimalloc, musl itself.
#              Release profile = fat LTO, no debug info, stripped.
#   artifact — just the binary, for `--target artifact --output type=local`.
#              The release workflow ships THIS file in the GitHub-release
#              tarballs, so binary and image are the same build. Being fully
#              static, it runs on any Linux of that architecture.
#   runtime  — scratch + the binary. Default target.

FROM rust:1-alpine AS builder
RUN apk add --no-cache build-base bash curl xz coreutils zlib-dev zlib-static linux-headers file
WORKDIR /src

# Xapian first, in its own layer: only rebuilt when the script changes.
COPY docs/scripts/build-xapian.sh docs/scripts/build-xapian.sh
RUN bash docs/scripts/build-xapian.sh /opt/xapian
ENV XAPIAN_PREFIX=/opt/xapian \
    ARKW_STATIC_STDCXX=1 \
    CCACHE_DISABLE=1

COPY . .
RUN cargo build --release --locked -p arkw \
 && bash docs/scripts/check-binary-deps.sh target/release/arkw \
 && cp target/release/arkw /arkw

FROM scratch AS artifact
COPY --from=builder /arkw /arkw

FROM scratch AS runtime
COPY --from=builder /arkw /arkw
ENV ARKW_ZIM_DIR=/zims \
    ARKW_LISTEN=0.0.0.0:8080
EXPOSE 8080
# 65534 = "nobody". No /etc/passwd needed: the kernel only cares about the
# numeric ids. The mounted ZIM dir only has to be world-readable (or owned
# by / readable for this uid).
USER 65534:65534
ENTRYPOINT ["/arkw"]
