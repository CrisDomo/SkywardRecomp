// Safe extraction for the archives a mod browser meets besides zip: 7z and rar. Same rules as runtime/zip_safe.h:
// a downloaded archive is untrusted, every entry stays inside the staging folder, and a refusal removes that folder
// whole so a failed install leaves nothing half-extracted.
#pragma once
#include <stdbool.h>
#include <stddef.h>

#include "../zip_safe.h"  // ZipSafeLimits

#ifdef __cplusplus
extern "C" {
#endif

// The reason mods_unpack gives for an archive that is whole but that libarchive can't unpack (RAR5 with a dictionary over
// 64 MB): another program can, and the launcher installs the folder it makes.
#define ARCH_NEEDS_UNPACKER "unpack this rar yourself, then choose its folder"
// Unpack path (zip, 7z or rar, sniffed from its first bytes) into staging_dir. On success staging holds the tree; on
// failure err is a short plain reason and staging is removed.
bool mods_unpack(const char *path, const char *staging_dir, const ZipSafeLimits *limits, char *err, size_t err_size);

// 7z/rar only, through libarchive. mods_unpack picks it by magic; call it directly only in tests.
bool arch_safe_extract(const char *path, const char *staging_dir, const ZipSafeLimits *limits, char *err,
                       size_t err_size);

// Concatenate files in order into dst. A multi-part rar is one archive split across files, and libarchive does not
// follow the volumes itself: joined into one file, the rar reader reads the whole set.
bool arch_join_files(const char *dst, const char *const *srcs, int n, char *err, size_t err_size);

#ifdef __cplusplus
}
#endif
