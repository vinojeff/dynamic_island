# Architecture

Dynamic Edge is a top-center Windows overlay. One fixed window morphs between a
tucked line, a hover capsule, and an expanded card. Geometry and policy live in
a library so they can be tested without opening a window. The GPUI binary owns
the window, the threads, and every side effect.

The liquid glass under the shell samples the desktop live through Windows
Graphics Capture: windows, video, and games bend under it as they move. The
wallpaper crop remains as the fallback and as the recording-visible mode.

Read this top to bottom and you are walking the same path the process walks:
startup, the three loops, a pointer sample becoming a shape, a toast becoming
the head, then paint.

## Threads

`IslandView` lives on the GPUI thread. Nothing else mutates it. The other
threads copy a small value into a channel, or come back through
`view.update`, which runs the closure on the thread that owns the view (the
same arrangement as `SendMessage` back to a window thread).

```
hook thread --ScreenPoint-->  GPUI thread (IslandView)  --VolumeCommand--> volume STA
tray thread --Command------>       |  <----CropSpec---- WGC thread
       ^                           |  ---LiveFrame------> WGC thread
       |                           |-- media::send / seek --> background executor
       |                           |-- media::current, platform::toasts::poll (1s)
       |                           |-- perf::Sampler::sample (1s, its own loop)
       +------ DOCK_HWND (atomic) --+
```

| Thread | Pumps | Owns | Hands the GPUI thread |
|---|---|---|---|
| GPUI | GPUI runtime | `IslandView`, window styles, z-order requests | nothing; it is the owner |
| Mouse hook | `PeekMessage` + 30ms sleep | `WH_MOUSE_LL` | `ScreenPoint` over `mpsc` |
| Tray | `GetMessage` | notify icon, foreground hook, 2s topmost timer | `Command` over `mpsc` |
| Volume STA | blocking `recv` | `IAudioEndpointVolume`, COM apartment | `Reading` over `mpsc` |
| WGC capture | `windows-capture` session loop | D3D11 device, frame pool, one monitor item | `LiveFrame { raw, warped }` through the `Sink` slot |
| Background executor | GPUI pool | one-shot `WinRT` and `sysinfo` calls | results through `view.update` |

The capture thread exists only while an island session is open. `start_session`
creates it (the call blocks until WinRT and D3D are up) and `Control::stop`
joins it, so both run on the background executor: neither may block the UI.

The volume interface is created on the STA thread and is not `Send`. The
compiler rejects moving it. The tray thread initializes its own apartment and
never touches that pointer. `Sampler` is also not shared: the perf loop moves
it onto the executor for one `sample` call and moves it back. Rebuilding a
`System` each tick would freeze CPU at 0, because usage is a diff.

`Option<T>` is the explicit null on the view: not armed yet, no drag, no
notice. Callers match before use.

## Modules

| File | Crate | Role |
|---|---|---|
| `src/lib.rs` | lib | Re-exports the pure `domain` modules. `missing_docs` is on. |
| `src/domain/mod.rs` | lib | Declares clock, island, media, notice, perf, volume. |
| `src/domain/clock.rs` | lib | Wall clock digits and the system UI face. |
| `src/domain/island/mod.rs` | lib | Shapes, hit testing, morph math, the two-page swap, fullscreen latch. No I/O. |
| `src/domain/island/geometry.rs` | lib | Sizes, morph curves, hit tests, monitor spans. |
| `src/domain/island/policy.rs` | lib | Hover, click, wheel, tuck, and fullscreen decisions. |
| `src/domain/island/morph.rs` | lib | Morph interpolation and page-slide timing. |
| `src/domain/island/marquee.rs` | lib | Marquee glyph alpha. |
| `src/domain/media/mod.rs` | lib | SMTC snapshot, seek, transport, cover cache. |
| `src/domain/media/smtc.rs` | lib | The WinRT session and transport commands. |
| `src/domain/media/cover.rs` | lib | Cover thumbnail cache. |
| `src/domain/media/timeline.rs` | lib | Progress and seek timeline rules. |
| `src/domain/notice.rs` | lib | Toast queue and preemption. No thread of its own. |
| `src/domain/perf.rs` | lib | CPU, memory, and network samples. One `System` for the process. |
| `src/domain/volume/mod.rs` | lib | Wheel and slider rules. |
| `src/domain/volume/endpoint.rs` | lib | The `Endpoint` STA thread. |
| `src/main.rs` | bin | Process entry only: single instance, window open, deferred arm. |
| `src/glass/mod.rs` | bin | Declares optics, wallpaper, live, queue. |
| `src/glass/optics/` | bin | SDF, blur, and refraction math. |
| `src/glass/wallpaper/` | bin | Placement, fingerprint, and pixels. |
| `src/glass/live/` | bin | Crop math, session machine, WGC handler, WDA. |
| `src/glass/queue.rs` | bin | One in-flight warp and one pending slot. |
| `src/ui/mod.rs` | bin | Declares view, chrome, material, pages, theme. |
| `src/ui/view/` | bin | The view: poll, warp, input, motion, paint. |
| `src/ui/chrome/` | bin | Shell paint: line, capsule, card, volume overlay. |
| `src/ui/material.rs` | bin | Lens, boot wash, shadows, shell layers. |
| `src/ui/media_page.rs` | bin | Media half of the card: cover, seek, sessions, transport. |
| `src/ui/perf_page.rs` | bin | Performance half of the card, and the page chevrons. |
| `src/ui/theme.rs` | bin | Ink and surface tokens. |
| `src/platform/mod.rs` | bin | Declares pointer, toasts, tray, window. |
| `src/platform/pointer.rs` | bin | Low-level mouse hook and click-through. |
| `src/platform/toasts.rs` | bin | One poll of `UserNotificationListener`. |
| `src/platform/tray.rs` | bin | Tray icon thread. |
| `src/platform/window.rs` | bin | DWM frame, taskbar hiding, display-unit helpers. |

`domain` decides. `ui` applies. A rule that can be stated without a window
belongs in `domain`, next to the test that locks it. `ui::chrome`,
`ui::media_page`, and `ui::perf_page` only paint; the listeners they receive
already close over the view.

## What crosses a thread

| Value | From | To | Why it is safe |
|---|---|---|---|
| `ScreenPoint` | hook | GPUI | 16-byte copy. The hook callback does nothing else. |
| `Command` | tray | GPUI | enum copy. The tray never calls `ShowWindow` for user actions; the view does. |
| `HWND` as `AtomicIsize` | GPUI | tray | release store, acquire load. Written once. |
| `VolumeCommand` / `Reading` | GPUI and STA | the other | numbers only. The COM pointer stays on the STA. |
| `SEEK_REFUSED` | background seek | GPUI | `AtomicBool`. A plain `bool` would be a data race. |
| `CoverCache` | poll threads | poll threads | `OnceLock<Mutex<_>>`. Init once, then the mutex. |
| `PerfSample` | background executor | GPUI | one `Copy` value. The `Sampler` itself moves with the task and comes back. |
| `CropSpec` | GPUI | WGC capture | `Arc<Mutex<_>>` shared with the handler, which copies it once per frame. |
| `GlassBackdrop` | warp queue / WGC capture | GPUI | `Arc` installed by the view's `finish_warp`; live frames carry it pre-warped in `LiveFrame`. |

The hook procedure and the tray window procedure are function pointers, so
neither can carry a context argument. The hook keeps its `Sender` in a thread
local. The tray keeps its `Sender` in a `OnceLock` (written once, read with no
lock) and a raw pointer to its stack `Tray` in a thread local. That pointer is
cleared before the `Tray` drops.

## Startup and shutdown

1. `tray::spawn` starts the tray thread and blocks until the icon exists, so a
   fast quit cannot race it. The `Receiver<Command>` returns to `main`.
2. `open_island` asks `stage_frame` for a 420 by 360 stage, centered on the
   primary display, top flush (`STAGE_TOP` is 0). A zero-size display bails
   and the process quits.
3. `gpui_kit::open_window` builds a borderless, non-activating, transparent
   window. `hide_system_border` strips the DWM frame and sets
   `WS_EX_TOOLWINDOW` so the shell does not grow a taskbar button. One
   `SetWindowPos(HWND_TOPMOST)` runs here. Later raises belong to the tray.
4. The deferred init on the new view calls `IslandView::arm` and
   `take_tray`. Arm starts the hook thread, the volume STA, resolves
   `RUSTEDGE_GLASS` (live unless it says `static`), and starts the three
   detached loops below. The window handle is not registered yet, so live
   capture waits.
5. The first 32ms tick sees a window handle. `try_arm_live` sets
   `WDA_EXCLUDEFROMCAPTURE` on it and starts one prewarm session. A failed
   `SetWindowDisplayAffinity` pins the static wallpaper for this launch.
6. Once the window is on screen, `show_without_taskbar` hides and shows with
   `SW_SHOWNOACTIVATE`. A `Normal` window that has already been shown keeps
   its taskbar button unless it is hidden once after `WS_EX_APPWINDOW` is
   cleared. `tray::watch_layer` release-stores the hwnd.

Drop order is the shutdown. `Endpoint` drops its command sender first, so
the STA's `recv` returns disconnected, then joins. Joining first deadlocks:
the thread is blocked in `recv`. `PointerWatch` stores `HOOK_STOP` and
joins. `PostThreadMessage(WM_QUIT)` would not work there, because that
thread peeks and the quit would be discarded. The tray `Drop` removes the
icon, the event hook, the timer, and the message window. The three loops
have no `JoinHandle`. When the view is gone, `view.update` fails and each
loop ends on its next tick.

## Three loops on the view

`IslandView::arm` detaches all three. None of them touches the view except
inside `view.update`.

### 32ms drain

`poll_pointer`, `poll_tray`, `poll_volume`, `poll_live`, then the card-idle
check. Nothing here blocks: a capture start or stop hops to the background
executor and reports back through `view.update`.

`poll_pointer` drains every `ScreenPoint` queued since the last tick. A
release finishes the seek. The last point is converted from screen pixels to
window-local logical pixels (`(physical - origin) / scale`) and handed to
`hover_at`. While a seek drag is active the same x moves the local fraction.
`over_card` feeds `watch_card`. Off the line, `set_click_through` sets
`WS_EX_TRANSPARENT`; entering the hot band clears it. Then `apply_hover`.

`poll_tray` matches `Toggle` (ignored during exclusive hide), `Quit`,
`ExclusiveHide`, and `ExclusiveShow`.

`poll_volume` keeps the newest `Reading`. The overlay timestamp is cleared
`OVERLAY_HOLD` (1500ms) after the last accepted step.

`poll_live` describes the stage to the capture machine, runs the returned
action, and installs at most one new frame. It reports a change only when a
frame replaced the glass, so a static desktop does not repaint.

While the state is `Capsule`, the tick calls `cx.notify` so the marquee and
the volume overlay keep moving between the 1s polls.

### 1s media and toasts

`media::current` runs on `background_executor`. The snapshot is copied onto
the view unless `seek_drag` is set, in which case it is dropped and the clock
keeps following the pointer. A snapshot with `duration_secs == 0` calls
`mark_seek_unavailable`. Then the loop sleeps 1s and runs
`platform::toasts::poll`.
`absorb_toasts` applies the result.

Transport (`media::send`) is not on this loop and is not joined. A player can
leave `TrySkipNextAsync` unfinished and freeze the caller. `dispatch_transport`
starts the command, then reads one fresh `current` when it returns.

### 1s performance

A separate task. `Sampler::warm` runs once on the executor. Each tick moves
the sampler onto the executor, calls `sample`, and moves it back, so the
`System` is never shared and never rebuilt. `PerfHistory::push` caps each of
the four series at 60. `cx.notify` runs only when `tab == Perf` and the state
is not `Line`. A hidden chart does not repaint the media page. Changing pages
does not clear the history.

## Live glass

The lens bends whatever sits behind the stage. The wallpaper crop cannot do
that when a window, a video, or a game covers the desktop, so `glass::live`
samples the composited desktop with Windows Graphics Capture and feeds the
lens a fresh crop.

**Exclusion.** The overlay sets `WDA_EXCLUDEFROMCAPTURE` on its own window
before the first session starts. The capture therefore never sees the glass
(it would feed back into itself), and display capture tools do not see the
island either. If the call fails, the launch stays on the wallpaper.

**Mode.** Live is the default. `RUSTEDGE_GLASS=static` (trimmed,
case-insensitive) forces the wallpaper for a launch. `set_live_glass(false)`
is already the switch a future "visible while recording" option needs: it
clears the WDA bit, stops capture, and puts the wallpaper crop back.

**Crop.** `crop_spec` clips the physical stage to the primary monitor, adds
`REFRACTION_MARGIN` logical pixels of lens margin on each side, and picks an
integer downsampling factor from the DPI scale (`round(scale)`, clamped to
1..=3). Right and bottom are rounded down to whole blocks so `downsample` has
no leftovers. The spec carries a signed `crop` rect (logical pixels relative
to the window's top-left), an image-per-logical scale, and the island shape;
only a geometry change invalidates the kept raw frame, a shape-only change
just re-warps it. The view updates the spec on every tick while live, even
collapsed: the prewarm session and the first expand both need a valid rect,
and an unchanged spec is one comparison.

**Session.** `Machine` is a pure event machine (`Off`, `Idle`, `Starting`,
`Running`, `Stopping`) that returns `Start` or `Stop`; the view runs those on
the background executor. `poll_live` feeds it
`SetWanted(state != Line && !hidden && !exclusive)` and `RetryDue` when the
backoff elapsed. A stop is requested from `Running` only; a visibility change
during `Starting`/`Stopping` is recorded and resolved when the transition
lands.

**Prewarm.** Arming starts one session while the island is still a line. It
caches a frame so the first hover shows live pixels immediately; the frame or
a 2s deadline stops it. Expanding during the prewarm cancels the
stop-after-frame behavior, and the repeated `wanted == false` feed cannot
tear the session down before the cache is filled.

**Frame path.** The handler reads the shared spec, crops the D3D staging
buffer with `buffer_crop`, box-averages it by the factor, applies the same
saturation as the wallpaper path, measures mean luma, refracts the crop once
with `RawGlass::warp` (the liquid-glass-js reference: exponential edge, rim,
corner, and ripple layers over the rounded-rect SDF, displaced in page pixels,
`glass::optics`), and
publishes a `LiveFrame { raw, warped }` into `Sink`. The view takes the newest
frame only while `Running`, smooths luma with a 200ms time constant, installs
`warped` in `glass`, keeps `raw` for shape-only re-warps, and repaints. A
frame that lands while `Stopping` is dropped.

**Idle cost.** Windows Graphics Capture delivers a frame only when the
desktop changed, and `MinimumUpdateIntervalSettings::Custom(33ms)` caps the
rate near 30fps. A static desktop produces no frames, a collapsed island
tears the session down, and no frames means no repaint.

**Failure budget.** `Unsupported` and `Border` faults fall back for the launch
immediately; cursor and minimum-interval settings degrade one at a time and
retry. Other start errors and `FrameHandlerError` count; three consecutive
faults set the machine `Off` and restore the wallpaper. Backoff is 1s, 2s,
then 4s. A delivered frame resets the count, and a clean session end (lock
screen, display change) retries after 1s without counting.

**Fallback slots.** `static_glass` keeps the last wallpaper crop. While live,
a wallpaper build only refreshes that slot, so a slow decode cannot overwrite
a live frame; leaving live installs the slot back.

## One pointer sample

This is the path from a physical pixel to a new shape.

1. `on_mouse` copies `x`, `y`, `pressed`, `released` and returns. The hook
   thread sleeps 30ms between peeks, so a sample is at most that stale.
2. The 32ms loop drains the channel. Hidden or exclusive-fullscreen views
   still finish a seek on release, then return without hover.
3. `hover_at(state, x, y)` picks the band:

   | Shape | Hot band |
   |---|---|
   | Line | full stage width (420), 8px deep |
   | Capsule, card | 220px wide, 80px deep |
   | Card hit (`over_card`) | `CARD_WIDTH` by `CARD_HEIGHT` (420 by 288), idle timer only |

4. `apply_hover(Inside)` increments `hover_ticket` and calls `note_dwell`.
   On a line, the first sample records `dwell_since` and arms a 150ms timer
   (`DWELL_MS`). The timer opens the capsule only if the ticket still matches,
   the state is still `Line`, and `dwell_ready` is true. A pointer that leaves
   and comes back gets a new ticket; the old timer returns.
5. `apply_hover(Outside)` clears `dwell_since` and calls `schedule_tuck`.
   Tuck is armed only from a capsule that is showing media (no toast head).
   It increments the ticket, waits `HOVER_LEAVE_MS` (100ms), and goes to
   `Line` only if the ticket and the state still match.

`go` is the only writer of `state`. It records `from`, `to`, a new
`generation`, and `started_ms`. The render path eases with `ease_out_quint`
and requests another frame 16ms later while that generation is current.

## One body click

The body listener is installed in `paint_motion` and only fires when the
window is not click-through, so a line never receives it.

1. If `gesture_handled` is set, a control already took the press (`claim`).
   The flag clears and the click does nothing else.
2. On a card, a press inside the top-left 116px square calls `media::open_player`
   and does not fold.
3. On a capsule that is showing a toast, `pin` holds the head. The 6s timer
   will no longer expire it. The click still falls through to step 5, so the
   capsule opens into the card with the toast pinned.
4. On a card, `dismiss` drops the head before the fold.
5. `after_body_click` maps capsule to card and card to capsule. A line stays
   a line.

Seek, session, mode, and transport buttons call `claim` and
`stop_propagation` before the body listener runs. The page chevrons do the
same and call `turn_page`.

## One card idle

`watch_card` runs from the pointer drain when the pointer is over the card,
and from the 32ms loop while `card_left_ms` is set (so the idle still elapses
if the pointer stops producing samples).

On a card, leaving the card rect stores `card_left_ms`. Re-entering clears it.
After `CARD_IDLE_MS` (2000ms) the view calls `dismiss` and `go(Capsule)`.
The card does not tuck to the line. A later leave from the capsule does that,
and only when the queue is showing media.

## Notice queue

The head of `Queue` is what the capsule and the card show. No head means media.
The view never draws from the tail.

| Event | Queue | Shape |
|---|---|---|
| Toast while tucked or on the capsule | insert at 0, clear pin and badge, restart the 6s hold | line grows into the capsule |
| Toast while the card is open | push at the tail, raise `badge` | card stays |
| Same app, title, and body within 5s | dropped | unchanged |
| Hold elapsed, not pinned, not suspended | head removed, next head armed | capsule tucks if the pointer is gone and the queue is empty |
| Body click on a capsule that shows a toast | `pin` | opens the card; the hold no longer expires it |
| Card folds, or card idles out | `dismiss` the head | capsule |
| Poll no longer lists an id | `retain_ids` drops it, unless `local` | next head or media |
| Exclusive fullscreen | `suspended` | hold does not run; arrivals stay queued |

`arm_notice` sleeps `NOTICE_HOLD_MS` (6s) and then calls `finish_notice`.
That removes the id only if it is still the head and not pinned. A newer
toast inserted at 0 makes the woken timer a no-op, because `head_id` no
longer matches, and `push_notice` has already armed a fresh timer for the
new head. If a next head exists it is armed immediately. If the queue is
empty and the pointer is not on the capsule, the island tucks.

The first poll is the Action Center backlog. `absorb_toasts` records those
ids in `seen_toasts` and returns without showing them, unless the queue
already has a head or the dock is exclusive-hidden. Later polls only surface
ids that were not in `seen_toasts`. Ids the listener dropped are removed from
both the queue and the seen set.

`turn_page` returns immediately while a head exists, and `card_body` paints
`notice_page` instead of the sliding pages. The chevrons are not on that page.

## Pages

`Tab` is `Media` or `Perf`. `step_tab` swaps them. There is no timer, launcher,
or clipboard page.

A horizontal wheel, or a vertical wheel with Alt, on anything but the line
calls `turn_page`. So do the two chevrons in `expanded_body`. A toast head
blocks the swap. `page_slide` animates from 0 (media) to 1 (performance) over
`PAGE_SLIDE_MS` (180ms), stepped every 16ms by `advance_page`.

A vertical wheel without Alt is volume, and only while
`wheel_applies` is true: the capsule is up and an endpoint exists. An open
card swallows it. See Volume below.

## Volume

`wheel_applies` is the gate. `accumulate_wheel` folds the delta into
`wheel_pending`. Touchpad pixels accumulate until `PIXEL_STEP` (40px), which
is one `WHEEL_STEP` (2%). A step that would not change the endpoint (already
0% or 100%) sends nothing. Rolling up from mute sends `SetLevel`, and the STA
clears mute when the scalar comes up from zero. `apply_volume` sends the
command; `flash_volume` holds the overlay for `OVERLAY_HOLD` (1500ms) after
the last accepted step. The 32ms loop clears `overlay_until` and repaints
when that elapses. `VOLUME_HOLD_MS` (800ms) in `island` is not this timer.

## Performance

`perf::Sampler` keeps one `sysinfo::System` and one `Networks` for the process.
Each tick calls `refresh_cpu_usage` and `refresh_memory` only, then
`networks.refresh(true)`. `received` / `transmitted` are the bytes since that
last refresh, divided by the elapsed milliseconds (at least 1). Loopback
names (`lo`, `lo0`, anything starting with `loopback`) are left out.

`perf_page` paints three meters: CPU, memory, network. Network draws download
as the area and upload as a second stroke, both scaled by `network_ceiling`.
The title row shows `clock_label`. GPU, disk, temperature, and the process
list are not sampled.

## Fullscreen latch

`HideLatch` hides for exclusive fullscreen only
(`QUNS_RUNNING_D3D_FULL_SCREEN`). Borderless fullscreen (browser F11, video
players) stays visible. The fallback that treats a monitor-sized window as
fullscreen runs only when that query fails, and it cannot tell exclusive from
borderless, so it hides.

A hide waits `FULLSCREEN_DEBOUNCE_MS` (300ms) so a foreground switch does not
flicker the dock. Showing again is immediate: any sample with `hide == false`
clears `pending_since` and, if the dock was hidden, reports a change.
`USER_HIDDEN` blocks the show when the user hid the dock from the tray.

On a real change the tray calls `ShowWindow` (`SW_SHOWNA` or `SW_HIDE`) and
posts `ExclusiveHide` or `ExclusiveShow`. The view's `hold_for_exclusive`
sets `suspended` so the hold does not run. `release_exclusive` clears it,
and if a head is waiting and the island is a line, grows the capsule and
arms that head.

## Morph

`frame_shape` picks the duration: `TUCK_MS` (280ms) when either end is `Line`,
otherwise `MORPH_MS` (520ms). `blend` lerps `resting(from)` toward
`resting(to)`. `detail` is the card-content opacity. A line/capsule blend
keeps it at 0, because that exchange never opens the card.

`resting` is the closed pill for line and capsule, and the open card at
progress 1.

## Drag

A horizontal drag stores the cursor and the window origin at mouse-down. Each
move recomputes the left edge from those two anchors (`remember_stage`).
Summing deltas would drift when a move is dropped. `SWP_NOZORDER` keeps the
drag out of the z-order; the tray thread owns topmost.

A seek drag is separate. `SeekGesture` updates a local fraction and does not
call SMTC until mouse-up, which sends exactly one `media::seek`. Arrow keys
on an open, seekable card nudge 5 seconds through the same call. If the
session refuses, `SEEK_REFUSED` sticks and `face` reports `seekable: false`,
so the bar paints read-only. The 1s snapshot is ignored for the whole drag.

## Z-order

`EVENT_SYSTEM_FOREGROUND` is the fast path. A 2s `SetTimer` on the tray thread
covers a change the hook misses. `needs_topmost_raise` is true only when
`WS_EX_TOPMOST` is missing or a visible window sits above the dock. Calling
`SetWindowPos(HWND_TOPMOST)` while already on top reorders the band and
flickers. Flags are `SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE`. The dock never
takes focus, and it is never bounced through `HWND_NOTOPMOST`.

## Paint

`Render::render` builds a `Face` and calls `paint_motion`. `face` is a
snapshot: shape, tab, the notice head (suppressed while exclusive), the
seek-adjusted progress, `seekable` after `seek_refused`, and the perf history.
The render path does not re-borrow the view.

`glass` is the lens backdrop: the newest live frame while the capture is
`Running`, otherwise the latest wallpaper crop. Both arrive as the same
`GlassBackdrop` (`image`, `flat`, `luma`, `crop`, `shape`, `generation`), so the
lens never branches on the source. A warp is only painted under the shape it
was baked for; any other shape paints `flat`, the untouched crop, so a morph
shows clear glass instead of the previous shape's stretched edge bands. A warp
that matches the shell again fades in over that plain crop once.

`paint_motion` builds the listeners, then `ui::chrome::paint`:

1. Capsule title: toast marquee, else the media line, else the perf capsule line.
2. Line and capsule paint the compact row. A card calls `card_body`.
3. A notice head paints `notice_page` (app, title, body, and the badge line).
   No chevrons, no slide.
4. Otherwise `expanded_body` places the media page and `perf_page` side by side
   and translates by `page_slide * CARD_WIDTH`. Media fades as the slide goes
   to 1. The chevrons sit above both pages.

`ui::media_page` is the 96px cover, the seek column, then the session mark and
the mode marks when the session offers them. The volume overlay is a sibling
of the pill, visible only while `overlay_until` is in the future.
