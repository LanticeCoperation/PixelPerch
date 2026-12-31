//! The menu of the dock's Start on a right-click: what Windows' own quick
//! links menu (Win+X) offers. Windows opens its menu beside its own Start
//! button, which is hidden while the dock runs, so it came up somewhere else
//! on the screen; this one hangs from the dock's button. Win+X itself still
//! opens Windows' menu.

use std::ffi::OsStr;
use std::path::Path;

use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL};
use windows::core::{HSTRING, PCWSTR, w};

use super::flyout::{self, MenuRowKind};
use super::launcher::power::{self, Power};
use crate::controls::system;
use crate::i18n::{tr, trf};
use crate::log;
use crate::search::pages;

/// Windows' own "Run" and File Explorer, by the names its menu uses for them.
const RUN: &str = "shell:::{2559a1f3-21d7-11d4-bdaf-00c04f60b9f0}";
const EXPLORER: &str = "shell:::{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
const POWERSHELL: &str = r"WindowsPowerShell\v1.0\powershell.exe";

/// A line of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// A settings page or tool that Search knows too, by its address there.
    Page(&'static str),
    EventViewer,
    ComputerManagement,
    MobilityCenter,
    Terminal { admin: bool },
    TaskManager,
    Explorer,
    Search,
    Run,
    Power(Power),
    Desktop,
}

/// What this PC has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Has {
    /// Windows' Mobility Center starts only on a portable PC.
    pub battery: bool,
    pub power: power::Can,
}

pub fn has() -> Has {
    Has { battery: system::battery().is_some(), power: power::can() }
}

/// The menu, in groups with a line between them, in Windows' order.
pub fn groups(has: Has) -> Vec<Vec<Line>> {
    let mut tools = vec![
        Line::Page("ms-settings:appsfeatures"),
        Line::Page("ms-settings:powersleep"),
        Line::EventViewer,
        Line::Page("ms-settings:about"),
        Line::Page("devmgmt.msc"),
        Line::Page("ms-settings:network-status"),
        Line::Page("diskmgmt.msc"),
        Line::ComputerManagement,
    ];
    if has.battery {
        tools.push(Line::MobilityCenter);
    }
    tools.extend([Line::Terminal { admin: false }, Line::Terminal { admin: true }]);
    let everyday = vec![Line::TaskManager, Line::Page("ms-settings:"), Line::Explorer, Line::Search, Line::Run];
    let mut leave = vec![Line::Power(Power::SignOut)];
    leave.extend(power::offered(has.power).into_iter().map(Line::Power));
    vec![tools, everyday, leave, vec![Line::Desktop]]
}

/// What goes first where the screen is too low for the whole menu: what is
/// needed least, or is close by on the dock or in Settings.
const LEAST: [Line; 14] = [
    Line::MobilityCenter,
    Line::Power(Power::Lock),
    Line::Page("ms-settings:network-status"),
    Line::Page("ms-settings:about"),
    Line::Desktop,
    Line::Search,
    Line::ComputerManagement,
    Line::EventViewer,
    Line::Page("ms-settings:powersleep"),
    Line::Explorer,
    // Only with many programs of the user's own.
    Line::Power(Power::Hibernate),
    Line::Page("diskmgmt.msc"),
    Line::Page("devmgmt.msc"),
    Line::Page("ms-settings:appsfeatures"),
];

/// The kinds of rows `groups` make.
pub fn rows(groups: &[Vec<Line>]) -> Vec<MenuRowKind> {
    let mut out = Vec::new();
    for g in groups {
        if !out.is_empty() {
            out.push(MenuRowKind::Separator);
        }
        out.extend(g.iter().map(|_| MenuRowKind::Item));
    }
    out
}

/// `groups` without as many lines as it takes to be at most `max_h` DIP high.
pub fn fit(mut groups: Vec<Vec<Line>>, max_h: f32) -> Vec<Vec<Line>> {
    for least in LEAST {
        if flyout::menu_layout(&rows(&groups), flyout::MENU_W).1.1 <= max_h {
            break;
        }
        groups.iter_mut().for_each(|g| g.retain(|l| *l != least));
        groups.retain(|g| !g.is_empty());
    }
    groups
}

/// Pressed before the letter of what ends the session, as in Windows' menu.
pub const LEAVE: char = 'U';

/// How many programs of the user's own the menu takes.
pub const OWN_MAX: usize = 8;

/// The room `n` programs of the user's own take, with the line after them.
pub fn own_height(n: usize) -> f32 {
    if n == 0 { 0.0 } else { n as f32 * flyout::MENU_ROW_H + flyout::MENU_SEP_H }
}

/// What a program is called in the menu: its file's name.
pub fn own_name(path: &str) -> String {
    Path::new(path).file_stem().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// `list` with `path` at its end; `None` when it is there already, isn't a
/// whole path to an .exe, or the menu is full.
pub fn own_with(list: &[String], path: &str) -> Option<Vec<String>> {
    let p = Path::new(path);
    let exe = p.is_absolute() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    let there = list.iter().any(|a| a.eq_ignore_ascii_case(path));
    (exe && !there && list.len() < OWN_MAX).then(|| list.iter().cloned().chain([path.to_string()]).collect())
}

/// Opens a program of the user's own, in its folder. Windows says so itself
/// when it can't, as when the file is gone.
pub fn open_own(path: String) {
    crate::net::spawn("own app", move || {
        let folder = Path::new(&path).parent().map(|p| p.as_os_str().to_os_string()).unwrap_or_default();
        if !start(&path, &folder, false, true) {
            log::debug("taskbar: an app of Start's menu didn't open");
        }
    });
}

/// Windows Terminal, where it is installed and switched on. It is a link of
/// a kind that can't be followed, so only the link itself is looked at.
fn windows_terminal() -> Option<String> {
    let path = Path::new(&std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\WindowsApps\wt.exe");
    std::fs::symlink_metadata(&path).is_ok().then(|| path.display().to_string())
}

impl Line {
    pub fn label(self) -> String {
        match self {
            Line::Page(address) => tr(pages::at(address).map_or(address, |p| p.name)).into(),
            Line::EventViewer => tr("Event Viewer").into(),
            Line::ComputerManagement => tr("Computer Management").into(),
            Line::MobilityCenter => tr("Mobility Center").into(),
            Line::Terminal { admin } => {
                let name = if windows_terminal().is_some() { tr("Terminal") } else { "Windows PowerShell" };
                if admin { trf("{} (administrator)", &[&name]) } else { name.into() }
            }
            Line::TaskManager => tr("Task Manager").into(),
            Line::Explorer => tr("File Explorer").into(),
            Line::Search => tr("Search").into(),
            Line::Run => tr("Run").into(),
            Line::Power(p) => tr(p.name()).into(),
            Line::Desktop => tr("Show desktop").into(),
        }
    }

    pub fn glyph(self) -> char {
        match self {
            Line::Page("ms-settings:appsfeatures") => '\u{E71D}',
            Line::Page("ms-settings:powersleep") => '\u{E83F}',
            Line::Page("ms-settings:about") => '\u{E946}',
            Line::Page("ms-settings:network-status") => '\u{E774}',
            Line::Page("devmgmt.msc") => '\u{E772}',
            Line::Page("diskmgmt.msc") => '\u{EDA2}',
            Line::Page(_) => '\u{E713}',
            Line::EventViewer => '\u{E7BA}',
            Line::ComputerManagement => '\u{E90F}',
            Line::MobilityCenter => '\u{E7F8}',
            Line::Terminal { admin: false } => '\u{E756}',
            Line::Terminal { admin: true } => '\u{E7EF}',
            Line::TaskManager => super::buttons::GLYPH_TASK_MANAGER,
            Line::Explorer => '\u{EC50}',
            Line::Search => '\u{E721}',
            Line::Run => '\u{E8A7}',
            Line::Power(p) => p.glyph(),
            Line::Desktop => '\u{E7F4}',
        }
    }

    /// The letter that picks it, as in Windows' own menu in English. What ends
    /// the session takes `LEAVE` first, so one wrong key never does.
    pub fn key(self) -> char {
        match self {
            Line::Page("ms-settings:appsfeatures") => 'P',
            Line::Page("ms-settings:powersleep") => 'O',
            Line::Page("ms-settings:about") => 'Y',
            Line::Page("ms-settings:network-status") => 'W',
            Line::Page("devmgmt.msc") => 'M',
            Line::Page("diskmgmt.msc") => 'K',
            Line::Page(_) => 'N',
            Line::EventViewer => 'V',
            Line::ComputerManagement => 'G',
            Line::MobilityCenter => 'B',
            Line::Terminal { admin: false } => 'I',
            Line::Terminal { admin: true } => 'A',
            Line::TaskManager => 'T',
            Line::Explorer => 'E',
            Line::Search => 'S',
            Line::Run => 'R',
            Line::Desktop => 'D',
            Line::Power(Power::SignOut) => 'I',
            Line::Power(Power::Lock) => 'L',
            Line::Power(Power::Sleep) => 'S',
            Line::Power(Power::Hibernate) => 'H',
            Line::Power(Power::ShutDown | Power::UpdateShutDown) => 'U',
            Line::Power(Power::Restart | Power::UpdateRestart) => 'R',
        }
    }

    /// Its letters: with `LEAVE` before them, or not.
    pub fn keys(self) -> String {
        if matches!(self, Line::Power(_)) { format!("{LEAVE} {}", self.key()) } else { self.key().to_string() }
    }

    /// What Windows is asked to open, and whether as administrator. `None`
    /// for what the dock does itself.
    fn opens(self) -> Option<(String, bool)> {
        let tool = |name: &str| system::system32(name).map(|p| (p, false));
        match self {
            Line::Page(address) => Some((pages::tool_path(address).unwrap_or_else(|| address.into()), false)),
            Line::EventViewer => tool("eventvwr.exe"),
            Line::ComputerManagement => tool("compmgmt.msc"),
            Line::MobilityCenter => tool("mblctr.exe"),
            Line::Terminal { admin } => windows_terminal().or_else(|| system::system32(POWERSHELL)).map(|p| (p, admin)),
            Line::Explorer => Some((EXPLORER.into(), false)),
            Line::Run => Some((RUN.into(), false)),
            Line::TaskManager | Line::Search | Line::Power(_) | Line::Desktop => None,
        }
    }

    /// Opens it. Windows may ask for an administrator first and waits for the
    /// answer, so on a thread of its own.
    pub fn open(self) {
        let Some((target, admin)) = self.opens() else { return };
        crate::net::spawn("quick link", move || {
            // A terminal starts in the user's folder, not in ours.
            let home = std::env::var_os("USERPROFILE").unwrap_or_default();
            if !start(&target, &home, admin, false) {
                log::debug(&format!("taskbar: {self:?} didn't open"));
            }
        });
    }
}

/// Opens `target` in `folder`; with `tell`, Windows shows what went wrong.
/// Also false when the user says no to an administrator's start.
fn start(target: &str, folder: &OsStr, admin: bool, tell: bool) -> bool {
    let file = HSTRING::from(target);
    let folder = HSTRING::from(folder);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: if tell { SEE_MASK_NOASYNC } else { SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI },
        lpVerb: if admin { w!("runas") } else { PCWSTR::null() },
        lpFile: PCWSTR(file.as_ptr()),
        lpDirectory: PCWSTR(folder.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        // It may come to the front for this click, not behind the window in use.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        ShellExecuteExW(&mut info).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAPTOP: Has = Has { battery: true, power: power::Can { sleep: true, standby: false, hibernate: true, update: false } };

    fn height(g: &[Vec<Line>]) -> f32 {
        flyout::menu_layout(&rows(g), flyout::MENU_W).1.1
    }

    #[test]
    fn every_line_opens_something_or_is_done_by_the_dock() {
        for l in groups(LAPTOP).concat() {
            let own = matches!(l, Line::TaskManager | Line::Search | Line::Power(_) | Line::Desktop);
            assert_eq!(l.opens().is_none(), own, "{l:?}");
            assert!(!l.label().is_empty());
            if let Line::Page(address) = l {
                assert!(pages::at(address).is_some(), "{address}");
            }
        }
    }

    #[test]
    fn every_line_has_letters_of_its_own_and_the_power_ones_take_two() {
        let mut seen = std::collections::HashSet::new();
        for l in groups(LAPTOP).concat() {
            let keys = l.keys();
            assert_eq!(keys.len() > 1, matches!(l, Line::Power(_)), "{l:?}");
            assert_ne!(keys, LEAVE.to_string(), "{l:?}");
            assert!(seen.insert(keys), "{l:?}");
        }
    }

    #[test]
    fn windows_tools_are_opened_from_its_own_folder() {
        for l in [Line::Page("devmgmt.msc"), Line::Page("diskmgmt.msc"), Line::EventViewer, Line::ComputerManagement] {
            let (path, admin) = l.opens().unwrap();
            assert!(Path::new(&path).is_file() && !admin, "{path}");
        }
        assert!(Path::new(&system::system32(POWERSHELL).unwrap()).is_file());
    }

    #[test]
    fn only_the_administrators_terminal_asks_for_one() {
        let asks: Vec<Line> = groups(LAPTOP).concat().into_iter().filter(|l| l.opens().is_some_and(|o| o.1)).collect();
        assert_eq!(asks, [Line::Terminal { admin: true }]);
    }

    #[test]
    fn a_pc_without_a_battery_has_no_mobility_center() {
        assert!(!groups(Has::default()).concat().contains(&Line::MobilityCenter));
        assert!(groups(LAPTOP).concat().contains(&Line::MobilityCenter));
    }

    #[test]
    fn a_low_screen_leaves_out_what_is_needed_least() {
        let all = groups(LAPTOP);
        assert_eq!(fit(all.clone(), height(&all)), all, "room for everything");
        let low = fit(all.clone(), 560.0);
        assert!(height(&low) <= 560.0);
        let left = low.concat();
        for l in [Line::TaskManager, Line::Run, Line::Terminal { admin: true }, Line::Power(Power::ShutDown)] {
            assert!(left.contains(&l), "{l:?}");
        }
        assert!(low.iter().all(|g| !g.is_empty()), "no two lines between groups in a row");
    }

    #[test]
    fn a_program_of_ones_own_is_added_once_and_only_while_there_is_room() {
        let tool = r"D:\Tools\My Tool.exe".to_string();
        let list = own_with(&[], &tool).expect("added");
        assert_eq!(list, [tool.clone()]);
        assert_eq!(own_name(&tool), "My Tool");
        assert_eq!(own_with(&list, r"d:\tools\my tool.EXE"), None, "there already");
        for no in ["tool.exe", r"D:\Tools\notes.txt", ""] {
            assert_eq!(own_with(&[], no), None, "{no}");
        }
        let full: Vec<String> = (0..OWN_MAX).map(|i| format!(r"D:\{i}.exe")).collect();
        assert_eq!(own_with(&full, &tool), None, "full");
    }

    #[test]
    fn a_menu_full_of_ones_own_programs_still_fits_a_small_laptop() {
        // 1920 by 1080 at 150%, above a dock of the usual size.
        let room = 640.0;
        let own = own_height(OWN_MAX);
        let left = fit(groups(LAPTOP), room - own);
        assert!(height(&left) + own <= room);
        assert!(left.concat().contains(&Line::Power(Power::ShutDown)));
    }

    /// Opens each tool and settings page once, for real. Run:
    /// cargo test live_quick_links_open -- --ignored --nocapture
    #[test]
    #[ignore = "opens windows on the screen"]
    fn live_quick_links_open() {
        for l in groups(LAPTOP).concat() {
            // An administrator's start waits for the user's answer.
            if let Some((target, false)) = l.opens() {
                println!("{l:?}: {}", start(&target, OsStr::new(""), false, false));
                std::thread::sleep(std::time::Duration::from_millis(1500));
            }
        }
    }
}
