#!/bin/sh
# Test servers for redesk-vnc. SECURITY selects the variant (see Dockerfile).
# TigerVNC blacklists a client after a few failed logins ("Too many security failures");
# the tests fail logins on purpose, so the threshold is raised.
set -eu
SECURITY="${SECURITY:-VncAuth}"
export DISPLAY=:0
mkdir -p "$HOME/.vnc"
echo 'redesk-t' | vncpasswd -f > "$HOME/.vnc/passwd"   # test-only password (VNC max 8 chars)
chmod 600 "$HOME/.vnc/passwd"

paint() {
  n=0
  until xsetroot -display :0 -solid black 2>/dev/null; do
    n=$((n + 1)); [ "$n" -gt 100 ] && { echo "X server did not come up" >&2; exit 1; }
    sleep 0.2
  done
  # `display` keeps running after painting the root window: run it in the background.
  display -window root /home/redesk/pattern.png &
  sleep 2
}

if [ "$SECURITY" = "X11VNC" ]; then
  # Secondary GPL server for cursor shape / Tight variants. Xvfb + x11vnc, no authentication.
  Xvfb :0 -screen 0 1280x800x24 -nolisten tcp &
  paint
  exec x11vnc -display :0 -forever -shared -nopw -rfbport 5900 -noxdamage -cursor most
fi

TLS_ARGS=""
case "$SECURITY" in
  X509*) TLS_ARGS="-X509Cert /pki/test-server.pem -X509Key /pki/test-server.key" ;;
esac

# shellcheck disable=SC2086
Xtigervnc :0 -rfbport 5900 -localhost=0 -geometry 1280x800 -depth 24 \
  -SecurityTypes "$SECURITY" -PasswordFile "$HOME/.vnc/passwd" -PlainUsers redesk \
  $TLS_ARGS -AlwaysShared -BlacklistThreshold 1000000 &
XPID=$!
paint
wait "$XPID"
