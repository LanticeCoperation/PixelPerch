# VPN tile in Quick Controls: design

> 狀態：✅ 完成（2026-12-31）；使用者已同意設計（2026-12-31）

**Why:** connecting a VPN meant leaving the island for Windows' Settings.

**Behaviour**

- A VPN tile after Bluetooth, only when Windows has a VPN set up.
- Left part: disconnects while connected; else connects the one used last. With
  none used yet it opens the list.
- `›`: a page with every VPN, each with Connect or Disconnect, and a link to
  Windows' VPN settings.
- Windows keeps the name and password. Without a saved one, or when Windows has
  more to ask, its own window opens.
- A failure is one short sentence, without a code.
- State is read only while the tab is open.

**Not included:** adding or editing a VPN, other makers' VPN programs, connecting
at the start.

**Approaches:** Windows' RAS calls (chosen: real states and reasons, no new
crate); `rasdial.exe` (its answers are translated text); a link to Settings
(still leaves the island).

**Our calls:** a second click while one connects does nothing; the last one used
is kept in `data\vpn.json`, left out of Export; `rasapi32.dll` is loaded when the
tab first opens, not with the app.
