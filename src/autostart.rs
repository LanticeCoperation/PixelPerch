//! Start with Windows: a per-user "Run" entry pointing at this exe, and a task
//! that is quicker (`signin_task.rs`).

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegCloseKey, RegDeleteKeyValueW, RegDeleteValueW,
    RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::core::{PCWSTR, w};

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
/// Where Windows notes what was switched off in Task Manager or Settings.
const APPROVED_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
const VALUE: PCWSTR = w!("PixelPerch");

/// The Run value for `exe`: the quoted path and a flag to distinguish sign-in from a click.
pub fn run_command(exe: &Path) -> String {
    format!("\"{}\" {}", exe.display(), crate::launch::SIGN_IN)
}

/// Whether the Run entry must change to match `want` (None = no entry).
pub fn needs_update(current: &Option<String>, want: &Option<String>) -> bool {
    current != want
}

/// Has Windows start this exe at sign-in, or no longer.
/// Writes only what differs, so moving the exe re-points it.
pub fn apply(enabled: bool) -> windows::core::Result<()> {
    if crate::store::STORE {
        crate::store::start_with_windows(enabled);
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| windows::core::Error::new(windows::core::HRESULT(-1), e.to_string()))?;
    apply_task(enabled);
    let want = enabled.then(|| run_command(&exe));
    let current = read();
    if !needs_update(&current, &want) {
        return Ok(());
    }
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_SET_VALUE | KEY_QUERY_VALUE, &mut key).ok()?;
        let res = match &want {
            Some(cmd) => {
                let wide: Vec<u8> = cmd.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect();
                RegSetValueExW(key, VALUE, None, REG_SZ, Some(&wide)).ok()
            }
            None => RegDeleteValueW(key, VALUE).ok(),
        };
        let _ = RegCloseKey(key);
        res
    }
}

/// The task, on a thread: the scheduler can take its time. Each one does what
/// was wanted last, so two quick changes can't end the wrong way round.
fn apply_task(enabled: bool) {
    const NOT_YET: u8 = 2;
    static WANT: AtomicU8 = AtomicU8::new(NOT_YET);
    static TURN: Mutex<()> = Mutex::new(());
    // Any other setting that changes comes through here too.
    if WANT.swap(enabled.into(), Ordering::SeqCst) == u8::from(enabled) {
        return;
    }
    crate::net::spawn("signin-task", || {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let on = WANT.load(Ordering::SeqCst) == 1;
        let done = std::env::current_exe().map_err(|e| e.to_string()).and_then(|exe| crate::signin_task::apply(on.then_some(exe.as_path())).map_err(|e| e.to_string()));
        if let Err(e) = done {
            crate::log::debug(&format!("sign-in task: {e}"));
        }
    });
}

/// Whether a start at sign-in is still wanted. A task made as administrator
/// can't be taken away without, and Task Manager's switch is only for the Run
/// entry: so the app looks itself.
pub fn wanted(args: &[String], enabled: bool) -> bool {
    let at_sign_in = args.iter().any(|a| a == crate::launch::SIGN_IN);
    crate::store::STORE || !at_sign_in || (enabled && !switched_off(approval().as_deref()))
}

/// Windows writes an odd first byte for what was switched off.
fn switched_off(approval: Option<&[u8]>) -> bool {
    approval.and_then(|b| b.first()).is_some_and(|b| b & 1 == 1)
}

fn approval() -> Option<Vec<u8>> {
    let mut buf = [0u8; 64];
    let mut len = buf.len() as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, APPROVED_KEY, VALUE, RRF_RT_REG_BINARY, None, Some(buf.as_mut_ptr().cast()), Some(&mut len)) };
    r.is_ok().then(|| buf[..len as usize].to_vec())
}

/// When the app is removed from this PC.
pub fn remove() -> windows::core::Result<()> {
    // On a thread of its own, where COM is surely ready.
    let task = std::thread::spawn(|| {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        crate::signin_task::apply(None)
    });
    if let Ok(Err(e)) = task.join() {
        crate::log::debug(&format!("sign-in task not removed: {e}"));
    }
    if read().is_none() {
        return Ok(());
    }
    unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE) }.ok()
}

fn read() -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
    };
    if r.is_err() {
        return None;
    }
    let n = (len as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..n]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_command_quotes_the_path_and_marks_the_launch_as_sign_in() {
        assert_eq!(run_command(Path::new(r"E:\My Apps\pixelperch.exe")), r#""E:\My Apps\pixelperch.exe" --startup"#);
    }

    #[test]
    fn an_enabled_entry_written_by_the_older_version_is_updated() {
        let path = Path::new(r"E:\My Apps\pixelperch.exe");
        let old = Some(format!("\"{}\"", path.display()));
        let new = Some(run_command(path));
        assert!(needs_update(&old, &new));
        assert!(!needs_update(&new, &new));
    }

    #[test]
    fn only_an_odd_mark_means_switched_off() {
        assert!(!switched_off(None));
        assert!(!switched_off(Some(&[])));
        assert!(!switched_off(Some(&[2, 0, 0])));
        assert!(!switched_off(Some(&[6, 0, 0])));
        assert!(switched_off(Some(&[3, 0, 0])));
    }

    #[test]
    fn switched_off_in_settings_stops_a_start_at_sign_in_but_not_one_by_hand() {
        assert!(!wanted(&[crate::launch::SIGN_IN.into()], false) || crate::store::STORE);
        assert!(wanted(&[], false));
        assert!(wanted(&["--settings".into()], false));
    }

    #[test]
    fn needs_update_only_when_entry_differs() {
        let want = Some("\"a\"".to_string());
        assert!(!needs_update(&want, &want));
        assert!(needs_update(&None, &want));
        assert!(needs_update(&Some("\"old\"".into()), &want));
        assert!(needs_update(&want, &None));
        assert!(!needs_update(&None, &None));
    }
}
