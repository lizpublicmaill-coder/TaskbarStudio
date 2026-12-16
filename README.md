# Taskbar Studio 0.2

Windows 11 customiser in Rust: taskbar tweaks, a LumaBar-style **dock with widgets**, and a
**theme for other apps' windows** (File Explorer, Settings, Notepad...). No Electron, no admin
rights, no injection into Explorer, no system files touched.

## Build
- **On your PC:** install Rust from https://rustup.rs (accept the Visual Studio C++ build tools), then
  `cargo build --release`. The app is `target\release\taskbar-studio.exe`.
- **On GitHub:** push this folder, open Actions, download the artifact.

Put the exe somewhere permanent before enabling "Apply my look when I sign in".

## What changed in this version
- **Follows your Windows taskbar:** the dock shows the apps pinned to the Windows taskbar, in the same order (read-only; Store-app pins have no shortcut file and are not listed). Turn it off on the Dock page to use only your own list.
- **Magnify on hover:** the icon under the mouse and its neighbours grow smoothly, like the Mac dock (Dock page, Motion; 100% turns it off).
- **Hop while an app starts:** a pinned app that is not running bounces until its window opens.
- **Fixed-width cards:** CPU, RAM and the clock keep one width, so nothing jumps from 9% to 10%.
- **Simpler app:** only Dock, Widgets, Windows theme, Profiles and General. The old taskbar tweaks (size, position, colors, behavior) are gone from the interface and are never applied.
- **Drawing:** the dock is now a blur window with a transparent picture window on top (per-pixel alpha), which is what lets icons grow past the edge of the pill.

## Also in this version
- Icons have a soft shadow and are drawn from large source icons.
- Drag a program (.exe) or shortcut (.lnk) onto the dock's apps to pin it; drop other files on the folder (shelf).
- **Ctrl+Alt+Shift+R** gives the Windows taskbar back and stops the helper at any time.

- **Photo or GIF in the dock:** set a PNG, JPG or GIF on the Dock page; it shows as a rounded picture after the Start button (GIFs play, at most 90 small frames in memory).
- **Opening animation:** when the dock starts or comes back (after a full-screen app) it slides in and fades up while the icons pop in one by one.
- The dock redraws itself when Windows changes theme or colors, and refreshes every few seconds, to avoid a leftover black block.

## Dock features
- **Music buttons:** previous, play/pause, next (the same media keys a keyboard sends; works with any player).
- **Per-app volume:** scroll the mouse wheel over a running app's icon to change only that app's volume.
- **Windows taskbar: keep, auto-hide or hide.** "Keep it visible" leaves the real taskbar untouched and floats the dock just above it (like Lucent Obsidian). Auto-hide and Hide completely replace it; it always comes back when you exit.
- **Hover previews:** rest the mouse on a running app's icon for a moment to see live thumbnails of its windows. Click one to switch to it, click the x or middle-click to close it. Windows' own compositor (DWM) draws the thumbnails, so there is no screen capturing and almost no memory cost; the popup only exists while open. Minimized windows show their icon instead of a picture.
- **Clock card and ^ button:** the clock and date sit in a rounded card on the right. Clicking the clock opens the Windows calendar (Win+N), clicking ^ opens quick settings (Win+A). Both can be switched off on the Dock page.
- **File Shelf:** drop files on the dock, click the folder to open them, right-click to remove.
- **13 dock themes:** Lucent Obsidian, Liquid Glass, iOS Glass, Midnight, Black, White, Clear, Graphite, Stone, Sand, Ocean, Forest, Rose.

Inspired by the feature set of [Lucent Obsidian](https://github.com/Ayoub-Yone/Lucent-Obsidian) (MIT, by Ayoub-Yone).
No code was copied; this is a separate, much smaller program. Not included: now-playing title and lyrics,
weather, calendar, search, clipboard history, tray icons on the bar. It installs no keyboard or mouse hooks,
makes no network connections and has no auto-update.

## Why it is light
Two modes in one exe:
- **Helper** (`--background`): plain Win32 + a tiny software renderer. No GPU, no UI toolkit. It runs the
  dock, the window theming and the taskbar effects. Hover its tray icon to see its real memory use.
- **Settings window**: opens on demand and closes when you are done. It is not kept running.

The helper wakes twice a second and redraws only when something changed.

## What works how
| Feature | Method | Reliability |
|---|---|---|
| Dock (apps, pinned, running dots, widgets) | own window + app bar API, software drawn | new, untested on real Windows |
| Dock blur / acrylic | undocumented SetWindowCompositionAttribute | varies by build; Solid and Clear are safest |
| Hide Windows taskbar | auto-hide API, or ShowWindow hide | documented calls |
| Theme other apps' windows | DwmSetWindowAttribute per window (title bar dark/light, color, Mica/Acrylic backdrop, corners) | Windows 11; colors need build 22000, backdrop 22621 |
| Dark / light mode | per-user registry (the Settings > Colors switch) | normal Windows setting |
| Taskbar alignment, combine, search, etc. | per-user registry | normal Windows settings |
| Taskbar position, small buttons | per-user registry | needs the movable-taskbar update |
| Taskbar opacity, rounded / floating shape, material | window APIs | unsupported use, varies by build |

Limits: backdrops only show where an app leaves its title bar or toolbar transparent; apps with their
own title bar (many browsers, chat apps) and windows running as administrator are not changed.
There are 5 built-in widgets, not 100+. No right alignment, custom pixel taskbar size or icon spacing
(these need Explorer injection).

## Recovery
Press **Restore** in the app, or run `taskbar-studio.exe --restore`. This brings back the Windows
taskbar (auto-hide, visibility), registry settings, window frames and effects.
Data lives in `%APPDATA%\TaskbarStudio`. Tray icon > "Exit and restore" also undoes everything.

## Test checklist on a real PC
1. Dock page: tick "Use the dock", style "Solid", Apply. A dock appears, the taskbar hides.
2. Open and close apps: icons appear with a dot while running; click to focus or minimize.
3. Right-click an icon: Pin / Close. Right-click again: Unpin.
4. Style "Liquid Glass": is the background blurred, flat, or black? (please report)
5. Windows theme: enable, Title bars Dark, Backdrop Mica, Apply. Open File Explorer.
6. Restart Explorer from Task Manager: the dock and taskbar state return within a second.
7. Music buttons, scroll over an app that is playing sound, drop a file on the shelf.
8. Rest the mouse on an app with two windows open: a preview appears after about a third of a second. Move onto it, click a thumbnail (switches), click its x (closes), move away (it disappears).
9. Click the clock card (calendar opens) and the ^ button (quick settings opens).
10. Tray icon tooltip: note the memory figure. Exit and restore: everything is back.
11. Pin two apps on the Windows taskbar in a known order: the dock shows them in that order. If the order is wrong, tell me; the order is read from a Windows registry value that I could not check without a real PC.
12. Move the mouse along the dock: icons grow and shrink smoothly; a name tag appears above the icon.
13. Click a pinned app that is not running: the icon hops until the app opens.
14. Watch the CPU card while the load goes from 9% to 10%: the card must not change width.

## Right-side button shape
Dock page → "Right-side buttons": Square (small corners, default), Rounded, or Round. It applies to the clock/stat cards, the `^` button and the desktop / task-view buttons, which are now tiles like the cards.

## Clock popup and now playing
- Click the clock card: our own popup with a live clock, the date, a month calendar (arrows, "Today") and four shortcuts: Wi-Fi, Sound and Battery open those Windows Settings pages; "Quick" opens Windows quick settings. Click anywhere else to close it.
- Music slot next to the media buttons shows what is playing. It reads window titles of Spotify, Apple Music/iTunes, VLC, MusicBee, foobar2000, TIDAL, Deezer, Media Player, and browser tabs on YouTube, YouTube Music, SoundCloud, Spotify Web and Deezer. Browsers only expose the title of the tab you are on, and a paused Spotify shows "Nothing playing".
