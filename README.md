<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="assets/icon/vantage-light-512.png">
    <img src="assets/icon/vantage-512.png" width="112" alt="Vantage logo">
  </picture>
</p>

<h1 align="center">Vantage</h1>

<p align="center">
  See what your computer is doing, and what's filling it up.<br>
  A system monitor and disk cleaner in one native app, written in Rust.
</p>

<p align="center">
  <a href="#download">Download</a> · <a href="#processes">Processes</a> · <a href="#performance">Performance</a> · <a href="#startup">Startup</a> · <a href="#disks">Disks</a> · <a href="#organize">Organize</a> · <a href="#duplicates">Duplicates</a> · <a href="#build-it-yourself">Build it yourself</a>
</p>

<p align="center">
  <img src="screenshots/processes.png" alt="The Processes tab: a searchable process table above CPU, memory, GPU, storage, system and network cards" width="860">
</p>

<p align="center"><sub>Every picture here shows invented programs, files and hardware. See <a href="#demo-mode">Demo mode</a>.</sub></p>

Vantage is built entirely with [egui](https://github.com/emilk/egui), with no web view. It started from [NeoHtop](https://github.com/Abdenasser/neohtop) and keeps its look, with the disk tools of [SquirrelDisk](https://github.com/adileo/squirreldisk) added.

## Download

The first release isn't out yet. Until then, [build it yourself](#build-it-yourself). These files will be on the [releases page](https://github.com/jt-ito/vantage/releases):

| Your computer | File |
| --- | --- |
| Windows 10 or 11 | `Vantage-Windows-Setup.msi`: installs for your account, no administrator needed |
| Windows, nothing to install | `Vantage-Windows-Portable.zip`: unzip it and open `vantage.exe`. Settings stay in the folder |
| Ubuntu 22.04 or newer | `Vantage-Ubuntu-amd64.deb`: `sudo apt install ./Vantage-Ubuntu-amd64.deb` |
| Mac, Apple or Intel processor | `Vantage-Mac.dmg`: drag Vantage to Applications |

The files aren't signed with a paid certificate, so Windows and macOS warn you the first time. On Windows, choose **More info**, then **Run anyway**. On a Mac, follow the note inside the disk image. Vantage doesn't update itself.

It's mainly tested on Windows 11. The Ubuntu and Mac versions get automatic checks only, so please report anything odd.

## Processes

- **One row per app.** A browser's many processes add up to a single row. Click it to see them, or end them all at once. An opened app stays at the top, labelled with the place the sorting would give it. The button next to the page size turns grouping off.
- **Find it fast.** Search by name or PID, filter by status, and sort by CPU, memory, disk use, run time and more. Pinned processes stay at the top.
- **Look closer.** The info button shows a process's parent, executable and full command line, with a button to copy the path.
- **Right-click for more.** Open the file location, search for the name online, change the priority, or end a process along with everything it started.
- **End it safely.** Ending anything takes a second click, and Vantage first checks that it's still the same process. Windows' own core processes can't be ended as a group.
- **The whole machine at a glance.** Cards for CPU (per core), memory, GPU, storage, uptime and network, most with a short history. Click one of the graphed cards to open it on the Performance tab.
- **Your pace.** Refresh every 1, 1.5 or 3 seconds, or pause.

<p align="center">
  <img src="screenshots/process-details.png" alt="Details of a process: parent, status, memory, executable and command line" width="860">
</p>

## Performance

<p align="center">
  <img src="screenshots/performance.png" alt="The Performance tab: processor, memory, drives, network adapters and GPUs listed beside a large CPU graph" width="860">
</p>

Every processor, drive, network adapter and GPU has its own entry and graph, much like Task Manager. Point at the graph to read any moment. The 5, 15 and 60 minute views appear once that much history exists.

- **The details Task Manager shows.** Clock speeds, cores and caches; memory type, speed and slots; drive model and type (NVMe SSD, SATA SSD, hard disk or USB); network addresses and link speed; dedicated or integrated graphics, with its driver. These are Windows only.
- **Two at once.** Point at an entry in the list and click the split button to show it below the first graph.
- **Temperatures.** Graphics cards show theirs where the driver reports it. For an Intel processor's temperature on Windows, install the [PawnIO](https://pawnio.eu) driver, then click **Show** under Temperature. It needs administrator permission, and Vantage remembers the choice. On Linux the processor's temperature appears by itself.

<p align="center">
  <img src="screenshots/performance-split.png" alt="The Performance tab split in two: the processor's graph above a graphics card's" width="860">
</p>

GPU load and memory work for NVIDIA, AMD and Intel on Windows, and for NVIDIA and AMD on Linux. Intel on Linux shows only the name. On a Mac you see the load and the memory in use. On Windows, the Disk column also counts reads that come from memory.

### Run as administrator (Windows)

Turn on **Run as administrator** in Settings to be asked once when Vantage opens, instead of for each action that needs the rights. It's off by default. While it's on, you can't drag folders from Explorer onto the window, and everything Vantage does runs with full rights, deleting files included.

### Replace Task Manager (Windows)

Turn on **Replace Task Manager** in Settings and Ctrl+Shift+Esc opens Vantage instead. It's off by default, asks you to confirm, and needs administrator permission.

It changes the Windows registry and adds a small scheduled task, `VantageTaskMgrGuard`, which undoes the change if Vantage is deleted. Turning the setting off removes both. If Task Manager ever won't open, run this in an administrator Command Prompt:

```bat
reg delete "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe" /v Debugger /f
```

## Startup

<p align="center">
  <img src="screenshots/startup.png" alt="The Startup tab: apps that start with Windows, each with a switch" width="860">
</p>

See everything that starts when you sign in to Windows, including Store apps, and switch it on or off. Sort the list by name, by whether it's on, or by who it starts for; Vantage remembers which. It works like Task Manager: the app stays installed, and you can turn it back on at any time. Entries for all users need administrator permission. This tab is on Windows only.

## Disks

<p align="center">
  <img src="screenshots/disks-home.png" alt="The Disks tab: three drives with their free space, and buttons to scan a folder, a server or cloud storage" width="860">
</p>

Pick a drive, folder, server or cloud account, and see what fills it as rings or as nested boxes:

<table>
  <tr>
    <td width="50%"><img src="screenshots/disks.png" alt="A folder shown as a ring chart, with its largest folders listed beside it"></td>
    <td width="50%"><img src="screenshots/treemap.png" alt="The same folder shown as nested boxes"></td>
  </tr>
</table>

- **See where the space went.** Click to zoom in. Go back with the arrow beside the list or the centre of the rings.
- **One drive or all of them.** Scan a drive on its own, or every drive at once in a single view. Drive scans show roughly how long is left.
- **Fast scan (Windows).** For NTFS drives, **Fast scan** reads the drive's file index instead of opening every folder, as WizTree does. It needs administrator permission. On a large, busy drive it took about 20 seconds, where a normal scan took over three minutes.
- **By type.** See how much is videos, photos, music, documents and more, and open a type to list its largest files. It fills in while the scan runs. Sort any list by size or name.
- **Collect, then clean up.** Drag slices or list rows into the collector, then move them to the Trash, delete them for good, or back them up first. Permanent deletion can also overwrite files three times. On SSDs some old data may survive that, so rely on disk encryption for real protection.
- **Hard to break things.** System folders, your home folder and whole drives can't be deleted. App and settings folders come with a warning.
- **Real sizes.** The chart shows the space files actually take. Files that exist only in the cloud count as zero.
- **Stays current.** The chart updates when files change on disk, except in the all-drives view, which updates when you rescan.
- **Servers and cloud storage.** Scan a server over SSH, or cloud storage such as S3, Google Drive and Dropbox through [rclone](https://rclone.org), which Vantage can install for you.

<p align="center">
  <img src="screenshots/by-type.png" alt="A scanned drive with its files totalled by type: photos, archives, videos, documents and music" width="860">
</p>

### Duplicates

<p align="center">
  <img src="screenshots/duplicates.png" alt="The duplicate finder, with sets of identical files and a preview of the selected one" width="860">
</p>

Compare folders, drives, servers and cloud storage to find identical files, whatever they're called. Rules such as `~/Pictures` or `**/Archive/**` protect the copies you always want to keep, and Vantage checks that a copy remains before it removes the others.

Files are compared in full. The exceptions are large photos and videos, which are sampled in dozens of spots to save time, and cloud files, which are matched by the checksums the service reports. Turn on **Exact comparison** to read every byte of large photos and videos too.

## Organize

Pick a folder, such as Downloads, and Vantage proposes a place for each loose file in it. You see every move first and untick what should stay.

**History** keeps every run. Open one to put its files back, or open a log file: the app's own `.json`, or a `.csv` of `original name, new place` lying in the folder it describes. Files moved, deleted or replaced since are shown and left alone, and nothing is overwritten.

- **Saves from X** go to `Social Media Saves/<account>`.
- **Existing folders are used first**: a file named after one, or with its course code (CS 101), goes there.
- **Books** are grouped by series; **pictures** by year, with screenshots apart.
- **Copies** that are byte for byte the same as a file already there go to `Duplicates`.

It sorts by file names and types; it does not read what is inside a file. It never deletes or overwrites, leaves subfolders where they are, and refuses system folders and code projects.

## Themes and languages

<p align="center">
  <img src="screenshots/themes.png" alt="The Processes tab in four themes: Cyberpunk, Nord, GitHub Light and Dracula" width="860">
</p>

Choose from 24 themes in NeoHtop's style, from Catppuccin to Cyberpunk, along with SquirrelDisk's own. Most of the Disks tab is available in 25 languages. The Processes, Performance, Startup and Organize tabs, and the newest parts of the Disks tab, are in English only for now.

## Build it yourself

With [Rust](https://rustup.rs) installed, run:

```bash
git clone https://github.com/jt-ito/vantage.git
cd vantage
cargo run --release
```

The finished program is `target/release/vantage` (`vantage.exe` on Windows).

On Debian and Ubuntu, install these packages first:

```bash
sudo apt install libasound2-dev libxkbcommon-dev libwayland-dev libx11-dev
```

## Command line

```bash
vantage <folder>          # open the app and scan a folder
vantage scan <folder>     # print the largest items without opening a window
```

`scan` takes `--depth`, `--top`, `--json` and `--fresh`. `vantage --help` explains them.

## Portable mode

On Windows and Linux, create an empty folder named `portable` next to the program. The portable download already has one. Vantage then keeps its settings there, along with the rclone it installs and your cloud accounts. To use another folder, set the `SQUIRRELDISK_CONFIG_DIR` environment variable.

## Demo mode

Set the `MARKETING_DEMO` environment variable to fill the app with an invented computer, handy for screenshots. The processes, drives, files and duplicates are all made up, and ending or deleting them does nothing. The server and cloud dialogs can still show names you've saved. In PowerShell, from the project folder:

```powershell
$env:MARKETING_DEMO = 1; cargo run --release
```

## What goes over the network

Vantage has no ads, telemetry or update checks. It goes online only for things you ask for:

- **Search online:** opens your browser with the program's name, on DuckDuckGo, when you choose it.
- **Cloud storage:** connects to your accounts, and downloads rclone from rclone.org if you ask Vantage to install it.
- **SSH scans:** connect to your server and, where possible, place a small helper in `~/.cache/squirreldisk` on it. The helper comes from SquirrelDisk's GitHub releases.

## Credits and licence

- [NeoHtop](https://github.com/Abdenasser/neohtop) by Abdenasser: the project this started from, with its design and themes ([MIT](LICENSE-NeoHtop))
- [SquirrelDisk](https://github.com/adileo/squirreldisk) by adileo: the disk tools this app is built on (AGPL-3.0)
- [PawnIO Modules](https://github.com/namazso/PawnIO.Modules) by namazso: reads the processor's temperature ([LGPL-2.1](assets/pawnio/COPYING))
- [Lucide](https://lucide.dev): icons ([ISC](src/ui/lucide-LICENSE.txt))

Because it includes SquirrelDisk's code, Vantage as a whole is licensed under [AGPL-3.0](LICENSE). The parts that come from NeoHtop keep their [MIT notice](LICENSE-NeoHtop).
