# Wakewatch

**A tiny flight recorder for Windows laptops.** Your laptop went to sleep and never woke up? Windows only says *"Kernel-Power 41: the system has rebooted without cleanly shutting down first."* Wakewatch tells you what happened before that.

- Writes a short line every 30 seconds and on every power event: sleep, wake, plug, unplug, shutdown.
- Flushes each line to disk straight away, so the journal survives a hard crash.
- After a crash, it writes a plain-language report and shows a short notice.
- About 1 MB of RAM and two ~400 KB programs. No admin rights, no installer, no network.

## What a report looks like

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
wakewatch log 50     # last 50 journal entries
wakewatch report     # print the latest crash report
wakewatch stop       # stop recording (writes a clean "stop" entry)
wakewatch start
wakewatch uninstall  # stop and remove from sign-in; your journal is kept
```

Files live in `%LOCALAPPDATA%\Wakewatch`: `journal.log` (one JSON object per line, rotated at 5 MB) and `reports\crash-*.md`.

## How it works

`wakewatchd.exe` creates a hidden window, because Windows sends sleep, wake, power and shutdown notices (`WM_POWERBROADCAST`, `WM_ENDSESSION`) to top-level windows. On start it reads the end of the journal. If the last entry is not a clean `shutdown` or `stop`, and Windows has restarted since, the previous session crashed. It then reads the newest Kernel-Power 41 event and writes the report.

## Limits

- Built for laptops with classic sleep (S3). On Modern Standby (S0) machines, Windows sends fewer sleep notices, so `suspend`/`resume` entries may be missing. Crash detection still works.
- It records what it can see from user mode. It cannot see firmware or hardware faults directly, but the timing and the battery drop usually point the way.
- Windows only.

## Build

```powershell
cargo build --release
```

Needs Rust 1.85+ (edition 2024). The only dependency is Microsoft's [`windows-sys`](https://crates.io/crates/windows-sys).

## Türkçe

Wakewatch, Windows laptoplar için küçük bir kara kutudur. Laptop uykuya geçip uyanmadıysa, çökmeden önceki son dakikaları (pil, şarj, uyku/uyanma) kaydeder. Bilgisayar yeniden açılınca sade bir çökme raporu yazar. Kurulum: iki dosyayı aynı klasöre koyup `wakewatch install` komutunu çalıştırın. Yönetici izni gerekmez.

## License

MIT
