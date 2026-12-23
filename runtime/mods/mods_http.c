// (Targets built with RUST_RT=1 use builder/crates/runtime/src/http.rs instead of this file: Makefile.)
// HTTPS transport for the mod browser: WinHTTP on Windows, CFNetwork on macOS, libcurl on Linux.
// Kept dependency-light on purpose: these are the platforms' own HTTP stacks except Linux, where libcurl is the
// small, maintained option named in SKY-45. Everything else in the mod browser is plain C.
#include "mods_http.h"

#ifdef __ANDROID__
#include <stdio.h>
#include <string.h>

void mods_http_defaults(ModsHttpOpts *opts) {
    if (!opts) return;
    opts->max_bytes = 64ull << 20;
    opts->timeout_ms = 30000;
    opts->progress = NULL;
    opts->user = NULL;
    opts->expect_size = 0;
    opts->md5 = NULL;
    opts->keep_partial = false;
}
void mods_http_forget(const char *path) { (void)path; }  // (nothing is kept here)
bool mods_http_get(const char *url, const ModsHttpOpts *opts, ModsHttpSink sink, void *user, char *err, size_t err_size) {
    (void)url; (void)opts; (void)sink; (void)user;
    if (err && err_size) snprintf(err, err_size, "Online downloads are unavailable in this Android build.");
    return false;
}
bool mods_http_download(const char *url, const char *path, const ModsHttpOpts *opts, char *err, size_t err_size) {
    (void)url; (void)path; (void)opts;
    if (err && err_size) snprintf(err, err_size, "Online downloads are unavailable in this Android build.");
    return false;
}
#else

#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
#include <winhttp.h>
#elif defined(__APPLE__)
#include <CoreFoundation/CoreFoundation.h>
#include <CFNetwork/CFNetwork.h>
#else
#include <curl/curl.h>
#endif

enum { CHUNK = 65536, MAX_REDIRECTS = 5 };

// What the server answered about a range request (the platform GETs fill it in): `total` is the whole file's size
// from Content-Range, `ranged` says the request was honoured (206). NULL when the caller doesn't care.
typedef struct {
    uint64_t total;
    bool ranged;
} HttpInfo;

void mods_http_defaults(ModsHttpOpts *opts) {
    if (!opts) return;
    opts->max_bytes = 64ull << 20;  // a mod zip; larger downloads are refused before they start
    opts->timeout_ms = 30000;
    opts->progress = NULL;
    opts->user = NULL;
    opts->expect_size = 0;
    opts->md5 = NULL;
    opts->keep_partial = false;
}
void mods_http_forget(const char *path) { (void)path; }  // (nothing is kept here)

static bool https_url(const char *url) {
    return url && !strncmp(url, "https://", 8) && url[8];
}

#ifdef _WIN32

static char *to_utf8(const wchar_t *w) {
    int n = WideCharToMultiByte(CP_UTF8, 0, w, -1, NULL, 0, NULL, NULL);
    if (n <= 0) return NULL;
    char *s = (char *)malloc((size_t)n);
    if (s && WideCharToMultiByte(CP_UTF8, 0, w, -1, s, n, NULL, NULL) != n) { free(s); return NULL; }
    return s;
}
static wchar_t *to_wide(const char *s) {
    int n = MultiByteToWideChar(CP_UTF8, 0, s, -1, NULL, 0);
    if (n <= 0) return NULL;
    wchar_t *w = (wchar_t *)malloc((size_t)n * sizeof *w);
    if (w && MultiByteToWideChar(CP_UTF8, 0, s, -1, w, n) != n) { free(w); return NULL; }
    return w;
}

// WinHTTP's synchronous API: one session per call, no global state, safe from the browser's worker thread.
// `range` ("bytes=a-b") is sent when not NULL; the caller then requires 206 and reads the sizes from HttpInfo.
static bool winhttp_get(const char *url, const ModsHttpOpts *opts, ModsHttpSink sink, void *user, char *err,
                        size_t err_size, int redirects, const char *range, HttpInfo *info) {
    if (redirects > MAX_REDIRECTS) { snprintf(err, err_size, "too many redirects"); return false; }
    wchar_t *wurl = to_wide(url);
    if (!wurl) { snprintf(err, err_size, "the download couldn't start"); return false; }
    URL_COMPONENTSW uc;
    memset(&uc, 0, sizeof uc);
    uc.dwStructSize = sizeof uc;
    uc.dwSchemeLength = uc.dwHostNameLength = uc.dwUrlPathLength = uc.dwExtraInfoLength = (DWORD)-1;
    wchar_t scheme[16], host[256], path[4096], extra[4096];
    uc.lpszScheme = scheme, uc.dwSchemeLength = 16;
    uc.lpszHostName = host, uc.dwHostNameLength = 256;
    uc.lpszUrlPath = path, uc.dwUrlPathLength = 4096;
    uc.lpszExtraInfo = extra, uc.dwExtraInfoLength = 4096;
    BOOL cracked = WinHttpCrackUrl(wurl, 0, 0, &uc);
    free(wurl);
    if (!cracked || uc.nScheme != INTERNET_SCHEME_HTTPS) {
        snprintf(err, err_size, "only HTTPS downloads are allowed");
        return false;
    }
    HINTERNET session = WinHttpOpen(L"SkywardRecomp/1 (mod browser)", WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                                    WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS, 0);
    if (!session) { snprintf(err, err_size, "the download couldn't start"); return false; }
    WinHttpSetTimeouts(session, (int)opts->timeout_ms, (int)opts->timeout_ms, (int)opts->timeout_ms,
                       (int)opts->timeout_ms);
    HINTERNET conn = WinHttpConnect(session, host, uc.nPort, 0);
    HINTERNET req = NULL;
    if (conn) {
        wchar_t full[8192];
        swprintf(full, 8192, L"%ls%ls", path, extra);
        req = WinHttpOpenRequest(conn, L"GET", full, NULL, WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES,
                                 WINHTTP_FLAG_SECURE);
    }
    if (!req) {
        snprintf(err, err_size, "the download couldn't start");
        if (conn) WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);
        return false;
    }
    if (range) {
        char h[96];
        snprintf(h, sizeof h, "Range: %s", range);
        wchar_t *wh = to_wide(h);
        if (wh) {
            WinHttpAddRequestHeaders(req, wh, (DWORD)-1, WINHTTP_ADDREQ_FLAG_ADD);
            free(wh);
        }
    }
    if (!WinHttpSendRequest(req, WINHTTP_NO_ADDITIONAL_HEADERS, 0, WINHTTP_NO_REQUEST_DATA, 0, 0, 0) ||
        !WinHttpReceiveResponse(req, NULL)) {
        snprintf(err, err_size, "the download couldn't connect (Windows error %lu)", GetLastError());
        WinHttpCloseHandle(req), WinHttpCloseHandle(conn), WinHttpCloseHandle(session);
        return false;
    }
    DWORD status = 0, slen = sizeof status;
    WinHttpQueryHeaders(req, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, NULL, &status, &slen,
                        WINHTTP_NO_HEADER_INDEX);
    if (status >= 300 && status < 400) {
        wchar_t wloc[4096] = {0};
        DWORD n = sizeof wloc;
        bool redirected = WinHttpQueryHeaders(req, WINHTTP_QUERY_LOCATION, NULL, wloc, &n, WINHTTP_NO_HEADER_INDEX);
        WinHttpCloseHandle(req), WinHttpCloseHandle(conn), WinHttpCloseHandle(session);
        char *loc = redirected ? to_utf8(wloc) : NULL;
        if (!loc || !https_url(loc)) {
            free(loc);
            snprintf(err, err_size, "the download redirected somewhere unsafe");
            return false;
        }
        bool again = winhttp_get(loc, opts, sink, user, err, err_size, redirects + 1, range, info);
        free(loc);
        return again;
    }
    if ((range && status != 206) || (!range && status != 200)) {  // a refused range must not stream the whole file
        snprintf(err, err_size, "the download wasn't available");
        WinHttpCloseHandle(req), WinHttpCloseHandle(conn), WinHttpCloseHandle(session);
        return false;
    }
    uint64_t total = 0;
    if (range) {  // Content-Range: "bytes 0-0/<size of the whole file>"
        wchar_t wcr[128] = {0};
        DWORD n = sizeof wcr;
        if (WinHttpQueryHeaders(req, WINHTTP_QUERY_CUSTOM, L"Content-Range", wcr, &n, WINHTTP_NO_HEADER_INDEX)) {
            char cr[128] = {0};
            WideCharToMultiByte(CP_UTF8, 0, wcr, -1, cr, sizeof cr, NULL, NULL);
            const char *slash = strrchr(cr, '/');
            if (slash) total = strtoull(slash + 1, NULL, 10);
        }
        if (info) info->ranged = true, info->total = total;
    } else {
        DWORD v = 0, vn = sizeof v;
        if (WinHttpQueryHeaders(req, WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER, NULL, &v, &vn,
                                WINHTTP_NO_HEADER_INDEX) && v)
            total = v;
        if (info) info->ranged = false, info->total = total;
    }
    if (total > opts->max_bytes) {
        snprintf(err, err_size, "the download is too large");
        WinHttpCloseHandle(req), WinHttpCloseHandle(conn), WinHttpCloseHandle(session);
        return false;
    }
    bool ok = true, cancelled = false;
    uint64_t done = 0;
    char buf[CHUNK];
    for (;;) {
        DWORD got = 0;
        if (!WinHttpReadData(req, buf, sizeof buf, &got)) { snprintf(err, err_size, "the download was interrupted"); ok = false; break; }
        if (!got) break;
        if (done + got > opts->max_bytes) { snprintf(err, err_size, "the download is too large"); ok = false; break; }
        if (opts->progress && !opts->progress(done + got, total, opts->user)) { cancelled = true; ok = false; break; }
        if (!sink(buf, got, total, user)) { snprintf(err, err_size, "the download couldn't be saved"); ok = false; break; }
        done += got;
    }
    if (cancelled) snprintf(err, err_size, "download was cancelled");
    WinHttpCloseHandle(req), WinHttpCloseHandle(conn), WinHttpCloseHandle(session);
    return ok;
}

#elif defined(__APPLE__)

// CFNetwork's C API needs no Objective-C; it is one more framework in the link line (-framework CFNetwork).
// `range` ("bytes=a-b") is sent when not NULL; the caller then requires 206 and reads the sizes from HttpInfo.
static bool apple_get(const char *url, const ModsHttpOpts *opts, ModsHttpSink sink, void *user, char *err,
                      size_t err_size, int redirects, const char *range, HttpInfo *info) {
    if (redirects > MAX_REDIRECTS) { snprintf(err, err_size, "too many redirects"); return false; }
    CFStringRef s = CFStringCreateWithCString(NULL, url, kCFStringEncodingUTF8);
    CFURLRef u = CFURLCreateWithString(NULL, s, NULL);
    CFRelease(s);
    if (!u) { snprintf(err, err_size, "only HTTPS downloads are allowed"); return false; }
    CFHTTPMessageRef msg = CFHTTPMessageCreateRequest(NULL, CFSTR("GET"), u, kCFHTTPVersion1_1);
    CFStringRef agent = CFStringCreateWithCString(NULL, "SkywardRecomp/1 (mod browser)", kCFStringEncodingUTF8);
    CFHTTPMessageSetHeaderFieldValue(msg, CFSTR("User-Agent"), agent);
    CFRelease(agent);
    if (range) {
        CFStringRef r = CFStringCreateWithCString(NULL, range, kCFStringEncodingUTF8);
        CFHTTPMessageSetHeaderFieldValue(msg, CFSTR("Range"), r);
        CFRelease(r);
    }
    CFReadStreamRef stream = CFReadStreamCreateForHTTPRequest(NULL, msg);
    CFRelease(msg), CFRelease(u);
    if (!stream) { snprintf(err, err_size, "the download couldn't start"); return false; }
    CFBooleanRef yes = kCFBooleanTrue;
    CFReadStreamSetProperty(stream, kCFStreamPropertyHTTPShouldAutoredirect, yes);
    // kCFStreamPropertyReadTimeout lives in CFSocketStream.h, which the public CFNetwork umbrella does not export; the
    // stream compares property keys by string value, so its literal name reaches the same handler.
    CFNumberRef ms = CFNumberCreate(NULL, kCFNumberSInt32Type, &opts->timeout_ms);
    CFReadStreamSetProperty(stream, CFSTR("kCFStreamPropertyReadTimeout"), ms);
    CFRelease(ms);
    if (!CFReadStreamOpen(stream)) {
        CFErrorRef ste = CFReadStreamCopyError(stream);
        snprintf(err, err_size, "the download couldn't connect (CFNetwork error %ld)", ste ? (long)CFErrorGetCode(ste) : 0L);
        if (ste) CFRelease(ste);
        CFRelease(stream);
        return false;
    }
    CFHTTPMessageRef response = (CFHTTPMessageRef)CFReadStreamCopyProperty(stream, kCFStreamPropertyHTTPResponseHeader);
    CFIndex status = response ? CFHTTPMessageGetResponseStatusCode(response) : 0;
    if (status == 0) {
        CFErrorRef ste = CFReadStreamCopyError(stream);
        snprintf(err, err_size, "the download couldn't connect (CFNetwork error %ld)", ste ? (long)CFErrorGetCode(ste) : 0L);
        if (ste) CFRelease(ste);
        if (response) CFRelease(response);
        CFRelease(stream);
        return false;
    }
    if (response) CFRelease(response);
    if ((range && status != 206) || (!range && status != 200)) {  // a refused range must not stream the whole file
        snprintf(err, err_size, "the download wasn't available");
        CFRelease(stream);
        return false;
    }
    uint64_t total = 0, done = 0;
    if (range && info) {
        CFHTTPMessageRef again = (CFHTTPMessageRef)CFReadStreamCopyProperty(stream, kCFStreamPropertyHTTPResponseHeader);
        CFStringRef cr = again ? CFHTTPMessageCopyHeaderFieldValue(again, CFSTR("Content-Range")) : NULL;
        if (cr) {
            char buf[128] = {0};
            CFStringGetCString(cr, buf, sizeof buf, kCFStringEncodingUTF8);
            const char *slash = strrchr(buf, '/');
            if (slash) total = strtoull(slash + 1, NULL, 10);
            CFRelease(cr);
        }
        if (again) CFRelease(again);
        info->ranged = true, info->total = total;
    } else if (info) {
        info->ranged = false, info->total = 0;
    }
    bool ok = true, cancelled = false;
    UInt8 buf[CHUNK];
    while (ok) {
        CFIndex got = CFReadStreamRead(stream, buf, sizeof buf);
        if (got < 0) { snprintf(err, err_size, "the download was interrupted"); ok = false; break; }
        if (!got) break;
        if (done + (uint64_t)got > opts->max_bytes) { snprintf(err, err_size, "the download is too large"); ok = false; break; }
        if (opts->progress && !opts->progress(done + (uint64_t)got, total, opts->user)) { cancelled = true; ok = false; break; }
        if (!sink(buf, (size_t)got, total, user)) { snprintf(err, err_size, "the download couldn't be saved"); ok = false; break; }
        done += (uint64_t)got;
    }
    if (cancelled) snprintf(err, err_size, "download was cancelled");
    CFRelease(stream);
    return ok;
}

#else

typedef struct {
    ModsHttpSink sink;
    void *user;
    const ModsHttpOpts *opts;
    const char *range;
    HttpInfo *info;
    CURL *c;
    uint64_t done;
    bool ok;
    char err[160];
    char content_range[128];
} CurlCtx;

static size_t curl_write(char *p, size_t n, size_t m, void *ud) {
    CurlCtx *x = (CurlCtx *)ud;
    size_t len = n * m;
    curl_off_t size = 0;
    curl_easy_getinfo(x->c, CURLINFO_CONTENT_LENGTH_DOWNLOAD_T, &size);
    uint64_t total = size > 0 ? (uint64_t)size : 0;
    if (total > x->opts->max_bytes || x->done + len > x->opts->max_bytes) {
        x->ok = false, snprintf(x->err, sizeof x->err, "the download is too large");
        return 0;
    }
    if (x->opts->progress && !x->opts->progress(x->done + len, total, x->opts->user)) {
        x->ok = false, snprintf(x->err, sizeof x->err, "download was cancelled");
        return 0;
    }
    if (!x->sink(p, len, 0, x->user)) {
        x->ok = false, snprintf(x->err, sizeof x->err, "the download couldn't be saved");
        return 0;
    }
    x->done += len;
    return len;
}

static size_t curl_header(char *p, size_t n, size_t m, void *ud) {
    CurlCtx *x = (CurlCtx *)ud;
    size_t len = n * m;
    if (!strncasecmp(p, "Content-Range:", 14)) {
        size_t k = len;
        while (k && (p[k - 1] == '\r' || p[k - 1] == '\n')) k--;
        if (k > sizeof x->content_range - 1) k = sizeof x->content_range - 1;
        memcpy(x->content_range, p, k), x->content_range[k] = 0;
    }
    return len;
}

static bool linux_get(const char *url, const ModsHttpOpts *opts, ModsHttpSink sink, void *user, char *err,
                      size_t err_size, const char *range, HttpInfo *info) {
    CURL *c = curl_easy_init();
    if (!c) { snprintf(err, err_size, "the download couldn't start"); return false; }
    CurlCtx ctx = {sink, user, opts, range, info, c, 0, true, {0}, {0}};
    curl_easy_setopt(c, CURLOPT_URL, url);
    curl_easy_setopt(c, CURLOPT_FOLLOWLOCATION, 1L);
    curl_easy_setopt(c, CURLOPT_MAXREDIRS, (long)MAX_REDIRECTS);
#if LIBCURL_VERSION_NUM >= 0x071503
    curl_easy_setopt(c, CURLOPT_REDIR_PROTOCOLS, CURLPROTO_HTTPS);
    curl_easy_setopt(c, CURLOPT_PROTOCOLS, CURLPROTO_HTTPS);
#endif
    curl_easy_setopt(c, CURLOPT_USERAGENT, "SkywardRecomp/1 (mod browser)");
    // the limits are on connecting and on silence, never on the whole transfer (a big file takes as long as it takes)
    curl_easy_setopt(c, CURLOPT_CONNECTTIMEOUT_MS, (long)opts->timeout_ms);
    curl_easy_setopt(c, CURLOPT_LOW_SPEED_LIMIT, 1L);
    curl_easy_setopt(c, CURLOPT_LOW_SPEED_TIME, (long)(opts->timeout_ms / 1000 ? opts->timeout_ms / 1000 : 1));
    curl_easy_setopt(c, CURLOPT_NOSIGNAL, 1L);
    curl_easy_setopt(c, CURLOPT_FAILONERROR, 1L);
    if (range) curl_easy_setopt(c, CURLOPT_RANGE, range);
    curl_easy_setopt(c, CURLOPT_WRITEFUNCTION, curl_write);
    curl_easy_setopt(c, CURLOPT_WRITEDATA, &ctx);
    curl_easy_setopt(c, CURLOPT_HEADERFUNCTION, curl_header);
    curl_easy_setopt(c, CURLOPT_HEADERDATA, &ctx);
    char ebuf[CURL_ERROR_SIZE] = {0};
    curl_easy_setopt(c, CURLOPT_ERRORBUFFER, ebuf);
    CURLcode rc = curl_easy_perform(c);
    long status = 0;
    curl_easy_getinfo(c, CURLINFO_RESPONSE_CODE, &status);
    curl_easy_cleanup(c);
    if (range && status != 206) {  // a refused range must not stream the whole file
        snprintf(err, err_size, "the download wasn't available");
        return false;
    }
    if (info) {
        info->ranged = status == 206;
        info->total = 0;
        const char *slash = strrchr(ctx.content_range, '/');
        if (slash) info->total = strtoull(slash + 1, NULL, 10);
    }
    if (!ctx.ok) { snprintf(err, err_size, "%s", ctx.err); return false; }
    if (rc == CURLE_ABORTED_BY_CALLBACK) { snprintf(err, err_size, "download was cancelled"); return false; }
    if (rc != CURLE_OK) {
        if (status == 403) snprintf(err, err_size, "the download wasn't available (HTTP 403)");
        else snprintf(err, err_size, "the download couldn't connect (%s)", ebuf[0] ? ebuf : curl_easy_strerror(rc));
        return false;
    }
    return true;
}

#endif

// One GET through the platform stack, with an optional Range header.
static bool platform_get(const char *url, const ModsHttpOpts *opts, ModsHttpSink sink, void *user, char *err,
                         size_t err_size, const char *range, HttpInfo *info) {
#ifdef _WIN32
    return winhttp_get(url, opts, sink, user, err, err_size, 0, range, info);
#elif defined(__APPLE__)
    return apple_get(url, opts, sink, user, err, err_size, 0, range, info);
#else
    return linux_get(url, opts, sink, user, err, err_size, range, info);
#endif
}

bool mods_http_get(const char *url, const ModsHttpOpts *opts, ModsHttpSink sink, void *user, char *err,
                   size_t err_size) {
    if (err && err_size) err[0] = 0;
    if (!https_url(url)) {
        if (err && err_size) snprintf(err, err_size, "only HTTPS downloads are allowed");
        return false;
    }
    ModsHttpOpts defaults;
    if (!opts) { mods_http_defaults(&defaults); opts = &defaults; }
    if (!sink) {
        if (err && err_size) snprintf(err, err_size, "the download couldn't be saved");
        return false;
    }
    char fallback[160];
    if (!err || !err_size) { err = fallback; err_size = sizeof fallback; }
    return platform_get(url, opts, sink, user, err, err_size, NULL, NULL);
}

struct FileCtx { FILE *f; };
static bool file_sink(const void *bytes, size_t len, uint64_t total, void *user) {
    (void)total;
    struct FileCtx *ctx = (struct FileCtx *)user;
    return fwrite(bytes, 1, len, ctx->f) == len;
}

// ------------------------------------------------------------------ segmented downloads
// The Free Download Manager trick: a CDN throttles each connection, not the address, so a big file split over
// several connections at once runs at the line's real speed. Only used when the server honours ranges (probed
// with a one-byte request) and the file is big enough to be worth it; everything else takes the single stream.

enum { SEG_THREADS = 6, SEG_MIN_BYTES = 8ull << 20 };

typedef struct {
    pthread_mutex_t lock;
    uint64_t done, total;
    const ModsHttpOpts *opts;
    bool cancel;
} SegShared;

typedef struct {
    char url[512], part[1100], range[64], err[160];
    uint64_t start, len, last;
    const ModsHttpOpts *opts;
    SegShared *sh;
    bool ok;
} Seg;

static bool seg_progress(uint64_t done, uint64_t total, void *user) {
    (void)total;
    Seg *s = (Seg *)user;
    SegShared *sh = s->sh;
    pthread_mutex_lock(&sh->lock);
    sh->done += done - s->last;  // the platform reports this thread's bytes cumulatively
    s->last = done;
    uint64_t all = sh->done;
    bool keep = !sh->cancel;
    pthread_mutex_unlock(&sh->lock);
    if (keep && sh->opts->progress) keep = sh->opts->progress(all, sh->total, sh->opts->user);
    return keep;
}

static bool discard_sink(const void *bytes, size_t len, uint64_t total, void *user) {
    (void)bytes; (void)len; (void)total; (void)user;
    return true;
}

static void *seg_thread(void *arg) {
    Seg *s = (Seg *)arg;
    FILE *f = fopen(s->part, "wb");
    if (!f) {
        snprintf(s->err, sizeof s->err, "the download couldn't be saved");
        s->ok = false;
    } else {
        struct FileCtx fc = {f};
        ModsHttpOpts o = *s->opts;
        o.progress = seg_progress, o.user = s;
        s->ok = platform_get(s->url, &o, file_sink, &fc, s->err, sizeof s->err, s->range, NULL);
        if (fclose(f) && s->ok) {
            snprintf(s->err, sizeof s->err, "the download couldn't be saved");
            s->ok = false;
        }
        if (!s->ok) remove(s->part);
    }
    if (!s->ok) {  // stop the sibling threads' work too: their slices belong to the same file
        pthread_mutex_lock(&s->sh->lock);
        s->sh->cancel = true;
        pthread_mutex_unlock(&s->sh->lock);
    }
    return NULL;
}

static bool single_stream(const char *url, const char *path, const ModsHttpOpts *opts, char *err, size_t err_size) {
    struct FileCtx ctx;
    ctx.f = fopen(path, "wb");
    if (!ctx.f) {
        if (err && err_size) snprintf(err, err_size, "the download couldn't be saved");
        return false;
    }
    bool ok = mods_http_get(url, opts, file_sink, &ctx, err, err_size);
    if (fclose(ctx.f) && ok) {
        if (err && err_size) snprintf(err, err_size, "the download couldn't be saved");
        ok = false;
    }
    if (!ok) remove(path);
    return ok;
}

bool mods_http_download(const char *url, const char *path, const ModsHttpOpts *opts, char *err, size_t err_size) {
    if (err && err_size) err[0] = 0;
    if (!path || !*path) {
        if (err && err_size) snprintf(err, err_size, "the download couldn't be saved");
        return false;
    }
    ModsHttpOpts defaults;
    if (!opts) { mods_http_defaults(&defaults); opts = &defaults; }

    // Ask for one byte: a 206 answer means slices are supported and carries the whole file's size. Only probe when
    // the caller allows a file big enough to split (thumbnails and other small downloads skip this extra request).
    HttpInfo info = {0, false};
    bool split = false;
    if (opts->max_bytes >= SEG_MIN_BYTES) {
        ModsHttpOpts probe = *opts;
        probe.progress = NULL;
        char perr[160] = {0};
        split = platform_get(url, &probe, discard_sink, NULL, perr, sizeof perr, "bytes=0-0", &info) && info.ranged &&
                info.total >= SEG_MIN_BYTES && info.total <= opts->max_bytes;
    }
    if (!split) return single_stream(url, path, opts, err, err_size);

    int n = info.total >= (32ull << 20) ? 6 : 4;  // the CDN throttles each connection: more slices, more speed
    SegShared sh = {PTHREAD_MUTEX_INITIALIZER, 0, info.total, opts, false};
    Seg segs[SEG_THREADS];
    pthread_t th[SEG_THREADS];
    uint64_t at = 0;
    for (int i = 0; i < n; i++) {
        Seg *s = &segs[i];
        memset(s, 0, sizeof *s);
        s->start = at;
        s->len = info.total / (uint64_t)n + (uint64_t)(i < (int)(info.total % (uint64_t)n) ? 1 : 0);
        at += s->len;
        snprintf(s->range, sizeof s->range, "bytes=%llu-%llu", (unsigned long long)s->start,
                 (unsigned long long)(s->start + s->len - 1));
        snprintf(s->part, sizeof s->part, "%s.part%d", path, i);
        snprintf(s->url, sizeof s->url, "%s", url);
        s->opts = opts, s->sh = &sh, s->ok = true;
        if (pthread_create(&th[i], NULL, seg_thread, s)) {
            s->ok = false;
            snprintf(s->err, sizeof s->err, "the download couldn't start");
            n = i + 1;  // join what did start, then fail below
            break;
        }
    }
    for (int i = 0; i < n; i++) pthread_join(th[i], NULL);

    bool ok = true;
    for (int i = 0; i < n && ok; i++)
        if (!segs[i].ok) {
            if (err && err_size) snprintf(err, err_size, "%s", segs[i].err[0] ? segs[i].err : "the download was interrupted");
            ok = false;
        }
    if (ok) {  // the slices, in order, are the file
        FILE *out = fopen(path, "wb");
        ok = out != NULL;
        uint64_t wrote = 0;
        for (int i = 0; ok && i < n; i++) {
            FILE *in = fopen(segs[i].part, "rb");
            ok = in != NULL;
            if (ok) {
                char buf[CHUNK];
                size_t got;
                while (ok && (got = fread(buf, 1, sizeof buf, in)) > 0) {
                    ok = fwrite(buf, 1, got, out) == got;
                    wrote += got;
                }
                fclose(in);
            }
            remove(segs[i].part);
        }
        if (out) fclose(out);
        if (!ok || wrote != info.total) {
            if (err && err_size) snprintf(err, err_size, "the download was interrupted");
            ok = false;
        }
    }
    if (!ok) {
        for (int i = 0; i < n; i++) remove(segs[i].part);
        remove(path);
        return false;
    }
    return true;
}

#endif  // __ANDROID__
