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
                grep -Eqx 'global_hotkeys=false auto_paste=false offline_ocr=(true|false)' "$sandbox/doctor.log"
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
grep -Ex 'global_hotkeys=true auto_paste=false offline_ocr=(true|false)' "$sandbox/doctor.log"
xvfb-run -a -s -noreset dbus-run-session -- bash -seuo pipefail -- "$bin" <<'X11'
export DITTORS_TEST_X11=1 DITTORS_TEST_DBUS=1
cargo test --locked -p clip-linux --lib -- --ignored --skip isolated_wayland --test-threads=1
if [[ ${DITTORS_TEST_OCR:-0} == 1 ]]; then
    DITTORS_TEST_OCR_FIXTURE="$XDG_RUNTIME_DIR/ocr.png" cargo test --locked -p clip-platform --lib -- \
        --ignored --exact tesseract::tests::local_tesseract_reads_synthetic_text
    test -s "$XDG_RUNTIME_DIR/ocr.png"
    if [[ -n ${DITTORS_TEST_OCR_MODEL:-} ]]; then
        cargo test --locked -p clip-platform --lib -- \
            --ignored --exact tesseract::tests::custom_model_reads_synthetic_text
        cp -- "$DITTORS_TEST_OCR_MODEL" "$XDG_RUNTIME_DIR/personal.traineddata"
    fi
fi
unset DBUS_SESSION_BUS_ADDRESS
export HOME="$XDG_RUNTIME_DIR" XDG_CACHE_HOME="$XDG_RUNTIME_DIR/cache"
export DITTORS_INTERACTION_TRACE="$HOME/interaction"
bin=$1
cd "$HOME" || exit
profile="$HOME/TestProfile"
mkdir -p "$profile"
printf 'language = "en"\npreview = false\nfloating_capsule = true\n' > "$profile/config.toml"
if [[ -s personal.traineddata ]]; then
    printf 'ocr_model = "%s/personal.traineddata"\n' "$HOME" >> "$profile/config.toml"
fi
"$bin/dittors" --data-dir "$profile" --show >app.log 2>&1 &
app=$!
cleanup() {
    if (( $? )); then
        tail -40 app.log >&2
        if [[ -f openbox.log ]]; then tail -20 openbox.log >&2; fi
    fi
    for pid in "$app" "${owner:-}" "${destination:-}" "${wm:-}"; do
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
# A stationary pointer must survive the inspector's initial pointer-out event.
xdotool mousemove --window "$id" 110 98
preview='^Floating preview in single-column mode$'
inspector=$(timeout 10 xdotool search --sync --onlyvisible --name "$preview")
sleep 0.6
test "$(xdotool search --onlyvisible --name "$preview")" = "$inspector"
card_height() { xwininfo -id "$1" | awk '/Height:/ {print $2}'; }
short_height=$(card_height "$inspector")
echo "X11 short preview height: $short_height"
(( short_height > 0 && short_height < 160 ))
xdotool mousemove --window "$id" 82 24
closed_preview() { ! xdotool search --onlyvisible --name "$preview"; }
wait_for closed_preview
# A passive inspector must not take over the next paste. A capsule stays
# available after focus loss and targets the newly focused window on reopen.
xdotool key space
inspector=$(timeout 10 xdotool search --sync --onlyvisible --name "$preview")
test "$(xdotool getwindowfocus)" = "$id"
xdotool windowfocus "$target"
wait_for mapped IsUnMapped
capsule=$(timeout 10 xdotool search --sync --onlyvisible --name '^Open DittoRs history$')
test "$(xdotool getwindowfocus)" = "$target"
closed_preview
xdotool mousemove --window "$capsule" 36 16 click 1
wait_for mapped IsViewable
focused() { [[ $(xdotool getwindowfocus) == "$id" ]]; }
wait_for focused
echo "X11 floating inspector $inspector and desktop capsule $capsule passed"
xdotool key Return
wait_for mapped IsUnMapped
wait_for grep -m1 'state 0x4, keycode .*keysym 0x76, v' keys.log
test "$(xdotool getwindowfocus)" = "$target"
test "$(timeout 5 xclip -selection clipboard -out)" = 'Synthetic clipboard 你好'
echo "X11 hotkey, paste, target focus and clipboard replay passed"

# Start a real WM after the bare X11 checks. A pin is an unmanaged X11 popup.
openbox --sm-disable >openbox.log 2>&1 &
wm=$!
wm_ready() { kill -0 "$wm" && xprop -root _NET_SUPPORTING_WM_CHECK | grep -q 'window id # 0x'; }
wait_for wm_ready
python3 - <<'PY'
import struct, zlib

def chunk(kind, data):
    return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))

header = struct.pack('>IIBBBBB', 160, 96, 8, 2, 0, 0, 0)
pixels = (b'\0' + b'\x32\x77\xad' * 160) * 96
with open('pin.png', 'wb') as image:
    image.write(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', header)
                + chunk(b'IDAT', zlib.compress(pixels)) + chunk(b'IEND', b''))
PY
xclip -selection clipboard -t image/png -in -silent pin.png >png.log 2>&1 &
owner=$!
captured_png() { "$bin/dittors-cli" --data-dir "$profile" search type:img --count-only | grep 'returned=1 '; }
wait_for captured_png
before=$(grep -c ',selectable,' interaction)
pin_ready() { (( $(grep -c ',selectable,' interaction) > before )); }
xdotool mousemove 480 360 key ctrl+grave
wait_for mapped IsViewable
wait_for pin_ready
# At this position a preview mapped at (0, 0) would cover the pointer,
# send LeaveNotify to the source row and cancel itself before placement.
xdotool windowmove --sync "$id" 12 0
xdotool mousemove --window "$id" 96 24 sleep .3 mousemove --window "$id" 110 98
image_card=$(timeout 10 xdotool search --sync --onlyvisible --name "$preview")
sleep .4
test "$(xdotool search --onlyvisible --name "$preview")" = "$image_card"
echo "X11 image preview height: $(card_height "$image_card")"
(( $(card_height "$image_card") > short_height ))
(( $(xwininfo -id "$image_card" | awk '/Absolute upper-left X:/ {print $NF}') > 122 ))
test "$(xdotool getwindowfocus)" = "$id"
xdotool key ctrl+i
pin=$(timeout 12 xdotool search --sync --onlyvisible --name '^DittoRs pinned image$')
position() { xwininfo -id "$pin" | awk '/Absolute upper-left [XY]:/ {print $NF}' | xargs; }
read -r x y <<<"$(position)"
echo "X11 pin before drag: $x $y"
at() { [[ $(position) == "$1 $2" ]]; }
# Cross the original window bounds in one event, then reverse without releasing.
xdotool mousemove --window "$pin" 28 20 mousedown 1 sleep 0.1 mousemove_relative -- 190 120
wait_for at "$((x+190))" "$((y+120))"
echo "X11 pin while dragging: $(position)"
xdotool mousemove_relative -- -80 -45
wait_for at "$((x+110))" "$((y+75))"
xdotool mouseup 1 mousemove_relative -- 24 13
sleep .15
at "$((x+110))" "$((y+75))"
kill -0 "$wm"
echo "X11 pin after drag and release: $(position)"
if [[ ${DITTORS_TEST_OCR:-0} == 1 ]]; then
    if [[ -s personal.traineddata ]]; then
        grep -q 'ocr_available=true ocr_engine=tesseract ocr_model=custom' doctor.log
    else
        grep -q 'ocr_available=true .*en-US' doctor.log
    fi
    xclip -selection clipboard -t image/png -in -silent ocr.png >ocr.log 2>&1 &
    owner=$!
    indexed() { "$bin/dittors-cli" --data-dir "$profile" search ocr:HELLO --count-only | grep 'returned=1 '; }
    wait_for indexed
    echo "X11 screenshot recognized and searchable"
fi
X11
