#!/usr/bin/env bash
# Run from the repository root on KDE. Isolate KWin, D-Bus, the clock and all
# preferences before starting Dimly. The fake monitor backend skips KWin.
set -euo pipefail
cargo build --locked --features trace
binary=$(realpath "${CARGO_TARGET_DIR:-target}/debug/dimly")
sandbox=$(mktemp -d /tmp/dimly-night.XXXXXXXX)
trap 'rm -rf -- "$sandbox"' EXIT
cd "$sandbox"
# No service directories. In particular, keep the document portal from
# mounting a FUSE filesystem in the temporary runtime directory.
cat >bus.conf <<'BUS'
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*" />
    <allow receive_sender="*" />
    <allow own="*" />
  </policy>
</busconfig>
BUS
if ! env -i PATH="$PATH" HOME="$PWD" XDG_RUNTIME_DIR="$PWD" QT_QPA_PLATFORM=offscreen \
    DIMLY_CLOCK=18:45 DIMLY="$binary" dbus-run-session --config-file="$PWD/bus.conf" -- bash -eu 2>session.log <<'SESSION'
mkdir -p .config/dimly
printf '[NightColor]\nActive=true\nMode=DarkLight\nDayTemperature=3900\nNightTemperature=3900\n' > .config/kwinrc
kwin_wayland --virtual --no-lockscreen --no-global-shortcuts --socket night-test >kwin.log 2>&1 &
kwin=$!
cleanup() {
    if [[ -n ${app:-} ]]; then
        kill "$app" 2>/dev/null || true
        wait "$app" || true
    fi
    kill "$kwin" 2>/dev/null || true
    wait "$kwin" || true
}
trap cleanup EXIT
export WAYLAND_DISPLAY=night-test TMPDIR="$PWD"
backup=.config/dimly/night-light.backup
# Dimly catches up by a step a second. Only check that pace once.
export DIMLY_PACE_MS=20
edit_kde() {
    kwriteconfig6 --file kwinrc --group NightColor --key NightTemperature --notify "$1"
}
expect_target() {
    for attempt in {1..100}; do
        if [[ $(busctl --user get-property org.kde.KWin /org/kde/KWin/NightLight \
            org.kde.KWin.NightLight targetTemperature 2>/dev/null) == "u $1" ]]; then return; fi
        sleep 0.1
    done
    echo "KWin did not reach target $1 K" >&2
    tail kwin.log .config/kwinrc >&2
    exit 1
}
start_dimly() {
    printf 'night_light\t%s\t60\t%s\ntransition\t30\n' "$1" "$2" > .config/dimly/settings.txt
    "$DIMLY" &
    app=$!
    expect_target "$3"
    test -f "$backup"
}
stop_dimly() {
    kill "$app"
    wait "$app"
    unset app
    test ! -e "$backup"
}
expect_target 3900
# At 18:45 the 30-minute fade to 60% is halfway through.
start_dimly on auto 5150
stop_dimly
expect_target 3900
start_dimly off auto 6500
stop_dimly
expect_target 3900

# Starting late in the evening must not jump to the target. First let KWin settle.
sleep 2.5
unset DIMLY_PACE_MS
printf 'night_light\ton\t100\tauto\n' > .config/dimly/settings.txt
DIMLY_CLOCK=20:00 "$DIMLY" &
app=$!
sleep 4
slow=$(busctl --user get-property org.kde.KWin /org/kde/KWin/NightLight org.kde.KWin.NightLight currentTemperature)
if (( ${slow#u } >= 3900 || ${slow#u } < 3600 )); then
    echo "Night Light did not ease towards its target ($slow)" >&2
    exit 1
fi
export DIMLY_PACE_MS=20
stop_dimly
expect_target 3900

# Catch up after a clock change, even without any brightness points.
export DIMLY_CLOCK=20:00 DIMLY_CLOCK_SCALE=60 DIMLY_JUMP=20:02=12:00
start_dimly on auto 3800
expect_target 6500
stop_dimly
expect_target 3900
unset DIMLY_CLOCK_SCALE DIMLY_JUMP
export DIMLY_CLOCK=18:45

# Drag to maximum warmth. Check the actual tint, since KWin can spend
# two seconds catching up even after targetTemperature has changed.
export DIMLY_CYCLES=1 DIMLY_HOVER_MS=30
export DIMLY_HOVER=140,172d/150,172/160,172/170,172/180,172/190,172/200,172/210,172/220,172/230,172/240,172/250,172/260,172u
start_dimly on auto 5150
expect_target 2000
sleep 0.8
actual=$(busctl --user get-property org.kde.KWin /org/kde/KWin/NightLight org.kde.KWin.NightLight currentTemperature)
if (( ${actual#u } > 2050 )); then
    echo "Night Light still catching up after drag ($actual)" >&2
    exit 1
fi
stop_dimly
unset DIMLY_CYCLES DIMLY_HOVER_MS DIMLY_HOVER
expect_target 3900

# An interrupted session must retain the original preferences on restart.
start_dimly on manual 3800
kill -KILL "$app"
wait "$app" 2>/dev/null || true
unset app
# Use a different target to distinguish the restarted worker from stale state.
start_dimly on auto 5150
stop_dimly
expect_target 3900
grep -qx 'Mode=DarkLight' .config/kwinrc

# Management was turned off before Dimly could restore the backup.
start_dimly on manual 3800
kill -KILL "$app"
wait "$app" 2>/dev/null || true
: > .config/dimly/settings.txt
"$DIMLY" &
app=$!
expect_target 3900
stop_dimly
grep -qx 'Mode=DarkLight' .config/kwinrc

# An edit made in KDE while Dimly is open must survive shutdown.
start_dimly on manual 3800
edit_kde 3350
stop_dimly
grep -qx 'NightTemperature=3350' .config/kwinrc
edit_kde 3900

# It must also survive the steps of a fade, here one every second.
printf 'night_light\ton\t60\tauto\ntransition\t30\n' > .config/dimly/settings.txt
DIMLY_CLOCK_SCALE=30 "$DIMLY" &
app=$!
sleep 4
grep -qx 'Mode=Constant' .config/kwinrc
edit_kde 3350
sleep 4
grep -qx 'NightTemperature=3350' .config/kwinrc
stop_dimly
grep -qx 'NightTemperature=3350' .config/kwinrc
grep -qx 'Mode=DarkLight' .config/kwinrc
edit_kde 3900

# An edit made after a crash is newer than the backup.
start_dimly on manual 3800
kill -KILL "$app"
wait "$app" 2>/dev/null || true
edit_kde 3350
start_dimly on auto 5150
stop_dimly
grep -qx 'NightTemperature=3350' .config/kwinrc
grep -qx 'Mode=DarkLight' .config/kwinrc
echo "KWin Night Light checks passed"
SESSION
then
    tail -40 session.log >&2
    exit 1
fi
