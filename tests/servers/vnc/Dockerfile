# TigerVNC (GPL-2.0) and x11vnc (GPL-2.0) test fixtures. Never linked, vendored or shipped
# (ADR 0005). The PKI under pki/ is a throw-away test CA; its private key was discarded.
FROM ubuntu:24.04
ARG DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
 && apt-get install -y --no-install-recommends tigervnc-standalone-server tigervnc-tools x11vnc xvfb \
      imagemagick x11-xserver-utils netcat-openbsd libpam-modules \
 && rm -rf /var/lib/apt/lists/* \
 && useradd -m -s /bin/bash redesk \
 && echo 'redesk:redesk-t' | chpasswd \
 && mkdir -p /tmp/.X11-unix && chmod 1777 /tmp/.X11-unix
# Deterministic desktop: fixed geometry, static pattern (gradient, flat shapes, checkerboard),
# no clock, no window manager, no text. Golden frame hashes depend on it.
RUN convert -size 1280x800 gradient:'#1020c0-#e0f040' \
      -fill white -draw 'rectangle 100,100 400,300' \
      -fill red -draw 'circle 800,400 800,550' \
      -fill '#00ff00' -draw 'polygon 1000,100 1200,100 1100,300' \
      -tile pattern:checkerboard -draw 'rectangle 100,450 500,750' \
      PNG24:/home/redesk/pattern.png \
 && chown redesk /home/redesk/pattern.png
COPY pki/test-ca.pem pki/test-server.pem pki/test-server.key /pki/
COPY entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh && chmod 644 /pki/*
USER redesk
EXPOSE 5900
HEALTHCHECK --interval=3s --timeout=2s --retries=40 CMD nc -z 127.0.0.1 5900
# SECURITY: None | VncAuth | TLSVnc | X509None | X509Vnc | X509Plain | Plain | X11VNC, or a
# comma list given to -SecurityTypes (for example TLSVnc,VncAuth)
ENTRYPOINT ["/entrypoint.sh"]
