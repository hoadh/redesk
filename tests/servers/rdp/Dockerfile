# xrdp (GPL-2.0) test fixture. Not part of the product.
FROM ubuntu:24.04
ARG DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
 && apt-get install -y --no-install-recommends xrdp xorgxrdp xserver-xorg-core openbox xterm ssl-cert netcat-openbsd \
 && rm -rf /var/lib/apt/lists/* \
 && useradd -m -s /bin/bash redesk && echo 'redesk:redesk-test-only' | chpasswd \
 && echo 'openbox-session' > /home/redesk/.xsession && chown redesk:redesk /home/redesk/.xsession \
 && adduser xrdp ssl-cert
EXPOSE 3389
HEALTHCHECK --interval=3s --timeout=2s --retries=40 CMD nc -z 127.0.0.1 3389
CMD ["/bin/sh", "-c", "rm -f /var/run/xrdp/*.pid; xrdp-sesman && exec xrdp --nodaemon"]
