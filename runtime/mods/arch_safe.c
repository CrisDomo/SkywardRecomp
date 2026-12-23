// 7z / rar safe extraction (runtime/mods/arch_safe.h), the counterpart of runtime/zip_safe.c for the formats zlib
// cannot read. libarchive (BSD-2-Clause, credited in THIRD_PARTY_NOTICES.md) streams the entries; this file still
// owns the rules: nothing written outside the staging folder, no links or special files, and hard caps.
#include "arch_safe.h"

#include "platform.h"  // plat_remove_tree for the cleanup on a refusal

#include <archive.h>
#include <archive_entry.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>

enum { PATH_LEN = 1024, IO_CHUNK = 65536 };

// Same name rules as zip_safe.c: refuse anything that could write outside the staging folder, and Windows device
// names that would resolve to a device wherever they sit.
static bool name_safe(const char *name) {
    if (name[0] == '/' || name[0] == '\\') return false;
    for (const char *c = name; *c; c++)
        if (*c == ':') return false;
    const char *comp = name;
    for (const char *c = name;; c++) {
        if (*c && *c != '/' && *c != '\\') continue;
        if (c - comp == 2 && comp[0] == '.' && comp[1] == '.') return false;
        if (!*c) break;
        comp = c + 1;
    }
    return true;
}

static bool device_name(const char *name) {
    static const char *const reserved[] = {"con",  "prn",  "aux",  "nul",  "com1", "com2", "com3", "com4",
                                           "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3",
                                           "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9"};
    for (const char *comp = name; *comp;) {
        const char *end = comp;
        while (*end && *end != '/' && *end != '\\') end++;
        size_t base = 0;
        while (base < (size_t)(end - comp) && comp[base] != '.') base++;
        for (size_t i = 0; i < sizeof reserved / sizeof *reserved; i++) {
            if (strlen(reserved[i]) != base) continue;
            bool same = true;
            for (size_t j = 0; j < base; j++) {
                char a = comp[j];
                if (a >= 'A' && a <= 'Z') a += 32;
                if (a != reserved[i][j]) same = false;
            }
            if (same) return true;
        }
        comp = *end ? end + 1 : end;
    }
    return false;
}

static int mkdirs(const char *path) {
    char p[PATH_LEN];
    snprintf(p, sizeof p, "%s", path);
    for (char *c = p + 1; *c; c++) {
        if (*c != '/' && *c != '\\') continue;
        if (c > p && (c[-1] == ':' || c[-1] == '/' || c[-1] == '\\')) continue;
        char was = *c;
        *c = 0;
        int bad = mkdir(p, 0755) && errno != EEXIST;
        *c = was;
        if (bad) return -1;
    }
    size_t n = strlen(p);
    while (n > 1 && (p[n - 1] == '/' || p[n - 1] == '\\')) p[--n] = 0;
    return mkdir(p, 0755) && errno != EEXIST ? -1 : 0;
}

static void seterr(char *err, size_t err_size, const char *why) {
    if (err && err_size) snprintf(err, err_size, "%s", why);
}

bool arch_safe_extract(const char *path, const char *staging_dir, const ZipSafeLimits *limits, char *err,
                       size_t err_size) {
    const char *why = NULL;
    struct archive *a = NULL;
    if (err && err_size) err[0] = 0;
    ZipSafeLimits defaults;
    if (!limits) {
        zip_safe_default_limits(&defaults);
        limits = &defaults;
    }
    if (!staging_dir || !*staging_dir || strlen(staging_dir) >= PATH_LEN - 2) {
        seterr(err, err_size, "couldn't create the staging folder");
        return false;  // (nothing to clean: the folder was never usable)
    }
    if (!path || !*path) {
        seterr(err, err_size, "the downloaded file couldn't be read");
        return false;
    }
    a = archive_read_new();
    if (!a) {
        seterr(err, err_size, "the archive couldn't be unpacked");
        return false;
    }
    archive_read_support_filter_all(a);
    archive_read_support_format_7zip(a);
    archive_read_support_format_rar(a);
    archive_read_support_format_rar5(a);
    if (archive_read_open_filename(a, path, IO_CHUNK) != ARCHIVE_OK) {
        why = "the downloaded file isn't a 7z or rar archive";
        goto fail;
    }

    uint64_t expanded = 0;
    uint32_t files = 0;
    const size_t slen = strlen(staging_dir);
    struct archive_entry *e;
    for (;;) {
        int r = archive_read_next_header(a, &e);
        if (r == ARCHIVE_EOF) break;
        if (r < ARCHIVE_OK) {
            why = r == ARCHIVE_FATAL ? "the archive couldn't be read" : "the archive is damaged";
            goto fail;
        }
        const char *name = archive_entry_pathname(e);
        if (!name || !*name) {
            why = "the archive has an entry without a name";
            goto fail;
        }
        if (++files > limits->max_files) {
            why = "the archive has too many files";
            goto fail;
        }
        if (!name_safe(name)) {
            why = "an entry name in the archive escapes the staging folder";
            goto fail;
        }
        if (device_name(name)) {
            why = "an entry name in the archive isn't allowed";
            goto fail;
        }
        unsigned type = archive_entry_filetype(e);
        if (type == AE_IFLNK || archive_entry_symlink(e)) {
            why = "the archive contains a link";
            goto fail;
        }
        if (type == AE_IFREG && archive_entry_hardlink(e)) {
            why = "the archive contains a link";
            goto fail;
        }
        if (type != AE_IFREG && type != AE_IFDIR) {
            why = "the archive contains a special file";
            goto fail;
        }
        if (slen + 1 + strlen(name) + 1 > PATH_LEN) {
            why = "a file name in the archive is too long";
            goto fail;
        }
        char out[PATH_LEN];
        snprintf(out, sizeof out, "%s/%s", staging_dir, name);
        for (char *c = out + slen + 1; *c; c++)  // fold the backslashes Windows tools put in names
            if (*c == '\\') *c = '/';

        if (type == AE_IFDIR) {
            if (mkdirs(out)) {
                why = "the extracted files couldn't be written";
                goto fail;
            }
            continue;
        }
        char dir[PATH_LEN];
        snprintf(dir, sizeof dir, "%s", out);
        char *slash = strrchr(dir, '/');
        if (slash) {
            *slash = 0;
            if (mkdirs(dir)) {
                why = "the extracted files couldn't be written";
                goto fail;
            }
        }
        FILE *f = fopen(out, "wb");
        if (!f) {
            why = "the extracted files couldn't be written";
            goto fail;
        }
        char buf[IO_CHUNK];
        bool bad = false;
        uint64_t written = 0;
        int64_t want = archive_entry_size(e);  // (>= 0 when the header states it: a lone rar volume would end early)
        for (;;) {
            la_ssize_t got = archive_read_data(a, buf, sizeof buf);
            if (got == 0) break;
            if (got < 0) {
                why = "the archive is damaged";
                bad = true;
                break;
            }
            if ((uint64_t)got > limits->max_bytes - expanded) {
                why = "the archive expands to more data than allowed";
                bad = true;
                break;
            }
            expanded += (uint64_t)got;
            written += (uint64_t)got;
            if (fwrite(buf, 1, (size_t)got, f) != (size_t)got) {
                why = "the extracted files couldn't be written";
                bad = true;
                break;
            }
        }
        if (!bad && want >= 0 && written != (uint64_t)want) {
            why = "the archive is damaged";  // shorter than its own header says: a multi-part set with a part missing
            bad = true;
        }
        if (fclose(f) && !bad) {
            why = "the extracted files couldn't be written";
            bad = true;
        }
        if (bad) goto fail;
    }
    archive_read_free(a);
    return true;

fail:
    {
        const char *lib = a ? archive_error_string(a) : NULL;
        if (lib && strstr(lib, "dictionary size")) why = ARCH_NEEDS_UNPACKER;
    }
    if (a) archive_read_free(a);
    plat_remove_tree(staging_dir);  // a refusal leaves nothing half-extracted
    seterr(err, err_size, why ? why : "the archive couldn't be unpacked");
    return false;
}

bool arch_join_files(const char *dst, const char *const *srcs, int n, char *err, size_t err_size) {
    if (err && err_size) err[0] = 0;
    FILE *out = fopen(dst, "wb");
    if (!out) {
        seterr(err, err_size, "the mod files couldn't be written");
        return false;
    }
    bool ok = true;
    char buf[IO_CHUNK];
    for (int i = 0; ok && i < n; i++) {
        FILE *in = fopen(srcs[i], "rb");
        if (!in) {
            seterr(err, err_size, "the mod files couldn't be read");
            ok = false;
            break;
        }
        size_t got;
        while (ok && (got = fread(buf, 1, sizeof buf, in)) > 0)
            if (fwrite(buf, 1, got, out) != got) {
                seterr(err, err_size, "the mod files couldn't be written");
                ok = false;
            }
        fclose(in);
    }
    if (fclose(out) && ok) {
        seterr(err, err_size, "the mod files couldn't be written");
        ok = false;
    }
    if (!ok) remove(dst);
    return ok;
}

// Sniff the archive's first bytes and send it down the matching extractor.
bool mods_unpack(const char *path, const char *staging_dir, const ZipSafeLimits *limits, char *err, size_t err_size) {
    unsigned char m[8] = {0};
    FILE *f = path ? fopen(path, "rb") : NULL;
    size_t n = f ? fread(m, 1, sizeof m, f) : 0;
    if (f) fclose(f);
    if (!n) {
        if (staging_dir && *staging_dir) plat_remove_tree(staging_dir);
        seterr(err, err_size, "the downloaded file couldn't be read");
        return false;
    }
    static const unsigned char sevenz[6] = {0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c};
    if (n >= 6 && !memcmp(m, sevenz, 6)) return arch_safe_extract(path, staging_dir, limits, err, err_size);
    static const unsigned char rar[7] = {0x52, 0x61, 0x72, 0x21, 0x1a, 0x07, 0x00};
    static const unsigned char rar5[8] = {0x52, 0x61, 0x72, 0x21, 0x1a, 0x07, 0x01, 0x00};
    if ((n >= 7 && !memcmp(m, rar, 7)) || (n >= 8 && !memcmp(m, rar5, 8)))
        return arch_safe_extract(path, staging_dir, limits, err, err_size);
    return zip_safe_extract(path, staging_dir, limits, err, err_size);
}
