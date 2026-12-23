// The settings of a randomizer's generator (sshd-rando), read from the generator's own settings list, kept per player, and written
// as the generator's config file (SKY-95). Header-only and pure: tools/test_rando.c runs it headless.
//
// SkywardRecomp ships none of the generator's data files. The player has the generator (an app folder the launcher runs as a separate
// program) and its settings list (data/settings_list.yaml, a copy of the version they use); this reads that file at run time and
// shows each setting it finds. A setting the file lacks is not shown, one it has that we have never seen is shown like the rest,
// so a newer generator needs no change here. The list is regular: one entry per setting, with the choices as two parallel lists
// (what the file calls options: the keys the generator reads, with a sentence of help each; and pretty_options: the names to show).
//
//   - name: item_pool
//     default_option: standard
//     pretty_name: Item Pool
//     pretty_options:
//       - Minimal
//       - Standard
//     options:
//       - minimal: "No item upgrades ..."
//       - standard: "All of Gondo's ..."
//
// Banner comments ("## Gameplay Options ##") between entries name the sections.
#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    char key[64];    // what the generator reads
    char label[96];  // what the player sees
    char *help;      // a sentence or more (owned; may be NULL)
} RandoOpt;

typedef struct {
    char name[64];
    char label[128];
    int section;  // index in RandoSchema.section
    int def;      // index of the default option (a range: its default value)
    int n;
    RandoOpt *o;
    bool range;   // a number from lo to hi, not a choice (the list's one option, "0-10"): the value is the number
    int lo, hi;
} RandoSetting;

typedef struct {
    RandoSetting *s;
    int n;
    char section[12][64];
    int nsections;
} RandoSchema;

static inline void rando_schema_free(RandoSchema *sc) {
    for (int i = 0; i < sc->n; i++) {
        for (int k = 0; k < sc->s[i].n; k++) free(sc->s[i].o[k].help);
        free(sc->s[i].o);
    }
    free(sc->s);
    memset(sc, 0, sizeof *sc);
}

static inline char *rando_trim(char *s) {
    while (*s == ' ' || *s == '\t') s++;
    size_t n = strlen(s);
    while (n && (s[n - 1] == ' ' || s[n - 1] == '\t' || s[n - 1] == '\r' || s[n - 1] == '\n')) s[--n] = 0;
    return s;
}
// "text" or 'text' -> text (a backslash-quote inside a double-quoted one is the quote; two single quotes are one)
static inline void rando_unquote(char *s) {
    size_t n = strlen(s);
    if (n >= 2 && (s[0] == '"' || s[0] == '\'') && s[n - 1] == s[0]) {
        char q = s[0];
        size_t o = 0;
        for (size_t i = 1; i + 1 < n; i++) {
            if (q == '"' && s[i] == '\\' && i + 2 < n && (s[i + 1] == '"' || s[i + 1] == '\\')) i++;
            else if (q == '\'' && s[i] == '\'' && i + 2 < n && s[i + 1] == '\'') i++;
            s[o++] = s[i];
        }
        s[o] = 0;
    }
}
// a trailing " # comment" of a plain or quoted value goes (a "#" inside quotes stays)
static inline void rando_strip_comment(char *s) {
    char *p = s;
    if (*s == '"' || *s == '\'') {
        char q = *s;
        p = strchr(s + 1, q);
        while (p && q == '"' && p[-1] == '\\') p = strchr(p + 1, q);
        if (!p) return;
        p++;
    }
    for (; *p; p++)
        if (*p == '#' && (p == s || p[-1] == ' ' || p[-1] == '\t')) {
            *p = 0;
            rando_trim(s);
            return;
        }
}
static inline void rando_copy(char *dst, size_t cap, const char *src) { snprintf(dst, cap, "%s", src); }

static inline RandoOpt *rando_opt_add(RandoSetting *s, int *cap) {
    if (s->n == *cap) *cap = *cap ? *cap * 2 : 4, s->o = (RandoOpt *)realloc(s->o, sizeof *s->o * (size_t)*cap);
    RandoOpt *o = &s->o[s->n++];
    memset(o, 0, sizeof *o);
    return o;
}

// Reads the settings list. false = the file is missing or holds no setting (why: a short message).
static inline bool rando_schema_load(const char *path, RandoSchema *sc, char *why, size_t why_size) {
    memset(sc, 0, sizeof *sc);
    FILE *f = fopen(path, "rb");
    if (!f) {
        if (why_size) snprintf(why, why_size, "the generator's settings list is missing");
        return false;
    }
    char line[8192];
    enum { NONE, LABELS, OPTIONS } mode = NONE;
    RandoSetting *cur = NULL;
    int scap = 0, ocap = 0, nlabels = 0, nkeys = 0, section = 0;
    bool help_open = false;  // (a double-quoted help that goes on over the next lines)
    char defaults[2048][64];  // (default_option of each setting, resolved when its entry ends)
    sc->nsections = 1;
    rando_copy(sc->section[0], sizeof sc->section[0], "Settings");
    bool section_named = false;
    while (fgets(line, sizeof line, f)) {
        char *t = rando_trim(line);
        int indent = (int)(t - line);
        if (!*t) continue;
        if (*t == '#') {  // "## Gameplay Options ##": the next entries' section
            if (!strncmp(t, "## ", 3)) {
                char name[64];
                rando_copy(name, sizeof name, t + 3);
                size_t n = strlen(name);
                while (n && (name[n - 1] == '#' || name[n - 1] == ' ')) name[--n] = 0;
                if (n && sc->nsections < 12) {
                    if (!section_named) sc->nsections = 0;  // (the placeholder goes with the first real name)
                    section_named = true;
                    rando_copy(sc->section[sc->nsections], sizeof sc->section[0], name);
                    section = sc->nsections++;
                }
            }
            continue;
        }
        if (!strncmp(t, "- name:", 7) && indent == 0) {
            if (sc->n == scap) scap = scap ? scap * 2 : 64, sc->s = (RandoSetting *)realloc(sc->s, sizeof *sc->s * (size_t)scap);
            cur = &sc->s[sc->n];
            memset(cur, 0, sizeof *cur);
            char *v = rando_trim(t + 7);
            rando_unquote(v);
            rando_copy(cur->name, sizeof cur->name, v);
            rando_copy(cur->label, sizeof cur->label, v);
            cur->section = section;
            defaults[sc->n < 2048 ? sc->n : 2047][0] = 0;
            sc->n++;
            ocap = 0;
            nlabels = nkeys = 0;
            mode = NONE;
            continue;
        }
        if (!cur) continue;
        if (*t == '-' && (t[1] == ' ' || t[1] == 0)) {  // a list item of pretty_options or options
            char *v = rando_trim(t + 1);
            if (mode == LABELS) {
                rando_strip_comment(v);
                rando_unquote(v);
                if (nlabels < cur->n) rando_copy(cur->o[nlabels].label, sizeof cur->o[nlabels].label, v);
                else {  // (labels before keys: make the slots now, the keys fill them)
                    RandoOpt *o = rando_opt_add(cur, &ocap);
                    rando_copy(o->label, sizeof o->label, v);
                }
                nlabels++;
            } else if (mode == OPTIONS) {
                char *colon = v;
                if (*v == '"' || *v == '\'') {  // (a quoted key, e.g. "off": ...)
                    char q = *v;
                    colon = strchr(v + 1, q);
                    colon = colon ? strchr(colon, ':') : NULL;
                } else {
                    colon = strchr(v, ':');
                }
                char key[64] = "", *desc = NULL;
                if (colon) {
                    *colon = 0;
                    rando_copy(key, sizeof key, rando_trim(v));
                    rando_unquote(key);
                    desc = rando_trim(colon + 1);
                } else {
                    rando_copy(key, sizeof key, v);
                    rando_unquote(key);
                }
                RandoOpt *o;
                if (nkeys < cur->n) o = &cur->o[nkeys];
                else o = rando_opt_add(cur, &ocap);
                rando_copy(o->key, sizeof o->key, key);
                help_open = false;
                if (desc && *desc) {
                    size_t dl = strlen(desc);
                    if (*desc == '"' && (dl < 2 || desc[dl - 1] != '"')) desc++, help_open = true;
                    else rando_unquote(desc);
                    free(o->help);
                    o->help = strdup(desc);
                }
                nkeys++;
            }
            continue;
        }
        char *colon = strchr(t, ':');
        if (colon && indent <= 4 && colon > t && !strchr(" \"'<", *t) && (mode == NONE || indent <= 2)) {
            *colon = 0;
            char *key = rando_trim(t), *val = rando_trim(colon + 1);
            rando_strip_comment(val);
            rando_unquote(val);
            if (!strcmp(key, "default_option")) {
                int idx = sc->n - 1 < 2048 ? sc->n - 1 : 2047;
                rando_copy(defaults[idx], sizeof defaults[idx], val);
                mode = NONE;
            } else if (!strcmp(key, "pretty_name")) {
                rando_copy(cur->label, sizeof cur->label, val);
                mode = NONE;
            } else if (!strcmp(key, "pretty_options")) {
                mode = LABELS;
            } else if (!strcmp(key, "options")) {
                mode = OPTIONS;
            } else {
                mode = NONE;
            }
            continue;
        }
        if (mode == OPTIONS && nkeys > 0 && nkeys <= cur->n && cur->o[nkeys - 1].help) {  // (help carried onto another line)
            char *v = rando_trim(t);
            size_t vl = strlen(v);
            if (help_open && vl && v[vl - 1] == '"') v[vl - 1] = 0, help_open = false;
            size_t a = strlen(cur->o[nkeys - 1].help), b = strlen(v);
            char *m = (char *)realloc(cur->o[nkeys - 1].help, a + b + 2);
            if (m) {
                m[a] = ' ';
                memcpy(m + a + 1, v, b + 1);
                cur->o[nkeys - 1].help = m;
            }
        }
    }
    fclose(f);
    // "On Fi", "On Gossip Stones": a label that only makes sense under the setting above gets that one's name in front
    const char *above = "";
    for (int i = 0; i < sc->n; i++) {
        if (strncmp(sc->s[i].label, "On ", 3)) {
            above = sc->s[i].label;
        } else if (*above) {
            char l[sizeof sc->s[i].label];
            snprintf(l, sizeof l, "%.60s: %.60s", above, sc->s[i].label);
            l[strlen(l) - strlen(sc->s[i].label)] = 'o';
            rando_copy(sc->s[i].label, sizeof sc->s[i].label, l);
        }
    }
    // keep the settings that can be chosen from (two or more options), and resolve each default
    int out = 0;
    for (int i = 0; i < sc->n; i++) {
        RandoSetting *s = &sc->s[i];
        for (int k = 0; k < s->n; k++)
            if (!s->o[k].key[0]) rando_copy(s->o[k].key, sizeof s->o[k].key, s->o[k].label);  // (labels only: the label is the key)
        for (int k = 0; k < s->n; k++)
            if (!s->o[k].label[0]) rando_copy(s->o[k].label, sizeof s->o[k].label, s->o[k].key);
        s->def = 0;
        for (int k = 0; k < s->n; k++)
            if (i < 2048 && !strcmp(s->o[k].key, defaults[i])) s->def = k;
        int lo, hi;
        char rest;
        if (s->n == 1 && sscanf(s->o[0].key, "%d-%d%c", &lo, &hi, &rest) == 2 && lo <= hi) {  // a range: "0-10"
            s->range = true, s->lo = lo, s->hi = hi;
            s->def = i < 2048 && defaults[i][0] ? atoi(defaults[i]) : lo;
            s->def = s->def < lo ? lo : s->def > hi ? hi : s->def;
        }
        if (s->n < 1) {
            free(s->o);
            continue;
        }
        if (out != i) sc->s[out] = *s;
        out++;
    }
    sc->n = out;
    if (!sc->n) {
        if (why_size) snprintf(why, why_size, "no settings found in %s", path);
        rando_schema_free(sc);
        return false;
    }
    return true;
}

static inline int rando_schema_find(const RandoSchema *sc, const char *name) {
    for (int i = 0; i < sc->n; i++)
        if (!strcmp(sc->s[i].name, name)) return i;
    return -1;
}

// ---- what the generator starts from when its config names no list: the items in the bag and the checks that never hold anything
// useful. Kept here so the page can show them; a config whose lists are unchanged leaves them out, and the generator uses its own.
typedef struct {
    const char *name, *group;
    int max, def;
} RandoItem;
static const RandoItem rando_items[] = {
    {"Progressive Beetle", "Gear", 4, 0}, {"Progressive Slingshot", "Gear", 2, 0}, {"Bomb Bag", "Gear", 1, 0},
    {"Progressive Bow", "Gear", 3, 0}, {"Clawshots", "Gear", 1, 0}, {"Whip", "Gear", 1, 0}, {"Gust Bellows", "Gear", 1, 0},
    {"Progressive Bug Net", "Gear", 2, 0}, {"Progressive Mitts", "Gear", 2, 0}, {"Water Dragon's Scale", "Gear", 1, 0},
    {"Fireshield Earrings", "Gear", 1, 0}, {"Hylian Shield", "Gear", 1, 1}, {"Progressive Pouch", "Gear", 5, 1},
    {"Empty Bottle", "Gear", 5, 0}, {"Progressive Wallet", "Gear", 4, 0}, {"Extra Wallet", "Gear", 3, 0},
    {"Spiral Charge", "Gear", 1, 0}, {"Scrapper", "Gear", 1, 1},
    {"Goddess's Harp", "Songs", 1, 0}, {"Ballad of the Goddess", "Songs", 1, 0}, {"Farore's Courage", "Songs", 1, 0},
    {"Din's Power", "Songs", 1, 0}, {"Nayru's Wisdom", "Songs", 1, 0}, {"Song of the Hero Part", "Songs", 4, 0},
    {"Emerald Tablet", "Story", 1, 0}, {"Ruby Tablet", "Story", 1, 0}, {"Amber Tablet", "Story", 1, 0},
    {"Stone of Trials", "Story", 1, 0}, {"Sea Chart", "Story", 1, 0}, {"Key Piece", "Story", 5, 0},
    {"Life Tree Fruit", "Story", 1, 0}, {"Life Tree Seedling", "Story", 1, 0}, {"Triforce of Courage", "Story", 1, 0},
    {"Triforce of Power", "Story", 1, 0}, {"Triforce of Wisdom", "Story", 1, 0},
    {"Gratitude Crystal", "Quests", 15, 0}, {"Gratitude Crystal Pack", "Quests", 13, 0}, {"Group of Tadtones", "Quests", 17, 0},
    {"Beedle's Insect Cage", "Quests", 1, 0}, {"Cawlin's Letter", "Quests", 1, 0}, {"Rattle", "Quests", 1, 0},
    {"Skyview Temple Map", "Dungeon maps", 1, 1}, {"Earth Temple Map", "Dungeon maps", 1, 1},
    {"Lanayru Mining Facility Map", "Dungeon maps", 1, 1}, {"Ancient Cistern Map", "Dungeon maps", 1, 1},
    {"Sandship Map", "Dungeon maps", 1, 1}, {"Fire Sanctuary Map", "Dungeon maps", 1, 1}, {"Sky Keep Map", "Dungeon maps", 1, 1},
    {"Lanayru Caves Small Key", "Dungeon keys", 2, 0}, {"Skyview Temple Small Key", "Dungeon keys", 2, 0},
    {"Lanayru Mining Facility Small Key", "Dungeon keys", 1, 0}, {"Ancient Cistern Small Key", "Dungeon keys", 2, 0},
    {"Sandship Small Key", "Dungeon keys", 2, 0}, {"Fire Sanctuary Small Key", "Dungeon keys", 3, 0},
    {"Sky Keep Small Key", "Dungeon keys", 1, 0}, {"Skyview Temple Boss Key", "Dungeon keys", 1, 0},
    {"Earth Temple Boss Key", "Dungeon keys", 1, 0}, {"Lanayru Mining Facility Boss Key", "Dungeon keys", 1, 0},
    {"Ancient Cistern Boss Key", "Dungeon keys", 1, 0}, {"Sandship Boss Key", "Dungeon keys", 1, 0},
    {"Fire Sanctuary Boss Key", "Dungeon keys", 1, 0},
};
enum { RANDO_ITEMS_N = sizeof rando_items / sizeof *rando_items };
static const char *const rando_skips[] = {
    "Knight Academy - Deliver Kikwi to Owlan", "Upper Skyloft - 600 Points in Pumpkin Pull", "Central Skyloft - Peatrice's Love",
    "Batreaux's House - 70 Gratitude Crystals First Reward", "Batreaux's House - 70 Gratitude Crystals Second Reward",
    "Batreaux's House - 80 Gratitude Crystals Reward", "Beedle's Airshop - 600 Rupee Item", "Beedle's Airshop - 1200 Rupee Item",
    "Beedle's Airshop - 800 Rupee Item", "Beedle's Airshop - 1600 Rupee Item", "Beedle's Airshop - 1000 Rupee Item",
    "Lumpy Pumpkin - Harp Duet with Kina", "Lumpy Pumpkin - Deliver Mogma to Kina",
    "Fun Fun Island - 500 Rupees in Dodoh's High Dive", "The Sky - Form a Swirrell Ring above Volcanic Island",
    "The Sky - Form a Swirrell Ring above Lumpy Pumpkin", "The Sky - Form a Swirrell Ring above Bamboo Island",
    "Inside the Thunderhead - Song from Levias", "Bug Heaven - 10 Bugs in 3 Minutes",
    "Flooded Faron Woods - Water Dragon's Reward", "Lanayru Gorge - Boss Rush 4 Bosses", "Lanayru Gorge - Boss Rush 8 Bosses",
    "Shipyard - Heart Stopping Rickety Coaster Track in 1'05", "The Goddess's Silent Realm - Collect all Tears Reward",
    "Farore's Silent Realm - Collect all Tears Reward", "Nayru's Silent Realm - Collect all Tears Reward",
    "Din's Silent Realm - Collect all Tears Reward",
};
enum { RANDO_SKIPS_N = sizeof rando_skips / sizeof *rando_skips };

// ---- a list of names (the skipped checks)
typedef struct {
    char **v;
    int n, cap;
} RandoNames;
static inline int rando_names_find(const RandoNames *l, const char *s) {
    for (int i = 0; i < l->n; i++)
        if (!strcmp(l->v[i], s)) return i;
    return -1;
}
static inline void rando_names_add(RandoNames *l, const char *s) {
    if (!*s || rando_names_find(l, s) >= 0) return;
    if (l->n == l->cap) l->cap = l->cap ? l->cap * 2 : 32, l->v = (char **)realloc(l->v, sizeof *l->v * (size_t)l->cap);
    l->v[l->n++] = strdup(s);
}
static inline void rando_names_remove(RandoNames *l, const char *s) {
    int i = rando_names_find(l, s);
    if (i < 0) return;
    free(l->v[i]);
    memmove(l->v + i, l->v + i + 1, sizeof *l->v * (size_t)(--l->n - i));
}
static inline void rando_names_free(RandoNames *l) {
    for (int i = 0; i < l->n; i++) free(l->v[i]);
    free(l->v);
    memset(l, 0, sizeof *l);
}

// The checks a generator has (its data/locations.yaml): the "- name:" of each entry.
static inline bool rando_locations_load(const char *path, RandoNames *out) {
    memset(out, 0, sizeof *out);
    FILE *f = fopen(path, "rb");
    if (!f) return false;
    char line[512];
    while (fgets(line, sizeof line, f)) {
        if (strncmp(line, "- name:", 7)) continue;
        char *v = rando_trim(line + 7);
        rando_strip_comment(v);
        rando_unquote(v);
        if (out->n == out->cap) out->cap = out->cap ? out->cap * 2 : 1024, out->v = (char **)realloc(out->v, sizeof *out->v * (size_t)out->cap);
        out->v[out->n++] = strdup(v);
    }
    fclose(f);
    return out->n > 0;
}

// ---- what the player chose. choice: an option's index per setting (a range's: its number), or RANDO_RANDOM: the generator picks.
enum { RANDO_RANDOM = -1 };
typedef struct {
    char seed[96];    // "" = a new one every time
    char preset[64];  // the style it started from (an id of rando_presets, or a saved preset's name)
    bool spoiler;     // write the spoiler log
    int *choice;
    int start[RANDO_ITEMS_N];
    RandoNames skip;
} RandoConfig;

static inline void rando_config_free(RandoConfig *c) {
    free(c->choice);
    rando_names_free(&c->skip);
    memset(c, 0, sizeof *c);
}
static inline void rando_config_defaults(const RandoSchema *sc, RandoConfig *c) {  // (the seed and the preset's name stay)
    free(c->choice);
    c->choice = (int *)calloc((size_t)sc->n + 1, sizeof(int));
    for (int i = 0; i < sc->n; i++) c->choice[i] = sc->s[i].def;
    for (int i = 0; i < RANDO_ITEMS_N; i++) c->start[i] = rando_items[i].def;
    rando_names_free(&c->skip);
    for (int i = 0; i < RANDO_SKIPS_N; i++) rando_names_add(&c->skip, rando_skips[i]);
    c->spoiler = true;
}
static inline void rando_config_copy(const RandoSchema *sc, RandoConfig *to, const RandoConfig *from) {
    rando_config_free(to);
    *to = *from;
    to->choice = (int *)malloc(sizeof(int) * ((size_t)sc->n + 1));
    memcpy(to->choice, from->choice, sizeof(int) * (size_t)sc->n);
    memset(&to->skip, 0, sizeof to->skip);
    for (int i = 0; i < from->skip.n; i++) rando_names_add(&to->skip, from->skip.v[i]);
}
static inline bool rando_skip_same(const RandoNames *a, const RandoNames *b) {
    if (a->n != b->n) return false;
    for (int i = 0; i < a->n; i++)
        if (rando_names_find(b, a->v[i]) < 0) return false;
    return true;
}
// How many things differ between two configs (each setting, each starting item, the skipped checks as one, the spoiler log).
static inline int rando_config_diff(const RandoSchema *sc, const RandoConfig *a, const RandoConfig *b) {
    int n = a->spoiler != b->spoiler;
    for (int i = 0; i < sc->n; i++) n += a->choice[i] != b->choice[i];
    for (int i = 0; i < RANDO_ITEMS_N; i++) n += a->start[i] != b->start[i];
    return n + !rando_skip_same(&a->skip, &b->skip);
}
// A few settings make no sense as "random": the language, and a damage of up to 80 times.
static inline bool rando_can_random(const RandoSetting *s) {
    return (s->range || s->n > 1) && strcmp(s->name, "language") && strcmp(s->name, "damage_multiplier");
}
static inline bool rando_set_value(const RandoSchema *sc, RandoConfig *c, const char *name, const char *value) {
    int i = rando_schema_find(sc, name);
    if (i < 0) return false;
    const RandoSetting *s = &sc->s[i];
    if (!strcmp(value, "random") && rando_can_random(s)) return c->choice[i] = RANDO_RANDOM, true;
    if (s->range) {
        char *end;
        long v = strtol(value, &end, 10);
        if (end == value) return false;
        return c->choice[i] = v < s->lo ? s->lo : v > s->hi ? s->hi : (int)v, true;
    }
    for (int k = 0; k < s->n; k++)
        if (!strcmp(s->o[k].key, value)) return c->choice[i] = k, true;
    return false;
}

// ---- one text for the settings file, a saved preset, a built-in preset and a share code. One statement each:
//   seed <text>  /  preset <id>  /  spoiler off  /  set <setting> <option>  /  start <item>*<count>  /  skip <check>  /
//   unskip <check>  /  nostart  /  noskip  /  shortcuts <option> (every shortcut_ setting)
// Only what differs from the generator's defaults is written. false = not understood (a setting this version doesn't have).
static inline bool rando_config_line(const RandoSchema *sc, RandoConfig *c, const char *line) {
    char buf[256];
    rando_copy(buf, sizeof buf, line);
    char *t = rando_trim(buf), *a = strchr(t, ' ');
    if (!*t) return true;
    if (a) *a++ = 0, a = rando_trim(a);
    if (!strcmp(t, "nostart")) return memset(c->start, 0, sizeof c->start), true;
    if (!strcmp(t, "noskip")) return rando_names_free(&c->skip), true;
    if (!a) return !strcmp(t, "seed") ? (c->seed[0] = 0, true) : false;
    if (!strcmp(t, "seed")) return rando_copy(c->seed, sizeof c->seed, a), true;
    if (!strcmp(t, "preset")) return rando_copy(c->preset, sizeof c->preset, a), true;
    if (!strcmp(t, "spoiler")) return c->spoiler = strcmp(a, "off") != 0, true;
    if (!strcmp(t, "skip")) return rando_names_add(&c->skip, a), true;
    if (!strcmp(t, "unskip")) return rando_names_remove(&c->skip, a), true;
    if (!strcmp(t, "set")) {
        char *v = strchr(a, ' ');
        if (!v) return false;
        *v++ = 0;
        return rando_set_value(sc, c, a, rando_trim(v));
    }
    if (!strcmp(t, "shortcuts")) {
        bool ok = false;
        for (int i = 0; i < sc->n; i++)
            if (!strncmp(sc->s[i].name, "shortcut_", 9)) ok = rando_set_value(sc, c, sc->s[i].name, a) || ok;
        return ok;
    }
    if (!strcmp(t, "start")) {
        char *x = strrchr(a, '*');
        int n = x ? atoi(x + 1) : 1;
        if (x) *x = 0;
        for (int i = 0; i < RANDO_ITEMS_N; i++)
            if (!strcmp(rando_items[i].name, a)) return c->start[i] = n < 0 ? 0 : n > rando_items[i].max ? rando_items[i].max : n, true;
    }
    return false;
}
// Statements separated by line ends or ';'. Returns how many were not understood.
static inline int rando_config_parse(const RandoSchema *sc, RandoConfig *c, const char *text) {
    int bad = 0;
    while (*text) {
        size_t n = strcspn(text, ";\r\n");
        char line[256];
        if (n < sizeof line) {
            memcpy(line, text, n), line[n] = 0;
            bad += !rando_config_line(sc, c, line);
        } else {
            bad++;
        }
        text += n;
        text += strspn(text, ";\r\n");
    }
    return bad;
}
// The config as statements, each followed by sep. The caller frees it.
static inline char *rando_config_text(const RandoSchema *sc, const RandoConfig *c, char sep, bool with_seed) {
    size_t cap = 4096 + (size_t)sc->n * 160 + (size_t)(c->skip.n + RANDO_SKIPS_N + RANDO_ITEMS_N) * 128, n = 0;
    char *out = (char *)malloc(cap);
    out[0] = 0;
#define RANDO_PUT(...) do { if (n < cap) n += (size_t)snprintf(out + n, cap - n, __VA_ARGS__); } while (0)
    if (with_seed && c->seed[0]) {
        char seed[96];
        rando_copy(seed, sizeof seed, c->seed);
        for (char *p = seed; *p; p++)
            if (*p == ';' || *p == '\n' || *p == '\r') *p = '-';
        RANDO_PUT("seed %s%c", seed, sep);
    }
    if (c->preset[0]) RANDO_PUT("preset %s%c", c->preset, sep);
    if (!c->spoiler) RANDO_PUT("spoiler off%c", sep);
    for (int i = 0; i < sc->n; i++) {
        const RandoSetting *s = &sc->s[i];
        if (c->choice[i] == s->def) continue;
        if (c->choice[i] == RANDO_RANDOM) RANDO_PUT("set %s random%c", s->name, sep);
        else if (s->range) RANDO_PUT("set %s %d%c", s->name, c->choice[i], sep);
        else RANDO_PUT("set %s %s%c", s->name, s->o[c->choice[i]].key, sep);
    }
    for (int i = 0; i < RANDO_ITEMS_N; i++)
        if (c->start[i] != rando_items[i].def) RANDO_PUT("start %s*%d%c", rando_items[i].name, c->start[i], sep);
    for (int i = 0; i < RANDO_SKIPS_N; i++)
        if (rando_names_find(&c->skip, rando_skips[i]) < 0) RANDO_PUT("unskip %s%c", rando_skips[i], sep);
    for (int i = 0; i < c->skip.n; i++) {
        bool def = false;
        for (int k = 0; k < RANDO_SKIPS_N && !def; k++) def = !strcmp(c->skip.v[i], rando_skips[k]);
        if (!def) RANDO_PUT("skip %s%c", c->skip.v[i], sep);
    }
#undef RANDO_PUT
    return out;
}
static inline char *rando_read_text(const char *path, size_t max) {
    FILE *f = fopen(path, "rb");
    if (!f) return NULL;
    char *b = (char *)malloc(max + 1);
    size_t n = fread(b, 1, max, f);
    fclose(f);
    b[n] = 0;
    return b;
}
// A settings file or a saved preset over the defaults. A file from before presets (no "preset" line) kept a seed the page had
// rolled by itself: that one goes, a new game gets a new seed.
static inline bool rando_config_load(const char *path, const RandoSchema *sc, RandoConfig *c) {
    c->seed[0] = c->preset[0] = 0;
    rando_config_defaults(sc, c);
    char *t = rando_read_text(path, 256 * 1024);
    if (!t) return false;
    rando_config_parse(sc, c, t);
    free(t);
    if (!c->preset[0]) c->seed[0] = 0;
    return true;
}
static inline bool rando_config_save(const char *path, const RandoSchema *sc, const RandoConfig *c, bool with_seed) {
    char tmp[1200];
    snprintf(tmp, sizeof tmp, "%s.tmp", path);
    char *t = rando_config_text(sc, c, '\n', with_seed);
    FILE *f = fopen(tmp, "wb");
    bool ok = f && fwrite(t, 1, strlen(t), f) == strlen(t);
    free(t);
    if (f) ok = fclose(f) == 0 && ok;
    if (ok) {
#ifdef _WIN32
        remove(path);  // (rename does not replace there)
#endif
        ok = rename(tmp, path) == 0;
    } else {
        remove(tmp);
    }
    return ok;
}

// ---- share codes: "SKYRANDO1;" and the statements. Text a player can paste in a chat; the seed and the settings make the same game
// on another PC with the same generator version.
#define RANDO_CODE "SKYRANDO1;"
static inline char *rando_code_make(const RandoSchema *sc, const RandoConfig *c, const char *version) {
    char *t = rando_config_text(sc, c, ';', true);
    size_t n = strlen(t) + 128;
    char *out = (char *)malloc(n);
    snprintf(out, n, RANDO_CODE "version %s;%s", version && *version ? version : "?", t);
    free(t);
    return out;
}
// false: not a code. bad: statements this generator doesn't know; version: the one it was made with.
static inline bool rando_code_read(const RandoSchema *sc, RandoConfig *c, const char *code, char *version, size_t version_size, int *bad) {
    while (*code == ' ' || *code == '\n' || *code == '\r' || *code == '\t') code++;
    if (strncmp(code, RANDO_CODE, sizeof RANDO_CODE - 1)) return false;
    code += sizeof RANDO_CODE - 1;
    if (version_size) version[0] = 0;
    if (!strncmp(code, "version ", 8)) {
        code += 8;
        size_t n = strcspn(code, ";");
        snprintf(version, version_size, "%.*s", (int)n, code);
        code += n;
    }
    c->seed[0] = c->preset[0] = 0;
    rando_config_defaults(sc, c);
    *bad = rando_config_parse(sc, c, code);
    return true;
}

// The generator's own files (a preset, a config.yaml someone shares): the settings and the two lists of its first world. The seed is
// taken too when seeded. false: the file holds none.
static inline bool rando_yaml_read(const char *path, const RandoSchema *sc, RandoConfig *c, bool seeded) {
    char *text = rando_read_text(path, 256 * 1024);
    if (!text) return false;
    c->seed[0] = c->preset[0] = 0;
    rando_config_defaults(sc, c);
    int found = 0, world = 0;
    enum { NOTHING, START, SKIP } list = NOTHING;
    for (char *l = strtok(text, "\n"); l; l = strtok(NULL, "\n")) {
        char *t = rando_trim(l);
        if (!*t || *t == '#') continue;
        if (*t == '-') {
            char *v = rando_trim(t + 1);
            rando_unquote(v);
            if (list == SKIP) rando_names_add(&c->skip, v);
            for (int i = 0; list == START && i < RANDO_ITEMS_N; i++)
                if (!strcmp(rando_items[i].name, v) && c->start[i] < rando_items[i].max) c->start[i]++;
            continue;
        }
        list = NOTHING;
        char *colon = strchr(t, ':');
        if (!colon) continue;
        *colon = 0;
        char *v = rando_trim(colon + 1);
        rando_strip_comment(v);
        rando_unquote(v);
        if (!strncmp(t, "World ", 6)) {
            if (++world > 1) break;
        } else if (!strcmp(t, "seed")) {
            if (seeded) rando_copy(c->seed, sizeof c->seed, v);
        } else if (!strcmp(t, "generate_spoiler_log")) {
            c->spoiler = strcmp(v, "false") != 0;
        } else if (!strcmp(t, "starting_inventory")) {
            memset(c->start, 0, sizeof c->start), list = START;
        } else if (!strcmp(t, "excluded_locations")) {
            rando_names_free(&c->skip), list = SKIP;
        } else {
            found += rando_set_value(sc, c, t, v);
        }
    }
    free(text);
    return found > 0;
}

// ---- the built-in styles: differences from the generator's defaults, so a setting a version lacks is simply not set
typedef struct {
    const char *id, *name, *level, *text, *spec;
} RandoPreset;
static const RandoPreset rando_presets[] = {
    {"beginner", "Beginner", "Easy",
     "Your first randomizer. Extra hearts and pouches, shortcuts open, plenty of hints. Two dungeons to clear.",
     "set starting_hearts 10;start Progressive Pouch*5;set skip_horde on;set minigame_difficulty guaranteed_win;shortcuts on;"
     "set allow_flying_at_night on;set unlock_all_groosenator_destinations on;set barren_hints_on_gossip_stones on"},
    {"classic", "Classic", "Normal",
     "The randomizer's standard rules. Chests, quests and shops are shuffled. Two dungeons to clear.", ""},
    {"adventure", "Adventure", "Harder",
     "More to find, dungeons behind other doors, keys spread over their region. Four dungeons to clear.",
     "set goddess_chest_shuffle on;set npc_closet_shuffle randomized;set rupee_shuffle beginner;set small_keys own_region;"
     "set boss_keys own_region;set randomize_dungeon_entrances on;set required_dungeons 4;set trial_treasure_shuffle 3;"
     "set random_starting_item_count 1;set path_hints 4;set barren_hints 3"},
    {"chaos", "Chaos", "Wild",
     "Everything is shuffled: items, keys, doors, even music. Traps included. For players who know the game well.",
     "set item_pool extra;set stamina_fruit_shuffle on;set npc_closet_shuffle randomized;set hidden_item_shuffle on;"
     "set rupee_shuffle advanced;set underground_rupee_shuffle on;set goddess_chest_shuffle on;set trial_treasure_shuffle 10;"
     "set tadtone_shuffle on;set small_keys anywhere;set lanayru_caves_keys anywhere;set boss_keys anywhere;set map_mode anywhere;"
     "set randomize_dungeon_entrances on;set randomize_trial_gate_entrances on;set randomize_interior_entrances on;"
     "set required_dungeons 6;set randomize_shop_prices on;set random_bottle_contents on;set trap_mode trapsome;"
     "set groose_traps on;set boss_key_puzzles random_orientation;set randomize_music shuffle_music;set path_hints 5;set barren_hints 4;"
     "set random_starting_item_count 2"},
};
enum { RANDO_PRESETS_N = sizeof rando_presets / sizeof *rando_presets };
static inline const RandoPreset *rando_preset_find(const char *id) {
    for (int i = 0; i < RANDO_PRESETS_N; i++)
        if (!strcmp(rando_presets[i].id, id)) return &rando_presets[i];
    return NULL;
}
static inline int rando_preset_apply(const RandoSchema *sc, RandoConfig *c, const RandoPreset *p) {  // (the seed stays)
    rando_config_defaults(sc, c);
    rando_copy(c->preset, sizeof c->preset, p->id);
    return rando_config_parse(sc, c, p->spec);
}

// ---- where a setting is shown: by what it is about, not by the order in the generator's file. One we have never seen: Other.
enum {
    RANDO_CAT_ITEMS, RANDO_CAT_DUNGEONS, RANDO_CAT_ENTRANCES, RANDO_CAT_START, RANDO_CAT_DIFFICULTY, RANDO_CAT_HINTS,
    RANDO_CAT_OPEN, RANDO_CAT_LOOKS, RANDO_CAT_TRICKS, RANDO_CAT_OTHER, RANDO_CATS_N
};
static inline int rando_category(const RandoSchema *sc, int i) {
    static const struct { const char *part; int cat; } by[] = {  // (the first that is in the name)
        {"logic_", RANDO_CAT_TRICKS}, {"back_in_time", RANDO_CAT_TRICKS}, {"shortcut_", RANDO_CAT_OPEN}, {"open_", RANDO_CAT_OPEN},
        {"groosenator", RANDO_CAT_OPEN}, {"flying_at_night", RANDO_CAT_OPEN}, {"hint", RANDO_CAT_HINTS},
        {"random_starting_statues", RANDO_CAT_ENTRANCES}, {"starting_spawn", RANDO_CAT_ENTRANCES}, {"entrances", RANDO_CAT_ENTRANCES},
        {"decouple", RANDO_CAT_ENTRANCES}, {"night_connections", RANDO_CAT_ENTRANCES}, {"starting", RANDO_CAT_START},
        {"start_with", RANDO_CAT_START}, {"full_wallet", RANDO_CAT_START}, {"trap", RANDO_CAT_DIFFICULTY},
        {"skip_", RANDO_CAT_DIFFICULTY}, {"damage", RANDO_CAT_DIFFICULTY}, {"ammo", RANDO_CAT_DIFFICULTY},
        {"spawn_hearts", RANDO_CAT_DIFFICULTY}, {"air_meter", RANDO_CAT_DIFFICULTY}, {"minigame", RANDO_CAT_DIFFICULTY},
        {"skyward_strike", RANDO_CAT_DIFFICULTY}, {"trial_object", RANDO_CAT_DIFFICULTY}, {"peatrice", RANDO_CAT_DIFFICULTY},
        {"dungeon", RANDO_CAT_DUNGEONS}, {"_keys", RANDO_CAT_DUNGEONS}, {"boss_key", RANDO_CAT_DUNGEONS}, {"map_mode", RANDO_CAT_DUNGEONS},
        {"skykeep", RANDO_CAT_DUNGEONS}, {"got_sword", RANDO_CAT_DUNGEONS}, {"_shuffle", RANDO_CAT_ITEMS}, {"item_pool", RANDO_CAT_ITEMS},
        {"shop", RANDO_CAT_ITEMS}, {"bottle", RANDO_CAT_ITEMS}, {"chest_type", RANDO_CAT_ITEMS},
    };
    if (strstr(sc->section[sc->s[i].section], "Cosmetic")) return RANDO_CAT_LOOKS;
    for (size_t k = 0; k < sizeof by / sizeof *by; k++)
        if (strstr(sc->s[i].name, by[k].part)) return by[k].cat;
    return RANDO_CAT_OTHER;
}

// A seed to start from: a word-like string the generator takes as is.
static inline void rando_random_seed(char *out, size_t cap, uint64_t entropy) {
    static const char *const a[] = {"Skyloft", "Faron", "Eldin", "Lanayru", "Ghirahim", "Fi", "Zelda", "Groose", "Kikwi", "Mogma",
                                    "Bokoblin", "Loftwing", "Beedle", "Gossip", "Goddess", "Sky", "Hylia", "Demise"};
    static const char *const b[] = {"Sword", "Harp", "Crystal", "Tablet", "Beetle", "Shield", "Key", "Song", "Storm", "Bird"};
    uint64_t x = entropy * 6364136223846793005ull + 1442695040888963407ull;
    x ^= x >> 29;
    snprintf(out, cap, "%s%s%u", a[(x >> 8) % (sizeof a / sizeof *a)], b[(x >> 24) % (sizeof b / sizeof *b)], (unsigned)((x >> 40) % 1000));
}

// ---- the generator's config file
static inline void rando_yaml_quoted(FILE *f, const char *s) {  // 'text' (a quote inside is doubled)
    fputc('\'', f);
    for (; *s; s++) {
        if (*s == '\'') fputc('\'', f);
        if (*s != '\n' && *s != '\r') fputc(*s, f);
    }
    fputc('\'', f);
}


// What the generator reads from config.yaml in its folder. A list the player left alone is not written: the generator then uses its
// own (writing it empty would start the player without the shield, the pouch and the maps, and put items behind the longest quests).
static inline bool rando_config_write(const char *path, const RandoSchema *sc, const RandoConfig *c, const char *seed) {
    FILE *f = fopen(path, "wb");
    if (!f) return false;
    fputs("seed: ", f);
    rando_yaml_quoted(f, seed);
    fprintf(f, "\ngenerate_spoiler_log: %s\nuse_plandomizer: false\nplandomizer_file: None\nWorld 1:\n", c->spoiler ? "true" : "false");
    for (int i = 0; i < sc->n; i++) {
        char num[16];
        snprintf(num, sizeof num, "%d", c->choice[i]);
        fprintf(f, "  %s: ", sc->s[i].name);
        rando_yaml_quoted(f, c->choice[i] == RANDO_RANDOM ? "random" : sc->s[i].range ? num : sc->s[i].o[c->choice[i]].key);
        fputc('\n', f);
    }
    bool start = false, skip = c->skip.n != RANDO_SKIPS_N;
    int items = 0;
    for (int i = 0; i < RANDO_ITEMS_N; i++) start = start || c->start[i] != rando_items[i].def, items += c->start[i];
    for (int i = 0; i < RANDO_SKIPS_N && !skip; i++) skip = rando_names_find(&c->skip, rando_skips[i]) < 0;
    if (start) {
        fputs(items ? "  starting_inventory:\n" : "  starting_inventory: []\n", f);
        for (int i = 0; i < RANDO_ITEMS_N; i++)
            for (int k = 0; k < c->start[i]; k++) fputs("  - ", f), rando_yaml_quoted(f, rando_items[i].name), fputc('\n', f);
    }
    if (skip) {
        fputs(c->skip.n ? "  excluded_locations:\n" : "  excluded_locations: []\n", f);
        for (int i = 0; i < c->skip.n; i++) fputs("  - ", f), rando_yaml_quoted(f, c->skip.v[i]), fputc('\n', f);
    }
    return fclose(f) == 0;
}
