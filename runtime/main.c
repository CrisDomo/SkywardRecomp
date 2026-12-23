// SkywardRecomp entry: load modules, set up the kernel, run nn::init::Start on the main thread.
#include <SDL3/SDL.h>
#ifdef __ANDROID__
#include <SDL3/SDL_main.h>  // SDLActivity resolves SDL_main from libmain.so
#endif
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <errno.h>
#include <string.h>
#include <unistd.h>

#include "crash_detect.h"
#include "crash_helper.h"
#include "game_addresses.h"
#include "game_find.h"
#include "gamelib.h"
#include "paths.h"
#include "reshade_import.h"
#include "settings.h"
#include "hle.h"
#include "kernel.h"
#include "save_backup.h"
#include "upscaler_cache.h"

const char *g_romfs_dir;

// rtld normally passes these to nn::init::Start: run every module's init/fini arrays.
static void run_array(Cpu *c, uint64_t arr, uint64_t size) {
    for (uint64_t i = 0; i < size / 8; i++) {
        uint64_t fn = ((uint64_t *)arr)[i];
        if (fn) guest_call(c, fn);
    }
}

// nn::init::Start calls x2 right after nnosInitialize and x3 after nninitStartup, just before
// nnMain: SDK constructors run early, the game's run once nninitStartup has set up its heap.
// rtld runs a module's DT_INIT, which registers it (and its TLS template) with musl via
// __nnmusl_init_dso and then runs its init_array; fall back to the array if there is no DT_INIT.
static void module_init(Cpu *c, Module *m) {
    LOG("init %s (DT_INIT %llx, %llu init_array entries)\n", m->name, m->init, m->init_array_sz / 8);
    if (m->init) guest_call(c, m->init);
    else run_array(c, m->init_array, m->init_array_sz);
}

static void rtld_init_sdk(Cpu *c) { module_init(c, &g_modules[1]); }
static void rtld_init_main(Cpu *c) { module_init(c, &g_modules[0]); }

// Claim the guest address range before anything else can map there. The host allocator places
// regions at random addresses in the same window; on a collision, re-exec for a fresh layout.
// LARECOMP_REEXEC_FORCE=1 (test): the first process skips the reservation once and starts again, as when the range is
// taken (the new process has LARECOMP_REEXEC set and reserves normally).
#define REEXEC_FORCED "forced by LARECOMP_REEXEC_FORCE"
__attribute__((constructor(101))) static void reserve_guest_space(void) {
    if (getenv(CRASH_HELPER_ENV)) return;  // (that process runs no game)
    const char *force = getenv("LARECOMP_REEXEC_FORCE");
    bool forced = force && *force && strcmp(force, "0") && !getenv("LARECOMP_REEXEC");
    if (forced) setenv("LARECOMP_REEXEC_WHY", REEXEC_FORCED, 1);
    else if (plat_reserve_guest(GUEST_LO, GUEST_HI)) return;
    else setenv("LARECOMP_REEXEC_WHY", "", 0);  // (the platform may have said what holds the range; else nothing more)
    const char *tries = getenv("LARECOMP_REEXEC");
    int n = tries ? atoi(tries) : 0;
    if (n >= 20) {
        fprintf(stderr, "FATAL: guest address range %llx-%llx is not free\n", GUEST_LO, GUEST_HI);
        exit(1);
    }
    char buf[16];
    snprintf(buf, sizeof buf, "%d", n + 1);
    setenv("LARECOMP_REEXEC", buf, 1);
    plat_exec(NULL);
    perror("re-exec");
    exit(1);
}

// ------------------------------------------------------------------ boot / in-place reboot
// Going back to the start screen (or LARECOMP_REBOOT_AT) reboots the game inside this process: the window,
// GPU device, settings and shader caches stay. rt_request_reboot (menu, any thread) makes ui_run return on the
// main thread, which then: stops every guest thread (kernel_stop_threads: each unwinds at its next svc / HLE call /
// wait), resets the renderer (textures, address-keyed caches) and all per-boot host state (RT_ON_RESET hooks:
// services, HLE features, audio), empties the kernel, wipes guest memory, and boots again.
static _Atomic int g_reboot;
static bool g_in_game;  // between boot() and teardown(): a relaunch stops the game first

// A new process of this executable (the restart bar's RESTART_APP): settings saved first; play: back into the game at
// once (LARECOMP_RELAUNCH=play skips the start screen one time)
static bool safe_start(void) { const char *e = getenv("LARECOMP_SAFE_START"); return e && *e && *e != '0'; }
static void relaunch(bool play) {
    settings_save();
    setenv("LARECOMP_RELAUNCH", play ? "play" : "", 1);
    LOG("[reboot] relaunching%s\n", play ? " into the game" : "");
    fflush(NULL);
    plat_exec(NULL);
    LOG("[reboot] relaunch failed (%s): carrying on\n", strerror(errno));
}

void rt_request_reboot(int kind) {
    static const char *const what[] = {"none", "boot", "start screen", "new process"};
    LOG("[reboot] requested (%s)\n", what[kind >= 0 && kind <= RT_REBOOT_RELAUNCH ? kind : 0]);
    if (kind == RT_REBOOT_RELAUNCH && !g_in_game) { relaunch(false); return; }  // (start screen: no game to stop)
    if (kind == RT_REBOOT_GAME && !g_in_game) return;  // (nothing to boot again: it would end the next game at once)
    g_reboot = kind;
}
int rt_reboot_requested(void) { return g_reboot; }

// LARECOMP_REBOOT_AT=<frame>:<vanilla | title>[,...] (test): at that presented frame, reboot the game in place, or go
// back to the start screen (with LARECOMP_LAUNCHER_AUTOPLAY it plays again).
// Frames count on across reboots. Called by the presenter every frame.
void reboot_test_frame(uint64_t frame) {
    static const char *next;
    static int init;
    if (!init) { init = 1; next = getenv("LARECOMP_REBOOT_AT"); }
    long at;
    char what[128];
    if (!next || !*next || sscanf(next, "%ld:%127[^,]", &at, what) != 2 || (long)frame < at) return;
    next = strchr(next, ',');
    if (next) next++;
    if (!strcmp(what, "title")) { rt_request_reboot(RT_REBOOT_TITLE); return; }
    rt_request_reboot(RT_REBOOT_GAME);
}

#ifdef __APPLE__
extern const ResetFn __start_resets[] __asm__("section$start$__DATA$__rt_reset");
extern const ResetFn __stop_resets[] __asm__("section$end$__DATA$__rt_reset");
#elif defined(__linux__)
extern const ResetFn __start_resets[], __stop_resets[];  // (ELF: defined by the linker)
#else
// PE/COFF: .rst$a < .rst$m (entries, hle.h) < .rst$z (the linker sorts by the text after '$')
__attribute__((section(".rst$a"), used)) static const ResetFn __start_resets[1];
__attribute__((section(".rst$z"), used)) static const ResetFn __stop_resets[1];
#endif

void backend_reset(void);             // renderer: GPU idle, game textures and address-keyed caches dropped
void backend_guest_memory_reset(void);  // renderer: guest memory was replaced (re-wrap the heap)
void backend_clear_window(void);      // a black frame while the game is down
void backend_quit(void);              // quitting: the render thread stopped, the GPU idle, caches kept (before exit())

static void reboot_idle(void) {  // (main thread, while guest threads stop) keep the window alive
    SDL_Event e;
    while (SDL_PollEvent(&e))
        if (e.type == SDL_EVENT_QUIT) { LOG("window closed\n"); backend_quit(); exit(0); }
}

void mods_manager_clear_restart(void);  // runtime/mods/mods_manager.c

static void teardown(void) {
    uint64_t t0 = plat_now_ns();
    kernel_stop_threads(reboot_idle);
    backend_clear_window();
    backend_reset();
    const ResetFn *start = __start_resets, *stop = __stop_resets;
    __asm__("" : "+r"(start), "+r"(stop));  // separate objects: keep the compiler from reasoning about them
    int n = 0;
    for (const ResetFn *p = start; p < stop; p++)
        if (*p) { (*p)(); n++; }
    kernel_reset();
    if (!plat_reset_guest(GUEST_LO, GUEST_HI)) FATAL("cannot reset guest memory\n");
    backend_guest_memory_reset();
    g_nmodules = 0;
    g_reboot = RT_REBOOT_NONE;
    g_in_game = false;
    settings_note_boot(false);
    LOG("[reboot] game torn down in %llums (%d reset hooks)\n", (unsigned long long)((plat_now_ns() - t0) / 1000000), n);
}

static void boot(const char *root) {
    char exefs[1024], romfs[1024], npdm_path[1024];
    snprintf(exefs, sizeof exefs, "%s/exefs", root);
    snprintf(romfs, sizeof romfs, "%s/romfs", root);
    snprintf(npdm_path, sizeof npdm_path, "%s/main.npdm", exefs);
    if (!g_romfs_dir) g_romfs_dir = strdup(romfs);

#ifdef __linux__
    {   // the window and graphics device first (normally made by the start screen or ui_run), so the guest heap can be
        // the driver's memory before any game thread runs (runtime/nvn/vulkan/exec.c backend_guest_heap_prepare)
        extern void ui_window_init(void);
        extern void backend_guest_heap_prepare(void);
        ui_window_init();
        backend_guest_heap_prepare();
    }
#elif defined(_WIN32)
    if (plat_under_wine()) {  // (the same, for the write watch over a userptr heap: see there)
        extern void ui_window_init(void);
        extern void backend_guest_heap_prepare(void);
        ui_window_init();
        backend_guest_heap_prepare();
    }
#endif
    char why[512];
    if (!game_version_select(root, why, sizeof why)) FATAL("%s\n", why);  // (the address table: game_addresses.h)
    if (!gamelib_load(root, why, sizeof why)) FATAL("%s\n", why);
    {   // a code mod that is on (runtime/codemods.h): the library was built from its main, so it is the one to load
        CodeMods cm;
        bool modded = codemods_read(root, &cm);
        if (modded) LOG("[mods] game code from a mod (key %.8s): main %s, sdk %s\n", cm.key, cm.main_path[0] ? cm.main_path : "the game's",
                        cm.sdk_path[0] ? cm.sdk_path : "the game's");
        if (modded && cm.mod_name[0])
            LOG("[mods] module %s at %llx: %s\n", cm.mod_name, (unsigned long long)cm.mod_base, cm.mod_path);
        loader_load(exefs, modded && cm.main_path[0] ? cm.main_path : NULL, modded && cm.sdk_path[0] ? cm.sdk_path : NULL,
                    modded && cm.mod_name[0] ? cm.mod_name : NULL, modded && cm.mod_name[0] ? cm.mod_path : NULL,
                    modded ? cm.mod_base : 0);
    }
    { extern void settings_load(void); settings_load(); }
    {   // the game code's baseline is a setting now: an AVX1 machine can pick v2 and still play
        extern bool cpu_supports_v3(void);
        if (g_settings.game_isa == GAME_ISA_V3 && !cpu_supports_v3())
            FATAL("This CPU lacks AVX2 (x86-64-v3), which the selected CPU baseline needs. Open Settings > Game and set "
                  "\"CPU baseline\" to AVX1, then restart.\n");
    }
    settings_note_boot(true);
    g_in_game = true;
    kernel_init();
    dispatch_init();

    uint32_t stack_size = 0x100000;
    int prio = 44;
    FILE *f = fopen(npdm_path, "rb");
    if (f) {
        uint8_t meta[0x80];
        if (fread(meta, 1, sizeof meta, f) == sizeof meta && !memcmp(meta, "META", 4)) {
            prio = meta[0xE];
            stack_size = *(uint32_t *)(meta + 0x1C);
        }
        fclose(f);
    }
    LOG("main thread: prio %d, stack 0x%x\n", prio, stack_size);

    uint64_t start = loader_find_symbol("_ZN2nn4init5StartEmmPFvvES2_S2_");
    if (!start) FATAL("nn::init::Start not found\n");
    uint64_t init_fn = hle_register("<rtld_init_sdk>", rtld_init_sdk);
    uint64_t fini_fn = hle_register("<rtld_init_main>", rtld_init_main);
    KThread *t = kernel_create_main_thread(start, stack_size, prio);
    kernel_run_main(t, t->handle, 0, init_fn, fini_fn);  // nn::init::Start(thread_handle, args_region, init, fini)
}

// The log's first line after the log's own: this build and the machine, for bug reports. Nothing that identifies the
// player (platform.h plat_system_info). Once per session: a restart of this process (the start screen re-executing
// itself for the game) appends to the same log and inherits LASRECOMP_INFO_LOGGED.
static void log_startup_info(void) {
    if (getenv("LASRECOMP_INFO_LOGGED")) return;
    setenv("LASRECOMP_INFO_LOGGED", "1", 1);
    extern const char *larecomp_version(void);  // runtime/ui/launcher.mm
    PlatSysInfo si = {0};
    plat_system_info(&si);
    char cores[96] = "";
    if (si.cores > 0) {
        int n = snprintf(cores, sizeof cores, " %d cores", si.cores);
        if (si.cores_detail[0]) n += snprintf(cores + n, sizeof cores - n, " (%s)", si.cores_detail);
        if (si.threads > si.cores) snprintf(cores + n, sizeof cores - n, " / %d threads", si.threads);
    } else if (si.threads > 0) snprintf(cores, sizeof cores, " %d threads", si.threads);
    unsigned long long tenths = (si.ram * 10 + (1ull << 29)) >> 30;  // (GB to a tenth; whole when it is: 64 GB, 14.5 GB)
    char ram[32] = "RAM unknown";
    if (si.ram && tenths % 10) snprintf(ram, sizeof ram, "%llu.%llu GB RAM", tenths / 10, tenths % 10);
    else if (si.ram) snprintf(ram, sizeof ram, "%llu GB RAM", tenths / 10);
    fprintf(stderr, "[info] SkywardRecomp %s, %s, %s%s, %s%s%s\n", larecomp_version(), si.os[0] ? si.os : "unknown OS",
            si.cpu[0] ? si.cpu : "unknown CPU", cores, ram, si.package ? ", " : "", si.package ? si.package : "");
}

int main(int argc, char **argv) {
    if (argc == 4 && !strcmp(argv[1], "--crash-helper")) return crash_helper_main(argv[2], argv[3]);
    // --prepare (RecompLauncher's setup step, launcher_prepare): its progress lines go to the stdout it was started
    // with, kept before plat_init can send stdout to the session log
    FILE *progress = NULL;
    for (int i = 1; i < argc && !progress; i++)
        if (!strcmp(argv[i], "--prepare")) {
            int fd = dup(fileno(stdout));
            progress = fd >= 0 ? fdopen(fd, "w") : NULL;
            if (!progress) progress = stdout;
        }
    plat_init();
    log_startup_info();
    if (getenv("LARECOMP_REEXEC")) {  // (reserve_guest_space started this process again)
        const char *why = getenv("LARECOMP_REEXEC_WHY"), *n = getenv("LARECOMP_REEXEC");
        if (!why) LOG("[boot] started again (try %s) (LARECOMP_REEXEC set by the caller)\n", n);
        else if (!strcmp(why, REEXEC_FORCED)) LOG("[boot] started again (try %s): %s\n", n, why);
        else LOG("[boot] started again (try %s): the guest address range was in use%s%s\n", n, *why ? ": " : "", why);
    }
#ifdef _WIN32
    setvbuf(stderr, NULL, _IONBF, 0);  // the Windows CRT treats _IOLBF as full buffering
#else
    setvbuf(stderr, NULL, _IOLBF, 0);
#endif
    const char *root = "extracted";  // (in the data root)
    // LARECOMP_NO_LAUNCHER=1 (tools/game_slot.sh sets it for every test run): never the start screen - it can
    // delete game files, and a test's extracted/ may be a link to someone else's. Where it would come up (a forced
    // start screen, "Title screen" in game) the app exits instead. =0: off (start screen tests, scratch data root).
    const char *nl = getenv("LARECOMP_NO_LAUNCHER");
    bool no_launcher = nl && *nl && strcmp(nl, "0");
    bool skip_launcher = no_launcher || getenv("LARECOMP_INPUT");  // tests boot straight in
    if (g_settings.skip_launcher) skip_launcher = true; // Saved menu toggle; --play and env still apply.
    if (getenv("LARECOMP_FORCE_LAUNCHER")) skip_launcher = false;  // (test: the start screen, then the scripted input)
    const char *relaunched = getenv("LARECOMP_RELAUNCH");  // (relaunch(): the game was running, so it comes back)
    if (relaunched) {
        if (!strcmp(relaunched, "play")) skip_launcher = true;
        setenv("LARECOMP_RELAUNCH", "", 1);  // (one time: not inherited by a later relaunch from the start screen)
    }
    static char arg_root[1024], arg_romfs[1024];
    const char *game = NULL, *keys = NULL;  // (--prepare: the player's copy and prod.keys)
    const char *romfs_arg = NULL;           // (--romfs: an unpacked RomFS folder served in place)
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--play")) skip_launcher = true;
        else if (!strcmp(argv[i], "--prepare")) continue;
        else if (!strncmp(argv[i], "--game=", 7)) game = argv[i] + 7;
        else if (!strcmp(argv[i], "--game") && i + 1 < argc) game = argv[++i];
        else if (!strncmp(argv[i], "--keys=", 7)) keys = argv[i] + 7;
        else if (!strcmp(argv[i], "--keys") && i + 1 < argc) keys = argv[++i];
        else if (!strncmp(argv[i], "--romfs=", 8)) romfs_arg = argv[i] + 8;
        else if (!strcmp(argv[i], "--romfs") && i + 1 < argc) romfs_arg = argv[++i];
        else if (argv[i][0] != '-' && !realpath(argv[i], arg_root)) root = argv[i];  // (relative to where we started)
        else if (argv[i][0] != '-') root = arg_root;
    }
    if (romfs_arg) {
        if (!*romfs_arg || !realpath(romfs_arg, arg_romfs)) {
            fprintf(stderr, "skywardrecomp: --romfs folder not found: %s\n", romfs_arg ? romfs_arg : "");
            return 2;
        }
        // Accept the unpacked romfs/ folder itself or the game folder that holds it. The same marker the game-file
        // search uses: region_common, or the sound bank when the unpacker never created that folder (issues #94, #73).
        if (!game_is_romfs_dir(arg_romfs)) {
            char nested[1100];
            snprintf(nested, sizeof nested, "%s/romfs", arg_romfs);
            if (game_is_romfs_dir(nested)) snprintf(arg_romfs, sizeof arg_romfs, "%s", nested);
        }
        if (!game_is_romfs_dir(arg_romfs)) {
            fprintf(stderr, "skywardrecomp: --romfs is not an unpacked RomFS folder (no region_common and no Sound/WZSound.brsar): %s\n", arg_romfs);
            return 2;
        }
        g_romfs_dir = arg_romfs;
        skip_launcher = true;  // (a direct game run, as with --play)
    }
    rt_paths_init();  // the data root becomes the working directory (runtime/paths.h)
    if (!progress) crash_detect_start();
    crash_handler_install();  // (from here on, not from the game's first thread on: the start screen and the GPU driver's start crash too)
    enum { FAILED_STARTS = 3 };
    if (!progress && !safe_start() && crash_detect_failed_starts() >= FAILED_STARTS) {
        LOG("[main] the last %d starts crashed: a safe start\n", crash_detect_failed_starts());
        setenv("LARECOMP_SAFE_START", "1", 1);
        settings_reset_cheats();
        plat_notice("SkywardRecomp crashed several times in a row while starting.\n\nThis time it runs without mods, cheats "
                    "and DLSS, so you can change what caused it. After a normal exit the next start uses them again.");
    }
    if (safe_start()) {  // (the crash dialog's restart: file mods and DLSS off for this run, cheats: settings_load)
        LOG("[main] safe start: without file mods, cheats and DLSS\n");
        setenv("LARECOMP_NO_MODS", "1", 1);
        setenv("LARECOMP_VK_DLSS", "0", 1);
    }
    upscaler_cache_adopt();  // the DLSS / FSR files an older version came with are used again
    if (progress) {  // (no window: the start screen's setup, then exit)
        extern int launcher_prepare(const char *root, const char *game, const char *keys, FILE *out);
        exit(launcher_prepare(root, game, keys, progress));
    }
    {  // the small ReShade set the app ships: copied into <data root>/reshade/ once per version, never over a file
        char defaults[1100];
        int added = 0;
        if (rt_resource("reshade-defaults", "third_party/reshade_defaults", defaults, sizeof defaults)) {
            if (!reshade_import_seed(rt_data_root(), defaults, &added)) LOG("[reshade] default set: copy failed\n");
            else if (added) LOG("[reshade] default set: %d files added to reshade/\n", added);
        }
    }
    {  // an update (another version than last time): the saves backed up first; otherwise this session's automatic
       // backup, which skips an unchanged save (so no duplicates) and keeps the newest SAVE_BACKUP_KEEP
        extern const char *larecomp_version(void);
        char made[64];
        if (save_backup_on_update(rt_data_root(), larecomp_version(), made, sizeof made))
            LOG("[save] new version %s: saves backed up to backups/%s\n", larecomp_version(), made);
        else if (save_backup_auto(rt_data_root(), made, sizeof made))
            LOG("[save] saves backed up to backups/%s\n", made);
    }
    settings_note_launch();
    for (bool title = !skip_launcher;;) {
        if (title && no_launcher) {
            fprintf(stderr, "[main] LARECOMP_NO_LAUNCHER is set: not showing the start screen - exiting\n");
            exit(3);
        }
        if (title) {  // start screen (runtime/ui/launcher.mm): game files setup, seed choice, settings
            extern void launcher_run(const char *root);
            launcher_run(root);
        }
        if (gamelib_changed(root)) {
            LOG("[reboot] a mod changed the game's code: the start screen builds and loads it in a new process\n");
            relaunch(false);
        }
        mods_manager_clear_restart();  // (this boot reads the mods as they are now)
        boot(root);
        int kind = ui_run();  // window and input on the main thread; returns when a reboot is requested
        teardown();
        if (kind == RT_REBOOT_RELAUNCH) relaunch(true);  // (if it fails: the game boots again here)
        title = kind == RT_REBOOT_TITLE;
    }
}
