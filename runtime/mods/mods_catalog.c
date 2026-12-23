// GameBanana mod list for the launcher. One Index request returns name, author, category and preview for every mod;
// the list is cached as JSON so a later launch (or an offline one) needs no network. The download file is resolved
// separately, once, when the player installs.
#include "mods_catalog.h"

#include "mods_http.h"
#include "mods_json.h"

#include <ctype.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>

enum { LIST_CAP = 50, BUF_CAP = 4 << 20, CACHE_TTL = 3600 };

typedef struct { char *buf; size_t len, cap; } Buf;

static bool buf_sink(const void *p, size_t n, uint64_t total, void *u) {
    (void)total;
    Buf *b = (Buf *)u;
    if (b->len + n + 1 > b->cap) return false;
    memcpy(b->buf + b->len, p, n);
    b->len += n;
    b->buf[b->len] = 0;
    return true;
}

static bool fetch(const char *url, Buf *b, char *err, size_t err_size) {
    b->buf = (char *)malloc(BUF_CAP);
    if (!b->buf) { snprintf(err, err_size, "the mod list couldn't be read"); return false; }
    b->len = 0, b->cap = BUF_CAP;
    ModsHttpOpts opts;
    mods_http_defaults(&opts);
    opts.max_bytes = BUF_CAP;
    opts.timeout_ms = 20000;
    bool ok = mods_http_get(url, &opts, buf_sink, b, err, err_size);
    if (!ok) { free(b->buf); b->buf = NULL; }
    return ok;
}

void mods_catalog_free(ModsCatalog *c) {
    if (!c) return;
    free(c->items);
    c->items = NULL, c->n = c->cap = 0;
}

static bool push(ModsCatalog *c, const ModsCatalogItem *it) {
    if (c->n == c->cap) {
        int cap = c->cap ? c->cap * 2 : 16;
        ModsCatalogItem *items = (ModsCatalogItem *)realloc(c->items, (size_t)cap * sizeof *items);
        if (!items) return false;
        c->items = items, c->cap = cap;
    }
    c->items[c->n++] = *it;
    return true;
}

// Formats runtime/mods/arch_safe.c can unpack. A multi-part rar arrives as one file per part; the resolver below
// groups them and the manager downloads all the parts.
static bool ends_archive(const char *s) {
    size_t n = strlen(s);
    if (n >= 4 && !strcasecmp(s + n - 4, ".zip")) return true;
    if (n >= 3 && !strcasecmp(s + n - 3, ".7z")) return true;
    return n >= 4 && !strcasecmp(s + n - 4, ".rar");
}

// "pack.part2.rar" -> 2 and the stem "pack" that every part of the set shares. 0 when the name is not a part.
static int rar_part_number(const char *name, char *stem, size_t stem_n) {
    for (const char *p = name; p[0] && p[1] && p[2] && p[3]; p++) {
        if (tolower((unsigned char)p[0]) != 'p' || tolower((unsigned char)p[1]) != 'a' ||
            tolower((unsigned char)p[2]) != 'r' || tolower((unsigned char)p[3]) != 't')
            continue;
        const char *d = p + 4;
        if (*d < '0' || *d > '9') continue;
        long v = 0;
        while (*d >= '0' && *d <= '9') v = v * 10 + (*d++ - '0');
        if (*d != '.' || v < 1 || v > MODS_MAX_PARTS) continue;
        size_t head = (size_t)(p - name);
        if (head >= stem_n) head = stem_n - 1;
        memcpy(stem, name, head);
        stem[head] = 0;
        return (int)v;
    }
    return 0;
}

static const char *json_str(const ModsJson *j, const char *at, const char *key) {
    char path[MODS_JSON_PATH];
    snprintf(path, sizeof path, "%s%s%s", at, *at ? "/" : "", key);
    const char *v = mods_json_get(j, path);
    return v && *v && strcmp(v, "null") ? v : NULL;
}
static uint64_t json_u64(const ModsJson *j, const char *at, const char *key) {
    const char *v = json_str(j, at, key);
    return v ? strtoull(v, NULL, 10) : 0;
}

// ---------------------------------------------------------------- list (one request)
static void parse_index(const char *text, size_t len, ModsCatalog *c, char *err, size_t err_size) {
    ModsJson j;
    if (!mods_json_parse(text, len, &j, err, err_size)) return;
    for (int i = 0; i < LIST_CAP; i++) {
        char path[128];
        snprintf(path, sizeof path, "_aRecords[%d]/_idRow", i);
        const char *id = mods_json_get(&j, path);
        if (!id) break;
        ModsCatalogItem it;
        memset(&it, 0, sizeof it);
        it.id = (int)strtol(id, NULL, 10);
        snprintf(path, sizeof path, "_aRecords[%d]/_sName", i);
        const char *name = mods_json_get(&j, path);
        if (!name || !*name) continue;
        snprintf(it.name, sizeof it.name, "%s", name);
        snprintf(path, sizeof path, "_aRecords[%d]/_aSubmitter/_sName", i);
        const char *author = mods_json_get(&j, path);
        if (author) snprintf(it.author, sizeof it.author, "%s", author);
        snprintf(path, sizeof path, "_aRecords[%d]/_aRootCategory/_sName", i);
        const char *cat = mods_json_get(&j, path);
        if (cat) snprintf(it.category, sizeof it.category, "%s", cat);
        snprintf(path, sizeof path, "_aRecords[%d]", i);
        it.likes = (int)json_u64(&j, path, "_nLikeCount");
        it.views = (int)json_u64(&j, path, "_nViewCount");
        it.added = json_u64(&j, path, "_tsDateAdded");
        it.modified = json_u64(&j, path, "_tsDateModified");
        char img[160];
        snprintf(img, sizeof img, "_aRecords[%d]/_aPreviewMedia/_aImages[0]", i);
        const char *base = json_str(&j, img, "_sBaseUrl"), *file = json_str(&j, img, "_sFile530");
        if (!file) file = json_str(&j, img, "_sFile220");
        if (!file) file = json_str(&j, img, "_sFile");
        if (base && file && !strncmp(base, "https://", 8))
            snprintf(it.image, sizeof it.image, "%s/%s", base, file);
        if (!push(c, &it)) break;
    }
    mods_json_free(&j);
}

static bool read_all(const char *path, Buf *b) {
    FILE *f = fopen(path, "rb");
    if (!f) return false;
    if (fseek(f, 0, SEEK_END)) { fclose(f); return false; }
    long sz = ftell(f);
    if (sz < 0) { fclose(f); return false; }
    rewind(f);
    b->len = (size_t)sz, b->cap = b->len + 1;
    b->buf = (char *)malloc(b->cap);
    if (!b->buf || fread(b->buf, 1, b->len, f) != b->len) { free(b->buf); b->buf = NULL; fclose(f); return false; }
    b->buf[b->len] = 0;
    fclose(f);
    return true;
}

static void write_all(const char *path, const Buf *b) {
    char tmp[1200];
    snprintf(tmp, sizeof tmp, "%s.tmp", path);
    FILE *f = fopen(tmp, "wb");
    if (!f) return;
    bool ok = fwrite(b->buf, 1, b->len, f) == b->len;
    if (fclose(f)) ok = false;
    remove(path);  // (Windows does not rename over a file)
    if (!ok || rename(tmp, path)) remove(tmp);
}

static bool cache_fresh(const char *path) {
    struct stat st;
    if (stat(path, &st)) return false;
    return (time_t)st.st_mtime + CACHE_TTL > time(NULL);
}

bool mods_catalog_fetch(ModsCatalog *c, const char *root, char *err, size_t err_size) {
    if (err && err_size) err[0] = 0;
    if (!c) return false;
    mods_catalog_free(c);
    char cache[1100] = {0};
    if (root && *root) snprintf(cache, sizeof cache, "%s/cache/mods/catalog2.json", root);
    Buf b = {0};
    bool from_net = false;
    bool got = *cache && cache_fresh(cache) && read_all(cache, &b);
    if (!got) {
        // The filtered v11 list carries every SS HD mod in one response; the old Core list is a fallback.
        static const char *const url =
            "https://gamebanana.com/apiv11/Mod/Index?_aFilters%5BGeneric_Game%5D=12657&_nPerpage=50&_nPage=1"
            "&_csvProperties=_idRow,_sName,_aSubmitter,_aPreviewMedia,_aRootCategory,_nLikeCount,_nViewCount,_tsDateAdded,"
            "_tsDateModified";
        if (fetch(url, &b, err, err_size)) {
            got = from_net = true;
        } else if (*cache && read_all(cache, &b)) {
            got = true;  // offline or the API is down: an older list still beats an empty page
        }
    }
    if (!got) {
        if (err && err_size && !err[0]) snprintf(err, err_size, "the mod list couldn't be downloaded (check your connection)");
        return false;
    }
    parse_index(b.buf, b.len, c, err, err_size);
    if (from_net && c->n && *cache) {  // a failed or empty response is never cached as fresh
        write_all(cache, &b);
    }
    free(b.buf);
    if (!c->n) {
        if (err && err_size && !err[0]) snprintf(err, err_size, "no mods were found");
        mods_catalog_free(c);
        return false;
    }
    return true;
}

// ---------------------------------------------------------------- one mod's page
typedef struct { char *out; size_t n, cap; } Text;

static void text_ch(Text *t, char c) {
    if (t->n + 1 < t->cap) t->out[t->n++] = c;
}
// One code point in what the UI font can draw (Latin-1): typographic marks become their plain form, the rest is dropped.
static void text_cp(Text *t, uint32_t cp) {
    if (cp == 0x2018 || cp == 0x2019) cp = '\'';
    else if (cp == 0x201C || cp == 0x201D) cp = '"';
    else if (cp == 0x2013 || cp == 0x2014 || cp == 0x2022) cp = '-';
    else if (cp == 0xA0) cp = ' ';
    if (cp == 0x2026) text_ch(t, '.'), text_ch(t, '.'), text_ch(t, '.');
    else if (cp == '\n' || (cp >= 0x20 && cp < 0x7F)) text_ch(t, (char)cp);
    else if (cp > 0xA0 && cp <= 0xFF && t->n + 2 < t->cap) text_ch(t, (char)(0xC0 | (cp >> 6))), text_ch(t, (char)(0x80 | (cp & 63)));
}
static uint32_t utf8_next(const unsigned char **p) {
    const unsigned char *s = *p;
    int more = s[0] >= 0xF0 ? 3 : s[0] >= 0xE0 ? 2 : s[0] >= 0xC0 ? 1 : 0;
    uint32_t cp = more == 3 ? s[0] & 7u : more == 2 ? s[0] & 15u : more == 1 ? s[0] & 31u : s[0];
    for (s++; more && (*s & 0xC0) == 0x80; more--) cp = cp << 6 | (*s++ & 63u);
    *p = s;
    return cp;
}
static bool tag_is(const char *tag, const char *name) {  // "br", "br/", "br class=..."
    size_t n = strlen(name);
    return !strncasecmp(tag, name, n) && !isalnum((unsigned char)tag[n]);
}
// The author's HTML as plain text: line ends for breaks and blocks, "- " for list items, no other markup.
static void html_text(const char *html, char *out, size_t cap) {
    Text t = {out, 0, cap};
    const unsigned char *p = (const unsigned char *)html;
    while (*p) {
        if (*p == '<') {
            const char *tag = (const char *)p + 1, *end = strchr(tag, '>');
            if (!end) break;
            if (tag_is(tag, "br") || tag_is(tag, "/p") || tag_is(tag, "/div") || tag_is(tag, "/li") || tag_is(tag, "/ul") ||
                (tag[0] == '/' && (tag[1] == 'h' || tag[1] == 'H') && isdigit((unsigned char)tag[2])))
                text_ch(&t, '\n');
            else if (tag_is(tag, "li"))
                text_ch(&t, '-'), text_ch(&t, ' ');
            p = (const unsigned char *)end + 1;
        } else if (*p == '&') {
            static const struct { const char *name; uint32_t cp; } ent[] = {
                {"&amp;", '&'}, {"&lt;", '<'}, {"&gt;", '>'}, {"&quot;", '"'}, {"&apos;", '\''}, {"&nbsp;", ' '}};
            size_t k = 0, n = sizeof ent / sizeof *ent;
            while (k < n && strncmp((const char *)p, ent[k].name, strlen(ent[k].name))) k++;
            if (k < n) {
                text_cp(&t, ent[k].cp), p += strlen(ent[k].name);
            } else if (p[1] == '#') {
                bool hex = p[2] == 'x' || p[2] == 'X';
                char *end;
                unsigned long cp = strtoul((const char *)p + (hex ? 3 : 2), &end, hex ? 16 : 10);
                text_cp(&t, (uint32_t)cp);
                p = (const unsigned char *)(*end == ';' ? end + 1 : end);
            } else {
                text_ch(&t, '&'), p++;
            }
        } else if (*p == '\r' || *p == '\n' || *p == '\t') {
            text_ch(&t, ' '), p++;  // (a line end in the source is a space, as in a browser)
        } else {
            text_cp(&t, utf8_next(&p));
        }
    }
    out[t.n] = 0;
    // tidy: no space runs, no space around a line end, at most one empty line, none at either end
    size_t w = 0;
    int nl = 2;
    for (size_t r = 0; r < t.n; r++) {
        char c = out[r];
        if (c == '\n') {
            while (w && out[w - 1] == ' ') w--;
            if (nl++ < 2) out[w++] = c;
        } else if (c == ' ') {
            if (w && out[w - 1] != ' ' && out[w - 1] != '\n') out[w++] = c;
        } else {
            out[w++] = c, nl = 0;
        }
    }
    while (w && (out[w - 1] == '\n' || out[w - 1] == ' ')) w--;
    out[w] = 0;
}

// A quoted JSON string's contents (from after the quote) without its escapes. Returns malloc'd text.
static char *json_unescape(const char *s, size_t n) {
    char *out = (char *)malloc(n * 3 / 2 + 1);  // (\uXXXX, six bytes, becomes at most three)
    if (!out) return NULL;
    size_t w = 0;
    for (size_t i = 0; i < n; i++) {
        if (s[i] != '\\' || i + 1 >= n) { out[w++] = s[i]; continue; }
        char e = s[++i];
        if (e == 'u' && i + 4 < n) {
            char hex[5] = {s[i + 1], s[i + 2], s[i + 3], s[i + 4], 0};
            unsigned cp = (unsigned)strtoul(hex, NULL, 16);
            i += 4;
            if (cp >= 0xD800 && cp < 0xE000) continue;  // (half of an emoji: the font has none)
            if (cp < 0x80) { if (cp) out[w++] = (char)cp; }
            else if (cp < 0x800) out[w++] = (char)(0xC0 | cp >> 6), out[w++] = (char)(0x80 | (cp & 63));
            else out[w++] = (char)(0xE0 | cp >> 12), out[w++] = (char)(0x80 | (cp >> 6 & 63)), out[w++] = (char)(0x80 | (cp & 63));
        } else {
            out[w++] = e == 'n' || e == 'r' || e == 't' ? ' ' : e;
        }
    }
    out[w] = 0;
    return out;
}

// The JSON reader refuses a document with a string over 2 KB, and an author's text often is: every long string is
// emptied in place, and the page's own text is handed out first.
static size_t take_long_strings(char *buf, size_t len, char **text) {
    enum { LONG = MODS_JSON_VALUE / 2 };
    static const char key[] = "\"_sText\":";
    size_t w = 0;
    for (size_t r = 0; r < len;) {
        if (buf[r] != '"') { buf[w++] = buf[r++]; continue; }
        size_t e = r + 1;
        while (e < len && buf[e] != '"') e += buf[e] == '\\' ? 2 : 1;
        if (e >= len) break;  // cut short: the reader says so
        size_t k = w;
        while (k && buf[k - 1] == ' ') k--;
        bool is_text = !*text && k >= sizeof key - 1 && !memcmp(buf + k - (sizeof key - 1), key, sizeof key - 1);
        if (is_text) *text = json_unescape(buf + r + 1, e - r - 1);
        if (is_text || e - r > LONG) buf[w++] = '"', buf[w++] = '"';
        else memmove(buf + w, buf + r, e + 1 - r), w += e + 1 - r;
        r = e + 1;
    }
    buf[w] = 0;
    return w;
}

static int newest_first(const void *a, const void *b) {
    const ModsFileInfo *x = (const ModsFileInfo *)a, *y = (const ModsFileInfo *)b;
    return x->added < y->added ? 1 : x->added > y->added ? -1 : 0;
}

bool mods_catalog_details_parse(char *buf, size_t len, ModsDetails *out, char *err, size_t err_size) {
    memset(out, 0, sizeof *out);
    char *text = NULL;
    len = take_long_strings(buf, len, &text);
    ModsJson j;
    bool ok = mods_json_parse(buf, len, &j, err, err_size);
    if (ok && text) html_text(text, out->text, sizeof out->text);
    free(text);
    if (!ok) return false;
    out->id = (int)json_u64(&j, "", "_idRow");
    const char *v;
    if ((v = json_str(&j, "", "_sName"))) snprintf(out->name, sizeof out->name, "%s", v);
    if ((v = json_str(&j, "_aSubmitter", "_sName"))) snprintf(out->author, sizeof out->author, "%s", v);
    if ((v = json_str(&j, "_aCategory", "_sName"))) snprintf(out->category, sizeof out->category, "%s", v);
    if ((v = json_str(&j, "", "_sDescription"))) html_text(v, out->tagline, sizeof out->tagline);
    out->likes = (int)json_u64(&j, "", "_nLikeCount");
    out->views = (int)json_u64(&j, "", "_nViewCount");
    out->downloads = (int)json_u64(&j, "", "_nDownloadCount");
    out->added = json_u64(&j, "", "_tsDateAdded");
    out->modified = json_u64(&j, "", "_tsDateModified");
    char at[96];
    for (int i = 0; out->images_n < MODS_DETAIL_IMAGES; i++) {
        snprintf(at, sizeof at, "_aPreviewMedia/_aImages[%d]", i);
        const char *base = json_str(&j, at, "_sBaseUrl"), *file = json_str(&j, at, "_sFile530");
        if (!base) break;
        if (!file) file = json_str(&j, at, "_sFile");  // (only the first picture has a 530 px version)
        if (file && !strncmp(base, "https://", 8))
            snprintf(out->images[out->images_n++], sizeof out->images[0], "%s/%s", base, file);
    }
    for (int i = 0; out->files_n < MODS_DETAIL_FILES; i++) {
        snprintf(at, sizeof at, "_aFiles[%d]", i);
        if (!json_u64(&j, at, "_idRow")) break;
        const char *file = json_str(&j, at, "_sFile");
        if (!file || !ends_archive(file)) continue;
        char stem[256], other[256];
        int part = rar_part_number(file, stem, sizeof stem);
        if (part > 1) continue;  // (counted with its part 1)
        ModsFileInfo *f = &out->files[out->files_n++];
        f->file_id = (int)json_u64(&j, at, "_idRow");
        snprintf(f->name, sizeof f->name, "%s", file);
        if ((v = json_str(&j, at, "_sDescription"))) html_text(v, f->desc, sizeof f->desc);
        f->size = json_u64(&j, at, "_nFilesize");
        f->added = json_u64(&j, at, "_tsDateAdded");
        f->downloads = (int)json_u64(&j, at, "_nDownloadCount");
        if ((v = json_str(&j, at, "_sMd5Checksum")) && strlen(v) == 32) snprintf(f->md5, sizeof f->md5, "%s", v);
        for (int k = 0; part == 1; k++) {
            snprintf(at, sizeof at, "_aFiles[%d]", k);
            if (!json_u64(&j, at, "_idRow")) break;
            const char *more = json_str(&j, at, "_sFile");
            if (more && rar_part_number(more, other, sizeof other) > 1 && !strcmp(stem, other))
                f->size += json_u64(&j, at, "_nFilesize");
        }
    }
    qsort(out->files, (size_t)out->files_n, sizeof out->files[0], newest_first);
    mods_json_free(&j);
    if (!out->id) snprintf(err, err_size, "the mod's page couldn't be read");
    return out->id != 0;
}

bool mods_catalog_details(int id, const char *root, ModsDetails *out, char *err, size_t err_size) {
    if (err && err_size) err[0] = 0;
    char cache[1100] = {0}, url[128];
    if (root && *root) snprintf(cache, sizeof cache, "%s/cache/mods/page-%d.json", root, id);
    snprintf(url, sizeof url, "https://gamebanana.com/apiv11/Mod/%d/ProfilePage", id);
    Buf b = {0};
    bool from_net = false;
    bool got = *cache && cache_fresh(cache) && read_all(cache, &b);
    if (!got) got = from_net = fetch(url, &b, err, err_size);
    if (!got) got = *cache && read_all(cache, &b);  // offline: an older copy
    if (!got) return false;
    if (from_net && *cache) write_all(cache, &b);  // (before the parser changes it)
    bool ok = mods_catalog_details_parse(b.buf, b.len, out, err, err_size) && out->id == id;
    free(b.buf);
    if (!ok && *cache) remove(cache);  // never read a bad page twice
    if (!ok && err && err_size && !err[0]) snprintf(err, err_size, "the mod's page couldn't be read");
    return ok;
}

// ---------------------------------------------------------------- Linkle (pinned files)
const ModsLinkleMod mods_linkle[MODS_LINKLE_N] = {
    {646616, "Linkle of the Sky", "Natalie_Inkwell", "Linkle's model in place of Link's",
     {{"V2 feminine", 1699895},
      {"Hyrule Warriors", 1729175}},
     2, NULL, NULL, 0},
    {636393, "Female Protagonist Dialogue Mod", "Natalie_Inkwell", "Dialogue that speaks of the hero as a girl",
     {{NULL, 1627523}}, 1, NULL, NULL, 0},
    // The GameBanana file is only an empty folder; the voice bank is the mod page's Google Drive file.
    {676564, "RayStormThunder's Female Voice Mod", "Natalie_Inkwell", "A female voice for the hero (2 GB download)",
     {{NULL, 1699452}}, 1,
     "https://drive.usercontent.google.com/download?id=1Jzcaw6g-FQdIjQz5YQWnmsIYjAZHwikH&export=download&confirm=t",
     "romfs/Sound/WZSound.brsar", 2077238528ull},
};

// Resolve one mod's downloadable file set. `want_file_id` pins one file (a mod with several, like a model with
// variants); 0 keeps the old rule, the newest complete set wins. A multi-part rar arrives as one entry per part,
// in part order. `first_name` receives the first part's file name (what the unpacker opens). Reuses the same parser
// as the list. On failure err is a plain reason.
bool mods_catalog_resolve_parts(int id, int want_file_id, ModsParts *out, char *first_name, size_t first_size, char *err,
                                size_t err_size) {
    if (err && err_size) err[0] = 0;
    if (!out || !first_name || !first_size) return false;
    out->n = 0, out->size = 0;
    first_name[0] = 0;
    char api[512];
    snprintf(api, sizeof api,
             "https://api.gamebanana.com/Core/Item/Data?itemtype=Mod&itemid=%d"
             "&fields=Files().aFiles()&return_keys=1&format=json", id);
    Buf b;
    if (!fetch(api, &b, err, err_size)) return false;
    ModsJson j;
    bool ok = mods_json_parse(b.buf, b.len, &j, err, err_size);
    free(b.buf);
    if (!ok) return false;

    enum { MAX_CAND = 96 };
    typedef struct {
        int file_id, part;
        char name[256], stem[256], url[512], md5[33];
        uint64_t size, ts;
    } Cand;
    Cand c[MAX_CAND];
    int nc = 0;
    const char *prefix = "Files().aFiles()/";
    size_t plen = strlen(prefix);
    char path[MODS_JSON_PATH];
    for (int k = 0; k < j.n && nc < MAX_CAND; k++) {
        const char *p = j.items[k].path;
        if (strncmp(p, prefix, plen)) continue;
        const char *slash = strchr(p + plen, '/');
        if (!slash || strcmp(slash, "/_idRow")) continue;
        char row[32];
        size_t rn = (size_t)(slash - (p + plen));
        if (!rn || rn >= sizeof row) continue;
        memcpy(row, p + plen, rn), row[rn] = 0;
        snprintf(path, sizeof path, "Files().aFiles()/%s/_sFile", row);
        const char *file = mods_json_get(&j, path);
        if (!file || !ends_archive(file)) continue;
        snprintf(path, sizeof path, "Files().aFiles()/%s/_bIsArchived", row);
        const char *archived = mods_json_get(&j, path);
        if (archived && !strcmp(archived, "true")) continue;
        snprintf(path, sizeof path, "Files().aFiles()/%s/_sDownloadUrl", row);
        const char *dl = mods_json_get(&j, path);
        if (!dl || strncmp(dl, "https://", 8)) continue;
        Cand *x = &c[nc];
        memset(x, 0, sizeof *x);
        x->file_id = (int)strtol(row, NULL, 10);
        snprintf(x->name, sizeof x->name, "%s", file);
        snprintf(x->url, sizeof x->url, "%s", dl);
        x->part = rar_part_number(file, x->stem, sizeof x->stem);
        if (!x->part) snprintf(x->stem, sizeof x->stem, "%s", x->name), x->part = 1;  // a single file is its own set
        snprintf(path, sizeof path, "Files().aFiles()/%s/_tsDateAdded", row);
        const char *ts = mods_json_get(&j, path);
        x->ts = ts ? strtoull(ts, NULL, 10) : 0;
        snprintf(path, sizeof path, "Files().aFiles()/%s/_nFilesize", row);
        const char *sz = mods_json_get(&j, path);
        x->size = sz ? strtoull(sz, NULL, 10) : 0;
        snprintf(path, sizeof path, "Files().aFiles()/%s/_sMd5Checksum", row);
        const char *md5 = mods_json_get(&j, path);
        if (md5 && strlen(md5) == 32) snprintf(x->md5, sizeof x->md5, "%s", md5);
        nc++;
    }
    mods_json_free(&j);

    // The newest set wins. A set is usable only from part 1 and with every part present (count == highest part).
    int best_head = -1;
    uint64_t best_ts = 0;
    for (int i = 0; i < nc; i++) {
        if (c[i].part != 1) continue;
        uint64_t ts = 0;
        int maxp = 0, count = 0;
        for (int k = 0; k < nc; k++)
            if (!strcmp(c[k].stem, c[i].stem)) {
                count++;
                if (c[k].part > maxp) maxp = c[k].part;
                if (c[k].ts > ts) ts = c[k].ts;
            }
        if (count != maxp) continue;  // a part is missing or duplicated: not installable
        if (want_file_id && c[i].file_id != want_file_id) continue;  // the player picked one file of the mod
        if (best_head < 0 || ts >= best_ts) best_head = i, best_ts = ts;
    }
    if (best_head < 0) {
        if (err && err_size) snprintf(err, err_size, "this mod has no complete downloadable zip, 7z or rar");
        return false;
    }
    int maxp = 0;
    for (int k = 0; k < nc; k++)
        if (!strcmp(c[k].stem, c[best_head].stem) && c[k].part > maxp) maxp = c[k].part;
    for (int part = 1; part <= maxp && out->n < MODS_MAX_PARTS; part++)
        for (int k = 0; k < nc; k++)
            if (!strcmp(c[k].stem, c[best_head].stem) && c[k].part == part) {
                ModsPart *m = &out->parts[out->n++];
                m->file_id = c[k].file_id;
                snprintf(m->name, sizeof m->name, "%s", c[k].name);
                snprintf(m->url, sizeof m->url, "%s", c[k].url);
                snprintf(m->md5, sizeof m->md5, "%s", c[k].md5);
                m->size = c[k].size;
                out->size += c[k].size;
                break;
            }
    if (out->n != maxp) {
        if (err && err_size) snprintf(err, err_size, "this mod's files are split into too many parts");
        out->n = 0;
        return false;
    }
    snprintf(first_name, first_size, "%s", out->parts[0].name);
    return true;
}
