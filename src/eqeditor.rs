//! Der Configuration Editor von Equalizer APO liest config.txt nur beim Start. Ändert das
//! Deck die Datei, startet es einen offenen Editor neu, damit er den neuen Stand zeigt und
//! ihn nicht mit dem alten überschreibt. Der neue Editor holt sich nicht den Fokus.

use std::path::Path;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PWSTR};

/// Startet jeden offenen Editor aus `apo_dir` neu. Ohne offenen Editor passiert nichts.
pub fn restart(apo_dir: &Path) -> Result<(), String> {
    let editors = running(apo_dir);
    if editors.is_empty() {
        return Ok(());
    }
    let minimized = editors.iter().all(|e| e.minimized);
    for e in &editors {
        stop(e.pid)?;
    }
    launch(&apo_dir.join("Editor.exe"), apo_dir, minimized)
}

struct Running {
    pid: u32,
    minimized: bool,
}

/// Prozesse des Editors mit sichtbarem Hauptfenster.
fn running(apo_dir: &Path) -> Vec<Running> {
    let mut windows: Vec<(u32, bool)> = Vec::new();
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
        unsafe {
            let list = &mut *(data.0 as *mut Vec<(u32, bool)>);
            let owned = GetWindow(hwnd, GW_OWNER).is_ok();
            if IsWindowVisible(hwnd).as_bool() && !owned {
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                list.push((pid, IsIconic(hwnd).as_bool()));
            }
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut windows as *mut _ as isize));
    }
    let mut out: Vec<Running> = Vec::new();
    for (pid, minimized) in windows {
        if let Some(r) = out.iter_mut().find(|r| r.pid == pid) {
            r.minimized &= minimized;
        } else if exe_path(pid).is_some_and(|p| is_editor(&p, apo_dir)) {
            out.push(Running { pid, minimized });
        }
    }
    out
}

fn exe_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        res.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn stop(pid: u32) -> Result<(), String> {
    let fail = |e: windows::core::Error| format!("Editor lässt sich nicht beenden: {}", e.message());
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid).map_err(fail)?;
        let res = TerminateProcess(h, 0);
        // Erst weiter, wenn er wirklich weg ist, sonst sieht der neue ihn noch.
        WaitForSingleObject(h, 3000);
        let _ = CloseHandle(h);
        res.map_err(fail)
    }
}

fn launch(exe: &Path, dir: &Path, minimized: bool) -> Result<(), String> {
    let si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_USESHOWWINDOW,
        wShowWindow: (if minimized { SW_SHOWMINNOACTIVE } else { SW_SHOWNOACTIVATE }).0 as u16,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(
            &HSTRING::from(exe.as_os_str()),
            None,
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            &HSTRING::from(dir.as_os_str()),
            &si,
            &mut pi,
        )
        .map_err(|e| format!("Editor lässt sich nicht starten: {}", e.message()))?;
        let _ = CloseHandle(pi.hProcess);
        let _ = CloseHandle(pi.hThread);
    }
    Ok(())
}

/// Gehört der Prozess `exe` zum Editor im Equalizer-APO-Ordner `apo_dir`?
fn is_editor(exe: &str, apo_dir: &Path) -> bool {
    let want = apo_dir.join("Editor.exe");
    exe.eq_ignore_ascii_case(&want.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_only_the_apo_editor() {
        let apo = Path::new(r"C:\Program Files\EqualizerAPO");
        assert!(is_editor(r"C:\Program Files\EqualizerAPO\Editor.exe", apo));
        assert!(is_editor(r"c:\program files\equalizerapo\editor.EXE", apo));
        assert!(!is_editor(r"C:\Tools\Editor.exe", apo));
        assert!(!is_editor(r"C:\Program Files\EqualizerAPO\DeviceSelector.exe", apo));
    }
}
