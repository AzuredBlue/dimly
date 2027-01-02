# <img src="packaging/linux/dimly.svg" width="36" alt=""> Dimly

A small tray app for Windows and KDE Plasma to set the brightness of your monitors, external displays
and laptop panels alike. On Windows it uses DDC/CI and WMI; for KDE Plasma, see [Linux](#linux).

**Under 1 MB of RAM at idle on Windows**, as Task Manager shows it, measured on Windows 11 with two
external monitors. Dimly hands its memory back to Windows a few seconds after its windows close.

| Tray flyout | Settings |
|:--:|:--:|
| <img src="docs/material-flyout.png" width="320" alt="Tray flyout"> | <img src="docs/material-settings.png" width="400" alt="Settings"> |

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
- The look is Material 3 Expressive, coloured from your system's accent colour and set in Google Sans
  Flex.
- Scroll over the tray icon to adjust all shown displays. The brightness overlay that appears has
  sliders too: drag one or scroll over it to set that display. In Settings → General, you can invert
  scrolling and move the overlay from the bottom center to the middle of the screen or just above the
  tray icon.
- In Settings, you can start Dimly at login, hide or rename displays, and link their sliders.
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
settings. It never requests your device location. The times use the system time zone.
Days without a sunrise or sunset skip that event.

The city list is a filtered, rounded extract of [GeoNames cities15000](https://download.geonames.org/export/dump/),
licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Estimates use
[NOAA's solar equations](https://gml.noaa.gov/grad/solcalc/solareqns.PDF).

## Night Light

In **Settings → General**, enable **Manage Night Light** and set the target warmth for
all displays. To keep a constant warmth, turn off **Schedule Night Light** in
**Settings → Schedule**. In manual mode, moving the tray slider saves the new target.

Scheduling is on by default. Dimly fades to the target by sunset and back to neutral by sunrise, using
the selected city and the same transition length as brightness. Without a city, the
targets are 7 PM and 7 AM. Brightness scheduling can stay off.

When Dimly starts or the computer wakes up in the evening, the warmth catches up slowly, by
about 1% a second, unless the transition is set to Instant.

With scheduling on, the tray slider changes warmth until the next fade. Click the
highlighted clock to resume immediately. The moon button keeps Night Light off until
you turn it back on. If you change Night Light in the system settings meanwhile, Dimly
leaves it alone until you click **Resume** or change it in Dimly. KDE may show “Color Temperature Preview” while you drag the
slider. Scheduled fades run without this message.
At 0% the display is neutral (6500 K). At 100% the target is 2000 K.

On **Windows 11**, support is experimental. Dimly uses the undocumented Windows
Night Light settings through [win-nightlight-lib](https://crates.io/crates/win-nightlight-lib).
If the control is missing, adjust the strength once in Windows Settings → System →
Display → Night light and reopen Dimly’s settings. Dimly hides the control if it
cannot read a usable state and a restorable temperature. While managing Night Light,
Dimly pauses the Windows schedule. Turning off management or quitting normally
restores the previous settings. After a crash, restart Dimly and turn off management
to restore them from `%APPDATA%\Dimly\night-light.backup`.

On **KDE**, Dimly uses KWin’s constant mode while managing Night Light. Turning off **Manage Night Light**
or quitting normally restores the previous KDE settings. After a crash, restart Dimly
and turn off management to restore them. The original values are saved in
`~/.config/dimly/night-light.backup` while Dimly has control.

## Command line

`--list` prints each visible row's number, name and current brightness, separated by tabs.
`--get` prints just the brightness, one value per row. Both read the monitors directly
without launching the tray app. A failed read prints `unavailable`. Exit code 1 means invalid
arguments, and 2 means no matching row or, for `--get`, a failed read.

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

## Linux

### Requirements

- KDE Plasma 6.2 or later on Wayland, on a 64-bit PC. Dimly was only tested on Plasma 6.8; other
  desktops and X11 do not work.
- Its power manager, PowerDevil, which sets the brightness.
- Optional, for Night Light: KWin Night Light and the KDE tools `kreadconfig6` and `kwriteconfig6`.
- Optional, for a monitor's contrast, volume and input source: libddcutil 2 or later
  (`libddcutil.so.5`) and access to `/dev/i2c-*`, which its package usually sets up.
- Optional, to not dim while audio plays: `pactl`, which also works with PipeWire.

### Install

Dimly is a single executable. Download `dimly-linux-x86_64` from the releases page to where it can
stay, make it executable and run it. It needs glibc 2.39 or later.

```
chmod +x dimly-linux-x86_64
./dimly-linux-x86_64
```

It adds itself to the application menu, in `~/.local/share/applications/dimly.desktop`, and its icons
`dimly.svg` and `dimlytray.svg` to `~/.local/share/icons/hicolor/scalable/apps`. To update, exit
Dimly, replace the file and run it again. To uninstall, turn off **Start at login**, exit Dimly, and
delete the executable, those three files and `~/.config/dimly`.

On Arch Linux and its derivatives, you can instead build and install a package from a checkout:

```
cd packaging/linux
makepkg -si
```

### Differences from Windows

- Brightness goes through Plasma's power manager, so Dimly and Plasma's own slider agree.
- Hotkeys are KDE global shortcuts. Change them in Dimly, which sets them again when it starts,
  rather than in System Settings. Dimly does not take a combination that another shortcut has. In
  settings.txt, punctuation keys have the codes of a US keyboard.
- The keyboard's brightness keys work like Dimly's hotkeys while it runs, except on the lock screen.
  This needs Plasma 6.7 or later; before, they stay Plasma's.
- **Dim when idle** also waits while an app keeps the screen on. Plasma dims the screen by itself
  too: turn one of the two off in System Settings → Power Management or in Dimly.
- **Brightness per app** lists apps by the name of their desktop file. Clicking the desktop or the
  panel does not end an app's level. Before Plasma 6.8, KWin only tells Dimly which app is in front
  once Dimly is in the menu, so start it a second time after installing it.
- Sunrise and sunset use the system's time zone.
- Settings are stored in `~/.config/dimly/settings.txt`.
- At idle, Dimly takes 2 MB of memory for itself, or 3 MB once its windows have been open. With the
  parts of the program and of shared libraries in use, that is 4 to 6 MB (`RssAnon` and `VmRSS` in
  `/proc/<pid>/status`). This was measured in a virtual Plasma 6.8 session without real monitors.

## Build

```
cargo build --release
```

On Windows, the executable is `target\release\dimly.exe` and settings are stored in
`%APPDATA%\Dimly\settings.txt`. On Linux, it is `target/release/dimly`; building needs the
development files of Fontconfig and FreeType (`libfontconfig-dev` and `libfreetype-dev` on Debian
and Ubuntu).

Run `cargo test --locked` for the unit tests. On KDE, run `tools/test-night-light.sh` from
the repository root to check fades, clock changes, recovery and restoration in a virtual
KWin session with a private D-Bus and temporary settings.

## License

MIT, see [LICENSE](LICENSE).

The user interface is built with [Slint](https://slint.dev), used under the Slint Royalty-free License.
Text is set in [Google Sans Flex](https://github.com/googlefonts/googlesans-flex), a subset of which is
embedded under the [SIL Open Font License 1.1](ui/fonts/OFL.txt). On Linux, the icons are
[Material Symbols](https://github.com/google/material-design-icons), under the
[Apache License 2.0](ui/fonts/DimlyIcons-LICENSE.txt).

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)
