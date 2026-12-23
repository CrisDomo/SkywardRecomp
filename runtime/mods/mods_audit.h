// Static health audit for an installed mod (runtime/mods/mods_audit.c): structural checks that catch a broken
// mod without running the game, curator checks (conflict with another enabled mod, files changed since the
// last audit) and the deep verdict sidecar written by `skytools mods-audit` (entry-level/TEX0 evidence). Pure C, no dependencies beyond stdio/dirent,
// so tools/test_mods_audit.c builds it on its own.
#pragma once
#include <stdbool.h>
#include <stddef.h>

enum { MODS_AUDIT_OK = 0, MODS_AUDIT_WARN = 1, MODS_AUDIT_BROKEN = 2 };
enum { MODS_AUDIT_ISSUE_NONE = 0, MODS_AUDIT_ISSUE_MISSING_TEXTURE = 1 };
// A short line for the label / tooltip; when OK: empty, or that the model repair (linkle_repair.c) fixed the mod.
// name: the install key (e.g. "613003-pipit"). root: the data folder.
int mods_audit_mod(const char *root, const char *name, char *note, size_t note_n);
