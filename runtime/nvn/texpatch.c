// Button prompts in the controller's own style, and the Hero Mode HUD icon hidden: edits made to the game's own UI
// textures as they are uploaded (ideas from the GameBanana mods "XBOX UI", "PS4 UI Buttons" and "No Hero Mode
// Indicator", credited in README.md; none of their files are used and no game art ships with the recomp).
//
// The prompt glyphs are 48x48 layout textures (BtnA_00, BtnL_01, ... in the UI archives' __Combined.bntx: BC5
// masks, BC3 / ASTC colour versions) and the pictogram font's sheet (pictogram.bffnt: RGBA8, the inline icons of
// message text). They are recognised by content: the user's own UI archives are read once and each texture the game
// uploads is compared with the known ones (same size, same bytes). A known glyph keeps the game's button shape and
// colours; only its label is redrawn. SS's glyphs are TPL textures (tr_aBtn_00, ... 88x88) in its Layout archives
// (romfs.bin), read through runtime/nvn/ss_tpl.h and compared as decoded images. The redraw: the old label (the pixels inside the shape that differ from the body colour)
// is painted over with the body colour and the new label (Xbox letters, PlayStation symbols, drawn here with a
// system font / simple geometry) composited in its place. Changed 4x4 blocks are re-encoded to the original format.
//
// Labels follow the controller bindings (runtime/hle/bindings.c; by position unless remapped): each Switch button's
// glyph names the controller button now driving it. Defaults: Switch A (east) = Xbox B / circle, B (south) = Xbox A /
// cross, X (north) = Y / triangle, Y (west) = X / square; L / R = LB / RB, L1 / R1; ZL / ZR = LT / RT, L2 / R2;
// Plus / Minus = Menu / View, Options / Create. A button remapped on a Nintendo-style pad gets Nintendo letters; one
// moved to a stick click / the d-pad gets LS / RS (L3 / R3) or an arrow. Stick glyphs stay. While the keyboard / mouse
// is the last input (runtime/hle/input.c), each glyph shows the key bound to its input instead, as text (bind_prompt_key),
// or with Mouse combat the mouse button driving it as a picture (bind_prompt_mouse; the right stick's glyph: left click).
// The pictures: Kenney's Input Prompts (CC0), runtime/nvn/assets/prompt_icons_data.h.
#include "texpatch.h"

#include <math.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../hle.h"
#include "../input_bind.h"
#include "../paths.h"
#include "../prompt_mouse.h"
#include "../settings.h"
#include "assets/prompt_icons_data.h"
#include "glyph_roles.h"
#include "ss_tpl.h"
#include "tegra.h"

#define STBTT_STATIC
#define STB_TRUETYPE_IMPLEMENTATION
#include "../../third_party/imgui/imstb_truetype.h"

enum { K_RGBA8, K_RG8 };  // (K_RG8: SS's IA8 glyphs, R = intensity, G = alpha)
// Roles: runtime/nvn/glyph_roles.h, shared with tools/glyph_coverage.c (which checks this table against every Layout
// archive, so a glyph the game draws but this file does not know is reported instead of shipped)
enum { R_A = GLYPH_A, R_B = GLYPH_B, R_X = GLYPH_X, R_Y = GLYPH_Y, R_L = GLYPH_L, R_R = GLYPH_R, R_ZL = GLYPH_ZL,
       R_ZR = GLYPH_ZR, R_PLUS = GLYPH_PLUS, R_MINUS = GLYPH_MINUS, R_RSTICK = GLYPH_RSTICK };
// Ref.bhl of SS's glyphs: data is the decoded image (rows, no padding); the upload is deswizzled to compare, as the
// padding of its GOBs holds whatever the memory held before
#define BHL_LINEAR 0xFF
enum { STYLE_NINTENDO, STYLE_XBOX, STYLE_PS };
// labels: R_A..R_MINUS = the button that role is on by default; or these
enum { L_LS = 32, L_RS, L_DUP, L_DDOWN, L_DLEFT, L_DRIGHT, L_OTHER };

typedef struct {
    uint8_t role, kind, srgb, bhl;  // bhl: log2 of the block height (GOBs) it is stored with
    uint16_t w, h, levels;
    uint32_t size;
    uint8_t *data;  // the texture's (block-linear) bytes as stored in the game files
    char name[32];
} Ref;

static Ref g_refs[160];
static int g_nrefs;
static pthread_once_t g_once = PTHREAD_ONCE_INIT;

// ------------------------------------------------------------------ game files (SARC / BNTX / BFFNT)
static uint8_t *read_file(const char *p, size_t *len) {
    FILE *f = fopen(p, "rb");
    if (!f) return NULL;
    fseek(f, 0, SEEK_END);
    *len = (size_t)ftell(f);
    fseek(f, 0, SEEK_SET);
    uint8_t *d = malloc(*len ? *len : 1);
    if (fread(d, 1, *len, f) != *len) { free(d); d = NULL; }
    fclose(f);
    return d;
}

#ifdef _WIN32
#define TP_FSEEK _fseeki64  // (romfs.bin is several GB)
#else
#define TP_FSEEK fseeko
#endif

static uint8_t *read_all(const char *rel, size_t *len) {  // (the game's own files, never a seed's)
    const char *romfs = g_romfs_dir ? g_romfs_dir : "extracted/romfs";
    char p[1200];
    snprintf(p, sizeof p, "%s/%s", romfs, rel);
    uint8_t *d = read_file(p, len);
    if (d) return d;
    // no romfs/ folder (SS): the romfs.bin image next to it, its files listed in index.json ({"path": ..., "offset":
    // N, "size": N}, as shader_prep.c's ss_arc_read); cut "/romfs" by name: romfs/.. fails without the folder
    static char *index;
    static bool index_read;
    size_t rl = strlen(romfs);
    int base = rl >= 6 && !strcmp(romfs + rl - 6, "/romfs") ? (int)(rl - 6) : (int)rl;
    if (!index_read) {
        index_read = true;
        size_t n;
        snprintf(p, sizeof p, "%.*s%s/index.json", base, romfs, base == (int)rl ? "/.." : "");
        char *j = (char *)read_file(p, &n), *z = j ? realloc(j, n + 1) : NULL;
        if (z) z[n] = 0, index = z;
        else free(j);
    }
    char key[300];
    snprintf(key, sizeof key, "\"%s\"", rel);
    char *e = index ? strstr(index, key) : NULL;
    char *o = e ? strstr(e, "\"offset\":") : NULL, *s = e ? strstr(e, "\"size\":") : NULL;
    if (!o || !s) return NULL;
    long long at = strtoll(o + 9, NULL, 10), n = strtoll(s + 7, NULL, 10);
    snprintf(p, sizeof p, "%.*s%s/romfs.bin", base, romfs, base == (int)rl ? "/.." : "");
    FILE *f = n > 0 && n < (256 << 20) ? fopen(p, "rb") : NULL;
    if (!f) return NULL;
    if ((d = malloc((size_t)n)) && (TP_FSEEK(f, at, SEEK_SET) || fread(d, 1, (size_t)n, f) != (size_t)n)) free(d), d = NULL;
    fclose(f);
    if (d) *len = (size_t)n;
    return d;
}

static uint32_t rd32(const uint8_t *p) { return p[0] | p[1] << 8 | p[2] << 16 | (uint32_t)p[3] << 24; }

static void add_ref(int role, int kind, int srgb, uint32_t w, uint32_t h, uint32_t levels, const uint8_t *data, uint32_t size,
                    const char *name, uint32_t bhl) {
    for (int i = 0; i < g_nrefs; i++)  // (the archives share copies of the same textures)
        if (g_refs[i].w == w && g_refs[i].h == h && g_refs[i].size == size && !memcmp(g_refs[i].data, data, size)) return;
    if (g_nrefs == (int)(sizeof g_refs / sizeof *g_refs)) return;
    Ref *r = &g_refs[g_nrefs++];
    *r = (Ref){(uint8_t)role, (uint8_t)kind, (uint8_t)srgb, (uint8_t)bhl, (uint16_t)w, (uint16_t)h, (uint16_t)levels, size,
               malloc(size), ""};
    memcpy(r->data, data, size);
    strlcpy(r->name, name, sizeof r->name);
}

// Textures of a BNTX (`b` .. `b + len`): the glyph ones (or, sheet = true, its only one: a font sheet).
// SS: a Layout archive's glyph textures (timg/tr_*.tpl), decoded to what the game uploads
static void on_ss_file(const char *path, const uint8_t *b, uint32_t size, void *u) {
    (void)u;
    int role = strncmp(path, "timg/", 5) ? 0 : glyph_role_of(path + 5);
    uint32_t w, h, bpp;
    uint8_t *img;
    if (!role || ss_tpl_decode(b, size, &w, &h, &bpp, &img) < 0) return;
    char name[32];
    snprintf(name, sizeof name, "%.*s", (int)(strcspn(path + 5, ".")), path + 5);
    add_ref(role, bpp == 4 ? K_RGBA8 : K_RG8, 0, w, h, 1, img, w * h * bpp, name, BHL_LINEAR);
    free(img);
}

static void load_refs(void) {
    static const char *const ss_arcs[] = {"DoButton", "FileSelect", "Map2D", "MenuHelp", "MenuOptions", "MenuPause",
                                          "SeekerStone", "Shop", "SoftwareKeyboard", "System2D", "Title2D"};
    for (int a = 0; a < (int)(sizeof ss_arcs / sizeof *ss_arcs); a++) {
        char rel[64];
        size_t len;
        snprintf(rel, sizeof rel, "Layout/%s.arc", ss_arcs[a]);
        uint8_t *d = read_all(rel, &len);
        if (d) ss_u8_walk(d, len, on_ss_file, NULL), free(d);
    }
    LOG("[texpatch] %d known textures (button glyphs, from SS's Layout archives)\n", g_nrefs);
}

int texpatch_identify(const NvnTexture *t) {
    pthread_once(&g_once, load_refs);
    if (!t->addr || t->depth > 1) return -1;
    uint64_t total = tegra_total_size(&t->layout);
    uint8_t *lin = NULL;  // (the upload's level 0 as rows, for SS's glyphs: made at the first one of its size)
    int found = -1;
    for (int i = 0; i < g_nrefs && found < 0; i++) {
        const Ref *r = &g_refs[i];
        uint32_t bpp = r->kind == K_RGBA8 ? 4 : 2;
        if (r->w != t->width || r->h != t->height || t->levels > 1 || !t->layout.fmt || t->layout.fmt->bpb != bpp)
            continue;
        if (!lin) {
            if (t->flags & 0x10 ? (uint64_t)t->stride * (r->h - 1) + r->w * bpp > total : r->size > total) continue;
            lin = malloc(r->size);
            if (t->flags & 0x10)  // (pitch-linear)
                for (uint32_t y = 0; y < r->h; y++)
                    memcpy(lin + y * r->w * bpp, (const uint8_t *)(uintptr_t)t->addr + (uint64_t)y * t->stride, r->w * bpp);
            else
                tegra_deswizzle((const uint8_t *)(uintptr_t)t->addr, lin, r->w, r->h, 1, bpp, t->layout.block_height_log2, 0);
        }
        if (!memcmp(lin, r->data, r->size)) found = i;
    }
    free(lin);
    if (found < 0) return -1;
    static int nlog;
    const Ref *r = &g_refs[found];
    if (nlog++ < 64) LOG("[texpatch] %s (%ux%u fmt %#x) uploaded\n", r->name, r->w, r->h, t->format);
    return found;
}

static int prompt_style(void) {
    // LARECOMP_PROMPTS=nintendo|xbox|playstation: test override, until frame LARECOMP_PROMPTS_UNTIL (then the setting)
    static int env = -2;
    static long until;
    if (env == -2) {
        const char *e = getenv("LARECOMP_PROMPTS");
        env = !e ? -1 : !strcmp(e, "xbox") ? PROMPTS_XBOX : !strcmp(e, "playstation") ? PROMPTS_PLAYSTATION :
              !strcmp(e, "nintendo") ? PROMPTS_NINTENDO : PROMPTS_AUTO;
        until = getenv("LARECOMP_PROMPTS_UNTIL") ? atol(getenv("LARECOMP_PROMPTS_UNTIL")) : -1;
    }
    extern uint64_t renderer_present_count(void);
    int p = env >= 0 && (until < 0 || (long)renderer_present_count() < until) ? env : g_settings.prompts;
    if (p == PROMPTS_XBOX) return STYLE_XBOX;
    if (p == PROMPTS_PLAYSTATION) return STYLE_PS;
    if (p == PROMPTS_NINTENDO) return STYLE_NINTENDO;
    extern int input_pad_family(void);  // runtime/hle/input.c: the controller SDL reports
    int f = input_pad_family();
    return f == 1 ? STYLE_XBOX : f == 2 ? STYLE_PS : STYLE_NINTENDO;
}

// The Switch input each glyph role (R_A..R_MINUS) drives
static const int8_t k_slot_of_role[] = {[R_A] = BIND_A, [R_B] = BIND_B, [R_X] = BIND_X, [R_Y] = BIND_Y, [R_L] = BIND_L,
                                        [R_R] = BIND_R, [R_ZL] = BIND_ZL, [R_ZR] = BIND_ZR, [R_PLUS] = BIND_PLUS,
                                        [R_MINUS] = BIND_MINUS};

// The label a glyph of `role` gets: whichever button is bound to that Switch input now
static int prompt_label(int role) {
    if (role < R_A || role > R_MINUS) return role;
    switch (bind_prompt_host(k_slot_of_role[role])) {
    case 1 /* east */: return R_A;
    case 0 /* south */: return R_B;
    case 3 /* north */: return R_X;
    case 2 /* west */: return R_Y;
    case 9 /* left shoulder */: return R_L;
    case 10 /* right shoulder */: return R_R;
    case PADB_LTRIGGER: return R_ZL;
    case PADB_RTRIGGER: return R_ZR;
    case 6 /* start */: return R_PLUS;
    case 4 /* back */: return R_MINUS;
    case 7: return L_LS;
    case 8: return L_RS;
    case 11: return L_DUP;
    case 12: return L_DDOWN;
    case 13: return L_DLEFT;
    case 14: return L_DRIGHT;
    default: return L_OTHER;
    }
}

// The key bound to a glyph's input, as text, while the keyboard / mouse is the last input (NULL: the controller's label)
static const char *key_text(int role) {
    return role >= R_A && role <= R_MINUS ? bind_prompt_key(k_slot_of_role[role]) : NULL;
}

// The mouse button a glyph shows (PROMPT_MOUSE_*): mouse combat's right click / Mouse 4 / left / middle click
static int mouse_icon(int role) {
    if (role >= R_A && role <= R_MINUS) return bind_prompt_mouse(k_slot_of_role[role]);
    return role == R_RSTICK ? bind_prompt_mouse(PROMPT_SLOT_RS_TILT) : PROMPT_MOUSE_NONE;
}

static uint32_t labels_hash(void) {
    uint32_t h = 0;
    for (int r = R_A; r <= R_MINUS; r++) {
        h = h * 41 + (uint32_t)(prompt_label(r) - r + 64);
        for (const char *k = key_text(r); k && *k; k++) h = h * 41 + (uint8_t)*k;  // (a key shows; the device switch too)
    }
    for (int r = R_A; r <= R_RSTICK; r = r == R_MINUS ? R_RSTICK : r + 1) h = h * 41 + (uint32_t)mouse_icon(r);
    return h;
}

// (a Nintendo-style glyph is only redrawn when its button was remapped, or it shows a key / mouse button)
static bool restyled(int role, int style) {
    return style != STYLE_NINTENDO || prompt_label(role) != role || key_text(role) != NULL ||
           mouse_icon(role) != PROMPT_MOUSE_NONE;
}

uint32_t texpatch_generation(void) {  // (a rebind re-uploads the glyphs, like a style change)
    return 1 + (uint32_t)prompt_style() + (labels_hash() << 3);
}

// Level data <-> RGBA8 image. SS's glyphs are RGBA8 (rows) or IA8: R = intensity, G = alpha
static void decode_image(const Ref *r, const uint8_t *src, uint32_t row, uint8_t *img) {
    uint32_t W = r->w, H = r->h;
    if (r->kind == K_RGBA8) { for (uint32_t y = 0; y < H; y++) memcpy(img + y * W * 4, src + y * row, W * 4); return; }
    for (uint32_t y = 0; y < H; y++)  // (intensity, alpha) -> grey RGBA
        for (uint32_t x = 0; x < W; x++) {
            const uint8_t *s = src + y * row + x * 2;
            uint8_t *q = img + (y * W + x) * 4;
            q[0] = q[1] = q[2] = s[0], q[3] = s[1];
        }
}

static void encode_image(const Ref *r, const uint8_t *img, uint8_t *dst, uint32_t row) {
    uint32_t W = r->w, H = r->h;
    if (r->kind == K_RGBA8) { for (uint32_t y = 0; y < H; y++) memcpy(dst + y * row, img + y * W * 4, W * 4); return; }
    for (uint32_t y = 0; y < H; y++)  // (the label's colour as its grey level)
        for (uint32_t x = 0; x < W; x++) {
            const uint8_t *q = img + (y * W + x) * 4;
            uint8_t *d = dst + y * row + x * 2;
            d[0] = (uint8_t)((q[0] + q[1] + q[2]) / 3), d[1] = q[3];
        }
}

// ------------------------------------------------------------------ labels
static stbtt_fontinfo g_font;
static bool g_font_ok;
static uint8_t *g_font_data;

static void try_font(const char *path) {
    FILE *f = fopen(path, "rb");
    if (!f) return;
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    g_font_data = malloc((size_t)n);
    if (fread(g_font_data, 1, (size_t)n, f) == (size_t)n && stbtt_InitFont(&g_font, g_font_data, stbtt_GetFontOffsetForIndex(g_font_data, 0)))
        g_font_ok = true;
    else { free(g_font_data); g_font_data = NULL; }
    fclose(f);
}

static void load_font(void) {  // a bold system font for the letters (none of the game's fonts are needed)
    static const char *const paths[] = {
        "/System/Library/Fonts/Supplemental/Arial Rounded Bold.ttf", "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        "/Library/Fonts/Arial Bold.ttf", "C:/Windows/Fonts/arialbd.ttf", "C:/Windows/Fonts/segoeuib.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf",
    };
    for (unsigned i = 0; i < sizeof paths / sizeof *paths && !g_font_ok; i++) try_font(paths[i]);
    char own[1100];  // none of the system's: the bundled DejaVu Sans Bold (third_party/fonts/DejaVu, in every release)
    if (!g_font_ok && rt_resource("DejaVuSans-Bold.ttf", "third_party/fonts/DejaVu/DejaVuSans-Bold.ttf", own, sizeof own)) try_font(own);
    if (!g_font_ok) LOG("[texpatch] no system font for the button letters: Xbox letters stay Nintendo's\n");
}

#define CV 256  // label canvas (drawn large, then fitted into the glyph)

static float sat(float v) { return v < 0 ? 0 : v > 1 ? 1 : v; }
static float seg_dist(float px, float py, float ax, float ay, float bx, float by) {
    float vx = bx - ax, vy = by - ay, wx = px - ax, wy = py - ay;
    float t = sat((wx * vx + wy * vy) / (vx * vx + vy * vy + 1e-6f));
    float dx = wx - t * vx, dy = wy - t * vy;
    return sqrtf(dx * dx + dy * dy);
}

typedef struct { float ax, ay, bx, by; } Seg;

static void draw_segs(float *cv, const Seg *s, int n, float r) {  // round-capped strokes
    for (int y = 0; y < CV; y++)
        for (int x = 0; x < CV; x++) {
            float d = 1e9f;
            for (int i = 0; i < n; i++) { float e = seg_dist(x + 0.5f, y + 0.5f, s[i].ax, s[i].ay, s[i].bx, s[i].by); if (e < d) d = e; }
            float a = sat(r - d + 0.5f);
            if (a > cv[y * CV + x]) cv[y * CV + x] = a;
        }
}

static void draw_ring(float *cv, float cx, float cy, float rad, float th) {
    for (int y = 0; y < CV; y++)
        for (int x = 0; x < CV; x++) {
            float d = hypotf(x + 0.5f - cx, y + 0.5f - cy);
            float a = sat(th / 2 - fabsf(d - rad) + 0.5f);
            if (a > cv[y * CV + x]) cv[y * CV + x] = a;
        }
}

static void draw_rect(float *cv, float x0, float y0, float x1, float y1, float th) {
    Seg s[4] = {{x0, y0, x1, y0}, {x1, y0, x1, y1}, {x1, y1, x0, y1}, {x0, y1, x0, y0}};
    draw_segs(cv, s, 4, th / 2);
}

static bool draw_text(float *cv, const char *text) {
    if (!g_font_ok) return false;
    float sc = stbtt_ScaleForPixelHeight(&g_font, 200), wide = 0;
    for (const char *p = text; *p; p++) {  // (a key's name can be long, "Shift": shrunk to fit the canvas)
        int adv, lsb;
        stbtt_GetCodepointHMetrics(&g_font, *p, &adv, &lsb);
        wide += adv * sc + (p[1] ? stbtt_GetCodepointKernAdvance(&g_font, p[0], p[1]) * sc : 0);
    }
    if (wide > CV - 16) sc *= (CV - 16) / wide;
    float x = 8;
    for (const char *p = text; *p; p++) {
        int adv, lsb, x0, y0, x1, y1;
        stbtt_GetCodepointHMetrics(&g_font, *p, &adv, &lsb);
        stbtt_GetCodepointBitmapBox(&g_font, *p, sc, sc, &x0, &y0, &x1, &y1);
        int w = x1 - x0, h = y1 - y0, ox = (int)x + x0, oy = 200 + y0;
        if (w > 0 && h > 0) {
            unsigned char *bm = malloc((size_t)w * h);
            stbtt_MakeCodepointBitmap(&g_font, bm, w, h, w, sc, sc, *p);
            for (int yy = 0; yy < h; yy++)
                for (int xx = 0; xx < w; xx++) {
                    int X = ox + xx, Y = oy + yy;
                    if (X >= 0 && X < CV && Y >= 0 && Y < CV) { float a = bm[yy * w + xx] / 255.0f; if (a > cv[Y * CV + X]) cv[Y * CV + X] = a; }
                }
            free(bm);
        }
        x += adv * sc;
        if (p[1]) x += stbtt_GetCodepointKernAdvance(&g_font, p[0], p[1]) * sc;
    }
    return true;
}

// A key name inside its keycap (kPromptKeySquare for 1-3 characters, kPromptKeyWide for longer names): the text at 60%
// of the cap's inner height, centred, at most 80% of the inner width. The inner box is found from the centre row and
// column: the cap's outline is the first covered pixel outwards from the centre.
static bool draw_keycap(float *cv, const char *key) {
    const unsigned char *cap = strlen(key) <= 3 ? kPromptKeySquare : kPromptKeyWide;
    int c = CV / 2, ix0 = c, ix1 = c, iy0 = c, iy1 = c;
    while (ix0 > 0 && cap[c * CV + ix0] <= 127) ix0--;
    while (ix1 < CV - 1 && cap[c * CV + ix1] <= 127) ix1++;
    while (iy0 > 0 && cap[iy0 * CV + c] <= 127) iy0--;
    while (iy1 < CV - 1 && cap[iy1 * CV + c] <= 127) iy1++;
    if (ix0 <= 0 || ix1 >= CV - 1 || iy0 <= 0 || iy1 >= CV - 1 || ix1 - ix0 < 4 || iy1 - iy0 < 4) return false;
    float *tx = calloc((size_t)CV * CV, sizeof(float));
    if (!tx) return false;
    bool ok = draw_text(tx, key);
    int x0 = CV, y0 = CV, x1 = -1, y1 = -1;
    for (int i = 0; ok && i < CV * CV; i++)
        if (tx[i] > 0.02f) {
            int x = i % CV, y = i / CV;
            if (x < x0) x0 = x;
            if (x > x1) x1 = x;
            if (y < y0) y0 = y;
            if (y > y1) y1 = y;
        }
    if (!ok || x1 < 0) { free(tx); return false; }
    float bw = (float)(ix1 - ix0 - 1), bh = (float)(iy1 - iy0 - 1);
    float k = fminf(0.60f * bh / (float)(y1 - y0 + 1), 0.80f * bw / (float)(x1 - x0 + 1));  // canvas px per text px
    float mx = (ix0 + ix1) / 2.0f, my = (iy0 + iy1) / 2.0f;
    float tcx = (x0 + x1 + 1) / 2.0f, tcy = (y0 + y1 + 1) / 2.0f;
    for (int i = 0; i < CV * CV; i++) cv[i] = cap[i] / 255.0f;
    for (int y = iy0 + 1; y < iy1; y++)
        for (int x = ix0 + 1; x < ix1; x++) {
            int sx = (int)floorf(tcx + (x + 0.5f - mx) / k), sy = (int)floorf(tcy + (y + 0.5f - my) / k);
            if (sx < 0 || sy < 0 || sx >= CV || sy >= CV) continue;
            if (tx[sy * CV + sx] > cv[y * CV + x]) cv[y * CV + x] = tx[sy * CV + sx];
        }
    free(tx);
    return true;
}

// The new label `role` (R_* / L_*, canvas coverage), or `key` (the key's name, as text) while the keyboard / mouse is
// the last input (inside its keycap when `keycap`), or `icon` (PROMPT_MOUSE_*: a mouse button's picture). symbol = true:
// a square pictogram (fitted by its size, not cap height). Stick glyphs change only for an icon.
_Static_assert(sizeof kPromptIconLmb == CV * CV, "prompt icon size");
static bool draw_label(int role, int style, const char *key, bool keycap, int icon, float *cv, bool *symbol) {
    memset(cv, 0, sizeof(float) * CV * CV);
    if (key && keycap) {
        *symbol = true;
        if (draw_keycap(cv, key)) return true;
        memset(cv, 0, sizeof(float) * CV * CV);
    }
    if (key) {
        *symbol = false;
        return draw_text(cv, key);
    }
    if (icon != PROMPT_MOUSE_NONE) {
        const unsigned char *m = icon == PROMPT_MOUSE_LMB ? kPromptIconLmb : icon == PROMPT_MOUSE_RMB ? kPromptIconRmb :
                                 icon == PROMPT_MOUSE_MMB ? kPromptIconMmb : kPromptIconM4;
        for (int i = 0; i < CV * CV; i++) cv[i] = m[i] / 255.0f;
        *symbol = true;
        return true;
    }
    if (role == R_RSTICK) return false;
    *symbol = role == R_PLUS || role == R_MINUS || (style == STYLE_PS && role <= R_Y) || role >= L_DUP;
    if (role >= L_DUP && role <= L_DRIGHT) {  // d-pad: an arrow (drawn pointing up, then turned)
        static const float up[3][4] = {{128, 228, 128, 40}, {128, 34, 46, 116}, {128, 34, 210, 116}};
        Seg s[3];
        for (int i = 0; i < 3; i++) {
            float p[4];
            for (int k = 0; k < 4; k += 2) {
                float x = up[i][k] - 128, y = up[i][k + 1] - 128;
                float rx = role == L_DUP ? x : role == L_DDOWN ? -x : role == L_DLEFT ? y : -y;
                float ry = role == L_DUP ? y : role == L_DDOWN ? -y : role == L_DLEFT ? -x : x;
                p[k] = rx + 128, p[k + 1] = ry + 128;
            }
            s[i] = (Seg){p[0], p[1], p[2], p[3]};
        }
        draw_segs(cv, s, 3, 16);
        return true;
    }
    if (role == L_OTHER) { draw_ring(cv, 128, 128, 40, 80); return true; }  // a paddle / extra button: a dot
    if (role == L_LS || role == L_RS)
        return draw_text(cv, style == STYLE_PS ? (role == L_LS ? "L3" : "R3") : (role == L_LS ? "LS" : "RS"));
    if (style == STYLE_NINTENDO && role == R_PLUS) {
        Seg s[2] = {{128, 40, 128, 216}, {40, 128, 216, 128}};
        draw_segs(cv, s, 2, 18);
        return true;
    }
    if (style == STYLE_NINTENDO && role == R_MINUS) {
        Seg s[1] = {{40, 128, 216, 128}};
        draw_segs(cv, s, 1, 18);
        return true;
    }
    if (role == R_PLUS) {  // Menu / Options: three bars
        Seg s[3] = {{48, 64, 208, 64}, {48, 128, 208, 128}, {48, 192, 208, 192}};
        draw_segs(cv, s, 3, 15);
        return true;
    }
    if (role == R_MINUS) {
        if (style == STYLE_XBOX) {  // View: two overlapping windows
            draw_rect(cv, 92, 40, 220, 140, 22);
            for (int y = 104; y < 228; y++) for (int x = 24; x < 164; x++) cv[y * CV + x] = 0;  // (front window hides the back)
            draw_rect(cv, 36, 116, 152, 216, 22);
        } else {  // Create / Share: three rays
            Seg s[3] = {{128, 40, 128, 140}, {48, 92, 104, 164}, {208, 92, 152, 164}};
            draw_segs(cv, s, 3, 15);
            Seg d[1] = {{128, 206, 128, 206}};
            draw_segs(cv, d, 1, 20);
        }
        return true;
    }
    if (style == STYLE_PS && role <= R_Y) {
        if (role == R_A) draw_ring(cv, 128, 128, 96, 26);  // east: circle
        else if (role == R_B) { Seg s[2] = {{44, 44, 212, 212}, {212, 44, 44, 212}}; draw_segs(cv, s, 2, 14); }  // south: cross
        else if (role == R_X) { Seg s[3] = {{128, 30, 226, 200}, {226, 200, 30, 200}, {30, 200, 128, 30}}; draw_segs(cv, s, 3, 13); }  // north: triangle
        else draw_rect(cv, 44, 44, 212, 212, 26);  // west: square
        return true;
    }
    static const char *const xbox[] = {"", "B", "A", "Y", "X", "LB", "RB", "LT", "RT"};
    static const char *const ps[] = {"", "", "", "", "", "L1", "R1", "L2", "R2"};
    static const char *const nin[] = {"", "A", "B", "X", "Y", "L", "R", "ZL", "ZR"};
    if (role > R_ZR) return false;
    return draw_text(cv, style == STYLE_XBOX ? xbox[role] : style == STYLE_PS ? ps[role] : nin[role]);
}

// Relabel one glyph: img (W x H RGBA8, alpha = the shape), region x0,y0 w,h
static void relabel(uint8_t *img, int W, int x0, int y0, int w, int h, int role, int style) {
    int n = w * h;
    uint8_t *px = malloc((size_t)n * 4), *S = calloc((size_t)n, 1), *I = calloc((size_t)n, 1), *L = calloc((size_t)n, 1);
    int *stack = malloc(sizeof(int) * (size_t)n * 4);
    float *cv = malloc(sizeof(float) * CV * CV);
    for (int y = 0; y < h; y++) {
        memcpy(px + y * w * 4, img + ((y0 + y) * W + x0) * 4, (size_t)w * 4);
    }
    // shape: alpha > 0.5 with its holes filled (the region outside it is what the border reaches)
    uint8_t *out = calloc((size_t)n, 1);
    int sp = 0;
    for (int i = 0; i < n; i++) {
        int x = i % w, y = i / w;
        if ((x == 0 || y == 0 || x == w - 1 || y == h - 1) && px[i * 4 + 3] <= 127) { out[i] = 1; stack[sp++] = i; }
    }
    while (sp) {
        int i = stack[--sp], x = i % w, y = i / w;
        const int nb[4] = {x > 0 ? i - 1 : -1, x < w - 1 ? i + 1 : -1, y > 0 ? i - w : -1, y < h - 1 ? i + w : -1};
        for (int k = 0; k < 4; k++)
            if (nb[k] >= 0 && !out[nb[k]] && px[nb[k] * 4 + 3] <= 127) { out[nb[k]] = 1; stack[sp++] = nb[k]; }
    }
    int sx0 = w, sy0 = h, sx1 = -1, sy1 = -1, area = 0;
    for (int i = 0; i < n; i++)
        if (!out[i]) {
            S[i] = 1, area++;
            int x = i % w, y = i / w;
            if (x < sx0) sx0 = x;
            if (x > sx1) sx1 = x;
            if (y < sy0) sy0 = y;
            if (y > sy1) sy1 = y;
        }
    if (area < 30) goto done;
    for (int i = 0; i < n; i++) {  // interior: 2 pixels in from the shape's edge
        int x = i % w, y = i / w, ok = S[i];
        for (int dy = -2; dy <= 2 && ok; dy++)
            for (int dx = -2; dx <= 2 && ok; dx++) {
                int xx = x + dx, yy = y + dy;
                ok = xx >= 0 && yy >= 0 && xx < w && yy < h && S[yy * w + xx];
            }
        I[i] = (uint8_t)ok;
    }
    // body colour = the most common colour inside, label colour = the most common one that clearly differs
    {
        static uint16_t hist[1 << 16];
        int best = -1, bc = 0;
        memset(hist, 0, sizeof hist);
        for (int i = 0; i < n; i++)
            if (I[i]) {
                const uint8_t *p = px + i * 4;
                int q = (p[0] >> 4) << 12 | (p[1] >> 4) << 8 | (p[2] >> 4) << 4 | p[3] >> 4;
                if (++hist[q] > bc) { bc = hist[q]; best = q; }
            }
        if (best < 0) goto done;
        float body[4] = {0}, lab[4] = {0};
        int nb = 0;
        for (int i = 0; i < n; i++) {
            const uint8_t *p = px + i * 4;
            if (I[i] && ((p[0] >> 4) << 12 | (p[1] >> 4) << 8 | (p[2] >> 4) << 4 | p[3] >> 4) == best) {
                for (int k = 0; k < 4; k++) body[k] += p[k];
                nb++;
            }
        }
        for (int k = 0; k < 4; k++) body[k] /= nb;
        memset(hist, 0, sizeof hist);
        best = -1, bc = 0;
        int lx0 = w, ly0 = h, lx1 = -1, ly1 = -1;
        for (int i = 0; i < n; i++) {
            const uint8_t *p = px + i * 4;
            float d = 0;
            for (int k = 0; k < 4; k++) d += fabsf(p[k] - body[k]);
            if (!I[i] || d < 64) continue;
            L[i] = 1;
            int x = i % w, y = i / w;
            if (x < lx0) lx0 = x;
            if (x > lx1) lx1 = x;
            if (y < ly0) ly0 = y;
            if (y > ly1) ly1 = y;
            int q = (p[0] >> 4) << 12 | (p[1] >> 4) << 8 | (p[2] >> 4) << 4 | p[3] >> 4;
            if (++hist[q] > bc) { bc = hist[q]; best = q; }
        }
        if (best < 0) goto done;
        int nl = 0;
        for (int i = 0; i < n; i++) {
            const uint8_t *p = px + i * 4;
            if (L[i] && ((p[0] >> 4) << 12 | (p[1] >> 4) << 8 | (p[2] >> 4) << 4 | p[3] >> 4) == best) {
                for (int k = 0; k < 4; k++) lab[k] += p[k];
                nl++;
            }
        }
        for (int k = 0; k < 4; k++) lab[k] /= nl;
        bool symbol;
        int icon = mouse_icon(role);
        const char *key = key_text(role);
        // a key shows inside its keycap when the cap's text would be at least 9 px tall (else plain text, as before)
        float kw = (float)(sx1 - sx0 + 1), kh = (float)(sy1 - sy0 + 1);
        bool keycap = key && (strlen(key) <= 3 ? fminf(kw, kh) * 0.62f : kw * 0.75f) * 0.60f >= 9.0f;
        if (!draw_label(prompt_label(role), style, key, keycap, icon, cv, &symbol)) goto done;
        // paint the old label (and its anti-aliased fringe) over with the body colour
        for (int i = 0; i < n; i++) {
            int x = i % w, y = i / w, near = 0, in = S[i];
            for (int dy = -2; dy <= 2 && !near; dy++)
                for (int dx = -2; dx <= 2 && !near; dx++) {
                    int xx = x + dx, yy = y + dy;
                    near = xx >= 0 && yy >= 0 && xx < w && yy < h && L[yy * w + xx];
                }
            for (int dy = -1; dy <= 1 && in; dy++)
                for (int dx = -1; dx <= 1 && in; dx++) {
                    int xx = x + dx, yy = y + dy;
                    in = xx >= 0 && yy >= 0 && xx < w && yy < h && S[yy * w + xx];
                }
            if ((near || keycap) && in) for (int k = 0; k < 4; k++) px[i * 4 + k] = (uint8_t)lroundf(body[k]);  // (a keycap: the whole old art goes)
        }
        // fit the new label: text at the old label's height (narrower than the shape), symbols by the old label's size
        int cx0 = CV, cy0 = CV, cx1 = -1, cy1 = -1;
        for (int i = 0; i < CV * CV; i++)
            if (cv[i] > 0.02f) {
                int x = i % CV, y = i / CV;
                if (x < cx0) cx0 = x;
                if (x > cx1) cx1 = x;
                if (y < cy0) cy0 = y;
                if (y > cy1) cy1 = y;
            }
        if (cx1 < 0) goto done;
        float lw = (float)(lx1 - lx0 + 1), lh = (float)(ly1 - ly0 + 1), iw = (float)(sx1 - sx0 + 1), ih = (float)(sy1 - sy0 + 1);
        float cw = (float)(cx1 - cx0 + 1), ch = (float)(cy1 - cy0 + 1);
        float tcx = (lx0 + lx1 + 1) / 2.0f, tcy = (ly0 + ly1 + 1) / 2.0f, th;
        if (symbol) {
            float s = fmaxf(lw, lh);
            if (role == R_PLUS || role == R_MINUS) s = lw;  // ("-" has almost no height)
            s = fminf(s, fminf(iw, ih) * 0.62f);
            if (icon != PROMPT_MOUSE_NONE) s = fminf(iw, ih) * 0.80f;  // (a mouse is taller than wide: by the shape's size)
            if (keycap) s = strlen(key) <= 3 ? fminf(iw, ih) * 0.62f : iw * 0.75f;  // (a keycap: square, or wide by its width; the controller symbols' size)
            th = s * ch / fmaxf(cw, ch);
            tcx = (sx0 + sx1 + 1) / 2.0f, tcy = (sy0 + sy1 + 1) / 2.0f;
        } else {
            th = role == R_PLUS || role == R_MINUS ? fminf(lw, ih * 0.6f) : lh;  // (remapped Plus / Minus: by "+"'s width)
            if (th * cw / ch > iw * 0.78f) th = iw * 0.78f * ch / cw;
        }
        float tw = th * cw / ch, k = ch / th;  // canvas pixels per glyph pixel
        float bx0 = tcx - tw / 2, by0 = tcy - th / 2;
        for (int y = (int)floorf(by0); y <= (int)ceilf(by0 + th); y++)
            for (int x = (int)floorf(bx0); x <= (int)ceilf(bx0 + tw); x++) {
                if (x < 0 || y < 0 || x >= w || y >= h || !S[y * w + x]) continue;
                float a = 0;  // 4x4 samples of the canvas over this pixel
                for (int sy = 0; sy < 4; sy++)
                    for (int sx = 0; sx < 4; sx++) {
                        float u = cx0 + (x + (sx + 0.5f) / 4 - bx0) * k, v = cy0 + (y + (sy + 0.5f) / 4 - by0) * k;
                        int iu = (int)u, iv = (int)v;
                        if (iu >= cx0 && iv >= cy0 && iu <= cx1 && iv <= cy1) a += cv[iv * CV + iu];
                    }
                a /= 16;
                if (a <= 0) continue;
                uint8_t *p = px + (y * w + x) * 4;
                for (int c = 0; c < 4; c++) p[c] = (uint8_t)lroundf(p[c] + (lab[c] - p[c]) * a);
            }
        for (int y = 0; y < h; y++) memcpy(img + ((y0 + y) * W + x0) * 4, px + y * w * 4, (size_t)w * 4);  // (write back)
    }
done:
    free(px); free(S); free(I); free(L); free(stack); free(cv); free(out);
}

void texpatch_apply(int id, uint32_t lv, uint8_t *blocks, uint32_t w, uint32_t h, uint32_t row) {
    if (id < 0 || id >= g_nrefs) return;
    const Ref *r = &g_refs[id];
    if (lv || r->w != w || r->h != h) return;
    int style = prompt_style();
    if (style == STYLE_NINTENDO) {  // the game's own look, unless a button was remapped
        bool any = false;
        for (int rl = R_A; rl <= R_MINUS; rl++) any |= restyled(rl, style);
        any |= restyled(R_RSTICK, style);
        if (!any) return;
    }
    static pthread_once_t font_once = PTHREAD_ONCE_INIT;
    pthread_once(&font_once, load_font);
    uint8_t *img = malloc((size_t)w * h * 4);
    decode_image(r, blocks, row, img);
    if (restyled(r->role, style)) relabel(img, (int)w, 0, 0, (int)w, (int)h, r->role, style);
    encode_image(r, img, blocks, row);
    free(img);
}
