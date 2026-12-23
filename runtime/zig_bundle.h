// The shipped zig compiler archive (zig.7z, tools/zig_slim.sh): extracted once into the data folder's cache, then
// used from there. The release does not carry the compiler unpacked (zig.exe is ~190 MB; LZMA2 makes it ~35 MB).
#pragma once
#include <stdbool.h>
#include <stddef.h>

// Extract archive into <data_root>/cache/zig-tools when it is not there (or the archive changed, by size + mtime),
// and write the compiler's path into exe_out. False on any failure (nothing half-extracted is left behind).
bool zig_bundle_ensure(const char *archive, const char *data_root, char *exe_out, size_t n);
