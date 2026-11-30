# The Linux desktop both Linux kinds of virtual desktop boot (`container`
# under Docker, `microvm` under Apple's `container`). The worker builds it on
# the computer from this file and `start-desktop`, tagged by their content.
#
# The contract a project's own `linuxImage` must keep as well: it serves its
# screen over VNC on port 5900 with the password in VNC_PASSWORD, runs the
# desktop on DISPLAY :0, and has a POSIX shell. The desktop user may use sudo
# inside it (to install what the app under test needs); the sandbox is the
# boundary, not the account.
FROM debian:bookworm-slim

RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      xvfb x11vnc openbox x11-utils x11-xserver-utils xterm dbus-x11 \
      fonts-dejavu-core fonts-noto-color-emoji ca-certificates curl procps xdg-utils \
      libgl1 libegl1 libvulkan1 mesa-vulkan-drivers libxkbcommon-x11-0 \
      chromium sudo \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home --shell /bin/bash desktop \
 && echo 'desktop ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/desktop \
 && chmod 0440 /etc/sudoers.d/desktop \
 && printf '%s\n' '# The desktop is the sandbox; Chromium cannot nest its own in a container.' \
      'export CHROMIUM_FLAGS="$CHROMIUM_FLAGS --no-sandbox --disable-dev-shm-usage --no-first-run"' \
      > /etc/chromium.d/autopilot-desktop

COPY start-desktop /usr/local/bin/start-desktop
RUN chmod 0755 /usr/local/bin/start-desktop

USER desktop
WORKDIR /home/desktop
ENV DISPLAY=:0 SCREEN_SIZE=1440x900x24 LIBGL_ALWAYS_SOFTWARE=1
EXPOSE 5900
CMD ["/usr/local/bin/start-desktop"]
