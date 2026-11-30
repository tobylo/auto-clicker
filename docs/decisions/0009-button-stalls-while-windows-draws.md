# 0009: Short button stalls: presses wait a frame for the compositor while Windows' own interface draws

- Status: accepted, 2026-11-30 (WN15, #146). It explains the short spells that [0008](0008-button-sendinput-waits-for-dwm.md) handed on, those of [0007](0007-click-timing-on-real-hardware.md)'s batch b1: presses taking 1 to 6 ms, a few releases among them. WN06's misses of 26 November are not explained (see the end).
- Measured on: the owner's test PC, reached with `scripts/windows-pc/pc` ([windows-pc.md](../agents/windows-pc.md)), on four boots, 29 and 30 November: one that had been up two days, and three that the session started with the owner's leave.
  - **Windows:** Windows 11 Pro, build 10.0.26300.9974, in Swedish, Balanced power plan.
  - **Machine:** the laptop of 0007 and 0008 (Intel Core i9-10980HK, on AC), its built-in panel at 1920×1080, 300 Hz and 125 %, driven by Intel UHD Graphics (driver 26.20.100.7642). The NVIDIA GPU still has no driver.
  - **The lid** was open in every run. Before each run the panel's vblank came every 3.33 ms, with three exceptions:
    - The screen-capture control ran without that check.
    - One run on the restarted boot found the display off after idle minutes. Its first press woke it, and the check just after found the vblank every 3.33 ms.
    - A 60 Hz panel after a boot was not measured.
  - **Code:** main at f24cc68, with a probe that is not merged. Tests and probe were built with the `test` profile; Rust stable (MSVC), and the versions `Cargo.lock` pins.
- Tools, all part of Windows: Windows Performance Recorder with 0008's profile, plus interrupts, and 256 MB per buffer; `tracerpt.exe`; `D3DKMTWaitForVerticalBlankEvent` for the lid's state. Win32k's input keywords stay out of the profile, so no keystroke is traced.
  - The probe is 0008's, with a hunting mode added: left, right and middle presses in turn, 10 ms apart, each released 3 ms later, for up to 9 minutes. Each `SendInput` call's start and end are recorded on the performance counter, which the trace shares and which counts from boot.
  - A press of 1 ms or more is slow. A burst is 10 or more slow presses within one second.
  - The probe, profile, scripts and traces are in the main checkout's `.claude/local/wn15/`, with a README that says how to run each step.

## Decisions

1. **The short spells are 0008's wait, at the lit panel's frame rate.**
   - A press's `SendInput` waits for DWM's hit test (0008). In a spell, the hit test of a slow press comes only after DWM has composed one or two frames, so the press waits up to about two of the panel's frames: 1 to 7 ms at 300 Hz.
   - Presses that DWM answers at once stay at about 0.2 ms.
   - **Releases.** In two bursts, five releases each took 1.2 to 4.4 ms. Each had a DWM hit test and a composed frame inside the call, and other programs' threads woke the sender through win32k several times during it. What they waited on is not determined.
2. **Spells came while Windows' own interface was drawing.** The traces show which programs woke DWM's frame thread in each spell. No test made those programs draw on demand, so they are what was drawing then, not a proven cause.
   - **After a restart they are dense.** Bursts of one to three seconds came at the same times after boot, to within seconds: at about 1.2 and 5.2 minutes after each of three restarts, and at 7.4 minutes after restarts 2 and 3 (restart 1's hunts had stopped by then), with a looser cluster at 2.2 minutes after restart 3. In each, a Windows program reached DWM's frame thread through win32k or the graphics driver:
     - at 1.2 minutes, the Widgets board (`WidgetBoard.exe`), whose taskbar button switched between the weather and an alert;
     - at 5.2 minutes, Explorer;
     - at 7.4 minutes, Settings (`SystemSettings.exe`), behind `ApplicationFrameHost.exe`, though no Settings window was shown.

     Windows Update's `MoUsoCoreWorker.exe` and several services were running then too, but woke DWM only through plain kernel waits.
   - **Later they were rarer and smaller.** In 17 minutes of hunting on two settled boots there was one cluster: 12 slow presses in 3 seconds, 30 minutes after a restart, with Explorer again reaching DWM's frame thread.
   - **A busy screen alone does not set them off.**
     - A window of the probe's own, redrawing at every vblank (300 frames a second), left all but 6 of 12,000 presses fast.
     - So did the same window drawing 3 frames and then resting (about 100 frames a second): all but 5 of 12,000 fast.
     - A full-desktop screen capture did set off 1 to 4 slow presses each time, but no burst.
   - **b1 fits.** It began a minute after its boot.
     - Its six missed runs had 4 to 44 slow presses each, and all fell in its first 7 minutes.
     - Two of them (11-plain and 17-plain) hold bursts.
     - Runs that passed had up to 6 slow presses.
3. **A 10 ms run that holds a spell can miss C02's bound.**
   - Measured at the receiver: b1's six missed runs, in 0007's traced runs, were those with the most slow presses (4 to 44), as decision 2 says.
   - Estimated from the probe: C02's rule was applied to the times its `SendInput` calls returned, in windows of 1000 presses, half overlapping. The receiver's arrivals were not used. 0007 measured the event reaching the window about 0.13 ms after the call returns at the median, and within 0.6 ms at every run's p99, so this is close but is not C02's own measurement.
     - Over the restarts without screenshots and the settled boots, every window with 6 or more slow presses missed (16 of 16), and none with fewer did (0 of 306).
     - After restarts 1 and 3, 14 of 124 windows missed. On the settled boots 2 of 198 did, both from the one cluster at 30 minutes.
   - The unchanged `clicks_at_10_12_and_15_ms_arrive_on_time` passed 9 of 9 on each boot, at about 11 minutes after restarts 2 and 3, but no spell was traced during it. By 0007's rule (decision 4) that says nothing about a spell.
4. **The program cannot avoid the wait, and the output path does not change** (0008, decision 3): the wait is DWM's, inside the press's own call.
5. **The guide's condition:**
   - While Windows' own interface draws, a mouse button's press can wait a frame or two of the display, and a 10 ms run through such a spell can miss C02's bound. The program cannot prevent this.
   - On the measured PC, a frame was 3.3 ms at 300 Hz. At 60 Hz a frame is 16.7 ms, but a 60 Hz panel after a boot was not measured.
   - It happens most in the first minutes after Windows starts, so before relying on clicks at 10 to 15 ms, wait until Windows has settled (about ten minutes on the measured PC).
   - Waiting does not rule it out. In 17 minutes of hunting on settled boots, one smaller spell came 30 minutes after a restart and made an estimated two windows miss. How often it comes later is not known.
   - The guide gives this as measured on one PC, not as a promise.

## Results

### Slow presses per boot (the hunting probe; lid open, 300 Hz)

| Boot | Presses | Slow | Of them 2.8 ms or more | Longest | Spells | C02 windows missed (from send returns) |
| --- | --- | --- | --- | --- | --- | --- |
| Up two days (27 Nov 08:36), two hunts | 48,000 | 14 | 9 | 4.7 ms | none | 0 of 92 |
| Restart 1 (29 Nov 10:23), two hunts stopped at a burst, from 1.0 and 3.9 minutes after boot | 10,698 | 47 | 32 | 5.4 ms | bursts at 1.2 and 5.2 minutes after boot | 3 of 18 |
| Restart 2 (29 Nov 10:42), one 9-minute hunt from 1.0 minute after boot, a screenshot every 30 s | 53,998 | 156 | 54 | 16.0 ms (at a screenshot) | bursts at 1.2, 5.2 and 7.4 minutes | 13 of 107 |
| Restart 3 (30 Nov 08:24), the same without screenshots | 54,000 | 132 | 85 | 7.3 ms | bursts at 1.2, 5.2 and 7.4 minutes, a looser cluster at 2.2 | 11 of 106 |
| Restart 3's boot, from 26 minutes after it, one 9-minute hunt | 53,989 (after the 2 presses that woke the display) | 22 | 7 | 3.9 ms | one cluster at 30 minutes | 2 of 106 |

- **Press p50:** 196 to 200 µs on every boot.
- **Releases of 1 ms or more:**
  - on the two settled boots: none in 102,000;
  - after restart 1: one, of 1.2 ms;
  - after restarts 2 and 3: five each, of 1.2 to 4.4 ms, in the 7.4-minute burst, and five more of 1.3 to 5.0 ms, at other times in the first six minutes.
- **Screenshots** (restart 2 and a control): restart 2 took one every 30 s (`pc screen`, a copy of the whole desktop). In the control on a settled boot, five screenshots during a 3-minute hunt set off 1 to 4 slow presses each, all within a frame, and no burst. Restart 2's 14 and 16 ms presses came at screenshots too. Restart 3 ran without screenshots, and its bursts came at the same times after boot as restart 2's. Screen recorders and screenshot tools were not tested.
- **The unchanged timing test,** 9 runs each, passed every run:
  - on the boot that had been up two days (p99 0.52 to 0.68 ms);
  - between the two bursts after restart 1 (0.49 to 0.90 ms);
  - at about 11 minutes after restarts 2 and 3 (0.51 to 0.68 ms).

### What a slow press waits on (restarts 1 and 3, the burst seconds)

- **When the hit test comes.** The press's hit test is DWM's `HIT_TEST`; a composed frame is DWM's `PRESENT`.
  - In 173 of 179 slow presses, the hit test came after one or two frames, within the call.
  - This held for 114 of the 117 of 2.8 ms or more and for 59 of the 62 at 1 to 2.8 ms.
  - Of the 1,085 fast presses in the same seconds, 1,066 had their hit test before any frame.
  - In the cluster at 30 minutes, all 12 slow presses had their hit test after two frames.
- **Where DWM was.** Most slow presses began while DWM's frame thread was composing a frame or waiting for the next vblank, or just before it began one. Unlike 0008's lid-closed spell, DWM did not run its frame loop the whole time: it composed 18 to 70 frames in a burst's seconds (several hundred in one second right after a burst).
- **Who woke the sender.** As in 0008:
  - most slow presses ended when DWM's hit-test thread woke the sender through win32k, or the receiver's own thread did just after;
  - after restart 1, 27 of the 47 slow presses also woke a second DWM thread, which 8 of 660 fast presses did (after restart 3 that thread could not be told apart);
  - no DPC or interrupt time stood out: at most 0.36 ms within any slow call.
- **Who woke DWM's frame thread in the bursts.**
  - Most wakes came from the graphics driver (`igdkmd64.sys` through `dxgkrnl.sys`) and DWM's own threads.
  - Of the other programs, these reached it through win32k or the graphics driver:
    - at 1.2 minutes after boot, `WidgetBoard.exe`;
    - at 5.2 minutes, Explorer;
    - at 7.4 minutes, `SystemSettings.exe` and `ApplicationFrameHost.exe`.
  - The rest, such as `MoUsoCoreWorker.exe`, `svchost.exe` and `MsMpEng.exe`, woke it only through plain kernel waits.

### How this fits 0007

- **b1.** 0007's batch b1 began at 01:24, a minute after its boot at 01:23, and ran 40 runs of 10 s each over 7 minutes.
  - Its slow presses came in clusters, mostly 2.8 to 3.8 ms (one 300 Hz frame plus the call's own time), with a few up to 6.6 ms (two frames).
  - Its 6 missed runs (0-plain, 3-full, 5-plain, 11-plain, 14-full, 17-plain) are those with the most slow presses, 4 to 44.
  - Its boot time is known only to the minute, so its clusters cannot be matched to the times above more closely.
  - Its other slow releases (18 of 22 at 1.0 to 1.5 ms) are the far tail of an ordinary release. The quiet batch b3, which passed every run, had as many.
- **b1's slower sends.** In b1 a press took about 0.5 ms at the median, against about 0.2 ms on every boot since 27 November 08:36. Nothing measured here explains the difference, and it did not come back.
- **WN06's misses of 26 November** (5 of 54 runs, p99 1.02 to 1.53 ms) are not explained.
  - They came 2 to 4.5 hours after a boot, while a Windows cumulative update installed (16:33 to 16:36, with a restart pending until 20:33), on a boot where sends took about 0.5 ms at the median.
  - A later spell, like the one at 30 minutes, could have tipped them over, but their logs hold only each run's summary, so that cannot be checked.
  - No slice owns them. A boot like that one, with sends twice as slow at the median, has not come back since 27 November; until one does, there is nothing new to trace.
