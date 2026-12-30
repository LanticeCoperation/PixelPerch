//! Starting at sign-in through Windows' Task Scheduler. What is on the Run list
//! starts one after another, which can take a minute; a task starts at once.
//! The Run entry stays beside it (`autostart.rs`): where a task isn't allowed
//! that one still starts the app, and otherwise it finds the app running.

use std::path::Path;

use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::TaskScheduler::{IRegisteredTask, ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Error, Result};

use crate::launch::SIGN_IN;
use crate::taskbar::launcher::account::own_sid;

const NAME: &str = "PixelPerch at sign-in";

/// Makes the task start `exe`, or takes it away. COM must be ready.
pub fn apply(exe: Option<&Path>) -> Result<()> {
    set(NAME, exe)
}

fn set(name: &str, exe: Option<&Path>) -> Result<()> {
    let sid = own_sid().ok_or_else(Error::from_thread)?;
    let folder = folder()?;
    let name = BSTR::from(name);
    let now = match unsafe { folder.GetTask(&name) } {
        Ok(task) => Some(xml_of(&task)?),
        Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => None,
        Err(e) => return Err(e),
    };
    // Tasks are the whole PC's: another account's is not ours to change.
    if now.as_ref().is_some_and(|xml| !belongs_to(xml, &sid)) {
        return Err(ERROR_ACCESS_DENIED.to_hresult().into());
    }
    match (exe, now) {
        (Some(exe), Some(xml)) if starts(&xml, exe) => Ok(()),
        (Some(exe), _) => unsafe {
            // Said outright: one made while running as administrator could
            // otherwise not be taken away without.
            let access = format!("D:(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;{sid})");
            let none = VARIANT::default();
            folder
                .RegisterTask(&name, &BSTR::from(definition(exe, &sid)), TASK_CREATE_OR_UPDATE.0, &none, &none, TASK_LOGON_INTERACTIVE_TOKEN, &VARIANT::from(access.as_str()))
                .map(drop)
        },
        (None, Some(_)) => unsafe { folder.DeleteTask(&name, 0) },
        (None, None) => Ok(()),
    }
}

fn folder() -> Result<ITaskFolder> {
    let none = VARIANT::default();
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        service.Connect(&none, &none, &none, &none)?;
        service.GetFolder(&BSTR::from("\\"))
    }
}

fn xml_of(task: &IRegisteredTask) -> Result<String> {
    Ok(String::from_utf16_lossy(&unsafe { task.Xml() }?))
}

fn escaped(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn belongs_to(xml: &str, sid: &str) -> bool {
    xml.contains(&format!("<UserId>{sid}</UserId>"))
}

/// Whether the task starts `exe` as at sign-in. The rest of it is left as it
/// is: someone may have changed it, or switched the task off.
fn starts(xml: &str, exe: &Path) -> bool {
    xml.contains(&format!("<Command>{}</Command>", escaped(&exe.display().to_string()))) && xml.contains(&format!("<Arguments>{SIGN_IN}</Arguments>"))
}

/// Windows' defaults would start it at a low priority (7), not on battery, and
/// end it after three days.
fn definition(exe: &Path, sid: &str) -> String {
    let command = escaped(&exe.display().to_string());
    let folder = escaped(&exe.parent().unwrap_or(Path::new("")).display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts PixelPerch at sign-in without waiting for the Run list.</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{sid}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{command}</Command><Arguments>{SIGN_IN}</Arguments><WorkingDirectory>{folder}</WorkingDirectory></Exec></Actions>
</Task>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "S-1-5-21-1-2-3-1001";

    #[test]
    fn the_task_starts_the_app_as_at_sign_in() {
        let exe = Path::new(r"E:\Mine & Yours\pixelperch.exe");
        let xml = definition(exe, SID);
        assert!(xml.contains(r"<Command>E:\Mine &amp; Yours\pixelperch.exe</Command>"));
        assert!(starts(&xml, exe));
        assert!(belongs_to(&xml, SID));
    }

    #[test]
    fn a_moved_app_and_another_account_are_noticed() {
        let xml = definition(Path::new(r"E:\Old\pixelperch.exe"), SID);
        assert!(!starts(&xml, Path::new(r"E:\New\pixelperch.exe")));
        assert!(!belongs_to(&xml, "S-1-5-21-1-2-3-100"));
        assert!(!belongs_to(&xml, "S-1-5-21-1-2-3-1002"));
    }

    /// Live check (run with --ignored): makes a task of another name that would
    /// start nothing that exists, moves it, and takes it away again.
    #[test]
    #[ignore]
    fn live_a_task_is_made_moved_and_removed() {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok().unwrap();
        let name = "PixelPerch test task";
        let read = || unsafe { folder().unwrap().GetTask(&BSTR::from(name)) }.ok().map(|t| xml_of(&t).unwrap());
        let (a, b) = (Path::new(r"C:\No such & folder\a.exe"), Path::new(r"C:\No such & folder\b.exe"));
        for exe in [a, a, b] {
            set(name, Some(exe)).unwrap();
            assert!(starts(&read().unwrap(), exe));
        }
        for _ in 0..2 {
            set(name, None).unwrap();
            assert!(read().is_none());
        }
    }
}
