# Build locally with a verified Ubuntu 24.04 x86-64 Studio AppImage.
# The build context should contain only Studio.AppImage. Never add a user profile.
FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    libssl3t64 xvfb xauth fontconfig fonts-dejavu-core libgtk-3-0t64 libwebkit2gtk-4.1-0 \
    libgl1 libglu1-mesa libgl1-mesa-dri libegl1 libxrender1 libxkbcommon0 \
    libgstreamer1.0-0 libgstreamer-plugins-base1.0-0 libfuse2t64 libsecret-1-0 \
    libnss3 libdbus-1-3 libnotify4 libcurl4t64 libxss1 libasound2t64 \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /opt
COPY --chmod=0755 Studio.AppImage /opt/Studio.AppImage
RUN ./Studio.AppImage --appimage-extract >/dev/null \
    && test -x /opt/squashfs-root/AppRun \
    && printf '%s\n' '#!/bin/sh' 'exec /opt/squashfs-root/AppRun "$@"' > /opt/studio && chmod 755 /opt/studio \
    && profiles="$(find /opt/squashfs-root -type d -path '*/profiles/BBL' -print -quit)" \
    && test -d "$profiles/machine" && ln -s "$profiles" /opt/bbl
ENV LIBGL_ALWAYS_SOFTWARE=1
USER 1000
