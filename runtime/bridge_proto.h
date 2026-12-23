// Guest-memory bridge, the protocol (SKY-93): plain text lines over TCP on localhost, so a person can try it with
// `telnet 127.0.0.1 38660` and a script can drive it with a socket and readline. Header-only and pure (no sockets, no
// game): runtime/bridge.c wires it to a socket and to the guest's memory, tools/test_bridge_proto.c runs it on a
// synthetic memory.
//
// Shape taken from arkypita's ESP8266-SerialTelnet / ESP8266-SerialWebSocket bridges (LaserGRBL): one client at a time
// (a new connection replaces the old one), a greeting line on connect, text commands in any case ending in a newline,
// "ok" or an error line back for every command, and a status command. Unlike those, a client must say AUTH <token>
// first (the token is made for each launch and shown in the menu and the log), every answer is exactly one line, and
// what can be read or written is an allow-list of address ranges, nothing else.
//
// Commands (addresses are hex, with or without 0x; READ's length is decimal):
//   AUTH <token>           -> ok                      (the only command before it, besides QUIT)
//   STATUS                 -> ok proto=1 game=<version> base=<hex> ranges=<n>
//   RANGES                 -> ok <lo>-<hi>:r|rw ...   (hex, hi exclusive)
//   READ <addr> <len>      -> ok <hex bytes>          (1..BR_MAX_READ bytes inside one range)
//   WRITE <addr> <hex>     -> ok                      (1..BR_MAX_READ bytes inside one rw range)
//   PING                   -> ok
//   QUIT                   -> ok bye                  (and the server closes)
// Errors: err <code> <words>, codes: auth, syntax, range, readonly, size.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

enum {
    BR_PROTO = 1,
    BR_MAX_READ = 1024,                       // bytes per READ / WRITE
    BR_MAX_LINE = 2 * BR_MAX_READ + 64,       // the longest command line (a WRITE of BR_MAX_READ bytes)
    BR_OUT_MAX = 2 * BR_MAX_READ + 128,       // the longest answer (a READ of BR_MAX_READ bytes)
    BR_MAX_RANGES = 16,
    BR_MAX_BAD_AUTH = 3,                      // the third wrong token closes the connection
};

typedef struct { uint64_t lo, hi; bool write; } BridgeRange;  // [lo, hi)

typedef struct BridgeCfg {
    BridgeRange ranges[BR_MAX_RANGES];
    int nranges;
    uint64_t hard_lo, hard_hi;  // no range may reach outside [hard_lo, hard_hi) (bridge.c: the loaded modules' image)
    const char *token;          // what AUTH must say
    const char *game;           // STATUS: the game version's label
    uint64_t base;              // STATUS: the main module's guest base
    void (*read)(uint64_t addr, void *dst, size_t n, void *user);
    void (*write)(uint64_t addr, const void *src, size_t n, void *user);
    void *user;
} BridgeCfg;

typedef struct { bool authed, quit; int bad_auth; } BridgeSession;

static inline int br_unhex(char c) {
    return c >= '0' && c <= '9' ? c - '0' : c >= 'a' && c <= 'f' ? c - 'a' + 10 : c >= 'A' && c <= 'F' ? c - 'A' + 10 : -1;
}

// 1..16 hex digits, an optional 0x in front
static inline bool br_parse_hex(const char *s, uint64_t *v) {
    if (s[0] == '0' && (s[1] == 'x' || s[1] == 'X')) s += 2;
    uint64_t r = 0;
    int n = 0;
    for (; *s; s++, n++) {
        int d = br_unhex(*s);
        if (d < 0 || n >= 16) return false;
        r = r << 4 | (uint64_t)d;
    }
    if (!n) return false;
    *v = r;
    return true;
}

static inline bool br_parse_dec(const char *s, uint32_t *v) {
    uint64_t r = 0;
    int n = 0;
    for (; *s; s++, n++) {
        if (*s < '0' || *s > '9' || n >= 9) return false;
        r = r * 10 + (uint64_t)(*s - '0');
    }
    if (!n) return false;
    *v = (uint32_t)r;
    return true;
}

// the same time for a right and a wrong token of the same length
static inline bool br_token_eq(const char *a, const char *b) {
    size_t la = strlen(a), lb = strlen(b);
    unsigned char diff = la != lb;
    for (size_t i = 0; i < la; i++) diff |= (unsigned char)(a[i] ^ b[i % (lb ? lb : 1)]);
    return !diff && lb;
}

// Adds a range; false: empty, outside [hard_lo, hard_hi), or the table is full.
static inline bool bridge_range_add(BridgeCfg *c, uint64_t lo, uint64_t hi, bool write) {
    if (lo >= hi || lo < c->hard_lo || hi > c->hard_hi || c->nranges >= BR_MAX_RANGES) return false;
    c->ranges[c->nranges++] = (BridgeRange){lo, hi, write};
    return true;
}

// The allow-list from a text file: one range per line, "r <lo> <hi>" or "rw <lo> <hi>" (hex, hi exclusive), '#' starts
// a comment. Returns the number of ranges added, or -1 with the line's number in *bad_line (1-based).
static inline int bridge_ranges_parse(BridgeCfg *c, const char *text, int *bad_line) {
    int added = 0, line = 0;
    while (*text) {
        line++;
        const char *e = text;
        while (*e && *e != '\n') e++;
        char buf[160];
        size_t n = (size_t)(e - text);
        if (n >= sizeof buf) n = sizeof buf - 1;
        memcpy(buf, text, n);
        buf[n] = 0;
        text = *e ? e + 1 : e;
        char *hash = strchr(buf, '#');
        if (hash) *hash = 0;
        char *tok[4] = {0};
        int nt = 0;
        for (char *p = buf; *p && nt < 4;) {
            while (*p == ' ' || *p == '\t' || *p == '\r') *p++ = 0;
            if (!*p) break;
            tok[nt++] = p;
            while (*p && *p != ' ' && *p != '\t' && *p != '\r') p++;
        }
        if (nt == 0) continue;
        uint64_t lo, hi;
        bool ok = nt == 3 && (!strcmp(tok[0], "r") || !strcmp(tok[0], "rw")) && br_parse_hex(tok[1], &lo) &&
                  br_parse_hex(tok[2], &hi) && bridge_range_add(c, lo, hi, tok[0][1] == 'w');
        if (!ok) {
            if (bad_line) *bad_line = line;
            return -1;
        }
        added++;
    }
    return added;
}

// The range that holds [addr, addr + n) whole; *readonly is set when only a read-only range does (and write was asked).
static inline const BridgeRange *br_find(const BridgeCfg *c, uint64_t addr, uint32_t n, bool write, bool *readonly) {
    *readonly = false;
    for (int i = 0; i < c->nranges; i++) {
        const BridgeRange *r = &c->ranges[i];
        if (addr < r->lo || addr >= r->hi || n > r->hi - addr) continue;
        if (write && !r->write) { *readonly = true; continue; }
        return r;
    }
    return NULL;
}

static inline size_t br_say(char *out, size_t cap, const char *text) {
    size_t n = strlen(text);
    if (n + 1 >= cap) n = cap - 2;
    memcpy(out, text, n);
    out[n] = '\n';
    out[n + 1] = 0;
    return n + 1;
}

// The line sent when a client connects.
static inline size_t bridge_greeting(const BridgeCfg *c, char *out, size_t cap) {
    char t[160];
    snprintf(t, sizeof t, "SKYBRIDGE %d %s", BR_PROTO, c->game ? c->game : "unknown");
    return br_say(out, cap, t);
}

// One command line (without its newline) in, one answer line out (with its newline). Returns the answer's length.
// out must hold BR_OUT_MAX bytes. s->quit is set when the connection should close.
static inline size_t bridge_line(const BridgeCfg *c, BridgeSession *s, const char *line, char *out, size_t cap) {
    char buf[BR_MAX_LINE + 1];
    size_t len = strlen(line);
    if (len > BR_MAX_LINE) return br_say(out, cap, "err size line too long");
    memcpy(buf, line, len + 1);
    char *tok[3] = {0, 0, 0};
    int nt = 0;
    for (char *p = buf; *p && nt < 4;) {
        while (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n') *p++ = 0;
        if (!*p) break;
        if (nt == 3) return br_say(out, cap, "err syntax too many words");
        tok[nt++] = p;
        while (*p && *p != ' ' && *p != '\t' && *p != '\r' && *p != '\n') p++;
    }
    if (nt == 0) return br_say(out, cap, "err syntax empty line");
    for (char *p = tok[0]; *p; p++)
        if (*p >= 'a' && *p <= 'z') *p -= 32;  // (commands in any case, as the ESP8266 bridge's toUpperCase)
    const char *cmd = tok[0];

    if (!strcmp(cmd, "QUIT")) {
        s->quit = true;
        return br_say(out, cap, "ok bye");
    }
    if (!strcmp(cmd, "AUTH")) {
        if (nt != 2) return br_say(out, cap, "err syntax AUTH <token>");
        if (c->token && br_token_eq(tok[1], c->token)) {
            s->authed = true;
            return br_say(out, cap, "ok");
        }
        if (++s->bad_auth >= BR_MAX_BAD_AUTH) s->quit = true;
        return br_say(out, cap, "err auth wrong token");
    }
    if (!s->authed) return br_say(out, cap, "err auth say AUTH <token> first");

    if (!strcmp(cmd, "PING")) return br_say(out, cap, "ok");
    if (!strcmp(cmd, "STATUS")) {
        char t[200];
        snprintf(t, sizeof t, "ok proto=%d game=%s base=%llx ranges=%d", BR_PROTO, c->game ? c->game : "unknown",
                 (unsigned long long)c->base, c->nranges);
        return br_say(out, cap, t);
    }
    if (!strcmp(cmd, "RANGES")) {
        char t[BR_MAX_RANGES * 40 + 8] = "ok";
        size_t l = 2;
        for (int i = 0; i < c->nranges; i++)
            l += (size_t)snprintf(t + l, sizeof t - l, " %llx-%llx:%s", (unsigned long long)c->ranges[i].lo,
                                  (unsigned long long)c->ranges[i].hi, c->ranges[i].write ? "rw" : "r");
        return br_say(out, cap, t);
    }
    if (!strcmp(cmd, "READ")) {
        uint64_t addr;
        uint32_t n;
        if (nt != 3 || !br_parse_hex(tok[1], &addr) || !br_parse_dec(tok[2], &n)) return br_say(out, cap, "err syntax READ <hex addr> <len>");
        if (n == 0 || n > BR_MAX_READ) return br_say(out, cap, "err size 1..1024 bytes");
        bool ro;
        if (!br_find(c, addr, n, false, &ro)) return br_say(out, cap, "err range not in an allowed range");
        uint8_t data[BR_MAX_READ];
        if (cap < 3 + 2 * (size_t)n + 2) return br_say(out, cap, "err size answer buffer too small");
        c->read(addr, data, n, c->user);
        static const char hex[] = "0123456789abcdef";
        size_t o = (size_t)snprintf(out, cap, "ok ");
        for (uint32_t i = 0; i < n; i++) out[o++] = hex[data[i] >> 4], out[o++] = hex[data[i] & 15];
        out[o++] = '\n';
        out[o] = 0;
        return o;
    }
    if (!strcmp(cmd, "WRITE")) {
        uint64_t addr;
        if (nt != 3 || !br_parse_hex(tok[1], &addr)) return br_say(out, cap, "err syntax WRITE <hex addr> <hex bytes>");
        size_t hl = strlen(tok[2]);
        if (hl == 0 || (hl & 1)) return br_say(out, cap, "err syntax an even number of hex digits");
        if (hl / 2 > BR_MAX_READ) return br_say(out, cap, "err size 1..1024 bytes");
        uint8_t data[BR_MAX_READ];
        for (size_t i = 0; i < hl / 2; i++) {
            int a = br_unhex(tok[2][2 * i]), b = br_unhex(tok[2][2 * i + 1]);
            if (a < 0 || b < 0) return br_say(out, cap, "err syntax not hex");
            data[i] = (uint8_t)(a << 4 | b);
        }
        bool ro;
        if (!br_find(c, addr, (uint32_t)(hl / 2), true, &ro))
            return br_say(out, cap, ro ? "err readonly that range can only be read" : "err range not in an allowed range");
        c->write(addr, data, hl / 2, c->user);
        return br_say(out, cap, "ok");
    }
    return br_say(out, cap, "err syntax unknown command");
}
