// The developer-verified mod list: see mods_verified.h.
#include "mods_verified.h"

#include "mods_http.h"
#include "mods_json.h"
#include "mods_verified_data.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define LIST_URL "https://raw.githubusercontent.com/Ramasanjaya22/SkywardRecomp/main/mods-verified.json"
enum { LIST_MAX = 256 << 10 };

static const char *item(const ModsJson *j, int i, const char *key) {
    char path[64];
    snprintf(path, sizeof path, "mods[%d]/%s", i, key);
    const char *v = mods_json_get(j, path);
    return v ? v : "";
}

bool mods_verified_parse(const char *text, size_t len, ModsVerifiedList *out) {
    memset(out, 0, sizeof *out);
    ModsJson j;
    char err[160];
    if (!mods_json_parse(text, len, &j, err, sizeof err)) return false;
    const char *format = mods_json_get(&j, "format"), *updated = mods_json_get(&j, "updated");
    bool ok = format && !strcmp(format, "1") && updated;  // (another format: written for a later app)
    if (ok) out->updated = strtoull(updated, NULL, 10);
    for (int i = 0; ok && out->n < MODS_VERIFIED_MAX; i++) {
        const int id = atoi(item(&j, i, "id")), file_id = atoi(item(&j, i, "file"));
        const char *md5 = item(&j, i, "md5");
        if (!id) break;
        if (id < 0 || file_id <= 0 || strlen(md5) != 32) continue;  // (never a badge for a file that isn't named exactly)
        ModsVerified *v = &out->items[out->n++];
        v->id = id, v->file_id = file_id;
        snprintf(v->md5, sizeof v->md5, "%s", md5);
        snprintf(v->app, sizeof v->app, "%s", item(&j, i, "app"));
        v->at = strtoull(item(&j, i, "at"), NULL, 10);
        snprintf(v->note, sizeof v->note, "%s", item(&j, i, "note"));
    }
    mods_json_free(&j);
    return ok;
}

typedef struct { char *p; size_t n; } Text;
static bool text_sink(const void *b, size_t n, uint64_t total, void *user) {
    (void)total;
    Text *t = (Text *)user;
    if (t->n + n > LIST_MAX) return false;
    memcpy(t->p + t->n, b, n), t->n += n;
    return true;
}

// Takes the list in t when it is a good one and newer than what out holds.
static bool take(const Text *t, ModsVerifiedList *scratch, ModsVerifiedList *out) {
    if (!mods_verified_parse(t->p, t->n, scratch)) return false;
    if (scratch->updated > out->updated) *out = *scratch;
    return true;
}

void mods_verified_load(const char *root, bool net, ModsVerifiedList *out) {
    if (!mods_verified_parse(kModsVerified, sizeof kModsVerified - 1, out)) memset(out, 0, sizeof *out);
    ModsVerifiedList *scratch = (ModsVerifiedList *)malloc(sizeof *scratch);
    Text t = {(char *)malloc(LIST_MAX), 0};
    char path[1100], tmp[1110];
    snprintf(path, sizeof path, "%s/cache/mods/verified.json", root && *root ? root : ".");
    snprintf(tmp, sizeof tmp, "%s.tmp", path);
    if (scratch && t.p) {
        FILE *f = fopen(path, "rb");
        if (f) {
            t.n = fread(t.p, 1, LIST_MAX, f);
            fclose(f);
            take(&t, scratch, out);
        }
        ModsHttpOpts o;
        mods_http_defaults(&o);
        o.max_bytes = LIST_MAX, o.timeout_ms = 10000;
        char err[160];
        t.n = 0;
        if (net && mods_http_get(LIST_URL, &o, text_sink, &t, err, sizeof err) && take(&t, scratch, out) && (f = fopen(tmp, "wb"))) {
            bool ok = fwrite(t.p, 1, t.n, f) == t.n;
            if (fclose(f)) ok = false;
            remove(path);  // (Windows does not rename over a file)
            if (!ok || rename(tmp, path)) remove(tmp);
        }
    }
    free(t.p), free(scratch);
}

const ModsVerified *mods_verified_find(const ModsVerifiedList *l, int id, int file_id, const char *md5) {
    const ModsVerified *best = NULL;
    for (int i = 0; id > 0 && i < l->n; i++) {
        const ModsVerified *v = &l->items[i];
        if (v->id != id || (file_id && v->file_id != file_id)) continue;
        if (md5 && *md5 && strcmp(md5, v->md5)) continue;
        if (!best || v->at > best->at) best = v;
    }
    return best;
}
