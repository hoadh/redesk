#!/bin/sh
set -eu
SECURITY="${SECURITY:-VncAuth}"
mkdir -p "$HOME/.vnc"
echo 'redesk-t' | vncpasswd -f > "$HOME/.vnc/passwd"   # test-only password (VNC max 8 chars)
chmod 600 "$HOME/.vnc/passwd"
exec Xtigervnc :0 -rfbport 5900 -localhost=0 -geometry 1280x800 -depth 24 \
  -SecurityTypes "$SECURITY" -PasswordFile "$HOME/.vnc/passwd" -AlwaysShared
