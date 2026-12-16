#!/usr/bin/env bash
# Linux/X11 smoke test. Build the ime_repeat_probe example first. Requires
# Xvfb, xdotool and Fcitx 4 with XIM and QuickPhrase; no personal dictionary.
set -euo pipefail
frontend=$(cd -- "$(dirname -- "$0")/.." && pwd)
probe=${1:-"$frontend/target/debug/examples/ime_repeat_probe"}
[[ -x $probe ]] || { echo "Build --example ime_repeat_probe first" >&2; exit 2; }

# Never send keys or run a second input server on the user's display/bus.
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export HOME="$scratch" XDG_RUNTIME_DIR="$scratch" XDG_CONFIG_HOME="$scratch/.config"
export XDG_DATA_HOME="$scratch/share" XDG_CACHE_HOME="$scratch/cache"
unset WAYLAND_DISPLAY SESSION_MANAGER DBUS_SESSION_BUS_ADDRESS
export SLINT_BACKEND=winit-software XMODIFIERS=@im=fcitx LANG=zh_CN.UTF-8
mkdir -p "$XDG_CONFIG_HOME/fcitx/conf" "$XDG_CONFIG_HOME/fcitx/data/quickphrase.d"
printf '%s\n' '[QuickPhrase]' 'AlternativeTriggerKey=CTRL_ALT_Q' > "$XDG_CONFIG_HOME/fcitx/conf/fcitx-quickphrase.config"
printf 'hh 中\n' > "$XDG_CONFIG_HOME/fcitx/data/quickphrase.d/check.mb"
printf '%s\n' '[Profile]' 'EnabledIMList=fcitx-keyboard-us:True,fcitx-keyboard-de:True' \
    'IMName=fcitx-keyboard-de' > "$XDG_CONFIG_HOME/fcitx/profile"

timeout 20 xvfb-run -a dbus-run-session -- bash -es -- "$probe" <<'PROBE'
check_server() {
    if [[ -n ${server:-} ]] && ! kill -0 "$server" 2>/dev/null; then
        echo "Test Fcitx exited unexpectedly. Check for an external input-method watchdog." >&2
        exit 1
    fi
}
start() {
    fcitx -D -s0 --disable=all --enable=fcitx-x11,fcitx-xim,fcitx-keyboard,fcitx-classic-ui,fcitx-dbus,fcitx-ipc,fcitx-quickphrase >"$HOME/server.log" 2>&1 &
    server=$!
    for i in {1..50}; do
        check_server
        if xprop -root XIM_SERVERS | grep -q '@server=fcitx' && fcitx-remote >/dev/null; then
            return
        fi
        sleep .04
    done
    echo "XIM server not ready" >&2
    exit 1
}
stop() {
    kill -TERM "$server" 2>/dev/null || :
    wait "$server" || :
    server=
}
cleanup() {
    if [[ -n ${app:-} ]]; then kill "$app" 2>/dev/null || :; fi
    if [[ -n ${server:-} ]]; then stop; fi
}
trap cleanup EXIT
expect_text() {
    for i in {1..30}; do
        check_server
        if grep -Fqx "focus=true text=[$1]" "$HOME/probe.log"; then return; fi
        sleep .04
    done
    tail -10 "$HOME/probe.log" >&2
    exit 1
}
commit() {
    check_server
    fcitx-remote -o
    xdotool key --delay 25 ctrl+alt+q h h space Escape
    expect_text "$1"
}
"$1" >"$HOME/probe.log" &
app=$!
window=$(xdotool search --sync --onlyvisible --name '^ime repeat probe$' | head -1)
xdotool windowfocus --sync "$window"
expect_text ''
# Start after the editor: also exercise recovery from initial local compose.
start
commit 中
# Keep the editor focused: no click or extra FocusIn to rescue the new XIC.
for text in 中a 中a中a; do
    stop
    xdotool key a
    expect_text "$text"
    start
    commit "${text}中"
done
echo "XIM reconnect: two restarts, draft intact and Chinese commits received"
PROBE
