/* A mod's page (runtime/mods/mods_catalog.c mods_catalog_details_parse): the author's HTML as plain text, texts longer
   than the JSON reader takes, the files that can be installed, parts of one rar counted once.
   Run: cargo test -p skyward-repotests --test mods_tests mods_catalog */
#include "mods/mods_catalog.h"
#include "mods/mods_http.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

void mods_http_defaults(ModsHttpOpts *o) { memset(o, 0, sizeof *o); }
bool mods_http_get(const char *u, const ModsHttpOpts *o, ModsHttpSink s, void *x, char *e, size_t n) {
    (void)u, (void)o, (void)s, (void)x, (void)e, (void)n;
    return false;
}
#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s\n[%s]\n", __LINE__, #c, d.text); return 1; } } while (0)

static bool parse(const char *json, ModsDetails *d, char *err) {
    size_t n = strlen(json);
    char *buf = (char *)malloc(n + 1);  // (its own block: a read past the end shows under ASan)
    memcpy(buf, json, n + 1);
    err[0] = 0;
    bool ok = mods_catalog_details_parse(buf, n, d, err, 256);
    free(buf);
    return ok;
}

int main(void) {
    static ModsDetails d;
    static char big[60000], page[70000];
    char err[256];
    CHECK(parse("{\"_idRow\":7,\"_sName\":\"A \\\"mod\\\"\",\"_sDescription\":null,\"_nLikeCount\":3,"
                "\"_aSubmitter\":{\"_sName\":\"me\"},\"_aCategory\":{\"_sName\":\"Skins\"},"
                "\"_sText\":\"<h1>About<\\/h1>It\\u2019s &amp; new&nbsp;<b>bold<\\/b> \\ud83d\\ude00 caf\\u00e9<br><br><br><br>"
                "<ul><li>one<\\/li><li class=\\\"x\\\">two<\\/li><\\/ul>&#8212;&#x41;&bogus <a href=\\\"y\\\">link<\\/a><br>\","
                "\"_aPreviewMedia\":{\"_aImages\":[{\"_sBaseUrl\":\"https://i\",\"_sFile\":\"a.jpg\",\"_sFile530\":\"530-a.jpg\"},"
                "{\"_sBaseUrl\":\"https://i\",\"_sFile\":\"b.png\"},{\"_sBaseUrl\":\"http://plain\",\"_sFile\":\"c.png\"}]},"
                "\"_aFiles\":[{\"_idRow\":1,\"_sFile\":\"old.zip\",\"_nFilesize\":5,\"_tsDateAdded\":10,\"_sDescription\":\"Old &amp; good\"},"
                "{\"_idRow\":2,\"_sFile\":\"p.part2.rar\",\"_nFilesize\":20,\"_tsDateAdded\":30},"
                "{\"_idRow\":3,\"_sFile\":\"p.part1.rar\",\"_nFilesize\":10,\"_tsDateAdded\":30},"
                "{\"_idRow\":4,\"_sFile\":\"tool.exe\",\"_nFilesize\":9,\"_tsDateAdded\":40}]}", &d, err));
    CHECK(d.id == 7 && !strcmp(d.name, "A \"mod\"") && !strcmp(d.author, "me") && !strcmp(d.category, "Skins") && d.likes == 3);
    CHECK(!d.tagline[0]);
    CHECK(!strcmp(d.text, "About\nIt's & new bold caf\xc3\xa9\n\n- one\n- two\n\n-A&bogus link"));
    CHECK(d.images_n == 2 && !strcmp(d.images[0], "https://i/530-a.jpg") && !strcmp(d.images[1], "https://i/b.png"));
    CHECK(d.files_n == 2 && d.files[0].file_id == 3 && d.files[0].size == 30);
    CHECK(d.files[1].file_id == 1 && !strcmp(d.files[1].desc, "Old & good"));

    // a text far over the JSON reader's 2 KB, and another long string that nobody reads
    memset(big, 'w', sizeof big - 1);
    snprintf(page, sizeof page, "{\"_sLicense\":\"%.3000s\",\"_sText\": \"%.50000s\",\"_idRow\":8}", big, big);
    CHECK(parse(page, &d, err) && d.id == 8 && strlen(d.text) == sizeof d.text - 1);

    // cut short, empty, not a mod: a reason, never a crash
    page[4000] = 0;
    CHECK(!parse(page, &d, err) && err[0]);
    CHECK(!parse("", &d, err) && err[0]);
    CHECK(!parse("{\"_sErrorCode\":\"NOT_FOUND\"}", &d, err) && err[0]);
    CHECK(!parse("{\"_sText\":\"x\\", &d, err) && err[0]);
    CHECK(parse("{\"_idRow\":9,\"_sText\":\"<b unclosed\"}", &d, err) && !d.text[0]);
    printf("mods catalog: ok\n");
    return 0;
}
