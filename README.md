# Dimly

A small Windows tray app to set the brightness of your monitors: external displays over DDC/CI,
laptop panels over WMI.

- Click the tray icon for a slider per display; click away or press Esc to close it.
- Settings: start with Windows, one linked slider for all displays, hide or rename displays.
- Schedule: set a brightness for times of day, with a gradual fade to each; a manual change holds
  until the next one.
- Light on resources: nothing is polled while the flyout is closed.

## Command line

`dimly --set <value>` sets the brightness; a signed value (`+10`, `-10`) changes it instead.
`--display <n>` limits the change to one flyout row, counted from 1; without it every shown row
changes.

```
dimly --set 40
dimly --set -10 --display 2
```

If Dimly is already running the change is passed to it without opening the flyout; otherwise
Dimly starts and applies it once the displays have been read.

## Hotkeys

Global hotkeys are `hotkey` lines in `%APPDATA%\Dimly\settings.txt`: the action (`up` or `down`,
one wheel notch for every display, with the overlay), the RegisterHotKey modifier flags and the
virtual-key code. There are none unless the file has them.

```
hotkey	up	3	38
```

The modifiers are a bit mask: `1` Alt, `2` Control, `4` Shift, `8` the Windows key.

## Build

```
cargo build --release
```

The executable is `target\release\dimly.exe`. Settings are stored in `%APPDATA%\Dimly\settings.txt`.

## License

MIT, see [LICENSE](LICENSE).

The user interface is built with [Slint](https://slint.dev), used under the Slint Royalty-free License.

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)
