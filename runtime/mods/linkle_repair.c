// Port of `skytools linkle-v2-fix fix` + `fix-neck` (builder/crates/tools/src/linkle_mod_fix.rs)
// to the player runtime, run at mod install time (mods_install.c) so a freshly downloaded
// Linkle V2 archive lands already repaired instead of purple-necked. The logic is identical on
// purpose: infer each target object's true vertex layout from its primitive stream (verified
// against numVerts, zero tail padding, and every attribute array's element count), rewrite the
// stream/header to the vanilla COLOR0+TEX0 layout where it fits (otherwise align the header to
// the stream), then rewrite al/polygon1's stream to the vanilla 3-byte prefix layout with
// GX_LOAD_INDX_C loads (appended at the end of the BRRES, since its buffer is full).
// Signature-gated: an archive with no target models, or with nothing affected, is left untouched.
// A last pass (make_all_drawable, C only) covers every character mod, Pipit included: objects whose vertex layout the
// game skips without a draw call.
#include "linkle_repair.h"

#include <dirent.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/stat.h>

// ---------------------------------------------------------------- buffers / readers

typedef struct {
    uint8_t *p;
    size_t len, cap;
} Buf;

static int buf_reserve(Buf *b, size_t need) {
    if (need <= b->cap) return 1;
    size_t c = b->cap ? b->cap : 256;
    while (c < need) {
        if (c > SIZE_MAX / 2) return 0;
        c *= 2;
    }
    uint8_t *np = (uint8_t *)realloc(b->p, c);
    if (!np) return 0;
    b->p = np;
    b->cap = c;
    return 1;
}
static int buf_put(Buf *b, const void *src, size_t n) {
    if (!buf_reserve(b, b->len + n)) return 0;
    memcpy(b->p + b->len, src, n);
    b->len += n;
    return 1;
}
static int buf_zeros(Buf *b, size_t n) {
    if (!buf_reserve(b, b->len + n)) return 0;
    memset(b->p + b->len, 0, n);
    b->len += n;
    return 1;
}
static void buf_free(Buf *b) {
    free(b->p);
    b->p = NULL;
    b->len = b->cap = 0;
}
static char *dup_range(const uint8_t *s, size_t n) {
    char *p = (char *)malloc(n + 1);
    if (!p) return NULL;
    memcpy(p, s, n);
    p[n] = 0;
    return p;
}
static int rd16(const uint8_t *b, size_t n, size_t p, uint16_t *o) {
    if (p > n || n - p < 2) return 0;
    *o = (uint16_t)(((uint16_t)b[p] << 8) | b[p + 1]);
    return 1;
}
static int rd32(const uint8_t *b, size_t n, size_t p, uint32_t *o) {
    if (p > n || n - p < 4) return 0;
    *o = ((uint32_t)b[p] << 24) | ((uint32_t)b[p + 1] << 16) | ((uint32_t)b[p + 2] << 8) | b[p + 3];
    return 1;
}
static void wr16(uint8_t *b, size_t p, uint16_t v) {
    b[p] = (uint8_t)(v >> 8);
    b[p + 1] = (uint8_t)v;
}
static void wr32(uint8_t *b, size_t p, uint32_t v) {
    b[p] = (uint8_t)(v >> 24);
    b[p + 1] = (uint8_t)(v >> 16);
    b[p + 2] = (uint8_t)(v >> 8);
    b[p + 3] = (uint8_t)v;
}
static size_t align_up(size_t v, size_t a) { return (v + a - 1) & ~(a - 1); }

// ---------------------------------------------------------------- LZ11

static int lz11_decode(const uint8_t *src, size_t sn, Buf *out) {
    if (sn < 8 || src[0] != 0x11) return 0;
    size_t size = (size_t)src[1] | ((size_t)src[2] << 8) | ((size_t)src[3] << 16);
    size_t pos = 4;
    if (!size) {
        size = (size_t)src[4] | ((size_t)src[5] << 8) | ((size_t)src[6] << 16) | ((size_t)src[7] << 24);
        pos = 8;
    }
    if (!size || size > (512ull << 20)) return 0;
    if (!buf_reserve(out, size)) return 0;
    while (out->len < size) {
        if (pos >= sn) return 0;
        uint8_t flags = src[pos++];
        for (int bit = 7; bit >= 0; bit--) {
            if (out->len == size) break;
            if (!(flags & (1u << bit))) {
                if (pos >= sn) return 0;
                out->p[out->len++] = src[pos++];
                continue;
            }
            if (pos + 1 >= sn) return 0;
            size_t a = src[pos], bb = src[pos + 1];
            pos += 2;
            size_t hi = a >> 4, len, disp;
            if (hi >= 2) {
                len = hi + 1;
                disp = (((a & 0xf) << 8) | bb) + 1;
            } else if (hi == 0) {
                if (pos >= sn) return 0;
                size_t c = src[pos++];
                len = (((a & 0xf) << 4) | (bb >> 4)) + 0x11;
                disp = (((bb & 0xf) << 8) | c) + 1;
            } else {
                if (pos + 1 >= sn) return 0;
                size_t c = src[pos], d = src[pos + 1];
                pos += 2;
                len = (((a & 0xf) << 12) | (bb << 4) | (c >> 4)) + 0x111;
                disp = (((c & 0xf) << 8) | d) + 1;
            }
            if (disp > out->len || len > size - out->len) return 0;
            for (size_t i = 0; i < len; i++) out->p[out->len] = out->p[out->len - disp], out->len++;
        }
    }
    return 1;
}

// Literal-only encoder: always valid, just larger (the same trade the Rust tool makes).
static int lz11_encode(const uint8_t *d, size_t n, Buf *out) {
    uint8_t hdr[8];
    hdr[0] = 0x11;
    if (n <= 0xffffff) {
        hdr[1] = (uint8_t)n;
        hdr[2] = (uint8_t)(n >> 8);
        hdr[3] = (uint8_t)(n >> 16);
        if (!buf_put(out, hdr, 4)) return 0;
    } else {
        hdr[1] = hdr[2] = hdr[3] = 0;
        hdr[4] = (uint8_t)n;
        hdr[5] = (uint8_t)(n >> 8);
        hdr[6] = (uint8_t)(n >> 16);
        hdr[7] = (uint8_t)(n >> 24);
        if (!buf_put(out, hdr, 8)) return 0;
    }
    for (size_t i = 0; i < n; i += 8) {
        size_t chunk = n - i < 8 ? n - i : 8;
        uint8_t zero = 0;
        if (!buf_put(out, &zero, 1) || !buf_put(out, d + i, chunk)) return 0;
    }
    return 1;
}

// ---------------------------------------------------------------- U8 archives

typedef struct {
    char *name;
    size_t start, end;
} U8E;

static void u8e_free(U8E *e, size_t n) {
    if (!e) return;
    for (size_t i = 0; i < n; i++) free(e[i].name);
    free(e);
}

static int u8_parse(const uint8_t *b, size_t n, U8E **out, size_t *outn) {
    *out = NULL;
    *outn = 0;
    if (n < 0x20 || memcmp(b, "\x55\xaa\x38\x2d", 4)) return 0;
    uint32_t node_start32, header32, data_start32, count32;
    if (!rd32(b, n, 4, &node_start32) || !rd32(b, n, 8, &header32) || !rd32(b, n, 12, &data_start32)) return 0;
    size_t node_start = node_start32, name_end = node_start + header32, data_start = data_start32;
    if (!rd32(b, n, node_start + 8, &count32)) return 0;
    size_t count = count32;
    if (!count || count > 100000) return 0;
    size_t table_end = node_start + count * 12;
    if (table_end > name_end || name_end > data_start || data_start > n) return 0;
    const uint8_t *names = b + table_end;
    size_t names_len = name_end - table_end;

    U8E *entries = NULL;
    size_t en = 0, ecap = 0;
    size_t ends[256];
    char *prefs[256];
    int sp = 0;
    ends[0] = count;
    prefs[0] = dup_range((const uint8_t *)"", 0);
    if (!prefs[0]) return 0;
    sp = 1;
    int ok = 1;
    for (size_t i = 1; i < count && ok; i++) {
        while (sp > 0 && ends[sp - 1] <= i) free(prefs[--sp]);
        if (!sp) { ok = 0; break; }
        size_t p = node_start + i * 12;
        uint32_t type_name, a32, z32;
        if (!rd32(b, n, p, &type_name) || !rd32(b, n, p + 4, &a32) || !rd32(b, n, p + 8, &z32)) { ok = 0; break; }
        if (!type_name && !a32 && !z32) continue;  // (an unused node: some packers count more than they fill in)
        size_t kind = type_name >> 24;
        size_t noff = type_name & 0xffffff;
        if (noff >= names_len) { ok = 0; break; }
        size_t nl = 0;
        while (noff + nl < names_len && names[noff + nl]) nl++;
        if (noff + nl >= names_len) { ok = 0; break; }
        const char *prefix = prefs[sp - 1];
        size_t plen = strlen(prefix);
        char *path;
        if (!plen) {
            path = dup_range(names + noff, nl);
        } else {
            path = (char *)malloc(plen + 1 + nl + 1);
            if (path) {
                memcpy(path, prefix, plen);
                path[plen] = '/';
                memcpy(path + plen + 1, names + noff, nl);
                path[plen + 1 + nl] = 0;
            }
        }
        if (!path) { ok = 0; break; }
        if (kind == 1) {
            if (z32 <= i || z32 > count || sp >= 256) { free(path); ok = 0; break; }
            ends[sp] = z32;
            prefs[sp] = path;
            sp++;
        } else if (kind == 0) {
            size_t a = a32, z = z32;
            if (a < data_start || a + z < a || a + z > n) { free(path); ok = 0; break; }
            if (en == ecap) {
                size_t nc = ecap ? ecap * 2 : 16;
                U8E *ne = (U8E *)realloc(entries, nc * sizeof *ne);
                if (!ne) { free(path); ok = 0; break; }
                entries = ne;
                ecap = nc;
            }
            entries[en].name = path;
            entries[en].start = a;
            entries[en].end = a + z;
            en++;
        } else {
            free(path);
            ok = 0;
        }
    }
    while (sp > 0) free(prefs[--sp]);
    if (!ok) {
        u8e_free(entries, en);
        return 0;
    }
    *out = entries;
    *outn = en;
    return 1;
}

// (Some packers put every entry under a "." folder; the game finds those files all the same.)
static const char *u8_plain(const char *name) { return strncmp(name, "./", 2) ? name : name + 2; }
static const U8E *u8_find(const U8E *e, size_t n, const char *name) {
    for (size_t i = 0; i < n; i++)
        if (!strcmp(u8_plain(e[i].name), u8_plain(name))) return &e[i];
    return NULL;
}

// Rebuild `arch` with one file entry's payload replaced. Node order, directory spans and the
// name table are preserved from the input; only data offsets/sizes move (payloads 0x20-aligned).
static int u8_replace(const uint8_t *arch, size_t an, const char *target, const uint8_t *data, size_t dlen, Buf *out) {
    U8E *entries = NULL;
    size_t en = 0;
    if (!u8_parse(arch, an, &entries, &en)) return 0;
    int found = !!u8_find(entries, en, target);
    uint32_t node_start32, header32;
    int ok = found && rd32(arch, an, 4, &node_start32) && rd32(arch, an, 8, &header32);
    size_t count = 0, cursor = 0;
    uint32_t count32 = 0;
    if (ok) {
        ok = rd32(arch, an, node_start32 + 8, &count32);
        count = count32;
    }
    size_t *offs = NULL;
    size_t data_start = 0, total = 0;
    if (ok) {
        size_t header_size = header32;
        data_start = align_up((size_t)node_start32 + header_size, 0x20);
        offs = (size_t *)calloc(en ? en : 1, sizeof *offs);
        ok = !!offs;
        size_t cur = data_start;
        for (size_t i = 0; ok && i < en; i++) {
            cur = align_up(cur, 0x20);
            offs[i] = cur;
            cur += !strcmp(entries[i].name, target) ? dlen : entries[i].end - entries[i].start;
        }
        total = cur;
        ok = ok && buf_zeros(out, total);
    }
    if (ok) {
        size_t node_start = node_start32;
        size_t header_size = header32;
        size_t table_end = node_start + count * 12;
        size_t names_len = (node_start + header_size) - table_end;
        memcpy(out->p, arch, 16);
        wr32(out->p, 12, (uint32_t)data_start);
        // node records, with file offsets/sizes recomputed in node order
        cursor = 0;
        for (size_t i = 0; i < count; i++) {
            size_t p = node_start + i * 12;
            memcpy(out->p + p, arch + p, 12);
            uint32_t type_name;
            rd32(arch, an, p, &type_name);
            uint32_t a32, z32;
            rd32(arch, an, p + 4, &a32), rd32(arch, an, p + 8, &z32);
            if (i && !(type_name >> 24) && (type_name || a32 || z32)) {  // (not an unused node: u8_parse)
                const U8E *e = &entries[cursor];
                size_t sz = !strcmp(e->name, target) ? dlen : e->end - e->start;
                wr32(out->p, p + 4, (uint32_t)offs[cursor]);
                wr32(out->p, p + 8, (uint32_t)sz);
                cursor++;
            }
        }
        memcpy(out->p + table_end, arch + table_end, names_len);
        for (size_t i = 0; i < en; i++) {
            if (!strcmp(entries[i].name, target))
                memcpy(out->p + offs[i], data, dlen);
            else
                memcpy(out->p + offs[i], arch + entries[i].start, entries[i].end - entries[i].start);
        }
    }
    free(offs);
    u8e_free(entries, en);
    if (!ok) buf_free(out);
    return ok;
}

// ---------------------------------------------------------------- BRRES traversal

typedef struct {
    char *name;
    size_t pos;
} GE;
typedef struct {
    GE *v;
    size_t n;
} GL;

static void gl_free(GL *g) {
    if (!g) return;
    for (size_t i = 0; i < g->n; i++) free(g->v[i].name);
    free(g->v);
    g->v = NULL;
    g->n = 0;
}

static int group_entries(const uint8_t *b, size_t bn, size_t base, GL *out) {
    out->v = NULL;
    out->n = 0;
    uint32_t total32, declared32;
    if (!rd32(b, bn, base, &total32) || !rd32(b, bn, base + 4, &declared32)) return 0;
    size_t total = total32, declared = declared32;
    if (total < 0x18) return 0;
    size_t count = (total - 0x18) / 0x10;
    if (count > declared) count = declared;
    if (count > 100000) return 0;
    GE *v = (GE *)calloc(count ? count : 1, sizeof *v);
    if (!v) return 0;
    size_t got = 0;
    int ok = 1;
    for (size_t i = 0; i < count; i++) {
        size_t p = base + 0x18 + i * 0x10;
        uint16_t tag;
        uint32_t rn32, rel32;
        if (!rd16(b, bn, p, &tag) || !rd32(b, bn, p + 8, &rn32) || !rd32(b, bn, p + 12, &rel32)) { ok = 0; break; }
        if (tag == 0xffff) break;
        int32_t raw_name = (int32_t)rn32;
        if (raw_name == -65536) break;
        int64_t npos = (int64_t)base + raw_name;
        if (npos < 0 || (size_t)npos >= bn) { ok = 0; break; }
        size_t nl = 0;
        while ((size_t)npos + nl < bn && b[npos + nl]) nl++;
        if ((size_t)npos + nl >= bn) { ok = 0; break; }
        int64_t dpos = (int64_t)base + (int32_t)rel32;
        if (dpos < 0 || (size_t)dpos >= bn) { ok = 0; break; }
        v[got].name = dup_range(b + npos, nl);
        if (!v[got].name) { ok = 0; break; }
        v[got].pos = (size_t)dpos;
        got++;
    }
    if (!ok) {
        GL tmp = {v, got};
        gl_free(&tmp);
        return 0;
    }
    out->v = v;
    out->n = got;
    return 1;
}

static const GE *gl_find(const GL *g, const char *name) {
    for (size_t i = 0; i < g->n; i++)
        if (!strcmp(g->v[i].name, name)) return &g->v[i];
    return NULL;
}

static int ci_equal(const char *a, const char *b) {
    while (*a && *b) {
        char ca = *a, cb = *b;
        if (ca >= 'A' && ca <= 'Z') ca = (char)(ca - 'A' + 'a');
        if (cb >= 'A' && cb <= 'Z') cb = (char)(cb - 'A' + 'a');
        if (ca != cb) return 0;
        a++;
        b++;
    }
    return *a == *b;
}

// MDL0 group offset (index gi); returns 1 found, 0 absent, -1 malformed.
static int model_group(const uint8_t *b, size_t bn, size_t model, size_t msize, int gi, size_t *out) {
    uint32_t rel32;
    if (!rd32(b, bn, model + 0x10 + (size_t)gi * 4, &rel32)) return -1;
    int32_t rel = (int32_t)rel32;
    if (rel <= 0) return 0;
    size_t g = model + (size_t)rel;
    if (g < model || g + 8 < g || g + 8 > model + msize) return 0;
    *out = g;
    return 1;
}

// Element counts of a resource group (u16 at entry+0x1e); empty when the group is absent.
static int counts_of_group(const uint8_t *b, size_t bn, int have, size_t group, size_t **counts, size_t *n_out) {
    *counts = NULL;
    *n_out = 0;
    if (!have) return 1;
    GL g;
    if (!group_entries(b, bn, group, &g)) return -1;
    size_t *c = (size_t *)calloc(g.n ? g.n : 1, sizeof *c);
    if (!c) {
        gl_free(&g);
        return -1;
    }
    for (size_t i = 0; i < g.n; i++) {
        uint16_t v;
        if (!rd16(b, bn, g.v[i].pos + 0x1e, &v)) {
            free(c);
            gl_free(&g);
            return -1;
        }
        c[i] = v;
    }
    *n_out = g.n;
    gl_free(&g);
    *counts = c;
    return 1;
}

// Exact opaque-white (0xffffffff, RGBA8) entry index of a model's first color array.
// Returns 1 found (*white set), 0 none, -1 malformed.
static int find_white(const uint8_t *b, size_t bn, int have_entry, size_t ce, int *white) {
    *white = -1;
    if (!have_entry) return 0;
    uint32_t data_off, fmt;
    uint16_t count;
    if (!rd32(b, bn, ce + 8, &data_off) || !rd32(b, bn, ce + 0x18, &fmt) || !rd16(b, bn, ce + 0x1e, &count)) return -1;
    if (ce + 0x1c >= bn) return -1;
    if (fmt != 5 || b[ce + 0x1c] != 4) return 0;
    size_t start = ce + data_off;
    for (size_t i = 0; i < count; i++) {
        size_t p = start + i * 4;
        if (p + 4 > bn) return -1;
        if (b[p] == 0xff && b[p + 1] == 0xff && b[p + 2] == 0xff && b[p + 3] == 0xff) {
            *white = (int)i;
            return 1;
        }
    }
    return 0;
}

// Per-object "bound material reads a vertex UV above TEX0" flags (DrawOpa -> material DL scan).
// Returns a calloc'd bool array of length objs->n, or NULL on malformed input; a model without
// Defs/Materials/DrawOpa simply yields all-false.
static int *extra_uv_map(const uint8_t *b, size_t bn, const GL *defs, const GL *mats, const GL *objs) {
    int *out = (int *)calloc(objs->n ? objs->n : 1, sizeof *out);
    if (!out) return NULL;
    if (!defs || !mats) return out;
    const GE *draw = gl_find(defs, "DrawOpa");
    if (!draw) return out;
    size_t p = draw->pos;
    while (p < bn) {
        uint8_t cmd = b[p];
        if (cmd == 0x01) break;
        if (cmd == 0x02 || cmd == 0x03) {
            p += 5;
            continue;
        }
        if (cmd != 0x04) break;
        uint16_t mi, oi;
        if (!rd16(b, bn, p + 1, &mi) || !rd16(b, bn, p + 3, &oi)) break;
        p += 8;
        if (mi >= mats->n || oi >= objs->n) continue;
        size_t mat = mats->v[mi].pos;
        uint32_t dl32;
        if (!rd32(b, bn, mat + 0x3c, &dl32)) continue;
        int32_t dl_off = (int32_t)dl32;
        if (dl_off <= 0) continue;
        size_t dl_start = mat + (size_t)dl_off;
        size_t dl_end = dl_start + 0x200;
        if (dl_end > bn) dl_end = bn;
        if (dl_start > bn) continue;
        for (size_t off = dl_start; off + 9 <= dl_end; off++) {
            if (b[off] == 0x10 && b[off + 1] == 0 && b[off + 2] == 0 && b[off + 3] == 0x10 && b[off + 4] >= 0x41 && b[off + 4] <= 0x47) {
                uint32_t val;
                if (!rd32(b, bn, off + 5, &val)) break;
                if (((val >> 7) & 0x1f) >= 6) {
                    out[oi] = 1;
                    break;
                }
            }
        }
    }
    return out;
}

// ---------------------------------------------------------------- primitive streams

static size_t attr_size(uint32_t fmt) {
    switch (fmt & 3) {
        case 1:
        case 2: return 1;
        case 3: return 2;
        default: return 0;
    }
}
static size_t prefix_bytes(uint32_t cplo) {
    size_t n = (cplo & 1) ? 1 : 0;
    for (int i = 0; i < 8; i++) n += (cplo >> (1 + i)) & 1;
    return n;
}
static size_t vertex_stride(uint32_t cplo, uint32_t cphi) {
    size_t s = prefix_bytes(cplo) + attr_size(cplo >> 9) + attr_size(cplo >> 11) + attr_size(cplo >> 13) + attr_size(cplo >> 15);
    for (int i = 0; i < 8; i++) s += attr_size(cphi >> (i * 2));
    return s;
}
static size_t read_idx(const uint8_t *v, size_t off, uint32_t fmt) {
    if ((fmt & 3) == 2) return v[off];
    if ((fmt & 3) == 3) return ((size_t)v[off] << 8) | v[off + 1];
    return (size_t)-1;
}

typedef struct {
    int kind; /* 0 = load (raw 5 bytes), 1 = draw */
    uint8_t load[5];
    int cmd;
    uint16_t count;
    size_t vstart;
} PC;
typedef struct {
    PC *v;
    size_t n, cap;
} PCL;

static void pcl_free(PCL *c) {
    free(c->v);
    c->v = NULL;
    c->n = c->cap = 0;
}
static int pcl_push(PCL *c, const PC *pc) {
    if (c->n == c->cap) {
        size_t nc = c->cap ? c->cap * 2 : 32;
        PC *nv = (PC *)realloc(c->v, nc * sizeof *nv);
        if (!nv) return 0;
        c->v = nv;
        c->cap = nc;
    }
    c->v[c->n++] = *pc;
    return 1;
}

// Parse a GX primitive buffer at a candidate stride: 1 on success (and *used_out set),
// 0 if any command is malformed or the vertex total differs from `expect`.
static int parse_prim(const uint8_t *buf, size_t bn, size_t stride, size_t expect, PCL *out, size_t *used_out) {
    out->v = NULL;
    out->n = out->cap = 0;
    if (!stride) return 0;
    size_t p = 0, total = 0, used = 0;
    int ok = 1;
    while (p < bn) {
        uint8_t cmd = buf[p];
        PC pc;
        memset(&pc, 0, sizeof pc);
        if (cmd == 0x00) {
            p += 1;
        } else if (cmd == 0x20 || cmd == 0x28 || cmd == 0x30 || cmd == 0x38) {
            if (p + 5 > bn) { ok = 0; break; }
            pc.kind = 0;
            memcpy(pc.load, buf + p, 5);
            if (!pcl_push(out, &pc)) { ok = 0; break; }
            p += 5;
            used = p;
        } else if (cmd == 0x80 || cmd == 0x90 || cmd == 0x98 || cmd == 0xa0 || cmd == 0xa8 || cmd == 0xb0 || cmd == 0xb8) {
            if (p + 3 > bn) { ok = 0; break; }
            uint16_t count;
            if (!rd16(buf, bn, p + 1, &count)) { ok = 0; break; }
            size_t vs = p + 3;
            size_t need = (size_t)count * stride;
            if (need / stride != count || vs + need < vs || vs + need > bn) { ok = 0; break; }
            pc.kind = 1;
            pc.cmd = cmd;
            pc.count = count;
            pc.vstart = vs;
            if (!pcl_push(out, &pc)) { ok = 0; break; }
            total += count;
            p = vs + need;
            used = p;
        } else {
            ok = 0;
            break;
        }
    }
    if (ok && total != expect) ok = 0;
    if (ok) {
        for (size_t i = used; i < bn; i++)
            if (buf[i]) { ok = 0; break; }
    }
    if (!ok) {
        pcl_free(out);
        return 0;
    }
    *used_out = used;
    return 1;
}

static int bounds_ok(const uint8_t *buf, size_t bn, const PCL *cmds, size_t stride, size_t pfx, uint32_t posfmt,
                     uint32_t nrmfmt, uint32_t colfmt, const uint32_t *texfmts, int ntex, size_t poscnt,
                     size_t nrmcnt, size_t colcnt, const size_t *uvcounts, size_t uvn, size_t uv0) {
    size_t possz = attr_size(posfmt), nrmsz = attr_size(nrmfmt), colsz = attr_size(colfmt);
    for (size_t ci = 0; ci < cmds->n; ci++) {
        const PC *c = &cmds->v[ci];
        if (c->kind != 1) continue;
        for (size_t vi = 0; vi < c->count; vi++) {
            const uint8_t *v = buf + c->vstart + vi * stride;
            if (read_idx(v, pfx, posfmt) >= poscnt) return 0;
            if (read_idx(v, pfx + possz, nrmfmt) >= nrmcnt) return 0;
            if (colfmt && read_idx(v, pfx + possz + nrmsz, colfmt) >= colcnt) return 0;
            size_t o = pfx + possz + nrmsz + colsz;
            for (int ti = 0; ti < ntex; ti++) {
                if (uv0 + (size_t)ti >= uvn) return 0;
                if (read_idx(v, o, texfmts[ti]) >= uvcounts[uv0 + ti]) return 0;
                o += attr_size(texfmts[ti]);
            }
        }
    }
    (void)bn;
    return 1;
}

typedef struct {
    uint32_t colfmt;
    uint32_t tex[8]; /* header layouts can carry up to 8 TEX channels (inferred ones stop at 4) */
    int ntex;
    size_t stride;
    int found;
    long score;
    long neg_stride;
} Tail;

typedef struct {
    const uint8_t *buf;
    size_t bn;
    const PCL *cmds;
    size_t stride, pfx;
    uint32_t posfmt, nrmfmt;
    size_t poscnt, nrmcnt, colcnt;
    const size_t *uvcounts;
    size_t uvn, uv0;
    Tail best;
} InferCtx;

static void infer_eval(InferCtx *x, uint32_t colfmt, const uint32_t *tex, int ntex) {
    if (!bounds_ok(x->buf, x->bn, x->cmds, x->stride, x->pfx, x->posfmt, x->nrmfmt, colfmt, tex, ntex, x->poscnt,
                   x->nrmcnt, x->colcnt, x->uvcounts, x->uvn, x->uv0))
        return;
    long score = 0;
    size_t base = x->pfx + attr_size(x->posfmt) + attr_size(x->nrmfmt);
    size_t o = base + attr_size(colfmt);
    for (int ti = 0; ti < ntex; ti++) {
        size_t uc = x->uvcounts[x->uv0 + ti];
        size_t mx = 0;
        for (size_t ci = 0; ci < x->cmds->n; ci++) {
            const PC *c = &x->cmds->v[ci];
            if (c->kind != 1) continue;
            for (size_t vi = 0; vi < c->count; vi++) {
                size_t idx = read_idx(x->buf + c->vstart + vi * x->stride, o, tex[ti]);
                if (idx > mx) mx = idx;
            }
        }
        if (mx + 1 == uc) score += 10;
        if (tex[ti] == 3 && uc <= 256) score -= 5;
        o += attr_size(tex[ti]);
    }
    if (colfmt == 3 && x->colcnt <= 256) score -= 5;
    long neg = -(long)x->stride;
    if (!x->best.found || score > x->best.score || (score == x->best.score && neg > x->best.neg_stride)) {
        x->best.found = 1;
        x->best.score = score;
        x->best.neg_stride = neg;
        x->best.colfmt = colfmt;
        x->best.ntex = ntex;
        x->best.stride = x->stride;
        for (int i = 0; i < ntex; i++) x->best.tex[i] = tex[i];
    }
}

static void infer_gen(InferCtx *x, uint32_t colfmt, uint32_t *tex, int ntex, size_t rem) {
    if (!rem) {
        infer_eval(x, colfmt, tex, ntex);
        return;
    }
    if (ntex >= 4 || x->uv0 + (size_t)ntex >= x->uvn) return;
    for (int k = 0; k < 2; k++) {
        uint32_t tf = k ? 3 : 2;
        size_t sz = attr_size(tf);
        if (sz <= rem) {
            tex[ntex] = tf;
            infer_gen(x, colfmt, tex, ntex + 1, rem - sz);
        }
    }
}

static int tail_infer(const uint8_t *buf, size_t bn, size_t nverts, size_t pfx, uint32_t posfmt, uint32_t nrmfmt,
                      size_t poscnt, size_t nrmcnt, size_t colcnt, const size_t *uvcounts, size_t uvn, size_t uv0,
                      Tail *out) {
    InferCtx x;
    memset(&x, 0, sizeof x);
    x.buf = buf;
    x.bn = bn;
    x.pfx = pfx;
    x.posfmt = posfmt;
    x.nrmfmt = nrmfmt;
    x.poscnt = poscnt;
    x.nrmcnt = nrmcnt;
    x.colcnt = colcnt;
    x.uvcounts = uvcounts;
    x.uvn = uvn;
    x.uv0 = uv0;
    size_t base = pfx + attr_size(posfmt) + attr_size(nrmfmt);
    for (size_t stride = base + 1; stride <= base + 10; stride++) {
        PCL cmds;
        size_t used;
        if (!parse_prim(buf, bn, stride, nverts, &cmds, &used)) continue;
        x.cmds = &cmds;
        x.stride = stride;
        size_t tail = stride - base;
        static const uint32_t cfs[3] = {0, 2, 3};
        for (int ci = 0; ci < 3; ci++) {
            uint32_t cf = cfs[ci];
            size_t csz = attr_size(cf);
            if (csz >= tail) continue;
            if (cf && !colcnt) continue;
            uint32_t tex[4];
            infer_gen(&x, cf, tex, 0, tail - csz);
        }
        pcl_free(&cmds);
    }
    if (!x.best.found) return 0;
    *out = x.best;
    return 1;
}

// ---------------------------------------------------------------- object normalization

static void patch32(Buf *b, size_t at, uint32_t oldv, uint32_t newv, int *changed) {
    if (oldv != newv) {
        wr32(b->p, at, newv);
        (*changed)++;
    }
}
static void patch16(Buf *b, size_t at, uint16_t oldv, uint16_t newv, int *changed) {
    if (oldv != newv) {
        wr16(b->p, at, newv);
        (*changed)++;
    }
}

// One target object: normalize its header/stream to vanilla. Returns 1 ok, 0 malformed.
static int fix_object(Buf *b, size_t model, size_t object, size_t msize, const char *model_name,
                      const char *object_name, const size_t *vtx_counts, size_t vtx_n, const size_t *nrm_counts,
                      size_t nrm_n, const size_t *col_counts, size_t col_n, const size_t *uv_counts, size_t uv_n,
                      int white_found, int white, int mat_extra, int *changed) {
    (void)model_name;
    (void)object_name;
    size_t bn = b->len;
    if (object + 0x64 < object || object + 0x64 > model + msize) return 0;
    uint32_t mdl0_off32;
    if (!rd32(b->p, bn, object + 4, &mdl0_off32)) return 0;
    if ((int32_t)mdl0_off32 != (int32_t)((int64_t)model - (int64_t)object)) return 0;
    uint32_t cplo, cphi, specs, prim_sz32, prim_off32, nverts32, flags;
    if (!rd32(b->p, bn, object + 0x0c, &cplo) || !rd32(b->p, bn, object + 0x10, &cphi) ||
        !rd32(b->p, bn, object + 0x14, &specs) || !rd32(b->p, bn, object + 0x28, &prim_sz32) ||
        !rd32(b->p, bn, object + 0x2c, &prim_off32) || !rd32(b->p, bn, object + 0x30, &flags) ||
        !rd32(b->p, bn, object + 0x40, &nverts32))
        return 0;
    size_t prim_sz = prim_sz32, prim_off = prim_off32, nverts = nverts32;
    size_t prims = object + 0x24 + prim_off;
    if (prims < object || prim_sz > bn || prims > bn - prim_sz) return 0;
    const uint8_t *prim_buf = b->p + prims;
    int16_t pos_id, nrm_id, col0_id, col1_id;
    int16_t uv[8];
    {
        uint16_t t;
        if (!rd16(b->p, bn, object + 0x48, &t)) return 0;
        pos_id = (int16_t)t;
        if (!rd16(b->p, bn, object + 0x4a, &t)) return 0;
        nrm_id = (int16_t)t;
        if (!rd16(b->p, bn, object + 0x4c, &t)) return 0;
        col0_id = (int16_t)t;
        if (!rd16(b->p, bn, object + 0x4e, &t)) return 0;
        col1_id = (int16_t)t;
        for (int i = 0; i < 8; i++) {
            if (!rd16(b->p, bn, object + 0x50 + (size_t)i * 2, &t)) return 0;
            uv[i] = (int16_t)t;
        }
    }
    if (pos_id < 0 || (size_t)pos_id >= vtx_n || nrm_id < 0 || (size_t)nrm_id >= nrm_n) return 0;
    if (uv[0] < 0 || (size_t)uv[0] >= uv_n) return 0;
    size_t poscnt = vtx_counts[pos_id], nrmcnt = nrm_counts[nrm_id];
    size_t colcnt = col_n ? col_counts[0] : 0;
    size_t uv0 = (size_t)uv[0];
    size_t pfx = prefix_bytes(cplo);
    uint32_t posfmt = (cplo >> 9) & 3, nrmfmt = (cplo >> 11) & 3, hdr_colfmt = (cplo >> 13) & 3;
    uint32_t hdr_tex[8];
    int hdr_ntex = 0;
    for (int i = 0; i < 8; i++) {
        uint32_t f = (cphi >> (i * 2)) & 3;
        if (!f) break;
        hdr_tex[hdr_ntex++] = f;
    }
    size_t hdr_stride = vertex_stride(cplo, cphi);
    int hdr_ok = ((cplo >> 15) & 3) == 0 && hdr_ntex > 0;
    PCL hdr_cmds;
    size_t hdr_used = 0;
    if (hdr_ok) {
        hdr_ok = parse_prim(prim_buf, prim_sz, hdr_stride, nverts, &hdr_cmds, &hdr_used) &&
                 bounds_ok(prim_buf, prim_sz, &hdr_cmds, hdr_stride, pfx, posfmt, nrmfmt, hdr_colfmt, hdr_tex, hdr_ntex,
                           poscnt, nrmcnt, colcnt, uv_counts, uv_n, uv0);
        if (hdr_ok) pcl_free(&hdr_cmds);
        else if (hdr_cmds.v) pcl_free(&hdr_cmds);
    }
    int uv_rest_ok = 1;
    for (int i = 1; i < 8; i++)
        if (uv[i] != -1) uv_rest_ok = 0;
    int hdr_vanilla = hdr_ok && hdr_colfmt != 0 && hdr_ntex == 1 && col0_id == 0 && col1_id == -1 && uv_rest_ok &&
                      specs == ((specs & 0x0c) | 0x11) && flags == ((flags & 0x07ff) | 0x2800);
    if (hdr_vanilla) return 1;

    Tail actual;
    memset(&actual, 0, sizeof actual);
    if (hdr_ok) {
        actual.colfmt = hdr_colfmt;
        actual.ntex = hdr_ntex;
        actual.stride = hdr_stride;
        for (int i = 0; i < hdr_ntex; i++) actual.tex[i] = hdr_tex[i];
    } else if (!tail_infer(prim_buf, prim_sz, nverts, pfx, posfmt, nrmfmt, poscnt, nrmcnt, colcnt, uv_counts, uv_n,
                           uv0, &actual)) {
        return 0;
    }
    PCL cmds;
    size_t old_used = 0;
    if (!parse_prim(prim_buf, prim_sz, actual.stride, nverts, &cmds, &old_used)) return 0;
    size_t base = pfx + attr_size(posfmt) + attr_size(nrmfmt);
    uint32_t tex0fmt = actual.tex[0];
    int can_drop = actual.ntex > 1 && !mat_extra;
    uint32_t target_colfmt;
    uint8_t insert_bytes[2];
    size_t insert_len = 0;
    if (actual.colfmt) {
        target_colfmt = actual.colfmt;
    } else if (white_found) {
        if (white <= 0xff) {
            target_colfmt = 2;
            insert_bytes[0] = (uint8_t)white;
            insert_len = 1;
        } else {
            target_colfmt = 3;
            insert_bytes[0] = (uint8_t)(white >> 8);
            insert_bytes[1] = (uint8_t)white;
            insert_len = 2;
        }
    } else {
        target_colfmt = 0;
    }
    size_t vanilla_stride = base + attr_size(target_colfmt) + attr_size(tex0fmt);
    int64_t vanilla_used = (int64_t)old_used + (int64_t)nverts * ((int64_t)vanilla_stride - (int64_t)actual.stride);
    int rewrite = target_colfmt != 0 && (actual.ntex == 1 || can_drop) && vanilla_used >= 0 &&
                  (size_t)vanilla_used <= prim_sz;

    uint32_t ncplo, ncphi, nspecs, nflags;
    int16_t ncol0 = 0;
    uint8_t *new_prim = NULL;
    if (rewrite) {
        new_prim = (uint8_t *)calloc(prim_sz ? prim_sz : 1, 1);
        if (!new_prim) {
            pcl_free(&cmds);
            return 0;
        }
        size_t wp = 0;
        size_t old_colsz = attr_size(actual.colfmt), tex0sz = attr_size(tex0fmt);
        for (size_t ci = 0; ci < cmds.n; ci++) {
            const PC *c = &cmds.v[ci];
            if (c->kind == 0) {
                memcpy(new_prim + wp, c->load, 5);
                wp += 5;
            } else {
                new_prim[wp] = (uint8_t)c->cmd;
                wr16(new_prim, wp + 1, c->count);
                wp += 3;
                for (size_t vi = 0; vi < c->count; vi++) {
                    const uint8_t *src = prim_buf + c->vstart + vi * actual.stride;
                    memcpy(new_prim + wp, src, base);
                    wp += base;
                    if (insert_len) {
                        memcpy(new_prim + wp, insert_bytes, insert_len);
                        wp += insert_len;
                    } else {
                        memcpy(new_prim + wp, src + base, old_colsz);
                        wp += old_colsz;
                    }
                    memcpy(new_prim + wp, src + base + old_colsz, tex0sz);
                    wp += tex0sz;
                }
            }
        }
        // self-check the rewritten stream against the new header
        PCL chk;
        size_t chk_used;
        int chk_ok = parse_prim(new_prim, prim_sz, vanilla_stride, nverts, &chk, &chk_used) &&
                     bounds_ok(new_prim, prim_sz, &chk, vanilla_stride, pfx, posfmt, nrmfmt, target_colfmt, &tex0fmt, 1,
                               poscnt, nrmcnt, colcnt, uv_counts, uv_n, uv0);
        if (chk.v) pcl_free(&chk);
        if (!chk_ok) {
            free(new_prim);
            pcl_free(&cmds);
            return 0;
        }
        if (!memcmp(new_prim, prim_buf, prim_sz)) {
            free(new_prim);
            new_prim = NULL;
        }
        ncplo = (cplo & ~0x0001e000u) | (target_colfmt << 13);
        ncphi = tex0fmt;
        nspecs = (specs & 0x0c) | 0x11;
        nflags = (flags & 0x07ff) | 0x2800;
        /* Keep the object's own COLOR0 array when the stream already carries real indices
           (multi-array models bind array #1 for skin; forcing #0 recolors it). Only a newly
           inserted COLOR0 binds array #0, where the white entry was found. */
        ncol0 = actual.colfmt && col0_id >= 0 ? col0_id : 0;
    } else {
        ncplo = (cplo & ~0x0001e000u) | (actual.colfmt << 13);
        ncphi = 0;
        uint32_t texbits = 0;
        for (int i = 0; i < actual.ntex; i++) {
            ncphi |= actual.tex[i] << (i * 2);
            texbits |= 1u << (13 + i);
        }
        nspecs = (specs & 0x0c) | ((uint32_t)actual.ntex << 4) | (actual.colfmt ? 1u : 0u);
        nflags = (flags & 0x07ff) | (actual.colfmt ? 0x0800u : 0u) | texbits;
        ncol0 = actual.colfmt ? (col0_id >= 0 ? col0_id : 0) : -1;
    }
    pcl_free(&cmds);

    int before = *changed;
    patch32(b, object + 0x0c, cplo, ncplo, changed);
    patch32(b, object + 0x10, cphi, ncphi, changed);
    patch32(b, object + 0x14, specs, nspecs, changed);
    patch32(b, object + 0x30, flags, nflags, changed);
    patch16(b, object + 0x4c, (uint16_t)col0_id, (uint16_t)ncol0, changed);
    patch16(b, object + 0x4e, (uint16_t)col1_id, (uint16_t)-1, changed);
    int keep_tex = rewrite ? 1 : actual.ntex;
    for (int i = 1; i < 8; i++) {
        int16_t want = i < keep_tex ? (int16_t)(uv0 + (size_t)i) : -1;
        patch16(b, object + 0x50 + (size_t)i * 2, (uint16_t)uv[i], (uint16_t)want, changed);
    }
    if (new_prim) {
        memcpy(b->p + prims, new_prim, prim_sz);
        (*changed)++;
        free(new_prim);
    }
    if (*changed == before) return 1;

    // polygon definition display list carries copies of CP lo/hi and XF specs
    uint32_t def_size32, def_off32;
    if (!rd32(b->p, bn, object + 0x1c, &def_size32) || !rd32(b->p, bn, object + 0x20, &def_off32)) return 0;
    size_t defs = object + 0x18 + def_off32;
    if (def_size32 < 0x20 || defs + def_size32 < defs || defs + def_size32 > bn) return 0;
    uint32_t dcplo, dcphi, dspecs;
    if (!rd32(b->p, bn, defs + 0x0c, &dcplo) || !rd32(b->p, bn, defs + 0x12, &dcphi) ||
        !rd32(b->p, bn, defs + 0x1b, &dspecs))
        return 0;
    if (dcplo != cplo || dcphi != cphi || dspecs != specs) return 0;
    patch32(b, defs + 0x0c, dcplo, ncplo, changed);
    patch32(b, defs + 0x12, dcphi, ncphi, changed);
    patch32(b, defs + 0x1b, dspecs, nspecs, changed);
    return 1;
}

static const char *const TARGET_MODELS[4] = {"al", "al_face", "pl_body", "pl_head"};

// Normalize every target model in `bres` (in place, same size). Returns 1 ok, 0 malformed.
// *scanned_any distinguishes "not a Linkle archive" (0) from "Linkle, nothing to change".
static int normalize_all(Buf *bres, int *changed, int *scanned_any) {
    *changed = 0;
    *scanned_any = 0;
    const uint8_t *b = bres->p;
    size_t bn = bres->len;
    if (bn < 0x10 || memcmp(b, "bres", 4)) return 0;
    uint32_t size32;
    uint16_t root_off;
    if (!rd32(b, bn, 8, &size32) || size32 != bn) return 0;
    if (!rd16(b, bn, 12, &root_off)) return 0;
    size_t root_group = (size_t)root_off + 8;
    GL root;
    if (!group_entries(b, bn, root_group, &root)) return 0;
    const GE *models_group = gl_find(&root, "3DModels(NW4R)");
    if (!models_group) {
        gl_free(&root);
        return 1;
    }
    GL models;
    if (!group_entries(b, bn, models_group->pos, &models)) {
        gl_free(&root);
        return 0;
    }
    gl_free(&root);
    int ok = 1;
    for (size_t mi = 0; ok && mi < models.n; mi++) {
        const char *model_name = models.v[mi].name;
        size_t model = models.v[mi].pos;
        int target = 0;
        for (int t = 0; t < 4; t++)
            if (ci_equal(model_name, TARGET_MODELS[t])) target = 1;
        if (!target) continue;
        if (model + 4 > bn || memcmp(b + model, "MDL0", 4)) { ok = 0; break; }
        uint32_t msize32;
        if (!rd32(b, bn, model + 4, &msize32)) { ok = 0; break; }
        size_t msize = msize32;
        if (msize < 0x50 || model + msize < model || model + msize > bn) { ok = 0; break; }
        size_t gpos[16];
        int ghave[16];
        for (int gi = 0; gi < 16; gi++) {
            int r = gi <= 10 ? model_group(b, bn, model, msize, gi, &gpos[gi]) : 0;
            ghave[gi] = r == 1;
            if (r < 0) ok = 0;
        }
        if (!ok) break;
        size_t *vtx = NULL, *nrm = NULL, *col = NULL, *uvc = NULL;
        size_t vtx_n = 0, nrm_n = 0, col_n = 0, uv_n = 0;
        GL defs = {NULL, 0}, mats = {NULL, 0}, objs = {NULL, 0};
        GL colsgl = {NULL, 0};
        int white_found = 0, white = -1;
        int *extra = NULL;
        if (counts_of_group(b, bn, ghave[2], gpos[2], &vtx, &vtx_n) < 0) ok = 0;
        if (ok && counts_of_group(b, bn, ghave[3], gpos[3], &nrm, &nrm_n) < 0) ok = 0;
        if (ok && counts_of_group(b, bn, ghave[4], gpos[4], &col, &col_n) < 0) ok = 0;
        if (ok && counts_of_group(b, bn, ghave[5], gpos[5], &uvc, &uv_n) < 0) ok = 0;
        if (ok && ghave[4]) {
            if (!group_entries(b, bn, gpos[4], &colsgl)) ok = 0;
            else {
                int wr = find_white(b, bn, colsgl.n > 0, colsgl.n ? colsgl.v[0].pos : 0, &white);
                if (wr < 0) ok = 0;
                else white_found = wr == 1;
            }
        }
        if (ok && ghave[0] && !group_entries(b, bn, gpos[0], &defs)) ok = 0;
        if (ok && ghave[8] && !group_entries(b, bn, gpos[8], &mats)) ok = 0;
        if (ok && !ghave[10]) ok = 0; /* Rust analyze errors: target model without Objects */
        if (ok && !group_entries(b, bn, gpos[10], &objs)) ok = 0;
        if (ok) {
            extra = extra_uv_map(b, bn, ghave[0] ? &defs : NULL, ghave[8] ? &mats : NULL, &objs);
            if (!extra) ok = 0;
        }
        for (size_t oi = 0; ok && oi < objs.n; oi++) {
            *scanned_any = 1;
            if (!fix_object(bres, model, objs.v[oi].pos, msize, model_name, objs.v[oi].name, vtx, vtx_n, nrm, nrm_n,
                            col, col_n, uvc, uv_n, white_found, white, extra ? extra[oi] : 0, changed))
                ok = 0;
            b = bres->p; /* buffer may have been reallocated by nothing here, but keep it fresh */
            bn = bres->len;
        }
        free(vtx);
        free(nrm);
        free(col);
        free(uvc);
        free(extra);
        gl_free(&defs);
        gl_free(&mats);
        gl_free(&objs);
        gl_free(&colsgl);
    }
    gl_free(&models);
    return ok;
}

// ---------------------------------------------------------------- neck repair

// Re-emit a parsed primitive stream with the attributes the game's vertex path needs:
//   add_mtx: a 1-byte prefix (PNMTXIDX) becomes the 3-byte one (plus TEX1/TEX2MTXIDX = matrix + 30), and each
//            position-matrix load gets its GX_LOAD_INDX_C twin 120 rows up, as the game's own models have;
//   colfmt:  2 / 3 inserts an 8 / 16-bit COLOR0 index (`white`) at byte `col_at` of each source vertex; 0: none.
static int rewrite_stream(const uint8_t *buf, const PCL *cmds, size_t stride, int add_mtx, uint32_t colfmt,
                          size_t col_at, uint32_t white, Buf *out) {
    for (size_t ci = 0; ci < cmds->n; ci++) {
        const PC *c = &cmds->v[ci];
        if (c->kind == 0) {
            if (add_mtx && c->load[0] == 0x20) {
                uint32_t val = 0;
                rd32(c->load, 5, 1, &val);
                uint32_t addr = (val & 0x0fff) + 120;
                if (addr > 0x0fff) return 0;
                uint8_t cb[5] = {0x30};
                wr32(cb, 1, (val & ~0x0fffu) | addr);
                if (!buf_put(out, cb, 5)) return 0;
            }
            if (!buf_put(out, c->load, 5)) return 0;
            continue;
        }
        uint8_t hdr[3] = {c->cmd, (uint8_t)(c->count >> 8), (uint8_t)c->count};
        if (!buf_put(out, hdr, 3)) return 0;
        for (size_t vi = 0; vi < c->count; vi++) {
            const uint8_t *v = buf + c->vstart + vi * stride;
            size_t at = 0;
            if (add_mtx) {
                if (v[0] + 30u > 0xff) return 0;
                uint8_t pre[3] = {v[0], (uint8_t)(v[0] + 30), (uint8_t)(v[0] + 30)};
                if (!buf_put(out, pre, 3)) return 0;
                at = 1;
            }
            if (colfmt) {
                uint8_t idx[2] = {(uint8_t)(white >> 8), (uint8_t)white};
                if (!buf_put(out, v + at, col_at - at) || !buf_put(out, colfmt == 3 ? idx : idx + 1, attr_size(colfmt)))
                    return 0;
                at = col_at;
            }
            if (!buf_put(out, v + at, stride - at)) return 0;
        }
    }
    return 1;
}


// Find model "al" + object "polygon1". Returns 1 found, 0 absent, -1 malformed.
static int neck_locate(const uint8_t *b, size_t bn, size_t *model_out, size_t *object_out) {
    uint16_t root_off;
    if (!rd16(b, bn, 12, &root_off)) return -1;
    GL root;
    if (!group_entries(b, bn, (size_t)root_off + 8, &root)) return -1;
    const GE *mg = gl_find(&root, "3DModels(NW4R)");
    if (!mg) {
        gl_free(&root);
        return 0;
    }
    GL models;
    if (!group_entries(b, bn, mg->pos, &models)) {
        gl_free(&root);
        return -1;
    }
    gl_free(&root);
    int rc = 0;
    for (size_t i = 0; i < models.n; i++) {
        if (strcmp(models.v[i].name, "al")) continue;
        size_t model = models.v[i].pos;
        uint32_t msize32;
        if (!rd32(b, bn, model + 4, &msize32)) { rc = -1; break; }
        size_t gpos;
        int gr = model_group(b, bn, model, msize32, 10, &gpos);
        if (gr < 0) { rc = -1; break; }
        if (!gr) break;
        GL objs;
        if (!group_entries(b, bn, gpos, &objs)) { rc = -1; break; }
        const GE *o = gl_find(&objs, "polygon1");
        if (o) {
            *model_out = model;
            *object_out = o->pos;
            rc = 1;
        }
        gl_free(&objs);
        break;
    }
    gl_free(&models);
    return rc;
}

// Rewrite al/polygon1's stream to the vanilla 3-byte prefix layout, appended at the end of the
// BRRES. *applied set when a rewrite happened; already-3-byte objects are a clean no-op.
// Returns 1 ok, 0 malformed/refused (buffer may be partially grown only after all checks pass).
static int neck_repair(Buf *bres, int *applied) {
    *applied = 0;
    size_t model = 0, object = 0;
    int loc = neck_locate(bres->p, bres->len, &model, &object);
    if (loc <= 0) return loc == 0 ? 1 : 0;
    const uint8_t *b = bres->p;
    size_t bn = bres->len;
    uint32_t back32;
    if (!rd32(b, bn, object + 4, &back32)) return 0;
    if ((int32_t)back32 != (int32_t)((int64_t)model - (int64_t)object)) return 0;
    uint32_t cplo, cphi, flags;
    if (!rd32(b, bn, object + 0x0c, &cplo) || !rd32(b, bn, object + 0x10, &cphi) || !rd32(b, bn, object + 0x30, &flags))
        return 0;
    if ((cplo & 0xff) == 0x0d) return 1; /* already repaired */
    if ((cplo & 0xff) != 0x01 || prefix_bytes(cplo) != 1) return 0;
    uint32_t def_off32;
    if (!rd32(b, bn, object + 0x20, &def_off32)) return 0;
    size_t defs = object + 0x18 + def_off32;
    uint32_t dcplo;
    if (!rd32(b, bn, defs + 0x0c, &dcplo) || dcplo != cplo) return 0;
    uint32_t prim_sz32, prim_off32, nverts32;
    if (!rd32(b, bn, object + 0x28, &prim_sz32) || !rd32(b, bn, object + 0x2c, &prim_off32) ||
        !rd32(b, bn, object + 0x40, &nverts32))
        return 0;
    size_t prims = object + 0x24 + prim_off32;
    if (prims < object || prim_sz32 > bn || prims > bn - prim_sz32) return 0;
    const uint8_t *old_buf = b + prims;
    size_t old_stride = vertex_stride(cplo, cphi);
    PCL cmds;
    size_t used;
    if (!parse_prim(old_buf, prim_sz32, old_stride, nverts32, &cmds, &used)) return 0;
    Buf ns = {NULL, 0, 0};
    int ok = rewrite_stream(old_buf, &cmds, old_stride, 1, 0, 0, 0, &ns);
    pcl_free(&cmds);
    if (ok) {
        PCL chk;
        size_t chk_used;
        ok = parse_prim(ns.p, ns.len, old_stride + 2, nverts32, &chk, &chk_used);
        if (chk.v) pcl_free(&chk);
    }
    if (!ok) {
        buf_free(&ns);
        return 0;
    }
    size_t new_pos = align_up(bres->len, 0x20);
    ok = buf_zeros(bres, new_pos - bres->len) && buf_put(bres, ns.p, ns.len);
    size_t new_len = ns.len;
    buf_free(&ns);
    if (!ok) return 0;
    while (bres->len % 0x20) {
        uint8_t z = 0;
        if (!buf_put(bres, &z, 1)) return 0;
    }
    if (bres->len > 0xffffffffull) return 0;
    wr32(bres->p, 8, (uint32_t)bres->len);
    wr32(bres->p, object + 0x28, (uint32_t)new_len);
    wr32(bres->p, object + 0x2c, (uint32_t)(new_pos - (object + 0x24)));
    wr32(bres->p, object + 0x0c, (cplo & ~0xffu) | 0x0d);
    wr32(bres->p, object + 0x30, (flags & ~0xffu) | 0x0d);
    wr32(bres->p, defs + 0x0c, (cplo & ~0xffu) | 0x0d);
    *applied = 1;
    return 1;
}

// ---------------------------------------------------------------- objects the game never draws

// The game draws nothing at all (no draw call) for a character object without COLOR0, or a skinned one with only
// the 1-byte matrix prefix. Mod exporters write both: Linkle's Skyloft hair (pl_head/polygon0) and belts have no
// COLOR0, Pipit's Skyloft cap (pl_head/polygon0) has the 1-byte prefix. The game's own models have neither.
// Rewrite such an object to the layout its own models use: COLOR0 = the model's opaque white, 3-byte prefix.
// The new stream goes at the end of the BRRES (it outgrows the old buffer). Returns 1 ok (*applied counts the
// objects rewritten; one that can't be is left as it was), 0 malformed.
static int make_drawable(Buf *bres, size_t model, size_t msize, size_t object, int white, int *applied) {
    const uint8_t *b = bres->p;
    size_t bn = bres->len;
    uint32_t cplo, cphi, specs, flags, def_sz, def_off, prim_sz, prim_off, nverts, dcplo, dcphi, dspecs;
    if (object + 0x64 > model + msize || !rd32(b, bn, object + 0x0c, &cplo) || !rd32(b, bn, object + 0x10, &cphi) ||
        !rd32(b, bn, object + 0x14, &specs) || !rd32(b, bn, object + 0x1c, &def_sz) ||
        !rd32(b, bn, object + 0x20, &def_off) || !rd32(b, bn, object + 0x28, &prim_sz) ||
        !rd32(b, bn, object + 0x2c, &prim_off) || !rd32(b, bn, object + 0x30, &flags) ||
        !rd32(b, bn, object + 0x40, &nverts))
        return 0;
    int add_mtx = (cplo & 0x1ff) == 0x01, add_col = !((cplo >> 13) & 3) && white >= 0;
    if (!add_mtx && !add_col) return 1;
    size_t defs = object + 0x18 + def_off, prims = object + 0x24 + prim_off;
    if (def_sz < 0x20 || defs + 0x20 > bn || prims > bn || prim_sz > bn - prims) return 0;
    if (!rd32(b, bn, defs + 0x0c, &dcplo) || !rd32(b, bn, defs + 0x12, &dcphi) || !rd32(b, bn, defs + 0x1b, &dspecs)) return 0;
    if (dcplo != cplo || dcphi != cphi || dspecs != specs) return 1;
    uint32_t posfmt = (cplo >> 9) & 3, nrmfmt = (cplo >> 11) & 3;
    if (posfmt < 2 || nrmfmt < 2 || (cplo >> 15) & 3) return 1;
    size_t stride = vertex_stride(cplo, cphi), used;
    PCL cmds;
    if (!parse_prim(b + prims, prim_sz, stride, nverts, &cmds, &used)) return 1;
    uint32_t colfmt = !add_col ? 0 : white > 0xff ? 3 : 2;
    Buf ns = {NULL, 0, 0};
    int ok = rewrite_stream(b + prims, &cmds, stride, add_mtx, colfmt,
                            prefix_bytes(cplo) + attr_size(posfmt) + attr_size(nrmfmt), (uint32_t)(add_col ? white : 0), &ns);
    pcl_free(&cmds);
    if (!ok) {
        buf_free(&ns);
        return 1;
    }
    while (ns.len % 0x20)
        if (!buf_zeros(&ns, 1)) { buf_free(&ns); return 0; }
    size_t at = align_up(bn, 0x20), len = ns.len;
    ok = at + len <= 0x7fffffff && buf_zeros(bres, at - bn) && buf_put(bres, ns.p, len);
    buf_free(&ns);
    if (!ok) return 0;
    uint8_t *w = bres->p;
    if (add_mtx) cplo |= 0x0c, flags |= 0x0c;
    if (add_col) cplo |= colfmt << 13, specs |= 1, flags |= 0x0800, wr16(w, object + 0x4c, 0);
    wr32(w, 8, (uint32_t)bres->len);
    wr32(w, object + 0x0c, cplo), wr32(w, defs + 0x0c, cplo);
    wr32(w, object + 0x14, specs), wr32(w, defs + 0x1b, specs);
    wr32(w, object + 0x24, (uint32_t)len), wr32(w, object + 0x28, (uint32_t)len);
    wr32(w, object + 0x2c, (uint32_t)(at - (object + 0x24)));
    wr32(w, object + 0x30, flags);
    (*applied)++;
    return 1;
}

// Gives a model an opaque white the game can read, for objects that need COLOR0. The game's own models keep their colours
// as RGBA8; the older mods (Twilight Princess Link, Hero of Time) came out of their exporter with RGB8, or, where no
// object had colours, with no colour array at all. Array #0 becomes RGBA8 with a white in it (indices stay valid), or is
// made. Returns 1 with *white set (-1: this model can't be helped), 0 on malformed input or no memory.
static int ensure_white(Buf *bres, size_t model, size_t msize, int *white) {
    size_t cg = 0, vg = 0;
    int have_c = model_group(bres->p, bres->len, model, msize, 4, &cg);
    *white = -1;
    if (have_c < 0) return 0;
    if (have_c) {
        GL cols;
        if (!group_entries(bres->p, bres->len, cg, &cols)) return 0;
        const size_t n_cols = cols.n, ce = cols.n ? cols.v[0].pos : 0;
        gl_free(&cols);
        if (!n_cols) return 1;
        if (find_white(bres->p, bres->len, 1, ce, white) < 0) return 0;
        if (*white >= 0) return 1;
        uint32_t size, data_off, fmt;
        uint16_t count;
        if (!rd32(bres->p, bres->len, ce, &size) || !rd32(bres->p, bres->len, ce + 8, &data_off) ||
            !rd32(bres->p, bres->len, ce + 0x18, &fmt) || !rd16(bres->p, bres->len, ce + 0x1e, &count))
            return 0;
        const size_t es = bres->p[ce + 0x1c];
        if (!(fmt == 5 && es == 4) && !(fmt == 1 && es == 3)) return 1;  // (a packed format: none seen in a mod)
        if (ce + data_off > bres->len || count * es > bres->len - ce - data_off || count >= 0xffff) return 0;
        Buf rgba = {NULL, 0, 0};
        int ok = 1;
        for (size_t i = 0; ok && i < count; i++) {
            const uint8_t *c = bres->p + ce + data_off + i * es, px[4] = {c[0], c[1], c[2], (uint8_t)(es == 4 ? c[3] : 0xff)};
            ok = buf_put(&rgba, px, 4);
            if (*white < 0 && !memcmp(px, "\xff\xff\xff\xff", 4)) *white = (int)i;
        }
        if (ok && *white < 0) *white = count, ok = buf_put(&rgba, "\xff\xff\xff\xff", 4);
        size_t at = ce + data_off;
        const size_t room = size > data_off ? size - data_off : 0, len = rgba.len;
        if (ok && len > room) {  // outgrown: the colours move to the end of the BRRES
            at = align_up(bres->len, 0x20);
            ok = buf_zeros(bres, at - bres->len + align_up(len, 0x20));
        }
        if (ok) {
            memcpy(bres->p + at, rgba.p, len);
            wr32(bres->p, ce + 8, (uint32_t)(at - ce)), wr32(bres->p, ce + 0x14, 1), wr32(bres->p, ce + 0x18, 5);
            bres->p[ce + 0x1c] = 4, wr16(bres->p, ce + 0x1e, (uint16_t)(len / 4));
            wr32(bres->p, 8, (uint32_t)bres->len);
        }
        buf_free(&rgba);
        return ok;
    }
    // No colours: a group of one array, under the name of the model's first positions array.
    if (model_group(bres->p, bres->len, model, msize, 2, &vg) <= 0) return 1;
    uint32_t n, name_rel;
    if (!rd32(bres->p, bres->len, vg + 4, &n) || !rd32(bres->p, bres->len, vg + 0x20, &name_rel)) return 0;
    const int64_t name64 = (int64_t)vg + (int32_t)name_rel;
    if (!n || name64 < 0 || (size_t)name64 >= bres->len) return 1;
    const size_t name = (size_t)name64;
    size_t nl = 0;
    while (name + nl < bres->len && bres->p[name + nl]) nl++;
    if (!nl || name + nl >= bres->len || nl > 0x1000) return 1;
    const size_t at = align_up(bres->len, 0x20), ce = at + 0x40;
    if (!buf_zeros(bres, at - bres->len + 0x80)) return 0;
    uint8_t *w = bres->p;
    // the index tree of one entry: its id is the last character's highest bit
    int bit = 7;
    while (bit && !(w[name + nl - 1] >> bit & 1)) bit--;
    wr32(w, at, 0x28), wr32(w, at + 4, 1), wr16(w, at + 8, 0xffff), wr16(w, at + 0x0c, 1);
    wr16(w, at + 0x18, (uint16_t)((nl - 1) << 3 | (size_t)bit)), wr16(w, at + 0x1e, 1);
    wr32(w, at + 0x20, (uint32_t)(name - at)), wr32(w, at + 0x24, (uint32_t)(ce - at));
    wr32(w, ce, 0x40), wr32(w, ce + 4, (uint32_t)(model - ce)), wr32(w, ce + 8, 0x20), wr32(w, ce + 0x0c, (uint32_t)(name - ce));
    wr32(w, ce + 0x14, 1), wr32(w, ce + 0x18, 5), w[ce + 0x1c] = 4, wr16(w, ce + 0x1e, 1);
    wr32(w, ce + 0x20, 0xffffffff);
    wr32(w, model + 0x10 + 4 * 4, (uint32_t)(at - model));
    wr32(w, 8, (uint32_t)bres->len);
    *white = 0;
    return 1;
}

static int make_all_drawable(Buf *bres, int *applied) {
    static const char *const names[] = {"al", "al_face", "al_head", "pl_body", "pl_head"};
    *applied = 0;
    uint16_t root_off;
    if (bres->len < 0x10 || memcmp(bres->p, "bres", 4) || !rd16(bres->p, bres->len, 12, &root_off)) return 0;
    GL root, models;
    if (!group_entries(bres->p, bres->len, (size_t)root_off + 8, &root)) return 0;
    const GE *mg = gl_find(&root, "3DModels(NW4R)");
    int ok = !mg || group_entries(bres->p, bres->len, mg->pos, &models);
    gl_free(&root);
    if (!ok || !mg) return ok;
    for (size_t mi = 0; ok && mi < models.n; mi++) {
        int target = 0;
        for (size_t t = 0; t < sizeof names / sizeof *names; t++) target |= !strcmp(models.v[mi].name, names[t]);
        if (!target) continue;
        size_t model = models.v[mi].pos, og = 0;
        uint32_t msize;
        if (!rd32(bres->p, bres->len, model + 4, &msize) || msize > bres->len - model) { ok = 0; break; }
        int have_o = model_group(bres->p, bres->len, model, msize, 10, &og);
        if (have_o < 0) { ok = 0; break; }
        if (!have_o) continue;
        int white = -1, colourless = 0;
        GL objs;
        if (!group_entries(bres->p, bres->len, og, &objs)) { ok = 0; break; }
        for (size_t oi = 0; oi < objs.n; oi++) {
            uint32_t cplo;
            if (rd32(bres->p, bres->len, objs.v[oi].pos + 0x0c, &cplo) && !((cplo >> 13) & 3)) colourless = 1;
        }
        if (colourless) ok = ensure_white(bres, model, msize, &white);  // (a model with nothing to add stays as it is)
        for (size_t oi = 0; ok && oi < objs.n; oi++) ok = make_drawable(bres, model, msize, objs.v[oi].pos, white, applied);
        gl_free(&objs);
    }
    gl_free(&models);
    return ok;
}

// The Hyrule Warriors variant's limb skin (al_inner, bound by al/polygon6/al_inner_m) is an
// embedded RGB565 (fmt 4, version 1) texture whose peach texels arrive at the draw call with
// R and B exchanged, rendering arms/thighs flat grey-blue while the CMPR face texture is fine.
// Pre-swapping the payload compensates. Gated strictly on that signature (name + ver 1 + fmt 4):
// the V2 feminine mod binds a ver-3 stub there (external HD texture, unaffected), as does vanilla.
// Returns 1 swapped, 0 not applicable, -1 malformed.
static int swap_al_inner_rb(Buf *bres) {
    uint16_t root_off;
    if (!rd16(bres->p, bres->len, 12, &root_off)) return -1;
    GL root;
    if (!group_entries(bres->p, bres->len, (size_t)root_off + 8, &root)) return -1;
    const GE *tg = gl_find(&root, "Textures(NW4R)");
    if (!tg) {
        gl_free(&root);
        return 0;
    }
    GL texs;
    if (!group_entries(bres->p, bres->len, tg->pos, &texs)) {
        gl_free(&root);
        return -1;
    }
    gl_free(&root);
    const GE *e = gl_find(&texs, "al_inner");
    if (!e || e->pos + 0x22 > bres->len || memcmp(bres->p + e->pos, "TEX0", 4)) {
        gl_free(&texs);
        return 0;
    }
    uint32_t ver, fmt, data_off;
    uint16_t w16, h16;
    int ok = rd32(bres->p, bres->len, e->pos + 0x08, &ver) && rd32(bres->p, bres->len, e->pos + 0x20, &fmt) &&
             rd32(bres->p, bres->len, e->pos + 0x10, &data_off) && rd16(bres->p, bres->len, e->pos + 0x1c, &w16) &&
             rd16(bres->p, bres->len, e->pos + 0x1e, &h16);
    if (!ok) {
        gl_free(&texs);
        return -1;
    }
    if (ver != 1 || fmt != 4) {
        gl_free(&texs);
        return 0;
    }
    size_t start = e->pos + data_off;
    size_t npx = (size_t)w16 * h16;
    if (start > bres->len || npx > (bres->len - start) / 2) {
        gl_free(&texs);
        return -1;
    }
    for (size_t i = 0; i < npx; i++) {
        uint16_t v;
        rd16(bres->p, bres->len, start + i * 2, &v);
        wr16(bres->p, start + i * 2, (uint16_t)(((v & 0x001f) << 11) | (v & 0x07e0) | ((v >> 11) & 0x001f)));
    }
    gl_free(&texs);
    return 1;
}

// ---------------------------------------------------------------- packed/file entry points

int mods_linkle_repair_packed(const unsigned char *packed, size_t packed_n, unsigned char **out, size_t *out_n) {
    Buf raw = {NULL, 0, 0}, bres = {NULL, 0, 0}, inner = {NULL, 0, 0}, new_raw = {NULL, 0, 0}, enc = {NULL, 0, 0};
    int rc = -1;
    U8E *top = NULL;
    size_t topn = 0;
    U8E *inn = NULL;
    size_t innn = 0;
    // An unpacked archive (Object/NX/ObjectPack.arc, as the older character mods ship it) is the same without LZ11
    // around it, and goes back the same way.
    const int plain = packed_n >= 4 && !memcmp(packed, "\x55\xaa\x38\x2d", 4);
    if (plain ? !buf_put(&raw, packed, packed_n) : !lz11_decode(packed, packed_n, &raw)) goto done;
    if (!u8_parse(raw.p, raw.len, &top, &topn)) goto done;
    const U8E *arc = u8_find(top, topn, "oarc/Alink.arc");
    if (!arc) { rc = 0; goto done; }
    if (!u8_parse(raw.p + arc->start, arc->end - arc->start, &inn, &innn)) goto done;
    const U8E *br = u8_find(inn, innn, "g3d/model.brres");
    if (!br) { rc = 0; goto done; }
    if (!buf_put(&bres, raw.p + arc->start + br->start, br->end - br->start)) goto done;
    // Signature gate for the Linkle passes: the tell is al/polygon1's 1-byte vertex prefix; vanilla (and any
    // re-export) uses the 3-byte prefix, and merely having target models is NOT a tell (vanilla legitimately binds
    // color arrays other than #0).
    int changed = 0, scanned = 0, applied = 0, swapped = 0, drawable = 0;
    {
        size_t gm = 0, go = 0;
        int loc = neck_locate(bres.p, bres.len, &gm, &go);
        uint32_t gcplo = 0;
        if (loc < 0) goto done;
        if (loc && rd32(bres.p, bres.len, go + 0x0c, &gcplo) && (gcplo & 0xff) == 0x01) {
            if (!normalize_all(&bres, &changed, &scanned) || !neck_repair(&bres, &applied)) goto done;
            swapped = swap_al_inner_rb(&bres);
            if (swapped < 0) goto done;
        }
    }
    // Any character mod (and a Linkle repaired before this pass existed): objects the game would skip.
    if (!make_all_drawable(&bres, &drawable)) goto done;
    if (!changed && !applied && !swapped && !drawable) { rc = 0; goto done; }
    if (!u8_replace(raw.p + arc->start, arc->end - arc->start, br->name, bres.p, bres.len, &inner)) goto done;
    if (!u8_replace(raw.p, raw.len, arc->name, inner.p, inner.len, &new_raw)) goto done;
    // verify: the BRRES inside the rebuilt archive is exactly the repaired one
    {
        U8E *t2 = NULL, *i2 = NULL;
        size_t tn2 = 0, in2 = 0;
        int vok = u8_parse(new_raw.p, new_raw.len, &t2, &tn2);
        const U8E *arc2 = vok ? u8_find(t2, tn2, "oarc/Alink.arc") : NULL;
        if (arc2) vok = u8_parse(new_raw.p + arc2->start, arc2->end - arc2->start, &i2, &in2);
        const U8E *br2 = vok ? u8_find(i2, in2, "g3d/model.brres") : NULL;
        if (br2) vok = br2->end - br2->start == bres.len && !memcmp(new_raw.p + arc2->start + br2->start, bres.p, bres.len);
        else vok = 0;
        u8e_free(t2, tn2);
        u8e_free(i2, in2);
        if (!vok) goto done;
    }
    if (plain) {
        enc = new_raw;
        new_raw = (Buf){NULL, 0, 0};
    } else if (!lz11_encode(new_raw.p, new_raw.len, &enc)) {
        goto done;
    }
    *out = enc.p;
    *out_n = enc.len;
    enc.p = NULL;
    enc.len = enc.cap = 0;
    rc = 1;
done:
    u8e_free(top, topn);
    u8e_free(inn, innn);
    buf_free(&raw);
    buf_free(&bres);
    buf_free(&inner);
    buf_free(&new_raw);
    buf_free(&enc);
    return rc;
}

void mods_linkle_repair_free(void *p) { free(p); }

static int write_all(const char *path, const uint8_t *d, size_t n) {
    FILE *f = fopen(path, "wb");
    if (!f) return 0;
    int ok = n == 0 || fwrite(d, 1, n, f) == n;
    if (fclose(f)) ok = 0;
    return ok;
}
static int file_exists(const char *path) {
    FILE *f = fopen(path, "rb");
    if (f) fclose(f);
    return f != NULL;
}

int mods_linkle_repair_file(const char *path) {
    if (!path) return 0;
    FILE *f = fopen(path, "rb");
    if (!f) return 0; /* not this mod's layout: nothing to do */
    if (fseek(f, 0, SEEK_END)) { fclose(f); return 0; }
    long sz = ftell(f);
    if (sz <= 0 || fseek(f, 0, SEEK_SET)) { fclose(f); return 0; }
    uint8_t *packed = (uint8_t *)malloc((size_t)sz);
    if (!packed) { fclose(f); return -1; }
    size_t got = fread(packed, 1, (size_t)sz, f);
    fclose(f);
    if (got != (size_t)sz) {
        free(packed);
        return -1;
    }
    unsigned char *out = NULL;
    size_t out_n = 0;
    int rc = mods_linkle_repair_packed(packed, (size_t)sz, &out, &out_n);
    if (rc != 1) {
        free(packed);
        return rc;
    }
    int ok = 1;
    size_t plen = strlen(path);
    char *bak = (char *)malloc(plen + 16);
    char *tmp = (char *)malloc(plen + 16);
    if (!bak || !tmp) ok = 0;
    if (ok) {
        sprintf(bak, "%s.bak-linkle", path);
        sprintf(tmp, "%s.tmp-linkle", path);
        if (!file_exists(bak) && !write_all(bak, packed, (size_t)sz)) ok = 0, remove(bak);  // (no cut-off backup)
        if (ok) ok = write_all(tmp, out, out_n);
        if (ok) {
            ok = !rename(tmp, path);
            if (!ok) remove(path), ok = !rename(tmp, path); /* Windows: rename won't replace an existing file */
        }
        if (!ok) remove(tmp);
    }
    free(bak);
    free(tmp);
    free(packed);
    mods_linkle_repair_free(out);
    return ok ? 1 : -1;
}

// ---------------------------------------------------------------- the installed mods

#define TITLE_ID "01002DA013484000"

// A small text file's content after a leading '\n' (so every line can be searched as "\n<line>\n"); never NULL but on
// allocation failure.
static char *read_state(const char *path) {
    Buf b = {NULL, 0, 0};
    char chunk[4096];
    int ok = buf_put(&b, "\n", 1);
    FILE *f = fopen(path, "rb");
    if (f) {
        for (size_t n; ok && (n = fread(chunk, 1, sizeof chunk, f)) > 0;) ok = buf_put(&b, chunk, n);
        fclose(f);
    }
    if (!ok || !buf_put(&b, "", 1)) {
        buf_free(&b);
        return NULL;
    }
    return (char *)b.p;
}

bool mods_find_file(const char *root, const char *rel, char *out, size_t cap) {
    struct stat st;
    int len = snprintf(out, cap, "%s/%s", root, rel);
    if (len < 0 || (size_t)len >= cap) return false;
    if (!stat(out, &st)) return S_ISREG(st.st_mode);
    // the parts one by one: `at` is where the next one goes in out
    size_t at = strlen(root);
    out[at] = 0;
    while (*rel) {
        const size_t n = strcspn(rel, "/");
        snprintf(out + at, cap - at, "/%.*s", (int)n, rel);
        if (stat(out, &st)) {
            out[at] = 0;
            DIR *d = opendir(out);
            bool found = false;
            for (struct dirent *e; d && !found && (e = readdir(d));) {
                if (strlen(e->d_name) != n || strncasecmp(e->d_name, rel, n)) continue;
                memcpy(out + at + 1, e->d_name, n), out[at] = '/', out[at + 1 + n] = 0;
                found = true;
            }
            if (d) closedir(d);
            if (!found) return false;
        }
        at += 1 + n;
        rel += n;
        while (*rel == '/') rel++;
    }
    return !stat(out, &st) && S_ISREG(st.st_mode);
}

int mods_repair_installed(const char *root) {
    static const char *const bases[] = {"load/" TITLE_ID, "mods"};
    // each layout with the packed archive, then with the unpacked one
    static const char *const files[] = {"romfs/Object/NX/ObjectPack.arc.LZ", "atmosphere/contents/" TITLE_ID "/romfs/Object/NX/ObjectPack.arc.LZ",
                                        "romfs/Object/NX/ObjectPack.arc", "atmosphere/contents/" TITLE_ID "/romfs/Object/NX/ObjectPack.arc"};
    if (!root || !*root) return 0;
    char state[1200];
    snprintf(state, sizeof state, "%s/mods/model_check.txt", root);
    char *old = read_state(state);
    if (!old) return 0;
    Buf now = {NULL, 0, 0};
    int repaired = 0, ok = buf_put(&now, "\n", 1);
    for (int b = 0; b < 2; b++) {
        char dir[1200];
        snprintf(dir, sizeof dir, "%s/%s", root, bases[b]);
        DIR *d = opendir(dir);
        if (!d) continue;
        for (struct dirent *e; (e = readdir(d));) {
            if (e->d_name[0] == '.') continue;
            for (int s = 0; s < 4; s++) {
                char mod[1500], path[1800], line[700];
                struct stat st;
                snprintf(mod, sizeof mod, "%s/%s", dir, e->d_name);
                if (!mods_find_file(mod, files[s], path, sizeof path) || stat(path, &st)) continue;
                const char *name = strncmp(e->d_name, "off_", 4) ? e->d_name : e->d_name + 4;  // (on or off: the same file)
                for (int pass = 0; pass < 2; pass++) {
                    snprintf(line, sizeof line, "\nv2 %lld %lld %d%d %s\n", (long long)st.st_size, (long long)st.st_mtime, b, s, name);
                    if (pass || strstr(old, line)) {
                        ok = ok && buf_put(&now, line + 1, strlen(line + 1));
                        break;
                    }
                    int rc = mods_linkle_repair_file(path);
                    if (rc < 0 || stat(path, &st)) break;  // unreadable, or the disk is full: tried again next time
                    if (rc > 0) {
                        repaired++;
                        fprintf(stderr, "[mods] repaired character model layouts in %s\n", name);
                    }
                }
            }
        }
        closedir(d);
    }
    if (ok && buf_put(&now, "", 1) && strcmp((char *)now.p, old)) write_all(state, now.p + 1, now.len - 2);
    buf_free(&now);
    free(old);
    return repaired;
}
