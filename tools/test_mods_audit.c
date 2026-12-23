// Game-free check of the mod audit engine (runtime/mods/mods_audit.c, MODS_AUDIT_*).
// With a data-root argument it audits every installed mod and prints "name -> verdict: note (tested)";
// without one it runs synthetic fixtures.
#include <assert.h>
#include <dirent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <unistd.h>

#include "../runtime/mods/mods_audit.h"

static void mkdirp(const char *pathv) {
    char tmp[1200], *p = tmp;
    snprintf(tmp, sizeof tmp, "%s", pathv);
    for (; *p; p++) if (*p == '/') { *p = 0; if (tmp[0]) mkdir(tmp, 0755); *p = '/'; }
    mkdir(tmp, 0755);
}
static void writef(const char *p, const char *data) {
    FILE *f = fopen(p, "wb");
    if (f) { fwrite(data, 1, strlen(data), f); fclose(f); }
}

static void fixture_audit(void) {
    char root[] = "/tmp/mods_audit_test_XXXXXX";
    assert(mkdtemp(root));
    mkdirp(root);
    // valid romfs mod: one non-empty file
    mkdirp(root); char p[1200];
    snprintf(p, sizeof p, "%s/mods/good/romfs/Object", root); mkdirp(p);
    snprintf(p, sizeof p, "%s/mods/good/romfs/Object/x.arc.LZ", root);
    { char big[8193]; memset(big, 'x', sizeof big - 1); big[sizeof big - 1] = 0; writef(p, big); }
    char note[192];
    int v = mods_audit_mod(root, "good", note, sizeof note);
    assert(v == MODS_AUDIT_OK);
    // empty file -> broken
    snprintf(p, sizeof p, "%s/mods/empty/romfs/a", root); mkdirp(p);
    snprintf(p, sizeof p, "%s/mods/empty/romfs/a/b.arc.LZ", root); writef(p, "");
    assert(mods_audit_mod(root, "empty", note, sizeof note) == MODS_AUDIT_BROKEN);
    // tiny archive -> broken
    snprintf(p, sizeof p, "%s/mods/tiny/romfs/a", root); mkdirp(p);
    snprintf(p, sizeof p, "%s/mods/tiny/romfs/a/b.arc.LZ", root); writef(p, "123");
    assert(mods_audit_mod(root, "tiny", note, sizeof note) == MODS_AUDIT_WARN);
    // one big archive replacement -> a check, not OK (it can be wrong for this game version)
    snprintf(p, sizeof p, "%s/mods/bigarch/romfs/Object/NX", root); mkdirp(p);
    snprintf(p, sizeof p, "%s/mods/bigarch/romfs/Object/NX/ObjectPack.arc.LZ", root);
    { FILE *f = fopen(p, "wb"); assert(f); char chunk[4096]; memset(chunk, 'y', sizeof chunk);
      for (int i = 0; i < 256; i++) fwrite(chunk, 1, sizeof chunk, f); fclose(f); }
    // whole-archive alone is a risk (WARN), not proof: entry-level evidence comes from the curator sidecar
    assert(mods_audit_mod(root, "bigarch", note, sizeof note) == MODS_AUDIT_WARN);
    assert(strstr(note, "whole-archive"));
    // the model repair fixed it (its backup is there): no compatibility doubt, and the note says so
    snprintf(p, sizeof p, "%s/mods/bigarch/romfs/Object/NX/ObjectPack.arc.LZ.bak-linkle", root); writef(p, "original");
    assert(mods_audit_mod(root, "bigarch", note, sizeof note) == MODS_AUDIT_OK);
    assert(strstr(note, "Model fixed"));
    // a finding about an archive changed since the audit is void; one about an unchanged archive stands
    snprintf(p, sizeof p, "%s/mods/manifests", root); mkdirp(p);
    snprintf(p, sizeof p, "%s/mods/manifests/bigarch.audit", root);
    writef(p, "WARN Object/NX/ObjectPack.arc.LZ: ENTRY_CHANGED g3d/model.brres\n");
    assert(mods_audit_mod(root, "bigarch", note, sizeof note) == MODS_AUDIT_WARN);
    { struct timeval old[2] = {{1000, 0}, {1000, 0}}; assert(!utimes(p, old)); }
    assert(mods_audit_mod(root, "bigarch", note, sizeof note) == MODS_AUDIT_OK);
    // Sidecar verdict is shown as BROKEN; audit remains label-only and leaves the mod files untouched.
    { char big[301]; memset(big, 'z', 300); big[300] = 0;
      snprintf(p, sizeof p, "%s/mods/sidebroken/romfs", root); mkdirp(p);
      snprintf(p, sizeof p, "%s/mods/sidebroken/romfs/big.txt", root); writef(p, big);
      snprintf(p, sizeof p, "%s/mods/manifests", root); mkdirp(p);
      snprintf(p, sizeof p, "%s/mods/manifests/sidebroken.audit", root); writef(p, "BROKEN MISSING_ENTRY g3d/model.xtx\n");
      assert(mods_audit_mod(root, "sidebroken", note, sizeof note) == MODS_AUDIT_BROKEN);
      assert(strstr(note, "MISSING_ENTRY"));
      // a newer file alone (the mod installed again) doesn't void it: nothing was repaired there
      snprintf(p, sizeof p, "%s/mods/manifests/sidebroken.audit", root); writef(p, "BROKEN big.txt: MISSING_ENTRY g3d/stage.brres\n");
      struct timeval old[2] = {{1000, 0}, {1000, 0}}; assert(!utimes(p, old));
      assert(mods_audit_mod(root, "sidebroken", note, sizeof note) == MODS_AUDIT_BROKEN); }
    // conflict: two enabled mods replacing the same file
    { char big[301]; memset(big, 'c', 300); big[300] = 0;
      for (int k = 0; k < 2; k++) {
        const char *nm = k ? "confb" : "confa";
        snprintf(p, sizeof p, "%s/mods/%s/romfs/Object", root, nm); mkdirp(p);
        snprintf(p, sizeof p, "%s/mods/%s/romfs/Object/shared.txt", root, nm); writef(p, big);
        snprintf(p, sizeof p, "%s/mods/%s/romfs/only.txt", root, nm); writef(p, big);
        snprintf(p, sizeof p, "%s/mods/manifests/%s.txt", root, nm); writef(p, "enabled=1\n");
        snprintf(p, sizeof p, "%s/mods/manifests/%s.files", root, nm); writef(p, "Object/shared.txt\nonly.txt\n");
      }
      assert(mods_audit_mod(root, "confa", note, sizeof note) == MODS_AUDIT_WARN);
      assert(strstr(note, "conflicts with confb")); }
    // no folder -> broken
    assert(mods_audit_mod(root, "absent", note, sizeof note) == MODS_AUDIT_BROKEN);
    printf("fixtures: ok\n");
}

int main(int argc, char **argv) {
    if (argc == 2) {
        const char *root = argv[1];
        char dir[1200];
        snprintf(dir, sizeof dir, "%s/mods/manifests", root);
        DIR *d = opendir(dir);
        if (!d) { fprintf(stderr, "no manifests dir\n"); return 1; }
        struct dirent *e;
        while ((e = readdir(d))) {
            const char *n = e->d_name;
            size_t l = strlen(n);
            if (l < 5 || strcmp(n + l - 4, ".txt")) continue;
            char name[160];
            size_t k = l - 4; if (k >= sizeof name) k = sizeof name - 1;
            memcpy(name, n, k); name[k] = 0;
            char note[192];
            int v = mods_audit_mod(root, name, note, sizeof note);
            printf("%s -> %s: %s\n", name, v == MODS_AUDIT_OK ? "OK" : v == MODS_AUDIT_WARN ? "WARN" : "BROKEN",
                   note[0] ? note : "(clean)");
        }
        closedir(d);
        return 0;
    }
    fixture_audit();
    return 0;
}
