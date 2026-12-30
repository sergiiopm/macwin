# macwin

A top bar and a dock like those of macOS, for Windows 11.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/desk-dark.png">
  <img src="assets/desk.png" alt="A Windows 11 desktop with a glass bar at the top and a dock at the bottom, with one of its icons growing under the pointer">
</picture>

It is a single program of about 1 MB, written in Rust on top of the Windows API. There is no browser inside and nothing to configure before using it. With two monitors it takes about 40 MB of memory, and next to nothing of the processor while you do not touch it.

## The bar

It goes at the top of every monitor, and windows respect its place when they are maximized.

- The Windows logo opens the Start menu, and next to it is the name of the app you are using. An app can add a short notice of its own, and then you see "Mail (3)" instead of "Mail".
- Processor and memory use. A click opens the Task Manager.
- Network and volume. A click opens the quick settings, and the mouse wheel over the volume changes it.
- The weather of your city, which you choose with a right click on the bar.
- Date and time. A click opens the calendar and the notifications.
- The arrow with the hidden icons of the taskbar.
- The projects you are developing, which have [their own menu](#for-those-who-write-code).

## The dock

- Icons grow under the pointer, at the pace of your monitor.
- It hides by itself and comes up when you take the pointer to the bottom edge. You can also leave it always in sight.
- Drag an icon to move it, or to keep it. A click with the wheel opens another window of the app.
- With several windows open, a click shows them live to choose one.
- Each Chrome profile has its own icon, with its picture.

The first time, it brings what you already had pinned to the taskbar.

<img src="assets/dock.png" width="720" alt="The dock with the live thumbnails of two windows of the same app over its icon">

## For those who write code

macwin sees the development servers that are running (Node, PHP, Python, Ruby, Deno, Bun…) and gathers them by project, no matter who started them, you or an agent.

<img src="assets/projects.png" width="480" alt="Menu with two projects that are running, their addresses and their memory, and the ones that can be started again">

- Open the address of each project or its folder, see how much memory it takes, and restart it or close it with everything that hangs from it.
- Projects that are not running stay in the list. A click starts them in a tab of Windows Terminal, with their usual command, and opens the browser when they answer.
- Shut down WSL and Docker when they are no longer needed.

A right click on a project keeps it in the list, takes it out, or lets you change its command and its address.

## Install

**[Download macwin.exe](https://github.com/sergiiopm/macwin/releases/latest/download/macwin.exe)**, put it in a folder where it can stay, and open it. There is nothing to install, and it does not ask for administrator rights.

The file is not signed and few people have downloaded it yet, so there is a warning on the way.

- Edge holds it back in its list of downloads. Choose "Keep" in the three dots next to it, and then "Keep anyway" in the arrow of the "Delete" button.
- With other browsers, it is Windows that warns when you open it. Choose "More info" and then "Run anyway".

A right click on the bar opens its menu, where you can make macwin start with Windows, choose between three styles (glass, clear and dark) and set the rest of the options. `Win+Shift+B` turns it off and on. Light and dark mode follow the ones of Windows. The menus are in English, or in Spanish if your Windows is, and the same menu changes from one to the other.

To update it, quit macwin from its menu and put the new file in the place of the old one. To remove it, untick "Start with Windows", quit it and delete the file.

### Build it yourself

You need [Rust](https://rustup.rs).

```powershell
git clone https://github.com/sergiiopm/macwin
cd macwin
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

The script builds it, copies it to `%LOCALAPPDATA%\Programs\macwin` and sets it to start with Windows. Run it again to update, or with `-Uninstall` to remove it.

## If something goes wrong, Windows stays as it was

macwin hides the Windows taskbar, so it takes care of giving it back. A second process, which does nothing else, watches the first one and puts the taskbar back in its place if macwin closes in any way, even from the Task Manager. If you restart the computer and macwin is not set to start with Windows, you find the taskbar as it was.

## What it keeps and what it sends

It has no telemetry and no account. The only thing that goes out to the Internet is the weather, which comes from [Open-Meteo](https://open-meteo.com), and only if you choose a city.

| Where | What |
| --- | --- |
| `HKCU\Software\macwin` | Style, options, language and the city |
| `%APPDATA%\macwin\dock.txt` | The apps of the dock, one per line |
| `%APPDATA%\macwin\projects.txt` | The projects it can start, with their command and their address |
| `%APPDATA%\macwin\switches.txt` | Optional. Switches of your own at the end of the projects menu (the format is in [switches.rs](src/switches.rs)) |
| `%TEMP%\macwin.log` | A short log to find out what happened |

## How it is made

`cargo run` starts it and `cargo test` checks it. The files in `src` say at the top what each one does, and [CLAUDE.md](CLAUDE.md) sums up how they fit together and the traps of Windows that were found along the way. It works on Windows 11 and is only tested there.

macwin is not related to Apple or Microsoft.

## License

[MIT](LICENSE)
