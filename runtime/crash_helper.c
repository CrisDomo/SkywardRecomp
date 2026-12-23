#include "crash_helper.h"

#include <SDL3/SDL.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "crash_watch.h"

enum { CLOSE, FOLDER, SAFE, AGAIN };

// LARECOMP_CRASH_HELPER_ANSWER=close|restart|safe (test): no window; the text goes to <journal>.shown, and that button.
// again: it crashed the same way before, so a plain restart would likely end here once more.
static int ask(const char *journal, const char *text, bool again) {
    const char *test = getenv("LARECOMP_CRASH_HELPER_ANSWER");
    if (test && *test) {
        char p[1200];
        snprintf(p, sizeof p, "%s.shown", journal);
        FILE *f = fopen(p, "wb");
        if (f) fputs(text, f), fclose(f);
        return !strcmp(test, "restart") ? AGAIN : !strcmp(test, "safe") ? SAFE : CLOSE;
    }
    // (RecompLauncher follows the process it started and has a report page of its own: no restart behind its back)
    const char *rl = getenv("RECOMPLAUNCHER");
    const bool launcher = rl && !strcmp(rl, "1");
    const SDL_MessageBoxButtonData all[] = {
        {SDL_MESSAGEBOX_BUTTON_ESCAPEKEY_DEFAULT, CLOSE, "Close"},
        {0, FOLDER, "Open log folder"},
        {again ? SDL_MESSAGEBOX_BUTTON_RETURNKEY_DEFAULT : 0, SAFE, "Restart without mods and cheats"},
        {again ? 0 : SDL_MESSAGEBOX_BUTTON_RETURNKEY_DEFAULT, AGAIN, "Restart"},
    };
    const SDL_MessageBoxData box = {SDL_MESSAGEBOX_ERROR, NULL, "SkywardRecomp", text, launcher ? 2 : 4, all, NULL};
    int pressed = CLOSE;
    if (!SDL_ShowMessageBox(&box, &pressed)) {
        SDL_ShowSimpleMessageBox(SDL_MESSAGEBOX_ERROR, "SkywardRecomp", text, NULL);
        return CLOSE;
    }
    return pressed;
}

int crash_helper_main(const char *journal, const char *pid) {
    char text[2400];
    int32_t before = 0;
    if (!crash_helper_wait(journal, (uint32_t)strtoul(pid, NULL, 10), text, sizeof text, &before)) return 0;
    for (;;) {
        const int b = ask(journal, text, before > 0);
        if (b == FOLDER) {  // <data>/crash/run-<pid>.txt: the logs are in <data>
            char url[1300];
            snprintf(url, sizeof url, "file://%s%s", journal[0] == '/' ? "" : "/", journal);
            for (char *c = url; *c; c++) if (*c == '\\') *c = '/';
            for (int up = 0; up < 2; up++) { char *s = strrchr(url, '/'); if (s) *s = 0; }
            SDL_OpenURL(url);
            continue;
        }
        if (b == AGAIN || b == SAFE) return crash_helper_restart(b == SAFE) ? 0 : 1;
        return 0;
    }
}
