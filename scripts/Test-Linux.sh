#!/usr/bin/env bash
# Run only on private displays. These tests take ownership of the clipboard.
set -euo pipefail
cd "$(dirname "$0")/.."
unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET SWAYSOCK DBUS_SESSION_BUS_ADDRESS DITTORS_DATA_DIR
sandbox=$(mktemp -d)
trap 'rm -rf -- "$sandbox"' EXIT
export XDG_RUNTIME_DIR="$sandbox" XDG_CONFIG_HOME="$sandbox/config" XDG_DATA_HOME="$sandbox/data"
export XDG_STATE_HOME="$sandbox/state" LANG=C.UTF-8

if [[ ${1:-} == --wayland ]]; then
    printf 'xwayland disable\n' > "$sandbox/sway.conf"
    WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
        sway -c "$sandbox/sway.conf" > "$sandbox/sway.log" 2>&1 &
    compositor=$!
    trap 'kill "$compositor" 2>/dev/null || true; wait "$compositor" || true; rm -rf -- "$sandbox"' EXIT
    for _ in {1..100}; do
        for socket in "$sandbox"/wayland-*; do
            if [[ -S $socket ]]; then
                export WAYLAND_DISPLAY="${socket##*/}" DITTORS_TEST_WAYLAND=1
                export XDG_SESSION_TYPE=wayland DITTORS_LINUX_BACKEND=wayland
                cargo test --locked -p clip-linux --lib -- --ignored --exact \
                    wayland::tests::isolated_wayland_multiformat_secret_and_self_suppression
                bin=$(realpath "${2:-target/debug}")
                export DITTORS_DATA_DIR="$sandbox/profile"
                "$bin/dittors-cli" doctor | tee "$sandbox/doctor.log"
                grep -Eq '^clipboard_protocol=(ext|zwlr)-data-control-v1$' "$sandbox/doctor.log"
                grep -qx 'global_hotkeys=false auto_paste=false offline_ocr=false' "$sandbox/doctor.log"
                "$bin/dittors-cli" watch-stdout --seconds 3 > "$sandbox/watch.log" &
                listener=$!
                for _ in {1..100}; do
                    if grep -q '^watching pid=' "$sandbox/watch.log"; then break; fi
                    sleep .02
                done
                printf 'Synthetic Wayland sample' | wl-copy --type text/plain
                wait "$listener"
                grep -F 'stopped captured=1 ignored=0' "$sandbox/watch.log"
                ! grep -Fq 'Synthetic Wayland sample' "$sandbox/watch.log" || exit 1
                exit 0
            fi
        done
        kill -0 "$compositor" 2>/dev/null || break
        sleep .1
    done
    cat "$sandbox/sway.log" >&2
    exit 1
fi

export XDG_SESSION_TYPE=x11 DITTORS_LINUX_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1
for driver in /usr/share/vulkan/icd.d/lvp_icd*.json; do
    if [[ -f $driver ]]; then export VK_DRIVER_FILES="$driver"; break; fi
done
bin=$(realpath "${1:-target/debug}")
xvfb-run -a -s '-noreset -extension XTEST' "$bin/dittors-cli" --data-dir "$sandbox/no-xtest" doctor > "$sandbox/doctor.log"
grep -qx 'clipboard_protocol=XFixes' "$sandbox/doctor.log"
grep -x 'global_hotkeys=true auto_paste=false offline_ocr=false' "$sandbox/doctor.log"
xvfb-run -a -s -noreset dbus-run-session -- bash -seuo pipefail -- "$bin" <<'X11'
export DITTORS_TEST_X11=1 DITTORS_TEST_DBUS=1
cargo test --locked -p clip-linux --lib -- --ignored --skip isolated_wayland --test-threads=1
unset DBUS_SESSION_BUS_ADDRESS
export HOME="$XDG_RUNTIME_DIR" XDG_CACHE_HOME="$XDG_RUNTIME_DIR/cache"
export DITTORS_INTERACTION_TRACE="$HOME/interaction"
bin=$1
cd "$HOME" || exit
profile="$HOME/TestProfile"
"$bin/dittors" --data-dir "$profile" --show >app.log 2>&1 &
app=$!
cleanup() {
    if (( $? )); then tail -40 app.log >&2; fi
    for pid in "$app" "${owner:-}" "${destination:-}"; do
        if [[ -n $pid ]]; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
}
trap cleanup EXIT
wait_for() {
    for _ in {1..150}; do
        kill -0 "$app"
        if "$@"; then return; fi
        sleep .1
    done
    echo "Timed out waiting for $*" >&2
    return 1
}
visible() { xdotool search --onlyvisible --name DittoRs >window.id; }
mapped() { xwininfo -id "$id" | grep -F "Map State: $1"; }
search() { "$bin/dittors-cli" --data-dir "$profile" search 你好 --count-only | grep 'plan=LIKE returned=1 '; }
wait_for visible
id=$(head -1 window.id)
xprop -id "$id" WM_CLASS | grep -Fx 'WM_CLASS(STRING) = "dittors", "dittors"'
"$bin/dittors-cli" --data-dir "$profile" doctor | tee doctor.log
grep -qx 'instance_running=true' doctor.log
grep -q '^hotkey_probe=skipped owner=DittoRs ' doctor.log
if grep -qE 'hotkey_conflict=| registered=' doctor.log; then exit 1; fi
grep -qx 'clipboard_protocol=XFixes' doctor.log
ln -s "$profile" alias
timeout 5 "$bin/dittors" --data-dir alias/. --show
timeout 5 "$bin/dittors" --data-dir "$profile" --toggle
wait_for mapped IsUnMapped
timeout 5 "$bin/dittors" --data-dir alias/.
wait_for mapped IsViewable
printf 'Synthetic clipboard 你好' | xclip -selection clipboard -in -silent >xclip.log 2>&1 &
owner=$!
wait_for search
timeout 5 "$bin/dittors" --data-dir alias --toggle
wait_for mapped IsUnMapped

# Exercise the real popup and restore a distinct X client before sending Ctrl+V.
stdbuf -oL xev -name PasteDestination -event keyboard >keys.log 2>&1 &
destination=$!
target=$(timeout 5 xdotool search --sync --onlyvisible --name '^PasteDestination$')
xdotool windowfocus "$target"
xdotool key ctrl+grave
wait_for mapped IsViewable
selected() { grep -q ',selectable,' interaction; }
wait_for selected
xdotool key Return
wait_for mapped IsUnMapped
wait_for grep -m1 'state 0x4, keycode .*keysym 0x76, v' keys.log
test "$(xdotool getwindowfocus)" = "$target"
test "$(timeout 5 xclip -selection clipboard -out)" = 'Synthetic clipboard 你好'
echo "X11 hotkey, paste, target focus and clipboard replay passed"
X11
