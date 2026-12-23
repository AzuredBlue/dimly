//! Starting at login is an XDG autostart entry.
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
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, entry(&exe.to_string_lossy()));
}

fn entry(exe: &str) -> String {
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
    format!("[Desktop Entry]\nType=Application\nName=Dimly\nExec=\"{quoted}\"\nIcon=dimly\n")
}

#[cfg(test)]
mod tests {
    #[test]
    fn quoting() {
        let exec = |exe| super::entry(exe).lines().nth(3).unwrap().to_owned();
        assert_eq!(exec("/usr/bin/dimly"), r#"Exec="/usr/bin/dimly""#);
        assert_eq!(exec("/a b/$c/100%"), r#"Exec="/a b/\\$c/100%%""#);
        assert_eq!(exec(r"/a\b"), r#"Exec="/a\\\\b""#);
    }
}
