#!/usr/bin/env bash
# What the Linux build needs on GitHub's Ubuntu 24.04 (the list in Limusic's native.yml). Retried:
# Ubuntu's mirrors answer 503 for minutes at a time.
for attempt in 1 2 3; do
  sudo apt-get update && sudo apt-get install -y --no-install-recommends \
    libwebkit2gtk-4.1-dev libgtk-3-dev libssl-dev libdbus-1-dev libmpv-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libfontconfig-dev libfreetype-dev \
    squashfs-tools && exit 0
  [ "$attempt" = 3 ] || sleep 60
done
exit 1
