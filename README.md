# Dimly

A small Windows tray app to set the brightness of your monitors: external displays over DDC/CI,
laptop panels over WMI.

**Under 1 MB of RAM at idle**, as Task Manager shows it, measured on Windows 11 with two
external monitors. Dimly hands its memory back to Windows a few seconds after its windows close.

| | Material 3 Expressive (default) | Windows 11 |
|:--|:--:|:--:|
| Tray flyout | <img src="docs/material-flyout.png" width="320" alt="Material flyout"> | <img src="docs/windows-flyout.png" width="320" alt="Windows flyout"> |
| Settings | <img src="docs/material-settings.png" width="400" alt="Material settings"> | <img src="docs/windows-settings.png" width="400" alt="Windows settings"> |

- Click the tray icon for a slider per display; click away or press Esc to close it. With the
  slider focused, the arrow keys, Page Up/Down, Home and End move it.
- Click a monitor's name in the flyout for its contrast, volume and input source, where the
  monitor offers them over DDC/CI. Contrast and volume are also in Settings → Displays.
- Point at the settings button in the flyout for quick settings: link the displays, scan for
  displays again, and, after you move a display off its schedule, resume the schedule.
- In Settings, hold − or + on a number to keep stepping it, or scroll over it.
- Presets: add levels in Settings → General → Presets. They appear as buttons in the flyout that
  set every shown display, and each can have a hotkey.
- Turn off displays from the tray menu or a hotkey.
- Two looks: Material 3 Expressive, coloured from your Windows accent colour and set in Google Sans
  Flex, or Windows 11.
  Switch in Settings → General → Style.
- Scroll over the tray icon to adjust all shown displays. In Settings → General, you can invert
  scrolling and move the brightness overlay from the bottom center to just above the tray icon.
- In Settings, you can start Dimly with Windows, hide or rename displays, and link their sliders.
  With an offset of −10, a linked slider set to 50 gives that display a value of 40.
- Schedule: set a brightness for times of day, with a gradual fade to each; a manual change holds
  until the next one.
- Brightness per app: in Settings → Apps, pick a running app and a level. While that app is in
  front, its display, or every display if you turn off **Only the app's display**, is held at that
  level. Changing the brightness yourself ends the hold.
- Settings → About → **Check for updates** opens the releases page.
- If a scan misses a monitor or a brightness change fails, Dimly retries after 2, 5, 15, 30 and
  60 seconds. Opening the flyout can trigger another scan after retries stop.

## Idle dimming

Enable **Dim when idle** in Settings → General. The initial limit is 20% after five minutes.
You can change both values. Displays already below the limit stay where they are. Mouse or
keyboard activity restores the current scheduled or manual level.

At the idle deadline Dimly checks Windows audio outputs and media sessions. If a stream is
active or a player reports playback, Dimly waits another idle interval. Silent active audio
streams can also keep the display awake. Muted video depends on the player reporting playback.

## Sunrise and sunset

In Settings → Schedule, search for a nearby city and select it. Add a time and choose
**Sunrise** or **Sunset** at the top of the time list. You can mix these with fixed times.
Fixed times take priority if two events coincide. Clearing the city pauses solar events.

Search and calculations run offline. Dimly saves only the selected city ID in its local
settings. It never requests your device location. The times use the Windows time zone.
Days without a sunrise or sunset skip that event.

The city list is a filtered, rounded extract of [GeoNames cities15000](https://download.geonames.org/export/dump/),
licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Estimates use
[NOAA's solar equations](https://gml.noaa.gov/grad/solcalc/solareqns.PDF).

## Command line

`--list` prints each visible row's number, name and current brightness, separated by tabs.
`--get` prints just the brightness, one value per row. Both read the monitors directly
without launching the tray app. A failed read prints `unavailable`. Exit code 1 means invalid
arguments, and 2 means no matching row or an unsuccessful query.

```powershell
.\dimly.exe --list | Out-Host
$brightness = (.\dimly.exe --get --display 1 | Out-String).Trim()
```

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
the × button to clear it. Increase and decrease change brightness by one scroll step. Inverting the
wheel leaves the shortcuts unchanged.

They are stored as `hotkey` lines in `%APPDATA%\Dimly\settings.txt`: the action (`up`, `down`, `off`
or `preset-<level>`), the RegisterHotKey modifier flags and the virtual-key code.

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
The Material look uses [Google Sans Flex](https://github.com/googlefonts/googlesans-flex), a subset of
which is embedded under the [SIL Open Font License 1.1](ui/fonts/OFL.txt).

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)
