//! The VPNs set up in Windows: which there are, connecting and disconnecting.
//! Windows keeps their passwords; we only ever get a stand-in for one.

use std::ffi::c_void;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::NetworkManagement::Rras::{
    ERROR_AUTHENTICATION_FAILURE, ERROR_BUFFER_TOO_SMALL, ERROR_INTERACTIVE_MODE, ERROR_NO_ANSWER, ERROR_VPN_DISCONNECT,
    ERROR_VPN_REFUSED, ERROR_VPN_TIMEOUT, HRASCONN, RASCONNSTATUSW, RASCONNW, RASCONNSTATE, RASCS_Connected, RASCS_Disconnected, RASDIALPARAMSW, RASENTRYNAMEW,
    RASENTRYW, RASET_Vpn,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::{BOOL, PCWSTR, s, w};

use super::system;
use crate::kept;
use crate::log;

/// Which VPN: the same name may be there for this user and for everybody, so
/// the file Windows keeps it in counts too.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct VpnId {
    pub name: String,
    pub book: String,
}

impl PartialEq for VpnId {
    fn eq(&self, o: &VpnId) -> bool {
        self.name.eq_ignore_ascii_case(&o.name) && self.book.eq_ignore_ascii_case(&o.book)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VpnState {
    Off,
    /// Connecting or disconnecting.
    Busy,
    On,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Vpn {
    pub id: VpnId,
    pub state: VpnState,
}

/// What the tile's switch does.
#[derive(Clone, Debug, PartialEq)]
pub enum Flip {
    /// One is on its way already.
    Wait,
    Connect(VpnId),
    Disconnect(Vec<VpnId>),
    /// None was used yet, or it is gone: the user picks one.
    Choose,
}

pub fn flip(all: &[Vpn], last: Option<&VpnId>) -> Flip {
    if all.iter().any(|v| v.state == VpnState::Busy) {
        return Flip::Wait;
    }
    let on: Vec<VpnId> = all.iter().filter(|v| v.state == VpnState::On).map(|v| v.id.clone()).collect();
    if !on.is_empty() {
        return Flip::Disconnect(on);
    }
    match all.iter().find(|v| Some(&v.id) == last) {
        Some(v) => Flip::Connect(v.id.clone()),
        None => Flip::Choose,
    }
}

type EnumEntries = unsafe extern "system" fn(PCWSTR, PCWSTR, *mut RASENTRYNAMEW, *mut u32, *mut u32) -> u32;
type EntryProperties = unsafe extern "system" fn(PCWSTR, PCWSTR, *mut RASENTRYW, *mut u32, *mut u8, *mut u32) -> u32;
type EnumConnections = unsafe extern "system" fn(*mut RASCONNW, *mut u32, *mut u32) -> u32;
type ConnectStatus = unsafe extern "system" fn(HRASCONN, *mut RASCONNSTATUSW) -> u32;
type DialParams = unsafe extern "system" fn(PCWSTR, *mut RASDIALPARAMSW, *mut BOOL) -> u32;
type Dial = unsafe extern "system" fn(*const c_void, PCWSTR, *const RASDIALPARAMSW, u32, *const c_void, *mut HRASCONN) -> u32;
type HangUp = unsafe extern "system" fn(HRASCONN) -> u32;

/// Windows' calls for VPNs, loaded when the tab first needs them: linked in,
/// their library would be in memory all the time.
struct Ras {
    entries: EnumEntries,
    properties: EntryProperties,
    connections: EnumConnections,
    status: ConnectStatus,
    params: DialParams,
    dial: Dial,
    hang_up: HangUp,
}

fn ras() -> Option<&'static Ras> {
    static RAS: OnceLock<Option<Ras>> = OnceLock::new();
    RAS.get_or_init(|| unsafe {
        let lib = LoadLibraryExW(w!("rasapi32.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        // Each type is the documented one of the function named beside it.
        Some(Ras {
            entries: std::mem::transmute::<unsafe extern "system" fn() -> isize, EnumEntries>(GetProcAddress(lib, s!("RasEnumEntriesW"))?),
            properties: std::mem::transmute::<unsafe extern "system" fn() -> isize, EntryProperties>(GetProcAddress(lib, s!("RasGetEntryPropertiesW"))?),
            connections: std::mem::transmute::<unsafe extern "system" fn() -> isize, EnumConnections>(GetProcAddress(lib, s!("RasEnumConnectionsW"))?),
            status: std::mem::transmute::<unsafe extern "system" fn() -> isize, ConnectStatus>(GetProcAddress(lib, s!("RasGetConnectStatusW"))?),
            params: std::mem::transmute::<unsafe extern "system" fn() -> isize, DialParams>(GetProcAddress(lib, s!("RasGetEntryDialParamsW"))?),
            dial: std::mem::transmute::<unsafe extern "system" fn() -> isize, Dial>(GetProcAddress(lib, s!("RasDialW"))?),
            hang_up: std::mem::transmute::<unsafe extern "system" fn() -> isize, HangUp>(GetProcAddress(lib, s!("RasHangUpW"))?),
        })
    })
    .as_ref()
}

fn size<T>() -> u32 {
    size_of::<T>() as u32
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn text(buf: &[u16]) -> String {
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// Asks with room for a few, then with as much as Windows says it needs.
fn read_all<T: Copy>(first: T, call: impl Fn(*mut T, *mut u32, *mut u32) -> u32) -> Vec<T> {
    let mut room = 8;
    for _ in 0..3 {
        let mut buf = vec![first; room];
        let (mut bytes, mut n) = (size::<T>() * room as u32, 0);
        match call(buf.as_mut_ptr(), &mut bytes, &mut n) {
            0 => {
                buf.truncate(n as usize);
                return buf;
            }
            ERROR_BUFFER_TOO_SMALL => room = (bytes as usize).div_ceil(size_of::<T>()).max(room + 1),
            e => {
                log::debug(&format!("VPN list failed: {e}"));
                break;
            }
        }
    }
    Vec::new()
}

/// Dial-up and broadband are in the same list.
fn is_vpn(r: &Ras, id: &VpnId) -> bool {
    let (book, name) = (wide(&id.book), wide(&id.name));
    // An entry with more numbers to try is longer than the structure.
    let mut bytes = 0;
    unsafe { (r.properties)(PCWSTR(book.as_ptr()), PCWSTR(name.as_ptr()), std::ptr::null_mut(), &mut bytes, std::ptr::null_mut(), std::ptr::null_mut()) };
    let room = (bytes as usize).div_ceil(size_of::<RASENTRYW>()).max(1);
    let mut buf = vec![RASENTRYW { dwSize: size::<RASENTRYW>(), ..Default::default() }; room];
    let mut bytes = size::<RASENTRYW>() * room as u32;
    let e = unsafe {
        (r.properties)(PCWSTR(book.as_ptr()), PCWSTR(name.as_ptr()), buf.as_mut_ptr(), &mut bytes, std::ptr::null_mut(), std::ptr::null_mut())
    };
    e == 0 && buf[0].dwType == RASET_Vpn
}

fn connections(r: &Ras) -> Vec<(VpnId, HRASCONN)> {
    let first = RASCONNW { dwSize: size::<RASCONNW>(), ..Default::default() };
    read_all(first, |p, bytes, n| unsafe { (r.connections)(p, bytes, n) })
        .iter()
        .map(|c| (VpnId { name: text(&{ c.szEntryName }), book: text(&{ c.szPhonebook }) }, c.hrasconn))
        .collect()
}

/// One that has ended may stay in Windows' list for a while: it isn't busy.
fn state_of(s: RASCONNSTATE) -> VpnState {
    match s {
        s if s == RASCS_Connected => VpnState::On,
        s if s == RASCS_Disconnected => VpnState::Off,
        _ => VpnState::Busy,
    }
}

fn status(r: &Ras, h: HRASCONN) -> Option<VpnState> {
    let mut s = RASCONNSTATUSW { dwSize: size::<RASCONNSTATUSW>(), ..Default::default() };
    let e = unsafe { (r.status)(h, &mut s) };
    (e == 0).then(|| state_of(s.rasconnstate))
}

/// Every VPN set up in Windows, by name.
pub fn list() -> Vec<Vpn> {
    let Some(r) = ras() else { return Vec::new() };
    let first = RASENTRYNAMEW { dwSize: size::<RASENTRYNAMEW>(), ..Default::default() };
    let entries = read_all(first, |p, bytes, n| unsafe { (r.entries)(PCWSTR::null(), PCWSTR::null(), p, bytes, n) });
    let mut all: Vec<Vpn> = entries
        .iter()
        .map(|e| VpnId { name: text(&e.szEntryName), book: text(&e.szPhonebookPath) })
        .filter(|id| is_vpn(r, id))
        .map(|id| Vpn { id, state: VpnState::Off })
        .collect();
    if all.is_empty() {
        return all;
    }
    for (id, h) in connections(r) {
        if let (Some(v), Some(s)) = (all.iter_mut().find(|v| v.id == id), status(r, h)) {
            v.state = s;
        }
    }
    all.sort_by_key(|v| v.id.name.to_lowercase());
    all
}

/// Windows couldn't find the server's address.
const ERROR_NAME_NOT_FOUND: u32 = 868;
/// No tunnel came up, whatever its kind.
const ERROR_NO_TUNNEL: u32 = 800;

/// Why it didn't connect, for the user.
fn why(e: u32) -> &'static str {
    match e {
        ERROR_AUTHENTICATION_FAILURE => k!("The VPN didn't accept your name or password"),
        ERROR_NO_ANSWER | ERROR_VPN_TIMEOUT | ERROR_VPN_DISCONNECT | ERROR_VPN_REFUSED | ERROR_NAME_NOT_FOUND | ERROR_NO_TUNNEL => {
            k!("The VPN server didn't answer")
        }
        _ => k!("Windows couldn't connect to the VPN"),
    }
}

/// Connects, which can take a minute: never on a thread others wait for.
pub fn connect(id: &VpnId) -> Result<(), String> {
    let r = ras().ok_or_else(|| why(0).to_string())?;
    let book = wide(&id.book);
    let mut p = RASDIALPARAMSW { dwSize: size::<RASDIALPARAMSW>(), ..Default::default() };
    let mut name = [0u16; 257];
    for (to, c) in name.iter_mut().take(256).zip(id.name.encode_utf16()) {
        *to = c;
    }
    p.szEntryName = name;
    let mut saved = BOOL(0);
    let e = unsafe { (r.params)(PCWSTR(book.as_ptr()), &mut p, &mut saved) };
    if e != 0 || !saved.as_bool() {
        return ask_user(id);
    }
    let mut h = HRASCONN::default();
    let e = unsafe { (r.dial)(std::ptr::null(), PCWSTR(book.as_ptr()), &p, 0, std::ptr::null(), &mut h) };
    if e == 0 {
        remember(id);
        return Ok(());
    }
    log::debug(&format!("VPN not connected: {e}"));
    // A failed attempt stays half open until it is ended.
    if !h.is_invalid() {
        hang_up(r, h);
    }
    if e == ERROR_INTERACTIVE_MODE { ask_user(id) } else { Err(why(e).into()) }
}

/// Windows' own window for a VPN that has something to ask.
fn ask_user(id: &VpnId) -> Result<(), String> {
    let exe = system::system32("rasphone.exe").ok_or_else(|| why(0).to_string())?;
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    Command::new(exe).args(["-f", &id.book, "-d", &id.name]).spawn().map_err(|_| why(0).to_string())?;
    remember(id);
    Ok(())
}

/// How long Windows may take to end a connection.
const END_MS: u64 = 5000;

/// Ends a connection and waits until it is gone: Windows says yes first.
fn hang_up(r: &Ras, h: HRASCONN) -> bool {
    let e = unsafe { (r.hang_up)(h) };
    let end = Instant::now() + Duration::from_millis(END_MS);
    while status(r, h).is_some_and(|s| s != VpnState::Off) {
        if Instant::now() >= end {
            log::debug(&format!("VPN still there after hanging up: {e}"));
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

pub fn disconnect(ids: &[VpnId]) -> Result<(), String> {
    let r = ras().ok_or_else(|| k!("Windows couldn't disconnect the VPN").to_string())?;
    let mut done = true;
    for (_, h) in connections(r).into_iter().filter(|(id, _)| ids.contains(id)) {
        done &= hang_up(r, h);
    }
    // One connected elsewhere and ended here was used last too.
    if let ([id], true) = (ids, done) {
        remember(id);
    }
    if done { Ok(()) } else { Err(k!("Windows couldn't disconnect the VPN").into()) }
}

fn file() -> PathBuf {
    crate::config::data_dir().join("vpn.json")
}

/// The VPN used last.
pub fn last() -> Option<VpnId> {
    kept::load(&file())
}

fn remember(id: &VpnId) {
    if last().as_ref() != Some(id)
        && let Err(e) = kept::save(&file(), id)
    {
        log::debug(&format!("the last VPN wasn't kept: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vpn(name: &str, state: VpnState) -> Vpn {
        Vpn { id: VpnId { name: name.into(), book: r"C:\a\rasphone.pbk".into() }, state }
    }

    #[test]
    fn the_switch_connects_the_last_one_used_and_disconnects_what_is_on() {
        use VpnState::*;
        let (work, home) = (vpn("Work", Off), vpn("Home", Off));
        let all = [work.clone(), home.clone()];
        assert_eq!(flip(&all, Some(&home.id)), Flip::Connect(home.id.clone()));
        assert_eq!(flip(&[vpn("Work", On), home.clone()], Some(&home.id)), Flip::Disconnect(vec![work.id.clone()]));
        assert_eq!(flip(&[vpn("Work", Busy), vpn("Home", On)], Some(&home.id)), Flip::Wait);
    }

    #[test]
    fn without_a_last_one_or_when_it_is_gone_the_user_chooses() {
        let all = [vpn("Work", VpnState::Off)];
        assert_eq!(flip(&all, None), Flip::Choose);
        assert_eq!(flip(&all, Some(&vpn("Deleted", VpnState::Off).id)), Flip::Choose);
        // The same name, but everybody's instead of this user's.
        let other = VpnId { name: "Work".into(), book: r"C:\b\rasphone.pbk".into() };
        assert_eq!(flip(&all, Some(&other)), Flip::Choose);
    }

    #[test]
    fn a_connection_that_has_ended_is_not_busy() {
        assert_eq!(state_of(RASCS_Connected), VpnState::On);
        assert_eq!(state_of(RASCS_Disconnected), VpnState::Off);
        assert_eq!(state_of(RASCONNSTATE(0)), VpnState::Busy);
    }

    #[test]
    fn a_failure_is_a_sentence_without_a_code() {
        assert_eq!(why(ERROR_AUTHENTICATION_FAILURE), "The VPN didn't accept your name or password");
        assert_eq!(why(ERROR_VPN_TIMEOUT), "The VPN server didn't answer");
        assert_eq!(why(12345), "Windows couldn't connect to the VPN");
    }

    #[test]
    fn a_list_longer_than_the_room_is_asked_for_again() {
        let got = read_all(0u32, |p, bytes, n| {
            let need = 20 * size::<u32>();
            if std::mem::replace(unsafe { &mut *bytes }, need) < need {
                return ERROR_BUFFER_TOO_SMALL;
            }
            unsafe {
                *n = 20;
                *p.add(19) = 7;
            }
            0
        });
        assert_eq!((got.len(), got[19]), (20, 7));
    }

    /// Counts only: the names are the user's. Connects nothing.
    #[test]
    #[ignore = "reads this PC's VPNs"]
    fn live_vpns_are_listed() {
        let r = ras().expect("rasapi32");
        for _ in 0..3 {
            let at = Instant::now();
            let all = list();
            let on = all.iter().filter(|v| v.state == VpnState::On).count();
            println!("{} VPNs, {on} connected, {} us", all.len(), at.elapsed().as_micros());
        }
        for v in list() {
            let mut p = RASDIALPARAMSW { dwSize: size::<RASDIALPARAMSW>(), ..Default::default() };
            let mut name = [0u16; 257];
            for (to, c) in name.iter_mut().take(256).zip(v.id.name.encode_utf16()) {
                *to = c;
            }
            p.szEntryName = name;
            let (book, mut saved) = (wide(&v.id.book), BOOL(0));
            let e = unsafe { (r.params)(PCWSTR(book.as_ptr()), &mut p, &mut saved) };
            println!("parameters: {e}, password saved: {}", saved.as_bool());
        }
    }
}
