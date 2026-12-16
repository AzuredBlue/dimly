# Dimly

A small Windows tray app to set the brightness of your monitors: external displays over DDC/CI,
laptop panels over WMI.

- Click the tray icon for a slider per display; click away or press Esc to close it.
- Scroll over the tray icon to adjust all shown displays. In Settings → General, you can invert
  scrolling and move the brightness overlay from bottom center to bottom right.
- In Settings, you can start Dimly with Windows, hide or rename displays, and link their sliders.
  With an offset of −10, a linked slider set to 50 gives that display a value of 40.
- Schedule: set a brightness for times of day, with a gradual fade to each; a manual change holds
  until the next one.
- If a scan misses a monitor or a brightness change fails, Dimly retries after 2, 5, 15, 30 and
  60 seconds. Opening the flyout can trigger another scan after retries stop.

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

In Settings → Hotkeys, click **Not set** and press a shortcut. Press Escape to cancel or use
the × button to clear it. Each press changes brightness by one scroll step. Inverting the
wheel leaves the shortcuts unchanged.

They are stored as `hotkey` lines in `%APPDATA%\Dimly\settings.txt`: the action (`up` or `down`),
the RegisterHotKey modifier flags and the virtual-key code.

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
