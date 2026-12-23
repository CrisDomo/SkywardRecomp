// Which save folder the game uses (runtime/services/fs.c, runtime/save_backup.c): the normal game's `save/`, or, while
// a randomizer code mod is the installed game code (runtime/codemods.h), `rando/<seed>/save/` for that seed.
//
// A randomizer save and a normal save are different worlds (item tables, flags): sharing `save/` made the game refuse
// the other's save or corrupt it. Each seed keeps its own folder too, so switching seeds does not touch another seed's
// progress. The seed name is the mod's folder under load/<title-id>/ (the name the Randomizer page gives the seed).
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

#include "codemods.h"

// "save" or "rando/<seed>/save": the save folder relative to the data root.
static inline void save_mode_set(const char *root, char *out, size_t n) {
    if (!out || !n) return;
    snprintf(out, n, "save");
    if (!root || !*root) return;
    char gd[1100];
    snprintf(gd, sizeof gd, "%s/extracted", root);
    CodeMods cm;
    if (!codemods_read(gd, &cm)) return;  // the game's own code (or none installed): the normal saves
    const char *p = cm.main_path[0] ? cm.main_path : cm.mod_path[0] ? cm.mod_path : cm.sdk_path;
    char title[96] = "";
    const char *l = p ? strstr(p, "/load/") : NULL;
    if (l) {
        l += 6;  // after "/load/"
        const char *tid_end = strchr(l, '/');
        const char *t = tid_end ? tid_end + 1 : NULL;
        const char *t_end = t ? strchr(t, '/') : NULL;
        if (t && t_end && t_end > t && (size_t)(t_end - t) < sizeof title - 1) {
            size_t k = (size_t)(t_end - t);
            memcpy(title, t, k), title[k] = 0;
            for (char *c = title; *c; c++)
                if (*c == '/' || *c == '\\' || *c == ':' || *c == '*' || *c == '?' || *c == '"' || *c == '<' || *c == '>' || *c == '|')
                    *c = '_';
        }
    }
    if (!title[0]) snprintf(title, sizeof title, "code-%.8s", cm.key[0] ? cm.key : "unknown");
    snprintf(out, n, "rando/%s/save", title);
}

static inline bool save_mode_is_rando(const char *set) { return set && !strncmp(set, "rando/", 6); }

// The seed title of a set path ("rando/<seed>/save" -> "<seed>"); "" for the normal set.
static inline void save_mode_title(const char *set, char *out, size_t n) {
    if (out && n) out[0] = 0;
    if (!save_mode_is_rando(set) || !out || !n) return;
    const char *s = set + 6, *e = strrchr(s, '/');
    if (!e) e = s + strlen(s);
    snprintf(out, n, "%.*s", (int)(e - s), s);
}

// The current save set for the UI: "Normal" or the seed title, with rando set true.
static inline void save_mode_label(const char *root, char *out, size_t n) {
    char set[400], title[96];
    save_mode_set(root, set, sizeof set);
    if (!save_mode_is_rando(set)) {
        snprintf(out, n, "Normal");
        return;
    }
    save_mode_title(set, title, sizeof title);
    snprintf(out, n, "%s", title);
}
