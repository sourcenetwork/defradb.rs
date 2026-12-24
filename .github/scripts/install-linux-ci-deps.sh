#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
bash "${script_dir}/apt-update-without-nodesource.sh"

sudo apt-get install -y --no-install-recommends \
  clang \
  cmake \
  jq \
  libclang-dev \
  libdbus-1-dev \
  libpcsclite-dev \
  libssl-dev \
  pkg-config \
  protobuf-compiler
