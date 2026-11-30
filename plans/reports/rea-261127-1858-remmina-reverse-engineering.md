# Remmina — reverse-engineering report

- Date: 2026-11-27
- Targets: remmina.org, Flathub `org.remmina.Remmina`, Snap `remmina`, github.com/FreeRDP/Remmina (mirror), gitlab.com/Remmina/Remmina (upstream)
- Method: **source analysis** (GPL-2.0+, full source public). REA binary tooling NOT used — source supersedes decompilation per REA routing. Shipped Flatpak/Snap binaries not diffed against source.
- Source snapshot: `master` @ `7ac2b474` (2026-11-27), `git describe` = `v1.4.44-25-g7ac2b47`. Tag v1.4.44 = 2026-11-12.
- Paths below relative to repo root. **[V]** = personally re-verified in source; others = from per-area code readers w/ file:line, not re-read line-by-line.

---

## 1. Product facts (public pages)

| Item | Value |
|---|---|
| Latest stable | 1.4.44 (Flathub, tag 2026-11-12). Snap stable still 1.4.43 (2026-04-28) |
| License | GPL-2.0+ (+ OpenSSL exception file) |
| Protocols (claimed) | RDP, VNC, SPICE, X2Go, SSH, SFTP, WWW (HTTP/S), EXEC; NX/XDMCP/ST deprecated since 1.4.20 |
| Platforms | Linux only (GTK3). Flathub x86_64+aarch64; Snap amd64/arm64/armhf. No Win/macOS |
| Popularity | GitHub mirror 2.6k★/630 forks; Flathub ~17.7k downloads/month |
| Dev home | GitLab (MRs, issues). GitHub = read-mirror |
| Roadmap | README: "port to Qt underway" — **no Qt code in tree [V]**; only upstream branch `GTK4_refactor` exists [V]; CMake `TOGTK4` option disables deprecated GTK3 symbols [V] |
| Other | 67 languages, kiosk mode, Python plugin support |

## 2. Size & stack

- ~63k LOC C (src + plugins). Largest: `src/rcw.c` 6.3k, `plugins/rdp/rdp_plugin.c` 3.7k, `plugins/x2go/x2go_plugin.c` 3.4k, `src/remmina_ssh.c` 3.3k.
- Deps: GTK3 ≥3.14, GLib, libsodium (req), OpenSSL, libgcrypt, libcurl, json-glib, FreeRDP 2/3, libvncclient, gtk-vnc, spice-gtk, libssh, VTE, WebKit2GTK, libsecret, KWallet, avahi, libappindicator, Python3+pygobject, CUPS.

## 3. Architecture

```
remmina (GtkApplication, single instance via D-Bus)
 ├─ remmina_main  — profile list window (GtkBuilder .glade)
 ├─ remmina_icon  — tray (appindicator / GtkStatusIcon), avahi browser
 ├─ remmina_exec  — CLI/URI command dispatch
 ├─ plugin_manager ──dlopen──► protocol / file / pref / tool / entry / secret / language-wrapper plugins
 └─ rcw (RemminaConnectionWindow: notebook tabs, fullscreen/scrolled/viewport modes, floating toolbar, kbd grab)
     └─ RemminaConnectionObject → viewport → RemminaProtocolWidget (GtkEventBox)
          └─ protocol plugin (own worker pthread) ⇄ masterthread_exec / g_idle_add ⇄ GTK main thread
```

### 3.1 Startup / process model
- `src/remmina.c:391-514`: malloc arenas=2, Wayland allowed only GTK ≥3.22.27, gcrypt init, then pref/file-manager/**all plugins loaded before GApplication** (even `--version`).
- Single instance: `G_APPLICATION_HANDLES_COMMAND_LINE`; 2nd invocation forwards argv to primary. Exit via `remmina_application_condexit` when widget pool empty + no main window + tray not needed.
- URI quick-connect: `rdp|vnc|ssh|spice|http(s)|file://`, `user:encpass@host`, RFC 7869 VNC params (`src/remmina_exec.c:237-405`).
- Windows tracked in custom widget pool (`remmina_widget_pool.c`), not GtkApplication window list.

### 3.2 Plugin ABI (`src/include/remmina/plugin.h`) [V]
- 7 types: PROTOCOL, ENTRY, FILE (import/export), TOOL, PREF, SECRET, LANGUAGE_WRAPPER.
- Entry symbol `remmina_plugin_entry(RemminaPluginService*)`; plugin calls `service->register_plugin(struct*)`.
- `RemminaProtocolPlugin`: name, icons, `basic_settings`/`advanced_settings` (declarative → auto-generated editor UI), `ssh_setting`, `features[]`, callbacks `init/open_connection/close_connection/query_feature/call_feature/send_keystrokes/get_plugin_screenshot/map_event/unmap_event`.
- `RemminaPluginService`: ~150 fn-ptr vtable (size, scale, error, auth/cert panels, tunnels, chat, file/pref accessors, logging, multimon, unlock). Many duplicated `protocol_plugin_*` vs `protocol_widget_*` entries (legacy aliases).
- Load: `$XDG_CONFIG_HOME/remmina/plugins` then system dir; `g_module_open(LAZY|LOCAL)` (python wrapper global); never unloaded. Non-`.so` files → language wrapper by extension.
- Secret plugin = first of ascending `init_order` whose `init()` OK: kwallet 1000 (only if `XDG_CURRENT_DESKTOP=KDE`), libsecret 2000.
- Remote plugin store: server can push plugin list; downloads from plugins.remmina.org, signature-checked, written to user plugin dir (`remmina_plugin_manager.c:956-1049`).

### 3.3 Connection lifecycle
1. `rcw_open_from_filename` → unlock gate → `rcw_open_from_file_full` (`rcw.c:5190-5498`).
2. View mode from profile `viewmode`; forced fullscreen by kiosk/multimon/prefs. Tab grouping by `tab_mode` (group/protocol/all/none).
3. Waits first `size-allocate` + 100 ms → `remmina_protocol_widget_open_connection`.
4. Protocol widget: run `precommand` → "Connecting…" panel → `plugin->init` → append SSH/SFTP tool features if tunnel → `plugin->open_connection`.
5. Plugin worker thread connects; calls `signal_connection_opened/closed` (idle-queued) → rcw `connect`/`disconnect` handlers (save `last_success`, grab kbd, show error panel / close tab).
6. Close: `plugin->close_connection` → `conn_closed` → close tunnels → `postcommand` → `disconnect` signal.
- Message panels (auth, x509, cert new/changed, yes/no) — nested GMainLoop on main thread, or `g_idle_add` + pthread cond from worker (`remmina_protocol_widget.c:1705-1778`). `trust_all` pref auto-accepts certs.

### 3.4 Threading
- `remmina_masterthread_exec_and_wait`: queue idle callback + block on cond, with pthread-cancel cleanup. Enum-dispatched op set (save_cred, chat, file get/set, ftp, vte…).
- `remmina_file_get/set_string` auto-marshal to main thread.
- Each protocol plugin owns ≥1 pthread; RDP/VNC use their own event queues + wake pipes for GTK→worker input.

## 4. Persistence & secrets

| File | Location | Format |
|---|---|---|
| Profiles | `datadir_path` pref → `~/.remmina` (legacy) → `$XDG_DATA_HOME/remmina/*.remmina` | INI `[remmina]` |
| Profile state | `$XDG_CACHE_HOME/remmina/<name>.state` | INI `[Remmina Connection States]` |
| Prefs | `$XDG_CONFIG_HOME/remmina/remmina.pref`, `remmina.keymap` | INI `[remmina_pref]`, `[remmina_info]`, `[remmina]` (defaults) |
| Keyring | libsecret schema `org.remmina.Password` attrs `{filename,key}`; KWallet folder `Remmina` key `"<key>;<path>"` | — |

- Secret keys = every `PASSWORD`-type setting + `ssh_tunnel_password`, `ssh_tunnel_passphrase`, `ssh_password`.
- Save: keyring available & storing allowed → keyring, file stores `"."`; else file stores `remmina_crypt_encrypt(value)`.
- **Local crypto weak [V]**: `remmina_crypt.c` = 3DES-CBC, key=bytes 0-23, IV=bytes 24-31 of `remmina_pref.secret` — 32 random bytes base64-stored **in plaintext in remmina.pref**. Fixed IV ⇒ deterministic. Anyone reading `~/.config/remmina/remmina.pref` + a profile decrypts it. Secret generated with `(guchar)randombytes_uniform(257)` [V] — value 256 wraps to 0 (minor bias).
- **Primary password** = Argon2 hash (`crypto_pwhash_str`), gates UI actions only; does NOT encrypt secrets (reader inference; crypt only uses `pref.secret`).

## 5. Protocol plugins

### 5.1 RDP (`plugins/rdp`, FreeRDP)
- Builds vs FreeRDP 2 (default) or 3 (`WITH_FREERDP3`); code clearly FreeRDP-3-first, many `FREERDP_CHECK_VERSION` gates (3.6.2, 3.11, 3.25). Flatpak pins **3.33.0**, Snap **3.31.1** [V].
- Registers 3 plugins: protocol `RDP`, file `RDPF` (.rdp/.rdpw import/export), pref `RDPS`. H.264 detected at runtime by string-matching `WITH_GFX_H264=ON` in FreeRDP build config.
- Flow: `init` (`freerdp_new`, callbacks AuthenticateEx/GetAccessToken/LoadChannels/...) → pthread `RemmRDP:<profile>` → `freerdp_connect` → `WaitForMultipleObjects` loop (100 ms) over FreeRDP handles + input pipe + abort event.
- Auth: NLA/TLS/RDSTLS, gateway (http/rpc/auto/ARM, websockets), smartcard PIN, FIDO/WebAuthn (FreeRDP ≥3.25). **AAD/AVD (new in 1.4.44)**: sso-mib identity broker first, fallback WebKit popup capturing OAuth redirect `code=`.
- Reconnect: only on network loss/gfx failure; attempts profile→pref→20; **disabled when SSH tunnel used**.
- Rendering: **software GDI forced**; GFX (progressive/RFX/AVC420/AVC444) via colordepth codes 63-66/99. `EndPaint` → invalid rects queued → main thread `queue_draw_area` → cairo surface is zero-copy over `gdi->primary_buffer`. Scaling via `cairo_scale`. 32bpp shown as RGB24 (alpha dropped).
- Dynres: `disp` DVC, 500 ms debounce, min 200px, AVC min 644×480 (FreeRDP #5417 workaround), width rounded to /4.
- Multimon: core multimon API → `rdpMonitor[]`; one drawing area per monitor.
- Input: hw keycode → (3.11+) `GetVirtualKeyCodeFromKeycode` → scancode; optional unicode mode for printable keys; pressed-key tracking for unfocus release. Mouse: X1/X2, wheel, smooth-scroll, invert scroll. **No touch** (RDPEI stub).
- Channels: cliprdr (text, HTML, DIB/PNG/JPEG, **bidirectional file copy** on FreeRDP3; delayed rendering busy-waits ≤6 s pumping GTK), rdpsnd/audin, drive (multi, hotplug), printer (CUPS), smartcard, urbdrc USB, serial, parallel, rdp2tcp, raw vc/dvc. **RAIL (RemoteApp seamless) NOT implemented**, TSMF/ENCOMSP stubs.
- Bugs [V]: serial args pushed as name,**driver,path** vs FreeRDP `name,path,driver` (`rdp_plugin.c:2551-2567`). `REMMINA_PLUGIN_MESSAGE` macro uses `__func` (typo) in 6 plugin headers — latent, unused.
- Bugs (reader, unverified): multimon signal handlers reconnected per dynres pass (dup input risk); UI-queue mutex on uninit'd struct; non-AAD `GetAccessToken` fallback drops varargs; .rdp export writes Remmina-only colordepth codes as `session bpp`.

### 5.2 VNC — two implementations
- `vnc` (libvncclient): worker thread + select/pipe loop; manual pixel conversion → ARGB32 cairo surface; quality presets map to encoding lists; auth VNC/MSLogon/user+pass/X509; **listen (VNCI) mode, UltraVNC repeater, text chat, unix sockets**; clipboard text-only; dynres needs libvncserver ≥0.9.14.
  - Bug [V]: quality tooltip lists "Poor" = `copyrect zlib hextile raw`, but code uses that list for **Best (9)** (`vnc_plugin.c:397` vs `:2128`).
- `gvnc` (gtk-vnc `VncDisplay` widget): no own thread; adds QEMU audio + power control (reboot/reset/shutdown); no listen/repeater/chat.

### 5.3 SPICE (spice-gtk)
- `SpiceSession` + `SpiceDisplay` per channel (multimon), auto-clipboard, audio, smartcard, USB redirect (filter + device dialog), WebDAV shared folder, file-transfer dialog, TLS port + CA file, `.vv` import/export.

### 5.4 X2Go
- Spawns external **`pyhoca-cli`** with pipes; parses `--list-sessions` text; resume/terminate chooser.
- Embeds via Xlib: watches root `CreateNotify` for `x2goagent` window (20 s timeout) → `GtkSocket`. **X11-only; refused on Wayland**. SSH fully delegated to pyhoca.

### 5.5 SSH / SFTP / Terminal
- libssh: password, kbd-interactive, pubkey(+cert), auto-pubkey, agent, GSSAPI; partial-success chains. GUI 2 retries (libssh hangs on 3rd).
- Host key: TOFU; unknown/changed same yes/no prompt; **fingerprint shown as MD5 [V]**; accepting changed key overwrites known_hosts.
- ssh_config parsing optional (`ssh_parseconfig` pref). ProxyCommand supported; **no explicit ProxyJump** UI.
- Tunnels (per-tunnel pthread): direct (local listen → `channel_open_forward`), reverse (`listen_forward`), X11 port. Any protocol can be tunneled via `ssh_setting`.
- SSH plugin: VTE terminal, built-in palettes + custom `.colors`, session logging to file, split, SFTP shortcut. Plus local "Terminal" plugin.
- SFTP: GTK file manager UI + transfer queue (WAIT/RUN/FINISH/ERROR), resume/overwrite, one worker per queue.

### 5.6 WWW / EXEC / Python
- WWW: WebKit2GTK; per-profile or ephemeral data; `ignore-tls-errors` option; HTTP auth; form autofill by injecting `www-js.js` with **raw string replace of `USRPLACEHOLDER`/`PWDPLACEHOLDER` into single-quoted JS literals [V]** — a `'` in credentials breaks the script (correctness bug; self-injection only).
- EXEC: runs command (`flatpak-spawn --host` inside Flatpak), sync/async, SIGHUP to pgid on close.
- Python wrapper: embeds CPython, `remmina` builtin module mirrors service API; Python can register any plugin type except wrapper.

## 6. Telemetry / network calls (privacy-relevant) [V]

- Scheduler: first run 1 s after start, then every 24 h → `remmina_info_request` POSTs handshake to `https://info.remmina.org/info/handshake` with `UID` + `news_enabled/stats_enabled/tip_enabled` flags. **Handshake sent regardless of opt-in** (only flags vary). Suppressed when launched in `imode` (connect/edit/kiosk/new/about CLI) or built without `WITH_NEWS/WITH_STATS`.
- UID = random prefix + SHA-256(username+hostname) truncated.
- If server reply has `STATS`≠0, client runs `remmina_info_stats_collector()` **without re-checking local `info_disable_stats`** (`remmina_curl_connector.c:193-194`) — relies on server honoring `stats_enabled=0`. Defaults: news & stats disabled (`remmina_info.c:172-173`).
- Stats payload (RSA-encrypted, `/info/upload_stats`) includes: **full `ps aux`**, **entire process environment** (up to MAX_ENV_LEN), `ip addr`/`ip link`, OS/WM/GTK, profile counts per protocol, secret plugin, kiosk/primary-pw status, plugin list.
- Compounding [V]: `remmina_external_tools_launcher` loads profile **with secrets** and `putenv`s every setting into **Remmina's own process env** (`remmina_external_tools.c:113-131`). Inference: after using an external tool, decrypted passwords sit in env → would be included in a stats upload if one occurs.
- 1.4.44 changelog REM-3130 "avoid unwanted connections (sending statistics even when disabled)" — upstream aware; client-side guard still absent in response path.

## 7. Packaging

### Flatpak (`flatpak/org.remmina.Remmina.json`) [V]
- Runtime `org.gnome.Platform` 51. Bundles: FreeRDP 3.33.0 (AAD, PKCS11, FFmpeg, SDL3 client, URBDRC, CUPS, PCSC; GSSAPI off), libssh 0.12.2, libvncserver, gtk-vnc, VTE, spice-gtk+usbredir+phodav, avahi, libsodium, cjson, pcsc, xprop/xauth/libXmu.
- finish-args: `--filesystem=home`, `--device=all`, wayland + fallback-x11, pulseaudio, cups, pcsc, ssh-auth, pipewire, Avahi system bus, secrets/kwallet/notifications/tray/`org.freedesktop.Flatpak` (host spawn for EXEC). Flathub labels "Medium Risk".
- `OPENSSL_CONF` → legacy provider config (old RDP/NTLM ciphers).

### Snap (`snap/snapcraft.yaml`) [V]
- core26, strict, platforms amd64/arm64/armhf. FreeRDP 3.31.1, X2Go+pyhoca part, KWallet, Python.
- Bundled `ssh-agent` daemon (socket in `$SNAP_DATA`), Kerberos layout bind. Plugs: home, network(-bind), audio, cups-control, raw-usb, password-manager-service, ssh-keys, kerberos-tickets, process-control, browser-support, etc. Some plugs need manual `snap connect`.

## 8. Notable weaknesses / gaps (summary)

| # | Area | Finding | Sev |
|---|---|---|---|
| 1 | Secrets | 3DES w/ key+IV stored plaintext beside data; primary password not a KEK | High (local) |
| 2 | Telemetry | Env + `ps aux` in stats; external tools put decrypted passwords in env; no client-side recheck on server `STATS` | High (privacy) |
| 3 | Telemetry | Daily handshake w/ hashed user@host UID even when opted out | Med |
| 4 | SSH | MD5 fingerprint display; one-click overwrite of changed host key | Med |
| 5 | Platform | X2Go + SSH X11 fwd + RDP LED sync + keymap are X11-only; Wayland partial | Med |
| 6 | RDP | No RemoteApp/RAIL, no touch, software GDI only (no GPU decode path) | Feature gap |
| 7 | RDP | Serial redirection arg order bug | Low |
| 8 | VNC | Quality tooltip inverted vs code | Low |
| 9 | WWW | Unescaped creds in injected JS | Low |
| 10 | Core | `remmina_file.c:847` writes states to `gkeyfile` (already saved) instead of `gkeystate` ⇒ states never persisted [V] | Low |
| 11 | Core | `remmina_ext_exec.c:81` condition `strcmp(a,pre) \|\| strcmp(a,post)` always true | Low |

## 9. Takeaways if building a comparable client (design notes, not observations)

- **Keep**: declarative per-protocol settings → generated editor UI; feature table + `query/call_feature`; SSH tunnel as a cross-protocol service; profile INI + keyring indirection (`"."` marker); single-instance + URI handler; per-connection worker thread with a UI queue.
- **Improve on**: real at-rest encryption (KEK from primary password via Argon2 → XChaCha20-Poly1305) or keyring-only; zero telemetry by default and no env/process capture; SHA-256 host-key fingerprints + strict changed-key flow; Wayland-first (no GtkSocket/Xlib); GPU-friendly frame path (H.264 decode into textures, not CPU cairo copy); implement RAIL & touch; slimmer service API (no duplicated aliases); unload-safe plugin model.
- Reuse: FreeRDP 3 (`client/common` already provides AAD, file clipboard, channels), libssh, libvncclient / gtk-vnc, spice-gtk are the de-facto building blocks; Remmina is mostly glue + UI around them.

---

## Unresolved questions

1. Goal of `redesk` workspace unknown (fork Remmina? new client? which stack/OS?) — determines what to dig deeper.
2. Shipped Flatpak/Snap binaries not compared to source (patches in `flatpak/patches`, `snap/local` not reviewed).
3. Server side of info.remmina.org (does it honor `stats_enabled=0`) — unverifiable from client.
4. Plugin signature verification internals & RSA key handling not reviewed.
5. Not reviewed: `rcw_platform_kde.c`, python wrapper security boundaries, RDP cliprdr HTML conversion detail, VNC security types negotiated by libvncclient build, ProxyJump via libssh config.
6. Reader-reported RDP bugs in §5.1 (unverified list) not reproduced.
