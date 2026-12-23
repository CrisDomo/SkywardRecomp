/* HTTPS browser transport (runtime/mods/mods_http.h): HTTPS-only, size cap, cancel and a real GET.
   Run: cargo test -p skyward-repotests --test native_tests mods_http  (Windows: MSYS2 UCRT64 bash with /ucrt64/bin on PATH). */
#include "mods/mods_http.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define URL "https://api.gamebanana.com/Core/Item/Data?itemtype=Game&itemid=12657&fields=name&return_keys=1&format=json"

typedef struct { char *buf; size_t len, cap; } Buf;
static bool append(const void *p, size_t n, uint64_t total, void *u) {
    (void)total;
    Buf *b = (Buf *)u;
    if (b->len + n + 1 > b->cap) return false;
    memcpy(b->buf + b->len, p, n);
    b->len += n;
    b->buf[b->len] = 0;
    return true;
}
static bool cancel_now(uint64_t done, uint64_t total, void *u) { (void)done; (void)total; (void)u; return false; }

int main(void) {
    char err[256];
    ModsHttpOpts opts;
    mods_http_defaults(&opts);
    Buf b = {(char *)calloc(1, 8192), 0, 8192};
    if (!b.buf) return 2;

    if (mods_http_get("http://gamebanana.com/mods", &opts, append, &b, err, sizeof err) ||
        !strstr(err, "HTTPS")) { fprintf(stderr, "http scheme must be refused: %s\n", err); return 1; }
    // #88: a refused connection must say why (the transport's own detail), not only "couldn't connect".
    {
        ModsHttpOpts o2;
        mods_http_defaults(&o2);
        o2.timeout_ms = 5000;
        if (mods_http_get("https://127.0.0.1:1/mod.zip", &o2, append, &b, err, sizeof err) ||
            !strstr(err, "127.0.0.1")) { fprintf(stderr, "refused connection must carry the reason: %s\n", err); return 1; }
    }
    if (!getenv("LARECOMP_MODS_LIVE")) { printf("SKIP live GET (set LARECOMP_MODS_LIVE=1)\n"); free(b.buf); return 0; }
    opts.max_bytes = 4;
    if (mods_http_get(URL, &opts, append, &b, err, sizeof err) ||
        !strstr(err, "too large")) { fprintf(stderr, "size cap: %s\n", err); return 1; }
    mods_http_defaults(&opts);
    opts.progress = cancel_now;
    if (mods_http_get(URL, &opts, append, &b, err, sizeof err) ||
        !strstr(err, "cancelled")) { fprintf(stderr, "cancel: %s\n", err); return 1; }
    mods_http_defaults(&opts);
    if (!mods_http_get(URL, &opts, append, &b, err, sizeof err)) { fprintf(stderr, "GET failed: %s\n", err); return 1; }
    if (!strstr(b.buf, "Skyward Sword HD")) { fprintf(stderr, "unexpected body: %.200s\n", b.buf); return 1; }
    printf("OK %zu bytes\n", b.len);
    free(b.buf);
    return 0;
}
