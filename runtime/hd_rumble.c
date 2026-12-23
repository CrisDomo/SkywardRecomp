// RenHDrum glue; see hd_rumble.h. The bridge itself is runtime/renhdrum/ (vendored, with a POSIX port).
#if !defined(_WIN32) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE  // (memfd_create)
#endif
#include "hd_rumble.h"

#if defined(_WIN32) || defined(__linux__)
#include <SDL3/SDL.h>
#include <stdatomic.h>
#include <errno.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef __linux__
#include <spawn.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>
#ifdef __ANDROID__
#include <linux/memfd.h>
#include <sys/syscall.h>
// Call the kernel syscall directly instead of relying on Bionic's memfd_create symbol availability.
static int android_memfd_create(const char *name, unsigned int flags) {
    return (int)syscall(__NR_memfd_create, name, flags);
}
#define memfd_create android_memfd_create
#endif
#else
#include <windows.h>
#endif

#include "hid_pid_rumble.h"
#include "paths.h"
#include "platform.h"
#include "rt.h"
#include "renhdrum/renhdrum_recomp_bridge.h"

// What the bridge expects from its host.
void hos_log(const char *fmt, ...) {
    char b[512];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(b, sizeof b, fmt, ap);
    va_end(ap);
    LOG("[rumble] %s\n", b);
}
int64_t hos_now_ns(void) { return (int64_t)SDL_GetTicksNS(); }
int hos_sdl_init(uint32_t subsystems) { return SDL_InitSubSystem((SDL_InitFlags)subsystems) ? 1 : 0; }

#ifdef __linux__
// Where librenhdrum.so and renhdrum.ini live: the data folder (the AppImage's own folder is read-only).
const char *hos_lib_dir(void) {
    static char dir[1100];
    const char *root = rt_data_root();
    if (!root || !*root) return NULL;
    snprintf(dir, sizeof dir, "%s/", root);
    return dir;
}

// The library inside the exe (hd_rumble_embed.c) is loaded from an anonymous in-memory file: nothing is written to disk. A
// librenhdrum.so the user put in the data folder is used instead.
static char embed_path[64];
const char *hos_lib_override(void) { return embed_path[0] ? embed_path : NULL; }
static void prepare_embedded(void) {
    size_t n;
    const void *lib = hd_rumble_embedded(&n);
    if (!lib) return;
    const char *dir = hos_lib_dir();
    if (dir) {
        char user[1200];
        snprintf(user, sizeof user, "%slibrenhdrum.so", dir);
        FILE *f = fopen(user, "rb");
        if (f) { fclose(f); LOG("[rumble] using %s\n", user); return; }
    }
    int fd = memfd_create("librenhdrum.so", MFD_CLOEXEC);
    if (fd < 0) { LOG("[rumble] memfd_create failed: %s\n", strerror(errno)); return; }
    for (size_t at = 0; at < n;) {
        ssize_t w = write(fd, (const char *)lib + at, n - at);
        if (w <= 0) { LOG("[rumble] can't stage the embedded library\n"); close(fd); return; }
        at += (size_t)w;
    }
    snprintf(embed_path, sizeof embed_path, "/proc/self/fd/%d", fd);  // (the fd stays open: dlopen reads it once)
}
#else
// Windows loads the DLL from a file beside the exe: the embedded copy is written there when it is missing or older than
// the bridge's (a newer one the user put there stays).
static void prepare_embedded(void) {
    size_t n;
    const void *lib = hd_rumble_embedded(&n);
    char exe[1100];
    if (!lib || !plat_exe_path(exe, sizeof exe)) return;
    char *slash = strrchr(exe, '\\'), *fwd = strrchr(exe, '/');
    if (fwd > slash) slash = fwd;
    if (!slash) return;
    strcpy(slash + 1, "renhdrum.dll");
    HMODULE m = LoadLibraryExA(exe, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (m) {
        uint32_t (*ver)(void) = NULL;
        FARPROC p = GetProcAddress(m, "renhdrum_version");
        memcpy(&ver, &p, sizeof p);
        uint32_t have = ver ? ver() : 0;
        FreeLibrary(m);
        if (have >= RENHDRUM_VERSION) return;  // (this one or newer: as it is)
    }
    char part[1200];
    snprintf(part, sizeof part, "%s.part", exe);
    FILE *f = fopen(part, "wb");
    bool ok = f && fwrite(lib, 1, n, f) == n;
    if (f) ok &= fclose(f) == 0;
    if (!ok || !MoveFileExA(part, exe, MOVEFILE_REPLACE_EXISTING)) {
        remove(part);
        LOG("[rumble] can't write the embedded renhdrum.dll next to the exe\n");
        return;
    }
    LOG("[rumble] renhdrum.dll written next to the exe\n");
}
#endif

bool hd_rumble_embedded_available(void) {
    size_t n;
    return hd_rumble_embedded(&n) != NULL;
}
#ifndef __linux__
// (Windows: no hidraw permissions)
const char *hd_rumble_access_command(void) { return NULL; }
HdAccessState hd_rumble_access(char *pad_name, size_t n, char *msg, size_t msg_n) {
    if (pad_name && n) pad_name[0] = 0;
    if (msg && msg_n) msg[0] = 0;
    return HDA_NONE;
}
void hd_rumble_access_allow(void) {}
#endif

#ifdef __linux__
// ---- pads SDL cannot vibrate but that carry the HID PID rumble report (hid_pid_rumble.h): SDL reports no rumble for them,
// so the host writes the report itself, as the Xbox One motors RenHDrum translates to (hos_rumble_joy below).
enum { HP_NONE, HP_OK, HP_NO_ACCESS };
static struct {
    pthread_mutex_t lock;
    void *pad;                    // the gamepad attached (also when SDL can vibrate it: for the status line)
    SDL_JoystickID id;
    uint64_t probed_ms;
    void *joy;                    // its joystick: what the bridge's rumble calls name
    SDL_hid_device *dev;
    int report_id, state;
    char name[96];
    uint8_t last[HID_PID_PACKET_SIZE];
    uint64_t last_ms;
} hp = {.lock = PTHREAD_MUTEX_INITIALIZER};

static bool pad_has_sdl_rumble(SDL_Gamepad *g) {
    SDL_Joystick *j = SDL_GetGamepadJoystick(g);
    return j && SDL_GetBooleanProperty(SDL_GetJoystickProperties(j), SDL_PROP_JOYSTICK_CAP_RUMBLE_BOOLEAN, false);
}

static bool hp_write_locked(const uint8_t pkt[HID_PID_PACKET_SIZE], bool force) {
    uint64_t now = SDL_GetTicks();
    // the report's duration is long (SDL's is the same): repeat an unchanged one only now and then
    if (!force && !memcmp(pkt, hp.last, HID_PID_PACKET_SIZE) && now - hp.last_ms < 500) return true;
    bool ok = SDL_hid_write(hp.dev, pkt, HID_PID_PACKET_SIZE) >= 0;  // (false: the bridge counts it and gives the pad back)
    memcpy(hp.last, pkt, HID_PID_PACKET_SIZE);
    hp.last_ms = now;
    return ok;
}
static void hp_stop_locked(void) {
    if (!hp.dev) return;
    uint8_t pkt[HID_PID_PACKET_SIZE];
    hid_pid_packet(pkt, hp.report_id, 0, 0, 0, 0);
    hp_write_locked(pkt, true);
}

static void hp_attach(SDL_Gamepad *g) {
    pthread_mutex_lock(&hp.lock);
    if (hp.dev) hp_stop_locked(), SDL_hid_close(hp.dev);  // (probed before by the status line: start again for this pad)
    hp.pad = g, hp.joy = SDL_GetGamepadJoystick(g), hp.state = HP_NONE, hp.dev = NULL;
    hp.id = SDL_GetGamepadID(g), hp.probed_ms = SDL_GetTicks();
    snprintf(hp.name, sizeof hp.name, "%s", SDL_GetGamepadName(g) ? SDL_GetGamepadName(g) : "Controller");
    if (!pad_has_sdl_rumble(g)) {
        SDL_hid_init();
        struct SDL_hid_device_info *devs = SDL_hid_enumerate(SDL_GetGamepadVendor(g), SDL_GetGamepadProduct(g));
        for (struct SDL_hid_device_info *d = devs; d && hp.state != HP_OK; d = d->next) {
            SDL_hid_device *dev = SDL_hid_open_path(d->path);
            if (!dev) {  // (hidraw nodes are root-only until a udev rule lets the user in: docs/linux.md)
                if (hp.state == HP_NONE) hp.state = HP_NO_ACCESS;
                continue;
            }
            uint8_t desc[4096];
            int n = SDL_hid_get_report_descriptor(dev, desc, sizeof desc);
            int id = n > 0 ? hid_pid_report_id(desc, (size_t)n) : -1;
            if (id < 0) { SDL_hid_close(dev); continue; }
            hp.dev = dev, hp.report_id = id, hp.state = HP_OK;
            LOG("[rumble] %s: HID rumble report %d on %s\n", hp.name, id, d->path);
        }
        SDL_hid_free_enumeration(devs);
        static SDL_JoystickID logged_id;
        static int logged_state = -1;
        if (hp.state == HP_NO_ACCESS && (logged_id != hp.id || logged_state != hp.state))  // (the status line looks again every 3 s)
            LOG("[rumble] %s: can't open its HID device (no permission)\n", hp.name);
        logged_id = hp.id, logged_state = hp.state;
    }
    pthread_mutex_unlock(&hp.lock);
}
static void hp_detach(SDL_Gamepad *g) {
    pthread_mutex_lock(&hp.lock);
    if (hp.pad == g) {
        hp_stop_locked();
        if (hp.dev) SDL_hid_close(hp.dev);
        hp.dev = NULL, hp.pad = hp.joy = NULL, hp.state = HP_NONE;
    }
    pthread_mutex_unlock(&hp.lock);
}

int hos_pad_hid_rumble(void *pad) {
    pthread_mutex_lock(&hp.lock);
    int r = hp.pad == pad && hp.state == HP_OK;
    pthread_mutex_unlock(&hp.lock);
    return r;
}
int hos_rumble_joy(void *joy, uint16_t low, uint16_t high, uint32_t ms) {
    pthread_mutex_lock(&hp.lock);
    int r = -1;
    if (hp.dev && joy == hp.joy) {
        uint8_t pkt[HID_PID_PACKET_SIZE];
        bool off = ms == 0 || (!low && !high);
        hid_pid_packet(pkt, hp.report_id, 0, 0, off ? 0 : hid_pid_magnitude(low), off ? 0 : hid_pid_magnitude(high));
        r = hp_write_locked(pkt, off) ? 1 : 0;
    }
    pthread_mutex_unlock(&hp.lock);
    return r;
}
int hos_rumble_joy_trig(void *joy, uint16_t left, uint16_t right, uint32_t ms) {
    (void)left; (void)right; (void)ms;
    pthread_mutex_lock(&hp.lock);
    int r = hp.dev && joy == hp.joy ? 1 : -1;  // (the grips only: the bridge does not ask for the triggers of such a pad)
    pthread_mutex_unlock(&hp.lock);
    return r;
}
// ---- the one-time authorization, on a click only. The script is fixed text: the vendor id is 4 hex digits and the rules
// folder a positional argument, never part of the script. LARECOMP_PKEXEC / LARECOMP_UDEV_DIR stand in for pkexec and
// /etc/udev/rules.d (a test stand-in, docs/debug-hooks.md).
static void ensure_loaded(void);
static void hp_refresh(void);
enum { ACC_IDLE, ACC_RUNNING, ACC_FAILED };
static _Atomic int acc_state;
static char acc_msg[200];

// pkexec can't work from a process started with "no new privileges" (a sandbox, some launchers): it fails at once
static bool no_new_privs(void) {
    FILE *f = fopen("/proc/self/status", "r");
    char line[128];
    bool set = false;
    while (f && fgets(line, sizeof line, f))
        if (!strncmp(line, "NoNewPrivs:", 11)) set = atoi(line + 11) == 1;
    if (f) fclose(f);
    return set;
}
static bool have_pkexec(void) {
    const char *p = getenv("LARECOMP_PKEXEC");
    if (p && *p) return true;
    if (no_new_privs()) return false;
    char buf[1100];
    for (const char *s = getenv("PATH") ? getenv("PATH") : ""; *s;) {
        const char *e = strchr(s, ':');
        size_t n = e ? (size_t)(e - s) : strlen(s);
        if (n && n + 8 < sizeof buf) {
            memcpy(buf, s, n);
            snprintf(buf + n, sizeof buf - n, "/pkexec");
            if (access(buf, X_OK) == 0) return true;
        }
        s += n + (e ? 1 : 0);
    }
    return false;
}

static void *access_thread(void *arg) {
    unsigned vendor = (unsigned)(uintptr_t)arg;
    const char *dir = getenv("LARECOMP_UDEV_DIR");
    if (!dir || !*dir) dir = "/etc/udev/rules.d";
    const char *pk = getenv("LARECOMP_PKEXEC");
    char script[512];
    snprintf(script, sizeof script,
             "umask 022 && printf '%%s\\n' 'KERNEL==\"hidraw*\", ATTRS{idVendor}==\"%04x\", TAG+=\"uaccess\"' "
             "> \"$1/70-skywardrecomp-gamepad-%04x.rules\" && udevadm control --reload && "
             "udevadm trigger --subsystem-match=hidraw --action=change && udevadm settle --timeout=5",
             vendor, vendor);
    char *const argv[] = {(char *)(pk && *pk ? pk : "pkexec"), "/bin/sh", "-c", script, "sh", (char *)dir, NULL};
    pid_t pid;
    int status = -1;
    if (posix_spawnp(&pid, argv[0], NULL, NULL, argv, environ) == 0) {
        while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {}
    }
    bool ok = WIFEXITED(status) && WEXITSTATUS(status) == 0;
    pthread_mutex_lock(&hp.lock);
    if (ok) hp.probed_ms = 0;  // (look again at once)
    pthread_mutex_unlock(&hp.lock);
    if (ok) {
        // (if the controller opens now, the message is dropped; if not yet, it tells what to do)
        snprintf(acc_msg, sizeof acc_msg, "Allowed. If rumble doesn't start, unplug the controller and plug it in again.");
        LOG("[rumble] controller access granted\n");
        atomic_store(&acc_state, ACC_IDLE);
    } else {
        snprintf(acc_msg, sizeof acc_msg, WIFEXITED(status) && WEXITSTATUS(status) == 126
                                              ? "Not allowed (the prompt was closed). You can try again."
                                              : "Couldn't ask the system for the permission. You can try again.");
        LOG("[rumble] controller access not granted (status %d)\n", status);
        atomic_store(&acc_state, ACC_FAILED);
    }
    return NULL;
}

void hd_rumble_access_allow(void) {
    pthread_mutex_lock(&hp.lock);
    bool needed = hp.pad && hp.state == HP_NO_ACCESS;
    unsigned vendor = needed ? SDL_GetGamepadVendor(hp.pad) : 0;
    pthread_mutex_unlock(&hp.lock);
    int idle = ACC_IDLE, failed = ACC_FAILED;
    if (!needed || !vendor) return;
    if (!atomic_compare_exchange_strong(&acc_state, &idle, ACC_RUNNING) &&
        !atomic_compare_exchange_strong(&acc_state, &failed, ACC_RUNNING))
        return;  // (the prompt is already up)
    pthread_t t;
    if (pthread_create(&t, NULL, access_thread, (void *)(uintptr_t)vendor) != 0) {
        snprintf(acc_msg, sizeof acc_msg, "Couldn't start the request.");
        atomic_store(&acc_state, ACC_FAILED);
        return;
    }
    pthread_detach(t);
}

HdAccessState hd_rumble_access(char *pad_name, size_t n, char *msg, size_t msg_n) {
    ensure_loaded();
    hp_refresh();
    pthread_mutex_lock(&hp.lock);
    bool needed = hp.pad && hp.state == HP_NO_ACCESS;
    if (pad_name && n) snprintf(pad_name, n, "%s", needed ? hp.name : "");
    pthread_mutex_unlock(&hp.lock);
    int st = atomic_load(&acc_state);
    if (!needed) {  // (nothing to ask: granted and the controller opens, or none)
        if (st != ACC_RUNNING) acc_msg[0] = 0;
        if (msg && msg_n) msg[0] = 0;
        return st == ACC_RUNNING ? HDA_WAITING : HDA_NONE;
    }
    if (msg && msg_n) snprintf(msg, msg_n, "%s", acc_msg);
    if (st == ACC_RUNNING) return HDA_WAITING;
    if (st == ACC_FAILED) return HDA_FAILED;
    return have_pkexec() ? HDA_ASK : HDA_MANUAL;
}

// The same as one terminal command, for a system where the button can't work; NULL when not needed.
const char *hd_rumble_access_command(void) {
    static char cmd[420];
    const char *r = NULL;
    pthread_mutex_lock(&hp.lock);
    if (hp.pad && hp.state == HP_NO_ACCESS) {
        snprintf(cmd, sizeof cmd,
                 "echo 'KERNEL==\"hidraw*\", ATTRS{idVendor}==\"%04x\", TAG+=\"uaccess\"' | sudo tee "
                 "/etc/udev/rules.d/70-skywardrecomp-gamepad.rules && sudo udevadm control --reload && "
                 "sudo udevadm trigger --subsystem-match=hidraw --action=change",
                 SDL_GetGamepadVendor(hp.pad));
        r = cmd;
    }
    pthread_mutex_unlock(&hp.lock);
    return r;
}

// The Controls tab can be open before the game (the start screen) and so before any pad is attached: look at the first
// gamepad SDL has open, once, and again every few seconds while its HID device could not be opened (the user may have just
// fixed that), without telling RenHDrum about it.
static void hp_refresh(void) {
    SDL_Gamepad *known = NULL;
    uint64_t now = SDL_GetTicks();
    pthread_mutex_lock(&hp.lock);
    if (hp.pad) {
        if (SDL_GetGamepadFromID(hp.id) != hp.pad) {  // (unplugged)
            hp_stop_locked();
            if (hp.dev) SDL_hid_close(hp.dev);
            hp.dev = NULL, hp.pad = hp.joy = NULL, hp.state = HP_NONE;
        } else if (hp.state == HP_NO_ACCESS && now - hp.probed_ms > 3000) {
            known = hp.pad;
        }
    }
    bool none = !hp.pad;
    pthread_mutex_unlock(&hp.lock);
    if (none) {
        int n = 0;
        SDL_JoystickID *ids = SDL_GetGamepads(&n);
        for (int i = 0; ids && i < n && !known; i++) known = SDL_GetGamepadFromID(ids[i]);
        SDL_free(ids);
    }
    if (known) hp_attach(known);
}

// What the Controls tab says when RenHDrum has nothing to drive.
static const char *hp_explain(const char *bridge_status) {
    static char text[360];
    if (strncmp(bridge_status, "No controller", 13)) return bridge_status;
    hp_refresh();
    pthread_mutex_lock(&hp.lock);
    if (hp.pad && hp.state == HP_NO_ACCESS)
        snprintf(text, sizeof text,
                 "%s needs a one-time permission to rumble.", hp.name);
    else if (hp.pad && hp.state != HP_OK && !pad_has_sdl_rumble(hp.pad))
        snprintf(text, sizeof text,
                 "%s can't rumble in this mode. Use its Xbox / XInput mode.", hp.name);
    else if (hp.pad)
        snprintf(text, sizeof text, "%s is connected.", hp.name);
    else bridge_status = NULL;
    pthread_mutex_unlock(&hp.lock);
    return bridge_status ? text : "No controller connected.";
}
#endif

static _Atomic bool loaded, exit_hooked;

static void shutdown_atexit(void) { rh_shutdown(); }  // (ExitProcess from the guest: exit(0) runs this)

static void ensure_loaded(void) {
    if (atomic_exchange(&loaded, true)) return;
    prepare_embedded();
    rh_set_switch_gen(1);  // SkywardRecomp is a Switch 1 title: guest values are not the Switch 2 audio-range ones
    rh_load();
    if (!atomic_exchange(&exit_hooked, true)) atexit(shutdown_atexit);
}

void hd_rumble_attach(void *pad) {
    if (!pad) return;
    ensure_loaded();
#ifdef __linux__
    hp_attach(pad);  // (before rh_attach: it asks hos_pad_hid_rumble)
#endif
    rh_attach(pad);
}
void hd_rumble_detach(void *pad) {
    if (pad && atomic_load(&loaded)) rh_detach(pad);
#ifdef __linux__
    if (pad) hp_detach(pad);
#endif
}
bool hd_rumble_active(void *pad) { return pad && atomic_load(&loaded) && rh_is_active(pad); }
void hd_rumble_vibration(int side, float la, float lhz, float ha, float hhz) {
    if (atomic_load(&loaded)) rh_vibration(side, la, lhz, ha, hhz);
}
void hd_rumble_silence(void) { if (atomic_load(&loaded)) rh_permit(0); }
void hd_rumble_shutdown(void) {
    if (atomic_load(&loaded)) rh_shutdown();
#ifdef __linux__
    pthread_mutex_lock(&hp.lock);
    hp_stop_locked();
    pthread_mutex_unlock(&hp.lock);
#endif
}

const char *hd_rumble_status(void) {
    ensure_loaded();
#ifdef __linux__
    return hp_explain(rh_status_line());
#else
    return rh_status_line();
#endif
}

// Rows the Controls tab shows: not the master switch (that is "HD Rumble" itself, key enable_hd_rumble, kept as a row
// of the table) and not the ones that need a game layer / per-sound audio that this host does not feed.
static bool shown(const RenHdcOption *o) {
    return !(o->flags & (RENHDRUM_OPT_NEEDS_GAME_LAYER | RENHDRUM_OPT_NEEDS_GAME_AUDIO));
}
int hd_rumble_option_count(void) {
    ensure_loaded();
    int n = 0;
    for (int i = 0; i < rh_option_count(); i++) n += shown(rh_option_at(i));
    return n;
}
bool hd_rumble_option_at(int i, HdRumbleOption *out) {
    ensure_loaded();
    for (int k = 0, n = rh_option_count(); k < n; k++) {
        const RenHdcOption *o = rh_option_at(k);
        if (!o || !shown(o) || i--) continue;
        const RenHdcOption *req = o->requires_row >= 0 ? rh_option_at(o->requires_row) : NULL;
        *out = (HdRumbleOption){o->key, o->label, o->help, o->choices, req ? req->key : NULL,
                                o->kind, o->min, o->max, o->step, o->def, o->tier != 0};
        if (!strcmp(o->key, "xbox_enabled")) {  // (this host also drives other gamepads through it: runtime/renhdrum/)
            out->label = "HD Rumble on Xbox and other pads";
            out->help = "The game's HD Rumble translated for the motors of Xbox pads and of any other controller SDL can "
                        "vibrate (grips only, where it has no trigger motors). Off: the standard rumble.";
        }
        return true;
    }
    return false;
}
bool hd_rumble_option_get(const char *key, int *out) { ensure_loaded(); return rh_option_get(key, out) == RENHDRUM_OK; }
bool hd_rumble_option_set(const char *key, int v) { ensure_loaded(); return rh_option_set(key, v) == RENHDRUM_OK; }
void hd_rumble_option_reset(void) { ensure_loaded(); rh_option_reset(); }

#else  // not Windows / Linux: the SDL rumble only

void hd_rumble_attach(void *pad) { (void)pad; }
void hd_rumble_detach(void *pad) { (void)pad; }
bool hd_rumble_active(void *pad) { (void)pad; return false; }
void hd_rumble_vibration(int side, float la, float lhz, float ha, float hhz) { (void)side; (void)la; (void)lhz; (void)ha; (void)hhz; }
void hd_rumble_silence(void) {}
void hd_rumble_shutdown(void) {}
bool hd_rumble_embedded_available(void) { return false; }
const char *hd_rumble_access_command(void) { return NULL; }
HdAccessState hd_rumble_access(char *pad_name, size_t n, char *msg, size_t msg_n) {
    if (pad_name && n) pad_name[0] = 0;
    if (msg && msg_n) msg[0] = 0;
    return HDA_NONE;
}
void hd_rumble_access_allow(void) {}
const char *hd_rumble_status(void) { return NULL; }
int hd_rumble_option_count(void) { return 0; }
bool hd_rumble_option_at(int i, HdRumbleOption *out) { (void)i; (void)out; return false; }
bool hd_rumble_option_get(const char *key, int *out) { (void)key; (void)out; return false; }
bool hd_rumble_option_set(const char *key, int v) { (void)key; (void)v; return false; }
void hd_rumble_option_reset(void) {}
#endif
