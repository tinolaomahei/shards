#!/usr/bin/env bash
# Renders banner.html to ../banner.png with headless Chrome. Needs network for the fonts.
set -euo pipefail
cd "$(dirname "$0")"
chrome="${CHROME:-google-chrome}"
"$chrome" --headless=new --disable-gpu --hide-scrollbars \
  --window-size=1280,440 --force-device-scale-factor=2 \
  --default-background-color=00000000 --virtual-time-budget=8000 \
  --screenshot="$PWD/../banner.png" "file://$PWD/banner.html"
