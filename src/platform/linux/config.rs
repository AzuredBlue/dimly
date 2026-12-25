//! Starting at login and being in the menu are entries of XDG's formats.
use super::bus;
use std::path::PathBuf;

/// `$name`, or `fallback` in the home folder.
pub fn base(name: &str, fallback: &str) -> PathBuf {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(fallback)
        })
}

/// The folder of settings.txt.
pub fn dir() -> PathBuf {
    base("XDG_CONFIG_HOME", ".config").join("dimly")
}

fn autostart_file() -> PathBuf {
    base("XDG_CONFIG_HOME", ".config").join("autostart/dimly.desktop")
}

pub fn autostart() -> bool {
    autostart_file().exists()
}

pub fn set_autostart(on: bool) {
    let path = autostart_file();
    if !on {
        let _ = std::fs::remove_file(path);
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        let exec = exec(&exe.to_string_lossy());
        let entry = format!("[Desktop Entry]\nType=Application\nName=Dimly\n{exec}\nIcon=dimly\n");
        write(path, &entry);
    }
}

/// Adds Dimly to the menu unless a package did. The settings window's icon comes from there, and
/// before Plasma 6.8 also Dimly's access to KWin's window list. The tray icon is added too, as
/// Plasma's tray settings only look for it in the icon theme.
pub fn add_to_menu() {
    const ENTRY: &str = "applications/dimly.desktop";
    let shared = std::env::var_os("XDG_DATA_DIRS").filter(|dirs| !dirs.is_empty());
    let shared = shared.unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    if std::env::split_paths(&shared).any(|dir| dir.join(ENTRY).exists()) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let entry = include_str!("../../../packaging/linux/dimly.desktop")
        .replace("Exec=/usr/bin/dimly", &exec(&exe.to_string_lossy()));
    let icon = include_str!("../../../packaging/linux/dimly.svg");
    let tray = include_str!("tray.svg");
    let home = base("XDG_DATA_HOME", ".local/share");
    for (file, content) in [
        ("icons/hicolor/scalable/apps/dimly.svg", icon),
        ("icons/hicolor/scalable/apps/dimlytray.svg", tray),
        (ENTRY, &*entry),
    ] {
        let path = home.join(file);
        if !std::fs::read(&path).is_ok_and(|old| old == content.as_bytes()) {
            write(path, content);
            // Plasma may only know the icons there were when it started.
            if let Ok(session) = bus::session() {
                let icons = ("/KIconLoader", "org.kde.KIconLoader");
                let _ = session.emit_signal(None::<&str>, icons.0, icons.1, "iconChanged", &0);
            }
        }
    }
}

fn write(path: PathBuf, content: &str) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, content);
}

/// The line of an entry that starts `exe`.
fn exec(exe: &str) -> String {
    // Quoted twice: for Exec, then as a string value of the entry.
    let mut quoted = String::new();
    for c in exe.chars() {
        match c {
            '"' | '`' | '$' => quoted += &format!("\\\\{c}"),
            '\\' => quoted += "\\\\\\\\",
            '%' => quoted += "%%",
            c => quoted.push(c),
        }
    }
    format!("Exec=\"{quoted}\"")
}

#[cfg(test)]
mod tests {
    #[test]
    fn quoting() {
        use super::exec;
        assert_eq!(exec("/usr/bin/dimly"), r#"Exec="/usr/bin/dimly""#);
        assert_eq!(exec("/a b/$c/100%"), r#"Exec="/a b/\\$c/100%%""#);
        assert_eq!(exec(r"/a\b"), r#"Exec="/a\\\\b""#);
    }
}
