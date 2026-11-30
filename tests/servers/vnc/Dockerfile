# TigerVNC (GPL-2.0) test fixture. Not part of the product.
FROM ubuntu:24.04
ARG DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
 && apt-get install -y --no-install-recommends tigervnc-standalone-server tigervnc-tools openbox xterm netcat-openbsd \
 && rm -rf /var/lib/apt/lists/* \
 && useradd -m -s /bin/bash redesk
COPY entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh
USER redesk
EXPOSE 5900
HEALTHCHECK --interval=3s --timeout=2s --retries=40 CMD nc -z 127.0.0.1 5900
# SECURITY selects the variant: None | VncAuth | TLSVnc | X509Vnc
ENTRYPOINT ["/entrypoint.sh"]
