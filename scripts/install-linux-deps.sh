#!/bin/sh
# System packages needed to build Termon on Debian/Ubuntu (GPUI: X11 and
# Wayland, xkbcommon, fontconfig, Vulkan loader), plus desktop-file-utils for the AppImage. Used by CI.
set -eu
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
    gcc g++ clang pkg-config \
    libfontconfig-dev libfreetype-dev libwayland-dev libxkbcommon-dev \
    libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev libssl-dev libzstd-dev \
    libvulkan1 file desktop-file-utils
