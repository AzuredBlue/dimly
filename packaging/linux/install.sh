#!/bin/sh
# Copies the release build and what goes with it to the folder $1, as if that were /.
set -e
root=${1:?usage: install.sh <folder>}
here=$(dirname "$0")
install -Dm755 "$here/../../target/release/dimly" "$root/usr/bin/dimly"
install -Dm644 "$here/dimly.desktop" "$root/usr/share/applications/dimly.desktop"
install -Dm644 "$here/dimly.svg" "$root/usr/share/icons/hicolor/scalable/apps/dimly.svg"
install -Dm644 "$here/../../LICENSE" "$root/usr/share/licenses/dimly/LICENSE"
