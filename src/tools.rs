//! Externe Werkzeuge starten. Fehlt eines, nennt die Meldung das Paket.
//! Argumente gehen einzeln an das Programm, nie durch eine Shell.

use std::io::{ErrorKind, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

/// Arch-Paket, in dem das Programm steckt.
fn package(program: &str) -> &str {
    match program {
        "wl-copy" | "wl-paste" => "wl-clipboard",
        "xdg-open" | "xdg-user-dir" => "xdg-utils",
        "hyprctl" => "hyprland",
        "ffmpeg" | "ffprobe" => "ffmpeg",
        "systemctl" => "systemd",
        "gio" => "glib2",
        other => other,
    }
}

pub fn missing(program: &str) -> String {
    // Ein Platzhalter: So übersetzt die Oberfläche die Meldung.
    format!("Programm fehlt. Installieren: sudo pacman -S {}", package(program))
}

fn failed(program: &str, e: std::io::Error) -> String {
    if e.kind() == ErrorKind::NotFound { missing(program) } else { format!("{program}: {e}") }
}

/// Wartet auf das Programm und liefert seine Ausgabe ohne Leerraum am Ende.
pub fn run(program: &str, args: &[&str]) -> Result<String, String> {
    run_with_input(program, args, &[])
}

pub fn run_with_input(program: &str, args: &[&str], input: &[u8]) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed(program, e))?;
    // Erst schreiben, dann schließen: Sonst wartet das Programm ewig auf mehr.
    let mut stdin = child.stdin.take().expect("stdin ist umgeleitet");
    let written = stdin.write_all(input);
    drop(stdin);
    let out = child.wait_with_output().map_err(|e| failed(program, e))?;
    written.map_err(|e| failed(program, e))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { format!("{program} ist gescheitert ({})", out.status) } else { format!("{program}: {err}") })
    }
}

/// Startet ein Programm, das unabhängig vom Deck weiterläuft.
pub fn spawn_detached(program: &str, args: &[&str]) -> Result<(), String> {
    spawn_detached_in(program, args, None)
}

pub fn spawn_detached_in(program: &str, args: &[&str], dir: Option<&std::path::Path>) -> Result<(), String> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    let mut child = cmd.spawn().map_err(|e| failed(program, e))?;
    // Abholen, sobald es endet, damit kein Zombie bleibt.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Startet ein Programm, das das Deck selbst beendet (z. B. eine Bildschirmaufnahme).
pub fn spawn(program: &str, args: &[&str]) -> Result<Child, String> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed(program, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_program_names_package() {
        assert_eq!(missing("wl-copy"), "Programm fehlt. Installieren: sudo pacman -S wl-clipboard");
        assert_eq!(missing("ffprobe"), "Programm fehlt. Installieren: sudo pacman -S ffmpeg");
        let e = run("raku-gibt-es-nicht", &[]).unwrap_err();
        assert!(e.ends_with("sudo pacman -S raku-gibt-es-nicht"), "{e}");
    }

    #[test]
    fn run_returns_stdout_and_stderr() {
        assert_eq!(run("printf", &["a b\n"]).unwrap(), "a b");
        assert!(run("sh", &["-c", "echo kaputt >&2; exit 3"]).unwrap_err().contains("kaputt"));
        assert_eq!(run_with_input("cat", &[], b"hallo").unwrap(), "hallo");
    }

    #[test]
    fn detached_child_outlives_nothing_and_reports_missing() {
        assert!(spawn_detached("true", &[]).is_ok());
        assert!(spawn_detached("raku-gibt-es-nicht", &[]).unwrap_err().contains("fehlt"));
    }
}
