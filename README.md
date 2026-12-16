# Dimly

A small Windows tray app to set the brightness of your monitors: external displays over DDC/CI,
laptop panels over WMI.

- Click the tray icon for a slider per display; click away or press Esc to close it.
- Settings: start with Windows, one linked slider for all displays, hide or rename displays.
- Schedule: set a brightness for times of day, with a gradual fade to each; a manual change holds
  until the next one.
- Light on resources: nothing is polled while the flyout is closed.

## Build

```
cargo build --release
```

The executable is `target\release\dimly.exe`. Settings are stored in `%APPDATA%\Dimly\settings.txt`.

## License

MIT, see [LICENSE](LICENSE).

The user interface is built with [Slint](https://slint.dev), used under the Slint Royalty-free License.

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)
