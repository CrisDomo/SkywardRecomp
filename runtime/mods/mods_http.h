// HTTPS-only downloader for the launcher's mod browser. No file is executed: the caller decides what to do with the
// bytes. Every refusal is a plain message fit for the UI, never an OS/library error string.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Bytes as they arrive. Return false to stop (the caller reports "download was cancelled").
typedef bool (*ModsHttpSink)(const void *bytes, size_t len, uint64_t total, void *user);
// Called with the bytes so far, on the calling thread. Return false to cancel.
typedef bool (*ModsHttpProgress)(uint64_t done, uint64_t total, void *user);

typedef struct {
    uint64_t max_bytes;     // refuse a response larger than this (before and while reading)
    uint32_t timeout_ms;    // connection and per-read timeout (never a limit on the whole transfer)
    ModsHttpProgress progress;
    void *user;
    uint64_t expect_size;   // the file's size when the host told it beforehand (0: unknown): anything else is refused
    const char *md5;        // the file's MD5 in hex when the host told it (NULL: unknown): checked before it is used
    bool keep_partial;      // a stopped or failed download keeps what arrived beside the file; the next call continues it
} ModsHttpOpts;

void mods_http_defaults(ModsHttpOpts *opts);

// GET url, hand the body to sink. HTTPS only; redirects are followed (at most 5, each still HTTPS).
bool mods_http_get(const char *url, const ModsHttpOpts *opts, ModsHttpSink sink, void *user, char *err, size_t err_size);

// GET url into a file. It arrives in slices over a few connections; a slice whose connection drops or goes quiet is
// continued from the byte it stopped at. On failure no file is left at path. err is always a short, plain reason.
// (builder/crates/runtime/src/http.rs. The C version, for the targets that don't link the Rust library yet, starts a
// broken download over and ignores expect_size, md5 and keep_partial: callers still check the size.)
bool mods_http_download(const char *url, const char *path, const ModsHttpOpts *opts, char *err, size_t err_size);

// Deletes what a stopped download of path kept (keep_partial).
void mods_http_forget(const char *path);

#ifdef __cplusplus
}
#endif
