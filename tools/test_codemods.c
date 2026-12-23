/* Game-free check of the code-mod state (runtime/codemods.h) and what it does to the game code library's id
 * (runtime/gamelib.h gamelib_full_id), SKY-92: no file = the game's own id; a mod's main = a suffix from its key; a gone
 * main or a bad file = the plain id again. A temp folder stands in for the game folder. */
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#include "../runtime/gamelib.h"

static void put(const char *path, const void *data, size_t n) {
    FILE *f = fopen(path, "wb");
    assert(f && fwrite(data, 1, n, f) == n);
    fclose(f);
}

int main(void) {
    char dir[] = "/tmp/codemods-XXXXXX";
    assert(mkdtemp(dir));
    char p[1200], exefs[1200], id[GAMELIB_FULL_ID_SIZE], plain[GAMELIB_FULL_ID_SIZE];
    snprintf(exefs, sizeof exefs, "%s/exefs", dir);
    mkdir(exefs, 0755);
    unsigned char nso[0x100] = {'N', 'S', 'O', '0'};
    for (int i = 0; i < 8; i++) nso[0x40 + i] = (unsigned char)(0xA0 + i);
    snprintf(p, sizeof p, "%s/main", exefs);
    put(p, nso, sizeof nso);

    // the game's own main: the id as it always was
    assert(gamelib_full_id(dir, plain, sizeof plain));
    printf("plain id     %s\n", plain);
    assert(!strcmp(plain + strlen(plain) - 16, "A0A1A2A3A4A5A6A7") && !strstr(plain, "-M"));
    CodeMods cm;
    assert(!codemods_read(dir, &cm));

    // a hash is of the contents: the same file the same, one byte changed another, a missing file none
    char mod_main[1200], h1[33], h2[33], h3[33];
    snprintf(mod_main, sizeof mod_main, "%s/modmain", dir);
    put(mod_main, nso, sizeof nso);
    assert(codemods_hash_file(mod_main, h1) && strlen(h1) == 32);
    assert(codemods_hash_file(p, h2) && !strcmp(h1, h2));
    nso[0x80] ^= 1;
    put(mod_main, nso, sizeof nso);
    assert(codemods_hash_file(mod_main, h3) && strcmp(h1, h3));
    assert(!codemods_hash_file("/nonexistent/main", h1));

    // a mod's main in effect: the key and path read back, the id gets a suffix from the key, the game files stay as they are
    char file[1200], text[3000];
    snprintf(file, sizeof file, "%s/" CODEMODS_FILE, dir);
    snprintf(text, sizeof text, "LASCODE1\nkey %s\nmain %s\n", h3, mod_main);
    put(file, text, strlen(text));
    assert(codemods_read(dir, &cm) && !strcmp(cm.key, h3) && !strcmp(cm.main_path, mod_main));
    assert(gamelib_full_id(dir, id, sizeof id));
    printf("modded id    %s\n", id);
    char want[GAMELIB_FULL_ID_SIZE];
    snprintf(want, sizeof want, "%s-M%.8s", plain, h3);
    assert(!strcmp(id, want));
    assert(strlen(id) < GAMELIB_FULL_ID_SIZE);

    // another main = another id (so a library built for one is not loaded for the other)
    char key2[33];
    snprintf(key2, sizeof key2, "%s", h3);
    key2[0] = key2[0] == 'f' ? '0' : 'f';
    snprintf(text, sizeof text, "LASCODE1\nkey %s\nmain %s\n", key2, mod_main);
    put(file, text, strlen(text));
    char id2[GAMELIB_FULL_ID_SIZE];
    assert(gamelib_full_id(dir, id2, sizeof id2) && strcmp(id, id2));

    // a bad file, a wrong header, a key of the wrong length, no main line, or a main that is gone: the plain id
    const char *bad[] = {"NOPE\nkey %s\nmain %s\n", "LASCODE1\nkey 1234\nmain %s%s\n", "LASCODE1\nkey %s\n%s\n"};
    for (int i = 0; i < 3; i++) {
        snprintf(text, sizeof text, bad[i], h3, mod_main);
        put(file, text, strlen(text));
        assert(!codemods_read(dir, &cm));
        assert(gamelib_full_id(dir, id2, sizeof id2) && !strcmp(id2, plain));
    }
    snprintf(text, sizeof text, "LASCODE1\r\nkey %s\r\nmain %s\r\n", h3, mod_main);  // (CRLF: still fine)
    put(file, text, strlen(text));
    assert(codemods_read(dir, &cm) && !strcmp(cm.main_path, mod_main));
    unlink(mod_main);
    assert(!codemods_read(dir, &cm));
    assert(gamelib_full_id(dir, id2, sizeof id2) && !strcmp(id2, plain));

    // LASCODE2: a patched sdk and a module of its own with its base; the module's file must exist; a name that is not subsdkN is no module
    char sdk_mod[1200], mod8[1200];
    snprintf(sdk_mod, sizeof sdk_mod, "%s/modsdk", dir);
    snprintf(mod8, sizeof mod8, "%s/modsub8", dir);
    put(mod_main, nso, sizeof nso);
    put(sdk_mod, nso, sizeof nso);
    put(mod8, nso, sizeof nso);
    snprintf(text, sizeof text, "LASCODE2\nkey %s\nmain %s\nsdk %s\nmodule subsdk8 700000d000 %s\n", h3, mod_main, sdk_mod, mod8);
    put(file, text, strlen(text));
    assert(codemods_read(dir, &cm) && !strcmp(cm.sdk_path, sdk_mod) && !strcmp(cm.mod_name, "subsdk8"));
    assert(cm.mod_base == 0x700000d000ull && !strcmp(cm.mod_path, mod8) && !strcmp(cm.main_path, mod_main));
    snprintf(text, sizeof text, "LASCODE2\nkey %s\nmodule subsdk8 700000d000 %s\n", h3, mod8);  // (a module alone is a code mod too)
    put(file, text, strlen(text));
    assert(codemods_read(dir, &cm) && !cm.main_path[0] && !cm.sdk_path[0] && !strcmp(cm.mod_name, "subsdk8"));
    snprintf(text, sizeof text, "LASCODE2\nkey %s\nmodule main 700000d000 %s\n", h3, mod8);  // (not a subsdkN)
    put(file, text, strlen(text));
    assert(!codemods_read(dir, &cm));
    snprintf(text, sizeof text, "LASCODE2\nkey %s\nmodule subsdk8 0 %s\n", h3, mod8);  // (no base)
    put(file, text, strlen(text));
    assert(!codemods_read(dir, &cm));
    snprintf(text, sizeof text, "LASCODE2\nkey %s\nmain %s\nsdk %s/gone\n", h3, mod_main, dir);  // (its sdk is gone)
    put(file, text, strlen(text));
    assert(!codemods_read(dir, &cm));
    snprintf(text, sizeof text, "LASCODE1\nkey %s\nmain %s\nsdk %s\n", h3, mod_main, sdk_mod);  // (version 1 knows no sdk line)
    put(file, text, strlen(text));
    assert(codemods_read(dir, &cm) && !cm.sdk_path[0]);
    assert(codemods_subsdk_index("subsdk8") == 8 && codemods_subsdk_index("subsdk0") == 0 && codemods_subsdk_index("subsdk") < 0);
    assert(codemods_subsdk_index("subsdk10") < 0 && codemods_subsdk_index("sdk") < 0 && codemods_subsdk_index("main") < 0);

    // the same files in a different split hash differently (a separator between them), the same split the same
    CodeHash x, y;
    codehash_init(&x), codehash_init(&y);
    codehash_text(&x, "ab"), codehash_text(&x, "c");
    codehash_text(&y, "a"), codehash_text(&y, "bc");
    assert(x.a != y.a || x.b != y.b);

    // where a module goes: main's total + the game's subsdk0..N-1 (the real loader's back to back layout, 4 KiB pages)
    unsigned char hdr[0x140] = {'N', 'S', 'O', '0'};
    char gm[1200], s0[1200], s1[1200];
    snprintf(gm, sizeof gm, "%s/exefs/main", dir);
    snprintf(s0, sizeof s0, "%s/exefs/subsdk0", dir);
    snprintf(s1, sizeof s1, "%s/exefs/subsdk1", dir);
    uint32_t v;
    memset(hdr + 4, 0, sizeof hdr - 4);
    v = 0x4000, memcpy(hdr + 0x34, &v, 4), v = 0x200, memcpy(hdr + 0x38, &v, 4), v = 0x1000, memcpy(hdr + 0x3C, &v, 4);
    put(gm, hdr, sizeof hdr);  // 0x4000 + 0x200 + 0x1000 = 0x5200 -> 0x6000
    v = 0x3000, memcpy(hdr + 0x34, &v, 4), v = 0x10, memcpy(hdr + 0x38, &v, 4), v = 0, memcpy(hdr + 0x3C, &v, 4);
    put(s0, hdr, sizeof hdr);  // 0x3010 -> 0x4000
    v = 0x2000, memcpy(hdr + 0x34, &v, 4);
    put(s1, hdr, sizeof hdr);  // 0x2010 -> 0x3000
    uint64_t t, base;
    assert(codemods_nso_total(gm, &t) && t == 0x6000);
    assert(codemods_module_base(dir, "", "subsdk8", &base) && base == CODEMODS_MAIN_BASE + 0x6000 + 0x4000 + 0x3000);
    assert(codemods_module_base(dir, "", "subsdk1", &base) && base == CODEMODS_MAIN_BASE + 0x6000 + 0x4000);  // (before subsdk1: main + subsdk0)
    assert(codemods_module_base(dir, "", "subsdk0", &base) && base == CODEMODS_MAIN_BASE + 0x6000);
    assert(!codemods_module_base(dir, "", "sdk", &base) && !codemods_module_base(dir, "/nonexistent", "subsdk8", &base));
    printf("subsdk8 base %llx\n", (unsigned long long)base);
    unlink(s0), unlink(s1), unlink(sdk_mod), unlink(mod8);

    // the suffix helper on its own: empty without a mod, never overruns a small buffer
    char tiny[8] = "zzzzzzz";
    codemods_id_suffix(dir, tiny, sizeof tiny);
    assert(tiny[0] == 0);

    unlink(file);

    // subsdk0/subsdk1 presence rides in the id (final fix wave, item 1): a library built while a subsdk
    // file was absent must mismatch (and rebuild) once the extract gains it, and vice versa — otherwise
    // it loads empty subsdk tables over a loaded subsdk NSO. No subsdk file = the id exactly as before
    // (no suffix, so the no-subsdk case keeps its id and does not rebuild).
    char id_none[GAMELIB_FULL_ID_SIZE], id_s[GAMELIB_FULL_ID_SIZE], id_want[GAMELIB_FULL_ID_SIZE];
    assert(gamelib_full_id(dir, id_none, sizeof id_none));
    assert(!strstr(id_none, "-S") && !strstr(id_none, "-M"));
    put(s0, nso, sizeof nso);
    assert(gamelib_full_id(dir, id_s, sizeof id_s));
    snprintf(id_want, sizeof id_want, "%s-S10", id_none);
    assert(!strcmp(id_s, id_want));
    put(s1, nso, sizeof nso);
    assert(gamelib_full_id(dir, id_s, sizeof id_s));
    snprintf(id_want, sizeof id_want, "%s-S11", id_none);
    assert(!strcmp(id_s, id_want) && strlen(id_s) < GAMELIB_FULL_ID_SIZE);
    unlink(s0);
    assert(gamelib_full_id(dir, id_s, sizeof id_s));
    snprintf(id_want, sizeof id_want, "%s-S01", id_none);
    assert(!strcmp(id_s, id_want));
    unlink(s1);
    assert(gamelib_full_id(dir, id_s, sizeof id_s) && !strcmp(id_s, id_none));  // (toggling back restores the plain id)
    // subsdk suffix and codemod suffix compose (subsdk first, then -M): both presence changes
    // must be visible in one id inside the 96-byte budget.
    snprintf(text, sizeof text, "LASCODE1\nkey %s\nmain %s\n", h3, mod_main);
    put(file, text, strlen(text));
    put(s0, nso, sizeof nso);
    assert(gamelib_full_id(dir, id_s, sizeof id_s));
    snprintf(id_want, sizeof id_want, "%s-S10-M%.8s", id_none, h3);
    assert(!strcmp(id_s, id_want) && strlen(id_s) < GAMELIB_FULL_ID_SIZE);
    unlink(s0);
    unlink(file);

    unlink(gm);
    unlink(mod_main);
    rmdir(exefs);
    rmdir(dir);
    puts("codemods: ok");
    return 0;
}
