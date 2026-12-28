//! Mit dem System starten: ein systemd-Dienst des Benutzers, der mit der grafischen
//! Sitzung startet (Hyprland unter uwsm). Braucht keine Adminrechte.

use std::path::{Path, PathBuf};

/// So gestartet öffnet sich kein Browser.
pub const FLAG: &str = "--autostart";
const UNIT: &str = "raku-deck.service";

fn unit_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RAKU_AUTOSTART_DIR") {
        return d.into();
    }
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    config.unwrap_or_else(|| home.join(".config")).join("systemd/user")
}

fn unit_file(exe: &Path) -> String {
    format!(
        "[Unit]\nDescription=Raku Deck\nPartOf=graphical-session.target\nAfter=graphical-session.target pipewire-pulse.service\n\n\
         [Service]\nExecStart=\"{}\" {FLAG}\nRestart=on-failure\n\n[Install]\nWantedBy=graphical-session.target\n",
        // systemd: \\ und \" in Anführungszeichen, % leitet Platzhalter ein.
        exe.display().to_string().replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%")
    )
}

pub fn enabled() -> bool {
    unit_dir().join(UNIT).is_file() && crate::tools::run("systemctl", &["--user", "is-enabled", UNIT]).is_ok_and(|s| s == "enabled")
}

pub fn set(on: bool) -> Result<(), String> {
    let (dir, fail) = (unit_dir(), |e: String| format!("Autostart konnte nicht geändert werden: {e}"));
    let file = dir.join(UNIT);
    if on {
        let exe = std::env::current_exe().map_err(|e| fail(e.to_string()))?;
        std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
        std::fs::write(&file, unit_file(&exe)).map_err(|e| fail(e.to_string()))?;
        crate::tools::run("systemctl", &["--user", "daemon-reload"]).map_err(fail)?;
        crate::tools::run("systemctl", &["--user", "enable", UNIT]).map_err(fail).map(drop)
    } else {
        if file.is_file() {
            // Nicht beenden: Das liefe gerade selbst als dieser Dienst.
            let _ = crate::tools::run("systemctl", &["--user", "disable", UNIT]);
            std::fs::remove_file(&file).map_err(|e| fail(e.to_string()))?;
            let _ = crate::tools::run("systemctl", &["--user", "daemon-reload"]);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_file_starts_with_the_session() {
        let u = unit_file(std::path::Path::new("/home/x/raku deck/raku-deck"));
        assert!(u.contains("ExecStart=\"/home/x/raku deck/raku-deck\" --autostart\n"), "{u}");
        assert!(u.contains("WantedBy=graphical-session.target"));
        assert!(u.contains("After=graphical-session.target pipewire-pulse.service"));
    }

    #[test]
    fn odd_paths_are_escaped_for_systemd() {
        let u = unit_file(std::path::Path::new("/home/x/100% \"echt\"\\deck"));
        assert!(u.contains("ExecStart=\"/home/x/100%% \\\"echt\\\"\\\\deck\" --autostart\n"), "{u}");
    }

    #[test]
    #[ignore = "ändert systemd --user"]
    fn roundtrip() {
        set(true).unwrap();
        assert!(enabled());
        set(false).unwrap();
        assert!(!enabled());
    }
}
