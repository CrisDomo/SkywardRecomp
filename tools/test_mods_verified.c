/* The Verified list (runtime/mods/mods_verified.c): exact files only, the newest list wins, a bad answer changes nothing.
   argv: an empty data folder. Run: cargo test -p skyward-repotests --test mods_tests mods_verified */
#include "mods/mods_http.h"
#include "mods/mods_verified.h"

#include <stdio.h>
#include <string.h>

static const char *online;  // what the server answers (NULL: no network)
void mods_http_defaults(ModsHttpOpts *o) { memset(o, 0, sizeof *o); }
bool mods_http_get(const char *u, const ModsHttpOpts *o, ModsHttpSink s, void *x, char *e, size_t n) {
    (void)o, (void)e, (void)n;
    return !strncmp(u, "https://", 8) && online && s(online, strlen(online), 0, x);
}
#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s\n", __LINE__, #c); return 1; } } while (0)
#define A "0123456789abcdef0123456789abcdef"
#define B "ffffffffffffffffffffffffffffffff"
#define LIST(updated, rows) "{\"format\": 1, \"updated\": " updated ", \"mods\": [" rows "]}"
#define ROW(id, file, md5, at) "{\"id\": " id ", \"file\": " file ", \"md5\": \"" md5 "\", \"app\": \"0.9.1\", \"at\": " at "}"

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    static ModsVerifiedList l;
    online = LIST("5", ROW("7", "71", A, "100") "," ROW("7", "72", B, "200") "," ROW("8", "81", "short", "1") "," ROW("9", "91", A, "3"));
    CHECK(mods_verified_parse(online, strlen(online), &l) && l.n == 3 && l.updated == 5);
    CHECK(mods_verified_find(&l, 7, 71, A) && mods_verified_find(&l, 7, 71, "") && mods_verified_find(&l, 7, 71, NULL));
    CHECK(!mods_verified_find(&l, 7, 71, B));  // the file was replaced on the site
    CHECK(!mods_verified_find(&l, 7, 73, A) && !mods_verified_find(&l, 8, 0, NULL) && !mods_verified_find(&l, 0, 0, NULL));
    CHECK(mods_verified_find(&l, 7, 0, NULL)->at == 200);
    CHECK(!mods_verified_parse("{\"format\": 2, \"updated\": 9, \"mods\": []}", 40, &l));
    CHECK(!mods_verified_parse("<html>", 6, &l));

    mods_verified_load(argv[1], false, &l);
    const uint64_t shipped = l.updated;
    online = NULL;
    mods_verified_load(argv[1], true, &l);
    CHECK(l.updated == shipped);  // offline, nothing kept: the shipped list
    online = LIST("9999999998", ROW("7", "71", A, "100"));
    mods_verified_load(argv[1], true, &l);
    CHECK(l.updated == 9999999998ull && mods_verified_find(&l, 7, 71, A));
    online = NULL;
    mods_verified_load(argv[1], true, &l);
    CHECK(mods_verified_find(&l, 7, 71, A));  // offline: the one kept from last time
    online = "404: Not Found";
    mods_verified_load(argv[1], true, &l);
    CHECK(mods_verified_find(&l, 7, 71, A));
    online = LIST("1", "");
    mods_verified_load(argv[1], true, &l);
    CHECK(mods_verified_find(&l, 7, 71, A));  // an older list doesn't take a badge away
    online = LIST("9999999999", "");
    mods_verified_load(argv[1], true, &l);
    CHECK(!l.n);  // a newer one does
    printf("mods verified: ok\n");
    return 0;
}
