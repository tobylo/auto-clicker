# 0008: A mouse button's SendInput waits for the compositor, and with the lid closed it waits a frame

- Status: accepted, 2026-11-28 (WN14, #138). It answers the question [0007](0007-click-timing-on-real-hardware.md) handed on, what a slow button `SendInput` waits on and whether the program can avoid it, for the ~16 ms spell. The shorter spells of 0007's first batch were handed to WN15 (#146; see the end), which found the same wait at the lit panel's frame rate while Windows' own interface draws, most often in the first minutes after Windows starts ([0009](0009-button-stalls-while-windows-draws.md)).
- Measured on: the owner's test PC, reached with `scripts/windows-pc/pc` ([windows-pc.md](../agents/windows-pc.md)), on one boot (27 November 08:36, the boot of 0007's batch b6).
  - **Windows:** Windows 11 Pro, build 10.0.26300.9974, in Swedish, Balanced power plan.
  - **Machine:** an Intel Core i9-10980HK laptop on AC. Intel UHD Graphics (driver 26.20.100.7642) drives the built-in 1920×1080 panel (AUO328E) at 300 Hz and 125 %, which offers 300 and 60 Hz. The laptop's NVIDIA GPU (PCI 10DE:1E93) has no driver: Windows lists it as a Microsoft Basic Display Adapter that fails to start.
  - **Code:** main at 87646a8, with a probe that is not merged. The tests and the probe were built with the `test` profile; Rust stable (MSVC), and the versions `Cargo.lock` pins.
  - **Comparison:** the WN01 test VM, same build of Windows.
- Tools, all part of Windows: Windows Performance Recorder (`wpr.exe`) with a custom profile (context switches and ready-thread events with stacks, DPCs, image loads, and the Win32k, DxgKrnl and Dwm-Core providers, with Win32k's input keywords left out so no keystroke is traced), `tracerpt.exe` to turn each trace into CSV, `D3DKMTWaitForVerticalBlankEvent` to time the display's vblanks, and `DwmGetCompositionTimingInfo`.
  - The probe sends 500 events of each kind into the receiver window of the device tests, 10 ms apart, each press released 3 ms later, and records each `SendInput` call's start, end and thread on the performance counter. The trace carries the same counter, so each call is matched to the threads that woke the sender during it.
  - The probe, the profile, the analysis scripts and the traces are in the main checkout's `.claude/local/wn14/`, with a README that says how to run each step.

## Decisions

1. **A mouse button's press waits for DWM's hit test inside `SendInput`.**
   - A press hands the event to win32k, which asks the compositor (`dwm.exe`) which window is under the pointer, and `SendInput` returns only once DWM has answered.
   - Usually a DWM thread answers within a fraction of a millisecond.
   - Sometimes the request goes to another DWM thread instead, which answers only after DWM's next composed frame, so the press waits up to one of DWM's frame periods. 468 of the 469 slow presses with the lid closed began while DWM was in its frame loop, waiting for the next vblank; most presses that began in that state still went the quick way.
   - Releases, moves, the wheel and keys did not wait this way, apart from two releases of about 30 ms with the lid closed.
2. **With the lid closed, about a quarter of presses wait 8 to 16 ms.** This fits 0007's ~16 ms spell, its batch b6: the same boot, the same pattern of slow presses, and the lid was closed when WN14 began. The lid's state at b6 itself is not recorded, so that match is inferred.
   - Windows keeps the desktop at 1920×1080, but the panel's vblank is gone (`STATUS_GRAPHICS_PRESENT_OCCLUDED`). DWM then runs its frame loop the whole time, and each wait for the next vblank lasts about 16 ms.
   - The frame pace alone is not the cause. With the panel lit at 60 Hz, DWM's frames are 16.7 ms apart too, yet only 4 of 2000 presses waited: DWM composed only when something changed and was idle at almost every press. The closed lid decides how many presses take the slow path; the frame pace decides how long they wait.
   - With the lid open, clicks held C02's bound in 18 of 18 runs: 6 at each of 10, 12 and 15 ms, 3 at 300 Hz and 3 at 60 Hz.
3. **The program cannot avoid the wait, and the output path does not change.**
   - The wait is DWM's, inside the press's own `SendInput`.
   - Sending from another thread does not shorten it (0007).
   - Holding a 1 ms system timer resolution does not shorten it either. Decision 5 in the brief keeps the resolution alone anyway.
   - Nothing the program can do lights a panel whose lid is closed. While a run is active the daemon asks Windows to keep the display on, and a refusal is logged while the run goes on; a run stops when the display turns off, and none starts until it is back (decisions 5 and 15 in the brief).
4. **The user-facing condition is the lid open, with the built-in panel lit.** With a laptop's lid closed and no other display, presses land up to about 16 ms late and clicks at 10 to 15 ms miss C02's bound. With the lid open the measured PC met it in 18 of 18 runs. On this laptop with no other display, that makes the lid open necessary, not proven sufficient: while Windows' own interface draws, most often in the first minutes after Windows starts, presses wait a frame or two of the lit panel ([0009](0009-button-stalls-while-windows-draws.md)). Other laptops and an external monitor were not measured.
   - A run asks Windows to keep the display on (decision 5). The guide (WN12) tells the user to keep the lid open, gives the 18 runs as what was measured, says what WN15 found about the shorter spells ([0009](0009-button-stalls-while-windows-draws.md), decision 5), and says the cases below were not measured.
   - Two cases were not measured on this PC, which has no external monitor: the lid closed with an external monitor, and a monitor switched off at its own button. The guide says so rather than promising either.

## Results

### One boot, the lid's state changed by the owner

The unchanged `clicks_at_10_12_and_15_ms_arrive_on_time` (3 runs of 1000 clicks at each interval), 28 November:

| State | Runs missed | p99 error at 10 / 12 / 15 ms |
| --- | --- | --- |
| Lid closed (11:10) | 9 of 9 | 16.6 to 16.7 / 16.8 / 9.8 to 9.9 ms |
| Lid open, 300 Hz | 0 of 9 | 0.54 to 0.64 / 0.50 to 0.52 / 0.53 to 0.57 ms |
| Lid open, 60 Hz | 0 of 9 | 0.51 to 0.62 / 0.50 to 0.55 / 0.55 ms |
| Lid closed again (21:05) | 9 of 9 | 12.3 to 16.7 / 16.7 to 16.8 / 9.8 to 10.1 ms |

With the lid closed, 466 to 473 of each 10 ms run's 999 periods were off by 10 % or more.

### `SendInput` per press (the probe; left, right and middle, 2000 presses per state unless noted)

| State | Presses of 1 ms or more | Their median | p50 of all presses |
| --- | --- | --- | --- |
| Lid closed (trace t1) | 469 of 2000 | 14.3 to 14.6 ms | 202 to 207 µs |
| Lid closed, 1 ms timer resolution held by another process (left only) | 230 of 1000 | 13.5 ms | 114 to 118 µs |
| Lid closed, without it (same session, left only) | 236 of 1000 | 14.1 ms | 114 to 115 µs |
| Lid open, 300 Hz (t2) | 3 of 2000 | 1.9 ms (max 3.4 ms) | 172 to 199 µs |
| Lid open, 300 Hz, a window redrawing every 2 ms (t3) | 4 of 2000 | max 3.8 ms | 151 to 160 µs |
| Lid open, 60 Hz (t4) | 4 of 2000 | max 17.0 ms | 197 to 201 µs |
| Lid open, 60 Hz, the redrawing window | 3 of 2000 | max 16.0 ms | 99 to 100 µs |
| VM (v1) | 11 of 2000 | 20.5 ms (12.2 to 30.2) | 174 to 192 µs |

Releases, relative moves, the wheel and F13 took under 1 ms in every state, apart from two releases of about 30 ms with the lid closed (t1 and its untraced repeat) and one wheel turn of 4.7 ms in the VM.

### What the slow presses wait on (trace t1, lid closed)

- **The waker.** Of the 469 slow presses, 384 ended when DWM's thread 2880 woke the sender, through win32k (`win32kfull` > `win32kbase` > `win32k`), right after DWM's `HIT_TEST` event for the press. Another 79 were woken by the receiver's own thread just after.
- **The hand-off.** 1,495 of the 1,531 fast presses woke thread 2880 directly, and none woke thread 2988. All 469 slow presses woke another DWM thread, 2988, which was woken in turn only after DWM's frame thread (2428) had finished its next frame (`PROCESS_FRAME`, `RENDER`, `PRESENT`); then the hit test ran. Every press, fast or slow, had its `HIT_TEST` inside the call.
- **The frame loop.** DWM composed 1,356 frames in the trace's 41 s, and its frame thread waited for the next vblank (`SCHEDULE_WFVB`) for 15.6 to 16.4 ms in 93 % of them. The trace holds 42 DxgKrnl DPCs, so no vblank interrupt paced it. 468 of the 469 slow presses, and 957 of the 1,531 fast ones, began during such a wait.
- **The display.** `D3DKMTWaitForVerticalBlankEvent` failed with `STATUS_GRAPHICS_PRESENT_OCCLUDED` (`0xC01E0006`), At the first closing `Get-PnpDevice -Class Monitor` also listed no monitor as present; at the second, the panel stayed listed for ten minutes while its vblank was already occluded.
- **With the lid open:** the vblanks came every 3.33 ms (16.67 ms at 60 Hz) and the vblank waits lasted 0 to 3.3 ms at 300 Hz (t2). At 60 Hz (t4) DWM composed 125 frames, and 1,903 of the 1,996 fast presses came more than 20 ms after its last one.

### How this fits 0007

0007's batch b6, on the boot measured here, matches the lid-closed state, though the lid's state at b6 was not recorded: slow sends of 8 to 16 ms, and presses only (9,533 of its 9,538 slow sends).

When WN14 ended, 0007's earlier spells were not explained (WN15 has since explained b1's; see below). In b1 (1 to 3.5 ms, a few up to 6.5 ms) 22 of the 184 slow sends were releases, and in b3 20 of 53, while releases here did not wait on DWM. The misses of 26 November are not explained either. Neither the System log nor 0007's notes record the lid's state then. Those spells were short enough that 0007's unchanged test passed in most runs, but by 0007's own rule, passing runs prove nothing about them; they are WN15's (#146). WN15 found b1's in [0009](0009-button-stalls-while-windows-draws.md): the same wait for DWM, a 300 Hz frame or two long, while Windows' own interface draws, most often in the first minutes after Windows starts. Releases were slow in two of those bursts too; what they waited on was not determined. The misses of 26 November stay unexplained.
