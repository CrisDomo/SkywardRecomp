// Guest-memory bridge, the server side (SKY-93). Off by default (Settings: bridge). A text protocol on 127.0.0.1 that
// lets a local tool (the Archipelago client's adapter) read and write allow-listed guest memory, as it would the process
// memory of an emulator. The protocol is pure and tested on its own (runtime/bridge_proto.h, docs/bridge.md);
// this file is the socket loop, shaped like arkypita's ESP8266 bridges: one client, the newest connection replaces the
// old one, a greeting line on connect, one loop that is called over and over and never blocks.
//
// Polled from the input poll (input.c), like the DSU client, so a client that is not served while the game is up only
// means the menu / a pause stalls it. Reads and writes run on that thread while the game thread runs: the same race a
// client reading an emulator's process memory has. What a client may touch: the ranges in <data root>/bridge.txt,
// and only where a loaded module's image really is mapped.
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>
typedef SOCKET sock_t;
#define BAD_SOCK INVALID_SOCKET
#define sock_close closesocket
#else
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <sys/socket.h>
#include <unistd.h>
typedef int sock_t;
#define BAD_SOCK (-1)
#define sock_close close
#endif

#include "bridge.h"
#include "game_addresses.h"
#include "bridge_proto.h"
#include "paths.h"
#include "platform.h"
#include "rt.h"
#include "settings.h"

#ifdef MSG_NOSIGNAL
#define SEND_FLAGS MSG_NOSIGNAL
#else
#define SEND_FLAGS 0
#endif

enum { RETRY_MS = 2000, LINES_PER_POLL = 16, PORT_MIN = 1024 };

static sock_t g_listen = BAD_SOCK, g_client = BAD_SOCK;
static BridgeCfg g_cfg;
static BridgeSession g_sess;
static char g_token[33];
static char g_rx[BR_MAX_LINE + 2];
static size_t g_rxn;
static int g_open_port;
static uint64_t g_retry_ms;
static char g_game[32];

// A guest address range is readable / writable only inside a loaded module's image (its bss included): anything else
// reads as zeros and ignores writes, never a fault.
static bool in_module(uint64_t a, size_t n) {
    for (int i = 0; i < g_nmodules; i++)
        if (a >= g_modules[i].base && n <= g_modules[i].size && a - g_modules[i].base <= g_modules[i].size - n) return true;
    return false;
}
static void guest_read(uint64_t a, void *dst, size_t n, void *user) {
    (void)user;
    if (in_module(a, n)) memcpy(dst, (const void *)(uintptr_t)a, n);
    else memset(dst, 0, n);
}
static void guest_write(uint64_t a, const void *src, size_t n, void *user) {
    (void)user;
    if (in_module(a, n)) memcpy((void *)(uintptr_t)a, src, n);
}

static bool would_block(void) {
#ifdef _WIN32
    return WSAGetLastError() == WSAEWOULDBLOCK;
#else
    return errno == EAGAIN || errno == EWOULDBLOCK;
#endif
}

static void set_nonblocking(sock_t s) {
#ifdef _WIN32
    u_long nb = 1;
    ioctlsocket(s, FIONBIO, &nb);
#else
    fcntl(s, F_SETFL, fcntl(s, F_GETFL, 0) | O_NONBLOCK);
#endif
}

static void drop_client(void) {
    if (g_client != BAD_SOCK) sock_close(g_client);
    g_client = BAD_SOCK;
    g_rxn = 0;
    g_sess = (BridgeSession){0};
}

void bridge_close(void) {
    drop_client();
    if (g_listen != BAD_SOCK) {
        sock_close(g_listen);
        LOG("[bridge] closed\n");
    }
    g_listen = BAD_SOCK;
}

static bool send_all(const char *p, size_t n) {
    while (n) {
        int w = (int)send(g_client, p, (int)n, SEND_FLAGS);
        if (w <= 0) return false;  // (a full buffer on loopback means a client that isn't reading: drop it)
        p += w, n -= (size_t)w;
    }
    return true;
}

// The token and the allow-list, once per open. The token is new for each launch and is shown in the Cheats page and
// the log; the allow-list is the player's own file.
static void build_cfg(void) {
    if (!g_token[0]) {
        uint32_t r[4] = {arc4random(), arc4random(), arc4random(), arc4random()};
        snprintf(g_token, sizeof g_token, "%08x%08x%08x%08x", r[0], r[1], r[2], r[3]);
    }
    memset(&g_cfg, 0, sizeof g_cfg);
    g_cfg.hard_lo = ~0ull, g_cfg.hard_hi = 0;
    for (int i = 0; i < g_nmodules; i++) {
        if (g_modules[i].base < g_cfg.hard_lo) g_cfg.hard_lo = g_modules[i].base;
        if (g_modules[i].base + g_modules[i].size > g_cfg.hard_hi) g_cfg.hard_hi = g_modules[i].base + g_modules[i].size;
    }
    const GameVersion *v = game_version();
    snprintf(g_game, sizeof g_game, "%s", v && v->label ? v->label : "unknown");
    for (char *p = g_game; *p; p++)
        if (*p == ' ') *p = '_';  // (STATUS is one word per field)
    g_cfg.token = g_token, g_cfg.game = g_game, g_cfg.base = g_nmodules ? g_modules[0].base : 0;
    g_cfg.read = guest_read, g_cfg.write = guest_write;
    char path[1024];
    snprintf(path, sizeof path, "%s/bridge.txt", rt_data_root());
    FILE *f = fopen(path, "rb");
    if (!f) {
        LOG("[bridge] no %s: nothing can be read or written until it lists ranges\n", path);
        return;
    }
    char text[4096];
    size_t n = fread(text, 1, sizeof text - 1, f);
    fclose(f);
    text[n] = 0;
    int bad = 0, added = bridge_ranges_parse(&g_cfg, text, &bad);
    if (added < 0) {
        g_cfg.nranges = 0;  // (a file with a bad line allows nothing)
        LOG("[bridge] %s line %d: not \"r|rw <hex lo> <hex hi>\" inside a loaded module: no ranges allowed\n", path, bad);
    } else LOG("[bridge] %d range(s) from %s\n", added, path);
}

static bool bridge_open(void) {
#ifdef _WIN32
    static bool wsa_started;
    if (!wsa_started) {
        WSADATA wsa;
        wsa_started = WSAStartup(MAKEWORD(2, 2), &wsa) == 0;
        if (!wsa_started) return false;
    }
#endif
    sock_t s = socket(AF_INET, SOCK_STREAM, 0);
    if (s == BAD_SOCK) return false;
    int on = 1;
#ifndef _WIN32
    setsockopt(s, SOL_SOCKET, SO_REUSEADDR, (const char *)&on, sizeof on);  // (not on Windows: it would share the port)
#endif
    struct sockaddr_in a = {0};
    a.sin_family = AF_INET;
    a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);  // this PC only, never the network
    a.sin_port = htons((uint16_t)g_settings.bridge_port);
    if (bind(s, (struct sockaddr *)&a, sizeof a) != 0 || listen(s, 1) != 0) {
        sock_close(s);
        return false;
    }
    set_nonblocking(s);
    g_listen = s;
    g_open_port = g_settings.bridge_port;
    build_cfg();
    LOG("[bridge] listening on 127.0.0.1:%d, token %s\n", g_open_port, g_token);
    return true;
}

static void accept_client(void) {
    sock_t c = accept(g_listen, NULL, NULL);
    if (c == BAD_SOCK) return;
    drop_client();  // one client at a time: the newest connection wins
    set_nonblocking(c);
    int on = 1;
    setsockopt(c, IPPROTO_TCP, TCP_NODELAY, (const char *)&on, sizeof on);
#ifdef SO_NOSIGPIPE
    setsockopt(c, SOL_SOCKET, SO_NOSIGPIPE, (const char *)&on, sizeof on);
#endif
    g_client = c;
    char hello[BR_OUT_MAX];
    size_t n = bridge_greeting(&g_cfg, hello, sizeof hello);
    if (!send_all(hello, n)) drop_client();
    else LOG("[bridge] client connected\n");
}

static void serve_client(void) {
    int got = (int)recv(g_client, g_rx + g_rxn, (int)(sizeof g_rx - 1 - g_rxn), 0);
    if (got == 0 || (got < 0 && !would_block())) {
        LOG("[bridge] client left\n");
        drop_client();
        return;
    }
    if (got > 0) g_rxn += (size_t)got;
    for (int lines = 0; lines < LINES_PER_POLL && g_client != BAD_SOCK; lines++) {
        char *nl = memchr(g_rx, '\n', g_rxn);
        if (!nl) {
            if (g_rxn > BR_MAX_LINE) {  // a line that never ends
                send_all("err size line too long\n", 23);
                drop_client();
            }
            return;
        }
        *nl = 0;
        char out[BR_OUT_MAX];
        size_t n = bridge_line(&g_cfg, &g_sess, g_rx, out, sizeof out);
        size_t used = (size_t)(nl - g_rx) + 1;
        memmove(g_rx, g_rx + used, g_rxn - used);
        g_rxn -= used;
        if (!send_all(out, n) || g_sess.quit) {
            drop_client();
            return;
        }
    }
}

// Called every input poll. Off: nothing is open. On: opens the port (retried every few seconds if it is taken), takes
// a new client, answers what the client sent; never blocks.
void bridge_poll(uint64_t now_ms) {
    if (!g_settings.bridge) {
        bridge_close();
        return;
    }
    if (g_listen != BAD_SOCK && g_open_port != g_settings.bridge_port) bridge_close();  // (a changed port reopens)
    if (g_listen == BAD_SOCK) {
        if (now_ms < g_retry_ms) return;
        if (!bridge_open()) {
            LOG("[bridge] can't listen on 127.0.0.1:%d, trying again in a few seconds\n", g_settings.bridge_port);
            g_retry_ms = now_ms + RETRY_MS;
            return;
        }
    }
    accept_client();
    if (g_client != BAD_SOCK) serve_client();
}

const char *bridge_token(void) { return g_token; }
bool bridge_listening(void) { return g_listen != BAD_SOCK; }
bool bridge_has_client(void) { return g_client != BAD_SOCK; }
int bridge_ranges(void) { return g_listen != BAD_SOCK ? g_cfg.nranges : 0; }
