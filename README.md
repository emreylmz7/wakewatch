# Wakewatch

**How did your laptop sleep?** A small violet icon next to the clock answers the three questions Windows leaves you to dig out of Event Viewer:

- *Why was the battery dead and the bag hot?* Battery lost per hour for every sleep, and a warning when it drained like an awake PC.
- *Who woke it up at night?* The mouse, a USB device, the network card or a program's wake timer, with a one-click "Turn off".
- *Why won't it sleep?* One click lists what keeps it awake right now and which devices may wake it.

With the lid guard on, it also steps in when the laptop stays awake in the bag (see below).

It reads what Windows already records (Power-Troubleshooter and Kernel-Power events, `powercfg /batteryreport`), so it shows the last weeks of history from the first minute. A small recorder also keeps its own journal and writes a plain-language report when the PC dies in its sleep.

About 2 MB of RAM and two ~500 KB programs. No admin rights to run, no installer, no network. The one-click fixes ask Windows for permission (UAC) each time.

## The window

Click the violet icon next to the clock (on Windows 11 it may start in the hidden icons area under `^`; drag it onto the taskbar to keep it in sight). An amber dot on the icon lights up when there is something new to look at.

```
Wakewatch                                   last 28 days
• 2 things need attention
---------------------------------------------------------
Last sleep
9 h 13 min
Fri 18 Dec, 01:03 → 10:16 · hibernate · lid or button
Battery                                       98% → 96%
Woke by                                    lid or a key
---------------------------------------------------------
Needs attention
• Died in its sleep twice                        Details
  27 Nov 12:57 and 28 Nov 19:52. No blue screen:
  the power was lost while asleep.
• USB wake-ups                                  Turn off
  The mouse or keyboard woke the PC 11 times on its own.
---------------------------------------------------------
Recent sleeps
  Fri 18 Dec   01:03 → 10:16    9 h 13 min    98 → 96%
  Thu 17 Dec   21:15 → 21:17         2 min   100 → 98%
  Wed 16 Dec   18:50 → 20:00    1 h 10 min  plugged in
---------------------------------------------------------
Battery
60% of its original capacity                 −4 since Jul
  (a small line chart, Jul → now)
A full charge lasts about 1 h 35 min (2 h 40 min when new).
---------------------------------------------------------
                                    Why won't it sleep?
```

The Battery section shows how much charge the battery still holds compared with when it was new, a small chart of the weekly readings Windows keeps (obvious gauge misreadings are left out), and how long a full charge lasts now. With a few months of readings it also says where the trend is heading (*At this pace it reaches 50% in about 2 years.*), and the charge cycle count when the battery reports one (many report 0).

## What used the battery?

The link at the bottom of the window asks Windows which apps used the battery over the last week (its own per-app estimates, from `powercfg /srumutil`, which needs a UAC prompt). Wakewatch opens a short list (Google Chrome 55%, Windows 18%, ...), notes the apps that used a lot while in the background, and keeps the top three in the Battery section. The raw export is deleted right after reading.

## No admin prompt every time (optional)

The charge limit, *What used the battery?* and *Why won't it sleep?* need admin rights, so each asks through UAC. In the tray menu, **Don't ask for admin every time** sets up a small helper after one prompt:

- a copy of the recorder in `Program Files\Wakewatch`, which only admins can change;
- one scheduled task per action under `\Wakewatch\` (`charge-80`, `charge-full`, `energy`, `awake`), each with a fixed command line and no input; your account may only start them;
- results in `ProgramData\Wakewatch`, which only admins can write.

Untick it to remove all of it. `wakewatch install` refreshes the admin copy after an update (one prompt) and `wakewatch uninstall` removes it.

## Charge limit (MSI laptops)

A battery that sits at 100% while plugged in wears faster. When it has been at 100% for a good part of the plugged-in time lately, the Battery section says so. On MSI laptops it offers **Stop at 80%** (also in the tray menu as *Stop charging at 80%*): Wakewatch sets the same firmware limit MSI Center does, through `MSI_ACPI.Get_Data` / `Set_Data`, after a UAC prompt, and reads the value back to make sure it took. **Charge to 100% once** is for a long trip: it charges fully for a day, then Wakewatch puts the 80% limit back by itself (without a prompt when the helper below is set up; otherwise a notification asks you to click). Unticking *Stop charging at 80%* in the tray menu turns the limit off for good.

It only does this on boards the Linux [msi-ec](https://github.com/BeardOverflow/msi-ec) driver lists with a known charge-limit address, and only if the current value looks like a charge limit. On other laptops it points to the maker's own app instead.

*Full sleep history*, *What used the battery?* and *Why won't it sleep?* open as a page inside the same window, with **Back** (or Esc) to return; long pages scroll with the mouse wheel. **Open as text** still gives the plain-text report.

It follows the Windows light or dark theme. After a sleep that went wrong (fast battery drain, or woken by a device), a short Windows notification says so.

## Lid guard

On battery with the lid closed, a laptop should not be awake. When it is (it never went to sleep, or something woke it in the bag), Wakewatch hibernates it:

- after 2 minutes awake with the lid closed, or 5 minutes if the lid is set to "Do nothing";
- sooner, after about 45 seconds, when it woke up with the lid closed and nobody has touched a key or the mouse since;
- with wake-up events off for that hibernate, so a bump of the mouse cannot wake it again (your normal wake settings do not change);
- only on battery: plugged in, a closed lid with an external screen is normal.

With the helper set up, the notification also names what kept it awake (`Kept awake by: Chrome (Video Wake Lock)`).

## Something is keeping it awake

When nobody has used the PC for two minutes longer than the screen-off or sleep time in your power plan, yet it is still awake, Wakewatch asks Windows what holds it (through the helper, so it never prompts) and says so: *Something is keeping your PC awake: Chrome (Video Wake Lock)*. Clicking the notification opens *Why won't it sleep?*. The same culprits are named at most once a day. With the screen and sleep set to "Never" there is nothing to check, so it stays quiet.

When you open the lid you get a short notice, and the window lists it under "Needs attention". Turn it off from the tray menu ("Hibernate if awake with the lid closed"). It uses `SetSuspendState`, which needs no admin rights.

## Language

The window, the tray menu, the notifications and the reports speak English or Turkish. Wakewatch follows the Windows display language; right-click the tray icon and choose **Language** to pick one yourself. The command line stays English.

## Crash reports

```
# Wakewatch crash report

Your PC went to sleep at 2026-11-28 19:26:30 and did not wake up properly.
Windows started again at 2026-11-28 19:52:24.

| Last sign of life     | 2026-11-28 19:26:30 (going to sleep) |
| Windows started again | 2026-11-28 19:52:24                  |
| Dark for              | 25 min                               |
| Battery before        | 100%, plugged in                     |

Windows recorded Kernel-Power 41:
| BugcheckCode    | 0 | 0 = no blue screen; the power just went away |
| SleepInProgress | 4 | any value but 0 = it died entering or during sleep |
```

The report also has the last wake source (`powercfg /lastwake`) and the last journal entries. When the battery drops a lot while the PC is "asleep", the report says so: the PC may have kept running ("hot sleep") until the battery ran out. After a normal sleep, the `resume` entry records how long it slept and the battery drain per hour.

## Install

Download `wakewatch.exe` and `wakewatchd.exe` from [Releases](../../releases), put them in one folder, then run:

```powershell
.\wakewatch.exe install
```

It copies both programs to `%LOCALAPPDATA%\Programs\Wakewatch` and starts the recorder at every sign-in (current user only, via the `Run` key).

## Use

```powershell
wakewatch            # is it running? latest entries, latest crash report
wakewatch nights 30  # the last 30 sleeps: how long, why, what woke it, battery
wakewatch log 50     # last 50 journal entries
wakewatch report     # print the latest crash report
wakewatch stop       # stop recording (writes a clean "stop" entry)
wakewatch start
wakewatch uninstall  # stop and remove from sign-in; your journal is kept
```

Files live in `%LOCALAPPDATA%\Wakewatch`: `journal.log` (one JSON object per line, rotated at 5 MB), `reports\crash-*.md`, and the text files the window opens (`sleep-history.txt`, `why-awake.txt`).

## How it works

The sleep history comes from the System event log: `Power-Troubleshooter 1` (every resume, with sleep and wake time and the wake source), `Kernel-Power 42` (why it went to sleep) and `Kernel-Power 41` with `SleepInProgress` (died asleep). Battery levels come from `powercfg /batteryreport /xml`, which keeps a charge reading for every suspend and resume. All of this is readable without admin rights.

"Why won't it sleep?" runs `powercfg /requests` and `powercfg /waketimers`, which need admin rights. "Turn off" runs `powercfg /devicedisablewake` for each mouse and keyboard that may wake the PC.

`wakewatchd.exe` creates a hidden window, because Windows sends sleep, wake, power and shutdown notices (`WM_POWERBROADCAST`, `WM_ENDSESSION`) to top-level windows; the same window owns the tray icon. On start it reads the end of the journal. If the last entry is not a clean `shutdown` or `stop`, and Windows has restarted since, the previous session crashed. It then reads the newest Kernel-Power 41 event and writes the report.

## Limits

- Built for laptops with classic sleep (S3). On Modern Standby (S0) machines, Windows sends fewer sleep notices, so `suspend`/`resume` entries may be missing. Crash detection still works.
- It records what it can see from user mode. It cannot see firmware or hardware faults directly, but the timing and the battery drop usually point the way.
- Windows only.

## Build

```powershell
cargo build --release
```

Needs Rust 1.85+ (edition 2024). The only dependency is Microsoft's [`windows-sys`](https://crates.io/crates/windows-sys). The window is drawn with plain Win32 GDI. The tray icons are PNGs in `assets/icons`, drawn by `tools/make_icons.py` (Pillow); building does not need Python.

## License

MIT
