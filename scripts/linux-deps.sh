#!/bin/sh
# The system libraries Bunshn's Linux build needs, on Ubuntu or Debian: sh scripts/linux-deps.sh
set -e
sudo apt-get update -q
sudo apt-get install -qy --no-install-recommends \
    libfontconfig-dev libwayland-dev libx11-xcb-dev libxkbcommon-x11-dev
