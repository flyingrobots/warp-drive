# SPDX-License-Identifier: Apache-2.0
# © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>
#
# Single-stage build for in-memory acceptance testing on Linux: G1, G3, G4a.
# Single-stage avoids GLIBC version mismatches between builder and runtime.
#
# Usage:
#   docker build -t warp-drive-g1 .
#   docker run --rm --device /dev/fuse --cap-add SYS_ADMIN \
#     --security-opt apparmor=unconfined warp-drive-g1

FROM rust:1.100.1-bookworm
WORKDIR /app

RUN apt-get update && \
    apt-get install -y --no-install-recommends fuse3 ripgrep && \
    rm -rf /var/lib/apt/lists/*

COPY . .

RUN rm -rf .git .gitmodules && \
    test ! -d .git && \
    test ! -e .gitmodules

RUN cargo build --package warp-drive-fuse --bin warp-drive-fuse --example write-probe && \
    cp target/debug/warp-drive-fuse target/debug/examples/write-probe /usr/local/bin/

RUN chmod +x scripts/acceptance.sh

CMD ["scripts/acceptance.sh"]
