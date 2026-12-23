# Debug and test hooks

SkywardRecomp reads a set of `LARECOMP_*` environment variables. They are for development and testing, not for players:
scripted test runs, screenshots, logging, and A/B switches for renderer and timing code. Most are read once, at
startup or at first use, so set them before launching. Hooks that take a frame number act at that presented frame
(the count starts at 0 when the app starts and goes on across in-game reboots).

This page follows the current development branch (`beta_<n>`), so a few hooks may be missing from older releases. It lists the hooks a contributor is likely to need. It is not complete: the full list is in the code
(`grep -rn 'getenv("LARECOMP_\|ENV("LARECOMP_' runtime/`), and the comment next to each read explains it.

Unless a row says otherwise, "1" means any value turns the hook on, and "0 / 1" means the value is read as a number
(0 off, anything else on). Paths are relative to the working directory. Test output goes to `build/`.

A typical test run, from a source checkout with the extracted game files in `extracted/`:

```sh
LARECOMP_NO_AUDIO=1 LARECOMP_NO_MOVIE_AUDIO=1 LARECOMP_SAVE_DIR=build/testsave \
LARECOMP_INPUT="400:A:6,520:A:6,900:ZL:8,900:ZR:8,1300:A:6,1600:A:6,1900:A:6,2200:A:6" tools/shot.sh 3200
```

Put a copy of a save in `build/testsave/save_0/` first (`savedata0.bin`), so the run never touches real saves.
`tools/shot.sh <frame> [max seconds]` runs `./build/skywardrecomp extracted` with your `LARECOMP_*` variables, saves the
window at that frame to `build/window.png` and exits.

## Running and test runs

| Variable | Values | What it does |
|---|---|---|
| `LARECOMP_NO_LAUNCHER` | 1 / 0 | Skip the start screen and boot straight into the game. Where the start screen would come up later, the app exits instead. |
| `LARECOMP_FORCE_LAUNCHER` | 1 | Show the start screen even when `LARECOMP_INPUT` is set (which normally skips it). |
| `LARECOMP_LAUNCHER_AUTOPLAY` | 1, `once` | Press PLAY on the start screen at once. `once`: only the first time, so a "Title screen" reboot stays on the start screen. |
| `LARECOMP_LAUNCHER_PLAY_AT` | seconds | Press PLAY on the start screen that many seconds in. |
| `LARECOMP_NO_UPDATE_CHECK` | 1 | Skip the update check on the start screen. |
| `HOS_RENHDRUM` | 0 | Turn RenHDrum (HD Rumble) off for this run: the SDL rumble is used (docs/rumble.md). |
| `LARECOMP_PKEXEC` | program | Linux, the controller's one-time authorization (docs/linux.md): the program run instead of `pkexec`. A test stand-in. |
| `LARECOMP_UDEV_DIR` | folder | The same: where the udev rule is written instead of `/etc/udev/rules.d`. |
| `LARECOMP_NO_UPDATE_INSTALL` | 1 | No in-launcher update download and no update notification (the update pill only re-checks; updates never open a browser). |
| `LARECOMP_NO_UPDATE_NOTIFY` | 1 | No update-available banner on the start screen (the update pill and checklist still show it). |
| `LARECOMP_INPUT` | script (see below) | Scripted controller input for player 1. Also skips the start screen and blocks your own input. |
| `LARECOMP_NO_USER_INPUT` | 0 / 1 | Ignore keyboard, mouse and controllers. On by default when a scripted input hook is set; `0` lets your input through during a scripted run. |
| `LARECOMP_HOST_INPUT` | script (see below) | Scripted host input that goes through the bindings and menus like a player's: keys, controller buttons, typing, mouse, window resize, screenshots. |
| `LARECOMP_BIND_TEST` | `frame:pad\|key:<input>:<host>,...` | Start a rebind capture of `<input>` (a `bind_*` name such as `a`, `zl`) at that frame and press `<host>` 90 frames later (`esc` cancels, `wait` times out). `frame:reset:pad\|key` resets to defaults. |
| `LARECOMP_KBD_AUTO` | text | Answer the game's keyboard dialog (name entry) with this text at once. |
| `LARECOMP_PAD_TYPE` | `xbox`, `playstation` (or `ps`), other = Nintendo | Pretend the controller is of this family (button labels and confirm/back layout). |
| `LARECOMP_SAVE_DIR` | folder | Use this folder for save slots (`save_0/savedata0.bin` ...) instead of the normal save folder. Test runs should always set it to a scratch copy. |
| `LARECOMP_SETTINGS` | file path | Use this settings file instead of `skywardrecomp.ini`, so test runs never change the player's settings. |
| `LARECOMP_DATA_ROOT` | folder | Use this folder as the data folder (game files copy, settings, saves, caches). |
| `LARECOMP_NO_AUDIO` | 1 / 0 | No audio output at all (game and menu sounds). `0` keeps sound. |
| `LARECOMP_NO_MOVIE_AUDIO` | 1 | Play movies without their audio track. |
| `LARECOMP_WINDOW` | `WxH` | Window size in points (default: the remembered size, else 1280x720). Also stops fullscreen. |
| `LARECOMP_HIDDEN` | 1 | Never show the window: renders off screen without taking focus. The game also keeps running when unfocused. |
| `LARECOMP_SCALE` | number | Force the render height in units of 1080 lines (`0.5` = 540 lines, `1` = 1080, `2` = 2160). Overrides the resolution setting. |
| `LARECOMP_WINDOW_SHOT` | frame | Save the final window image (game and menus) at that frame. |
| `LARECOMP_SHOT_PATH` | file path | Where `LARECOMP_WINDOW_SHOT` (and the start screen shot) is saved. Default `build/window.png`. |
| `LARECOMP_EXIT_AFTER_SHOT` | 1 | Exit right after the `LARECOMP_WINDOW_SHOT` image is saved. |
| `LARECOMP_SHOT_AT` | `frame,frame,...` (ascending) | Save the game image at each frame to `build/frames/frame_N.png`. |
| `LARECOMP_SCREENSHOT_EVERY` | frames | Save the game image every N frames to `build/frame_N.png`. |
| `LARECOMP_REBOOT_AT` | `frame:vanilla\|title,...` | At that frame, reboot the game in place, or go back to the start screen. |

### LARECOMP_INPUT format

A comma-separated list of `frame:BUTTON:length` entries. The button is held from `frame` for `length` frames (default
10 when the length is left out). Entries may overlap to hold several buttons at once.

- Buttons: `A B X Y L R ZL ZR PLUS MINUS LSTICK RSTICK` and the D-pad `LEFT UP RIGHT DOWN`.
- Left stick: `STICK_UP`, `STICK_DOWN`, `STICK_LEFT`, `STICK_RIGHT`, or `STICK_<degrees>` for any angle (`STICK_0` is
  right, `STICK_90` up, `STICK_45` up-right).
- Right stick: `RSTICK_UP`, `RSTICK_DOWN`, `RSTICK_LEFT`, `RSTICK_RIGHT`.

The sequence the test scripts use to get from boot into the first save slot:

```
LARECOMP_INPUT="400:A:6,520:A:6,900:ZL:8,900:ZR:8,1300:A:6,1600:A:6,1900:A:6,2200:A:6"
```

Then walk left for a second and swing the sword:

```
LARECOMP_INPUT="400:A:6,520:A:6,900:ZL:8,900:ZR:8,1300:A:6,1600:A:6,1900:A:6,2200:A:6,3000:STICK_LEFT:60,3070:B:6"
```

### LARECOMP_HOST_INPUT format

Comma-separated entries, each starting with a frame:

- `frame:key:<SDL key name>:frames`, `frame:pad:<button>:frames`: hold a key or controller button (names as in the
  `bind_*` lines of `skywardrecomp.ini`, e.g. `Z`, `Keypad 0`, `south`, `ltrigger`).
- `frame:lstick:<x>/<y>:frames`: hold the left stick at raw SDL units.
- `frame:sdlkey:<key>:frames`, `frame:sdlpad:<button>:frames`, `frame:sdlaxis:<axis>=<value>:frames`: send real SDL
  events, which reach menus and the on-screen keyboard first.
- `frame:type:<text>`: type text as key events (`{Escape}` presses that key). No `,` or `:` in the text.
- `frame:mouse:<dx>/<dy>`, `frame:mouse:click`: move or click the mouse.
- `frame:shot:<name>`: save the window to `build/<name>.png`.
- `frame:resize:<W>x<H>`: resize the window.

## Gameplay features and menus

| Variable | Values | What it does |
|---|---|---|
| `LARECOMP_PROMPTS` | `xbox`, `playstation`, `nintendo`, other = auto | Force the button icon style. |
| `LARECOMP_MENU_AT` | frame | Open the overlay menu at that frame. |
| `LARECOMP_MENU_TAB` | tab number | The tab the overlay menu opens on (0 Video, 1 Audio, 2 Cheats, 6 General, 8 Controls, 9 Quit, 10 Saves, 11 Mods, 16 Randomizer). |
| `LARECOMP_RESHADE` | preset file | Select that ReShade preset (a `.ini` name in `reshade/presets/`) at the first presented frame, as the Visuals page would, so scripted runs can test post-processing. It also becomes the saved choice, overriding whatever the player had. Ray-traced presets and the depth they need: [reshade-raytracing.md](reshade-raytracing.md). |
| `LARECOMP_RESHADE_PRE_UI` | `0` | Grade the presented picture (the game image with its HUD and menus) instead of grading the game image before its UI. |
| `LARECOMP_RESHADE_GAME_PALETTE` | `0` | Stop reading the game's palette for ReShade's `skyward_palette` sources (effects then use their own distances). |
| `LARECOMP_FONT` | font file | Use this file for the system fonts the game asks for (.ttf, .otf, .ttc, .bfttf). |

## Logging and diagnostics

All of these write to the log (`skywardrecomp.log` in the data folder, or the run's redirected output).

**Crashes.** A running app keeps a journal, `<data folder>/crash/run-<pid>.txt`: version, log file, the stage and the RAM
cheats as they change (H hearts, R rupees, S stamina, L Loftwing charges, W Charged Skyward Strike, M Moonjump), and a
`step` before calls into other people's code that may not return. A crash adds the signal or exception, its addresses and
the game function (`at f_700026f958+373e`: the same for every player). An ordinary exit removes the file; the next start
logs what a run that ended otherwise left (`[crash] the last run did not end normally: ...`) and keeps it as
`crash/last-crash.txt`. The crash dialog is shown by a second process of the app (`--crash-helper`, about 50 MB), so the
crashed one ends at once; it can start the app again, also without file mods, cheats and DLSS. Code:
`runtime/crash_detect.c` (the crash path), `builder/crates/runtime/src/crash_watch.rs` (journal, helper),
`runtime/crash_class.c` (what kind of crash it is).

| Variable | Values | What it does |
|---|---|---|
| `LARECOMP_FPS_INTERVAL` | seconds | How often the fps line is logged (default 2). |
| `LARECOMP_LOG_HITCH_MS` | ms | Log every gap between presents longer than this. |
| `LARECOMP_SLOW_FRAME_MS` | ms | Log a `[slow]` line for frames slower than this, with what the renderer did (default 50, 0 off). |
| `LARECOMP_SLOW_FRAME_LOADS` | 1 | With `LARECOMP_SLOW_FRAME_MS`: also give the frames of a load (not in play, or within 2 s of a level change) their `[slow] ... (load)` line, with what the renderer did. They share the 20 lines a minute; without it they are only counted. |
| `LARECOMP_CRASH_HELPER` | 0 / 1 | Start the crash helper or not. Default: only when the app writes a log file (not from a terminal). |
| `LARECOMP_CRASH_HELPER_ANSWER` | `close`, `restart`, `safe` | (Test) No dialog: its text goes to `<journal>.shown` and that button is pressed. |
| `LARECOMP_CORE_DUMP` | 1 | Linux: leave a core dump although the helper reports the crash (writing one takes half a minute). |
| `LARECOMP_SAFE_START` | 1 | Start without file mods, cheats and DLSS (what the crash dialog's "Restart without mods and cheats" sets). |
| `LARECOMP_WARP_LIST` | file | The stage audit (1.0.1): once a save is loaded, go to each `STAGE room layer entrance [night]` line of the file with the game's own `triggerEntrance` and walk around there. Logs `[warp]` lines. |
| `LARECOMP_WARP_STEP` | frames | How long to stay in each place (default 600). |
| `LARECOMP_HANG_DUMP` | seconds | Write a `[hang]` dump when the game or renderer is stuck this long (default 30, 0 off). |
| `LARECOMP_LOG_FILES` | 1 | Log each game file read. |
| `LARECOMP_LOG_INTERVAL` | 1 | Log each change of the game's present interval (its 60 / 30 fps mode). |
| `LARECOMP_LOG_DYNRES` | 1 | Log every dynamic resolution decision, not only the steps. |
| `LARECOMP_FNPROF` | `from:to` (frames) | Sample which game functions run between those frames, to `build/fnprof.txt`. `0:<to>` starts at process start. |
| `LARECOMP_DEBUG_FRAME` | frame | Dump that frame's render passes to `build/pass_NNN.png` and log its draws (F9 does the same for the next frame). |
| `LARECOMP_NO_MODS` | 1 | Ignore the RomFS mods in `<data folder>/mods/` (each `mods/<mod>/romfs/...` or Atmosphere's `mods/<mod>/atmosphere/contents/01002DA013484000/romfs/...` replaces the game's files; mods in name order, the first with a file wins; the log lists them as `[fs] mod:`). |
| `LARECOMP_RENDERDOC` | `1` or a path to `renderdoc.dll` | (Windows, Vulkan) Load RenderDoc before the Vulkan instance; F9 then also writes a capture of the next frame to `build/rdoc/skywardrecomp_*.rdc` (open it in RenderDoc). Starting the game from RenderDoc's Launch Application works too. |
| `LARECOMP_DEBUG_FRAMES` | count | With `LARECOMP_DEBUG_FRAME` (Vulkan): dump that many frames in a row. |
| `LARECOMP_LOG_FSHASH` | 1 | In the debug frame: log each fragment shader's hash (for `LARECOMP_SKIP_FSHASH`). |
| `LARECOMP_SKIP_FSHASH` | `hash,hash,...` (hex) | Drop draws that use these fragment shaders, to find which draw makes what. |
| `LARECOMP_DUMP_SHADERS` | 1 | Write each program's game shader code to `build/shaders/` (Metal). |
| `LARECOMP_SAVE_MSL` | 1 | Write translated shaders to `build/msl/` (Metal) or `build/glsl/` (Vulkan), with the source pc as comments. |
| `LARECOMP_SHF_LOG` | 1 | Print a `[shf]` line to stderr for each shader the translator rejects at a funnel shift (SHF) with bits 47-49 set: `stage` (STAGE_* in `shader.h`), `pc`, `bits47-49` (that 3-bit value, bit 47 lowest) and the raw instruction `word`. The translator stops at the first reject, so one line per shader. Data only: the translation is unchanged. |
| `LARECOMP_BINDLESS_LOG` | 1 | Print a `[bindless]` line to stderr for the first 24 TEX.B (bindless texture) instructions the translator meets: `stage`, `pc`, the TEX.B `word`, and the words just before it as `word@byteoffset` (what wrote the handle register). Data only. `tools/perf_sweep.py run` passes it through, so a room sweep collects samples without playing. |
| `LARECOMP_HLE_SKIP` | text | Turn off the host replacement of game functions whose name contains this text. |

## Rendering (shared)

These work on both Metal and Vulkan unless noted.

| Variable | Values | What it does |
|---|---|---|
| `LARECOMP_RENDER_THREAD` | 0 | Translate and submit the game's command lists on the game's GPU thread instead of a separate render thread. |
| `LARECOMP_GPU_OVERLAP` | 0 / 1 | Let the CPU run a frame ahead of the GPU (on by default where supported). |
| `LARECOMP_OVERLAP_WATCH` | 0 | Turn off the page-write tracking that GPU overlap uses to catch the game rewriting memory the GPU still reads. |
| `LARECOMP_CHUNK_PASSES` | number | Submit a command buffer every N render passes (default 8; 0 = one per frame). |
| `LARECOMP_SYNC_SHADERS` | 1 | Compile shaders on first use and wait for them, instead of in the background (repeatable tests). |
| `LARECOMP_SHADER_PREP` | 0 / 1 | Run the shader preparation at boot. |
| `LARECOMP_INTEGRATED` | 0 / 1 | Treat the GPU as dedicated (0) or integrated (1) when picking default video settings. |
| `LARECOMP_DYN_TEST` | number | Pin Dynamic resolution at this render height (units of 1080 lines). |
| `LARECOMP_NO_SCALE` | 1 | Keep all render targets at the game's own size (no resolution scaling). |
| `LARECOMP_AO_SCALE` | 1 to 4 | Draw the game's ambient occlusion at this many times the Switch's size, whatever the setting and render scale. |
| `LARECOMP_AO_SCALED` | 1 | Scale the ambient occlusion with the frame, as before issue #356 (shows the old haze and dither). |
| `LARECOMP_SHADOW_SCALE` | 1 to 4 | Draw the game's shadow map at this many times the Switch's size, whatever the setting. |
| `LARECOMP_AO_NO_GRID` | 1 | Leave the ambient occlusion shaders on the game's own pixel grid when the AO is larger than the Switch's. |
| `LARECOMP_NO_FRAME_CLEAR` | 1 (Vulkan: 0 / 1) | Don't clear scene render targets at their first use each frame. On Vulkan the default is no clears on integrated GPUs. |
| `LARECOMP_TEX_FULLHASH` | 1 | Hash every texture in full each time instead of the faster partial checks. |
| `LARECOMP_NO_WIDESCREEN` | 1 | Turn the widescreen view off (16:9 framing everywhere). |
| `LARECOMP_WIDE_TEST` | ratio | Pretend the window has this shape, relative to 16:9 (e.g. `1.3125` for 21:9). |

## Metal

| Variable | Values | What it does |
|---|---|---|
| `LARECOMP_METAL_ARCHIVE` | 0 / 1 | Use a Metal binary archive for pipelines (off by default; off removes the archive). |
| `LARECOMP_SHADER_SALT` | text | Tag shader sources so Metal's disk cache misses, to measure cold compiles. |
| `LARECOMP_DISPLAY_SYNC` | 0 | Turn the layer's display sync off. |
| `LARECOMP_PRESENT_DEADLINE` | 0 | Present without the one-frame deadline. |
| `LARECOMP_MTL_COUNTER` | `cpu` | Give the game's GPU timing counters the host clock only. |
| `LARECOMP_SYNC_SUBMIT` | 1 | Wait for the GPU after each command list submit (old behaviour). |
| `LARECOMP_ASYNC_SHOTS` | `from,every,count` | Save game frames without stalling, to `build/aframes/`. |
| `LARECOMP_MTL_STATE_CACHE` | 0 | Every draw sends all of its state to the encoder, as before `runtime/nvn/mtl_state.h` (A/B test: picture and CPU time). The `[metal]` stats line counts the calls (`encoder sent / kept`) and new upload rings (`new rings`: 0 once the game runs). |

## Vulkan

The per-GPU default switches are explained, with the GPUs they were tested on, in
[vulkan-gpu-defaults.md](vulkan-gpu-defaults.md). The log names each choice near the start (`[vk] ...` lines).

| Variable | Values | What it does |
|---|---|---|
| `LARECOMP_GPU` | index | Use this GPU (the index from the `[vk] gpu N:` log lines) instead of the first discrete one. |
| `LARECOMP_VK_VALIDATION` | 1 | Turn the Khronos validation layer on (it must be installed) and log its warnings and errors (first 500). |
| `LARECOMP_VK_VALIDATION_STOP` | 1 | As `LARECOMP_VK_VALIDATION`, and exit at the first validation error. |
| `LARECOMP_VK_PRESENT` | `mailbox`, `fifo`, `immediate`, `fifo-latest` | Present mode (default mailbox; where the driver lists no mailbox, FIFO_LATEST_READY above the refresh rate, which is tear-free, else `immediate`; `fifo` with frame generation). |
| `LARECOMP_VK_PLACEHOLDER_COLOR` | 0 / 1 | Add a placeholder colour attachment to depth-only passes. Default on for Intel. |
| `LARECOMP_VK_HEAP_DMABUF` | 0 / 1 | Guest heap as driver memory (Linux). Default on for RADV and PanVK. |
| `LARECOMP_VK_NO_GMEM` | 1 | Don't bind the guest heap to shaders as storage buffers. |
| `LARECOMP_VK_GMEM_LAZY` | 0 / 1 | Import the heap to the GPU in chunks on demand. Default on where one import can't hold it. |
| `LARECOMP_VK_RECORDER` | 0 / 1 | Record Vulkan commands on a separate thread. Default on, except on Mali. |
| `LARECOMP_VK_DYN_VERTEX` | 0 | Keep the vertex layout in each pipeline instead of dynamic vertex input. |
| `LARECOMP_VK_NO_SPIRV_CACHE` | 1 | Don't use the SPIR-V disk cache. |
| `LARECOMP_VK_D24` | 0 | Use D32S8 instead of D24S8 depth. |
| `LARECOMP_VK_LEAN_USAGE` | 0 / 1 | Fewer image usage flags. Default on for integrated GPUs. |
| `LARECOMP_VK_SMAA_STENCIL` | 0 / 1 | Stencil-masked SMAA. Default on for integrated GPUs. |
| `LARECOMP_VK_RING_SYSMEM` | 1 | Put the upload ring in system memory (tests a GPU without resizable BAR). |
| `LARECOMP_VK_GPU_TIMER` | 0 | No GPU timer. Dynamic resolution then goes by frame times. |
| `LARECOMP_VK_COUNTER` | `cpu`, `frozen`, `legacy` | How the game's GPU timing counters are filled. |
| `LARECOMP_VK_PROF` | 1 | Log time per present stage. |
| `LARECOMP_GPUPROF_AT` | `frame,frame,...` | Log a GPU pass profile of those frames. |
| `LARECOMP_GPUPROF_RANGE` | `first,count` | The same GPU marks on `count` consecutive frames from `first`, pooled into one table: frame total p50/p95, then per pass p50/p95/max and how many frames it appeared in, worst first. Use this, not `_AT`: one frame's rows move several-fold between runs (0.80 -> 5.39 ms total on the same frame), so a single frame cannot carry a performance claim. Pairs with `fps = unlocked` in the settings file (the test harness otherwise pins 60) and with a played scene rather than a menu. Add `LARECOMP_GPUPROF_SUBMITS=1` when the claim is about one pass: it gives each submission its own closing mark, so the wait for it (fence, queue) is a row of its own instead of being absorbed by the last pass of the chunk (without it a 64x64 pass read 0.908 ms p50; with it no pass passed 0.145 ms and the waits row carried p95 1.179 ms). Those marks are timestamps at ALL_COMMANDS and cost ~0.13 ms a frame, so quote absolute totals from a run without them. |
| `LARECOMP_LOG_SKIPS` | 0 / 1 | Log skipped draws and dispatches and why. |
| `LARECOMP_VK_DEVLOST_TRACE` | 0 / 1 | Log the steps before a device lost. |
| `LARECOMP_VK_JITTER` | 0 / 1 | Jitter the scene camera by a sub-pixel each frame (`runtime/nvn/temporal.h`), when the game renders below the output size. For a temporal upscaler that accumulates frames; none reads it yet, so alone it shimmers. The Y sign follows the window origin (`temporal_jitter_camera`): `builder/crates/repotests/tests/ctests.rs` checks the math, the game does not. |
| `LARECOMP_VK_MOTION` | 0 / 1 | Motion vectors: the last world draw's camera and depth, reprojected into post image 5 (`motion_run`, `runtime/nvn/vulkan/exec.c`). The temporal FSR engine reads image 5 when the FSR row is selected. Logs `[motion]` lines on each change: `reset: <reason>`, or `running`. The Y sign and the reset rules are not checked in game. |
| `LARECOMP_VK_FSR` | 0 / 1 | Optional AMD FSR 3.1 / 4 temporal upscaler (`=0` hides the Video tab row). The DLLs are found in `LARECOMP_VK_FSR_DIR`, then beside the exe, then in the data folder's `fsr/` (Linux's **Install FSR 4** puts the native library there; Windows players download AMD's DLLs themselves). Logs `[temporal]` lines with the chosen engine or the reason it cannot run. |
| `LARECOMP_FSR_INSTALL` | 1 | x86-64 start screen: install FSR at the first frame (Windows: AMD's DLLs; Linux: the native FSR 4), as if the **Install** row had been pressed (only while the library is the missing piece). Logs `[launcher] fsr:` lines. |
| `LARECOMP_DLSS_INSTALL` | 1 | Start screen (x86-64 Windows and Linux): download NVIDIA's DLSS files at the first frame, as if **Install DLSS / DLAA** had been pressed, on any GPU (tests the download and the checksums). |
| `LARECOMP_FSR_LOCAL_DIR` | folder | With the install above (or the row): take `SkywardRecomp-fsr4-linux-x86_64.so` and `SHA256SUMS` from this folder instead of the release, so the checks and the install run without the network. |
| `LARECOMP_VK_DLSS` | 0 / 1 | Optional NVIDIA DLSS / DLAA temporal upscaler (`=0` turns it off and skips NVIDIA's NGX entirely; `=1` starts NGX even when DLSS is not the chosen upscaler, which otherwise starts it only for DLSS / DLAA / auto and applies a new choice at the next start). If an NGX call never returns (the game died inside NVIDIA's code), the next start leaves a note `dlss_ngx.crashed` in the data folder and keeps NGX off until the NVIDIA driver changes; `=1` tries it anyway, and a run that gets through clears the note. The runtime (`nvngx_dlss.dll`) is downloaded by the player and found in `LARECOMP_VK_DLSS_DIR`, then beside the exe (and its `ngx/` folder), then in the data folder. NVIDIA's NGX core (`_nvngx.dll`) comes from the driver (System32, its registered folder, or the DriverStore package that holds it) and is added to the DLL search path before NGX starts. Logs `[temporal] dlss` lines naming each folder searched and the reason DLSS cannot run. |
| `LARECOMP_WRITE_TRACKING` | 0 | Linux: turn off write tracking of guest memory. |

## Frame pacing and performance

| Variable | Values | What it does |
|---|---|---|
| `LARECOMP_PACE` | 0 | Turn the frame pacer off (it holds the game's 30 fps mode when frames don't fit 60). |
| `LARECOMP_SIM_SLOW_FRAME_MS` | ms | Sleep this long every frame after frame 2600, to simulate a slow machine. |
| `LARECOMP_SLOW_FRAME_UNTIL` | frame | With `LARECOMP_SIM_SLOW_FRAME_MS`: stop at that frame (recovery tests). |
| `LARECOMP_SPIKE_MS` | ms | Stall the presenting thread this long every N frames. |
| `LARECOMP_SPIKE_EVERY` | frames | How often `LARECOMP_SPIKE_MS` stalls (default 60). |
| `LARECOMP_SPIKE_FROM` | frame | First frame for spikes (default 2700). |
| `LARECOMP_TICK_SCALE` | number | Scale the game's clock (default 1). |
| `LARECOMP_INTERP` | `on`, `off` (or `0`), `measure` | Override the frame generation setting. `measure` logs and matches without extra images. |
| `LARECOMP_INTERP_HZ` | Hz | Use this display refresh rate for frame generation instead of the one reported. |
| `LARECOMP_PCORE` | 0 | Linux / Windows: no pinning to performance cores. |
| `LARECOMP_THREAD_QOS` | 0 | macOS: don't raise game threads' QoS class. |

To compare two builds, copy `build/` (exe plus game library) to `build_a/` and `build_b/` and run
`skytools perf-sweep ab build_a/skywardrecomp.exe build_b/skywardrecomp.exe [rooms] [rounds]`. It runs one
warm-up of each (thrown away), then A,B,A,B on the first rooms of `build/sweep_targets.json` with a fresh save each run,
and `build/sweep/ab.txt` gets the median of the per-run minimum fps per room. A room that was still compiling shaders
in a run is left out of that run. Run a build against a copy of itself first: that spread is the noise floor, and a
change smaller than it is not a result.

## Game-code build

The game code library is built from the player's own extracted game files (`make gen` and `make` in a source checkout,
the start screen's setup otherwise).

| Variable | Values | What it does |
|---|---|---|
| `LARECOMP_GAME_LIB` | file path | Load the game code library from this path first. |
| `LARECOMP_GEN` | file path | Code generator to use instead of the bundled `skywardgen`. |
| `LARECOMP_CC` | file path | Compiler to use instead of the bundled zig. |

## Tool scripts

Read by scripts in `tools/`, not by the app.

| Variable | Values | What it does |
|---|---|---|
| `LARECOMP_MIN_FREE_GB` | GB | `tools/game_slot.sh`: free memory to wait for before a test copy starts (default 10). |

## Frame generation and the two censuses

These came with the frame-generation work. `LARECOMP_INTERP` (`on` / `off` / `measure`) and
`LARECOMP_INTERP_HZ` are in the table above; the rest:

| Variable | Values | What it does |
|---|---|---|
| `LARECOMP_INTERP_FAIL` | `1` | Test hook: every frame-generator record fails, so the fallback can be exercised on a real run. One line in the log, then the real frame is presented. |
| `LARECOMP_HUD_CENSUS` | `1` | Diagnostic: logs every draw after the last world draw for 60 frames, then prints `[hud] verdict: SEPARABLE` or `NOT-SEPARABLE`. Off by default and no rendering change while off. |
| `LARECOMP_HUD_CENSUS_SHOT` | frame number | With the census on, also writes `build/hud_pre.png`: the picture copied at the classified boundary, so it can be compared with a normal `LARECOMP_WINDOW_SHOT`. |
| `LARECOMP_LOG_HUD` | frame number | Diagnostic for the "HUD at screen edges" setting: logs every boxed UI draw of that frame as `[hud] play pane x ... -> box ...` (`menu` when the frame is a menu screen). Only while the setting is on and the window is wider than 16:9. |
| `LARECOMP_ACTOR_CENSUS` | `1` | Diagnostic: logs which world-draw families carry a per-object (non-camera) matrix block, then prints `[actor] verdict: FEASIBLE` or `CAMERA-ONLY`. Decides whether per-object motion vectors are possible at all. |

Narrow one-off probes (memory dumps and watches at fixed addresses, single-shader skips, per-feature tuning, menu
screenshot helpers and extra trace switches) are left out here. They are documented in the comment where each one is
read.
