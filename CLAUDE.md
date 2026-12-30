# macwin

A top bar and a dock like those of macOS, for Windows 11, in Rust + Win32 (crate `windows` 0.62, edition 2024). No third-party crates beyond those of Microsoft. Three goals decide everything. It must not cost performance (little memory, processor at rest ≈ 0), it must be safe (if macwin dies, Windows stays as it was), and it must turn off and on at once.

## Use and deployment

- **Installed** in `%LOCALAPPDATA%\Programs\macwin\macwin.exe`, it starts with the session (key `HKCU\...\Run`, value `macwin`).
- **After any change** run `.\install.ps1` (closes the running one, builds in release, copies and starts it). `.\install.ps1 -Uninstall` removes it.
- **To publish a version**, change it in `Cargo.toml`, run `.\release.ps1` (the C runtime inside, so that it opens on a clean Windows, and without the paths of the computer that builds it), try that file on a Windows without Visual Studio, and upload `target\publish\release\macwin.exe` to a release with the tag `vX.Y.Z`. The link of the README always brings the last one.
- **Shortcut** Win+Shift+B turns it off and on (Win+Alt+D belongs to Windows, and before choosing another one check that `RegisterHotKey` does not fail).
- **To close it**, `macwin --quit`. Never `Stop-Process -Name macwin`, which also kills the `--guard` process and leaves the Windows taskbar hidden.
- **To diagnose**, `%TEMP%\macwin.log` (decisions about full screen, environments that were closed…), `macwin --list-windows` (which windows the dock sees and how it groups them) and `macwin --list-dev` (which development environments it finds).
- **Settings** in `HKCU\Software\macwin` (style, hide the dock, hide the taskbar, language, city of the weather). In `%APPDATA%\macwin`, what is pinned to the dock (`dock.txt`), the projects it can start (`projects.txt`) and, optionally, switches of your own (`switches.txt`).

## Architecture (`src/`)

- `main.rs`, the hidden window `MacwinMain` (timers, shortcut, audio, changes of monitors and theme), one `Bar` for each monitor, full screen detection for each monitor, the context menu of the bar, the arrow of the hidden icons (UI Automation on `SystemTrayIcon`), the command line and the single instance.
- `render.rs`, the drawing of the bar with Direct2D on a **software render target** (it saves ~35 MB compared with the GPU) and DirectWrite.
- `backdrop.rs` + `style.rs`, the glass effect with `SetWindowCompositionAttribute` (not documented). The tint of the accent cannot be relied on, so in light mode a translucent veil is painted over it.
- `appbar.rs`, reserves the space with `SHAppBarMessage`.
- `taskbar.rs`, hides `Shell_TrayWnd` and `Shell_SecondaryTrayWnd` (auto-hide + `SW_HIDE`) and brings them back. `guard()` is the watcher. It ends with the session, so `WM_ENDSESSION` brings the taskbar back too, but only if macwin does not start with Windows. If it does, the taskbar would be seen for a moment in every new session.
- `devenv.rs`, the development environments that are running (icon `</> N` in the bar, menu with ports, folder and a way to restart or close each project). An environment is a runtime (node, php, python…) started from a console, or an orphan. What hangs directly from an app (an editor, an agent, a browser…) or mentions "mcp" does not count, and neither does what runs in a temporary or hidden folder without listening on a port. They are grouped by the folder with `.git` above the working folder, which is read from the PEB. Before closing one it checks pid + creation time, and the exit code is `STATUS_CONTROL_C_EXIT` (the terminal tab recognizes it and closes by itself).
- `launcher.rs`, the "Start" section of the same menu. It only learns real projects, that is, what it sees running when it is a server (something of its own listens on a port, `Env::launch`) and its folder is not temporary, hidden or a Git worktree. It keeps the usual command of the folder (`composer dev`, `npm run dev`…) and, if it cannot be worked out, the one that was seen (rebuilt from the command line of the root, `node …npm-cli.js run dev` → `npm run dev`). It forgets the ones that are not pinned after 30 days. It starts them in a tab of Windows Terminal (window `macwin`, script with `-EncodedCommand`) and opens the browser when the saved address answers (in Laravel, `APP_URL` of the `.env`, because the first port is usually Vite). Restarting waits until every closed process is gone (otherwise the ports are still taken and Vite moves to the next one) and does not open the browser again.
- `startup.rs`, starting with Windows from the menu of the bar (the same `Run` value that `install.ps1` writes).
- `switches.rs`, switches of your own at the end of that menu, read from `switches.txt`.
- `glassmenu.rs`, the glass context menu (modal loop, mouse capture). `show` for a menu that is used once, and `Popup` for one that stays open. `submenu` opens the options of an item over it (right click), `set_entries` brings it up to date without closing it, and with an `Entry::Field` it is a menu to search in.
- `dock/`
  - `mod.rs`, glass panel + layered window with the icons, magnifier, auto-hide, drag to reorder, bounce.
  - `apps.rs`, grouping by AppUserModelID (one icon for each Chrome profile).
  - `picker.rs`, DWM thumbnails when there are 2 or more windows.
  - `frame.rs`, the clock of frames with `DwmFlush`.
  - `icons.rs`, icons of the files themselves (`IExtractIconW`) or, if they have none, through `IShellItemImageFactory`, and WIC. Each one is kept with the date and size of its files. `Dock::renew_icons` looks at them when the dock comes up and, while it is in sight, when windows come and go, so an app that is updated changes its icon by itself.
- The rest of the bar is in `audio.rs` (Core Audio with callbacks), `network.rs` (WLAN + NLM), `weather.rs` (Open-Meteo through WinHTTP in a thread, every 15 minutes, with icons drawn by hand in `render.rs` because Segoe Fluent does not have the whole set, in the degrees of the country set in Windows), `city.rs` (choosing the city), `sysinfo.rs`, `clock.rs`, `foreground.rs` (name of the active app, and the whole title if it is just the name and something in brackets, like "Mail (3)") and `theme.rs`.
- `i18n.rs`, the language of the menus. Every text that is seen goes through `t("English", "Español")`. The one chosen in the menu of the bar goes before the one of Windows, and `MACWIN_LANG=en` or `es` before both. The log and the command line are only in English.

## Known traps

- **Recording with the Snipping Tool**. Neither `ABN_FULLSCREENAPP` nor the foreground window can be trusted. `fullscreen_window_on()` looks for the real window that covers the monitor and leaves out capture tools, topmost overlays, windows with display affinity and cloaked windows (TextInputHost).
- **Do not raise the bar in the z-order**. `Bar::place` uses `SWP_NOZORDER`. Otherwise it covers the overlay of the Snipping Tool.
- **Events get lost**. One that arrives while `with_app` is busy is dropped, and an app that takes the front for an instant and closes does not say that it has given it back. That is why every two seconds `TIMER_STATS` looks again at the taskbar and at the window in front.
- **Icons that never change**. Within a process, `IShellItemImageFactory` gives for ever the first icon that it read from each path, even if the file is another one, and `SHChangeNotify` does not make it forget. To see a change, the file has to be read (`IExtractIconW`, or `SHDefExtractIconW`).
- **Arrow of the hidden icons**. Do not simulate Enter, because it opened the first icon. The button is invoked through UI Automation and the focus goes back to the previous window.
- **Encoding**. The `.rs` files have accents. Do not edit them with `Get-Content`/`Set-Content` of PowerShell 5.1, which read ANSI and spoil the UTF-8.
- **`install.ps1`**. Do not set `$ErrorActionPreference = 'Stop'`, because cargo writes to stderr and PowerShell 5.1 takes it for an error. It opens macwin through `explorer.exe`, not with `Start-Process`, because what an agent starts can be killed when its session ends, together with the `--guard` process, and then the Windows taskbar stays hidden. To open it by hand from an agent, do the same.
