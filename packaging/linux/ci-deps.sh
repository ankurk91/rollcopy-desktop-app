#!/usr/bin/env bash
# System packages needed to build Rollcopy on Ubuntu 24.04 (CI and fresh machines).
set -euo pipefail
# A stalled download gives up after 20 s and is tried again (3 times), so a
# slow mirror doesn't eat the whole CI step.
apt_opts=(-o Acquire::Retries=3 -o Acquire::http::Timeout=20)
sudo apt-get "${apt_opts[@]}" update
sudo apt-get "${apt_opts[@]}" install -y --no-install-recommends \
    build-essential pkg-config \
    libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev libwayland-dev \
    libfontconfig-dev libfreetype-dev libdbus-1-dev libzstd-dev
