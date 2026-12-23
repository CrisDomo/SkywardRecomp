/* Game-free check of the guest-memory bridge protocol (runtime/bridge_proto.h, SKY-93) on a synthetic memory: auth
 * first, every command's answer, the allow-list (read-only, outside, straddling a range's end), size limits, wrong-token
 * lockout, case-insensitive commands, and the range file parser. No sockets, no game. */
#include <assert.h>
#include <stdio.h>
#include <string.h>

#include "../runtime/bridge_proto.h"

#define BASE 0x7000000000ull
static uint8_t mem[0x3000];

static void mread(uint64_t a, void *dst, size_t n, void *u) { (void)u; memcpy(dst, mem + (a - BASE), n); }
static void mwrite(uint64_t a, const void *src, size_t n, void *u) { (void)u; memcpy(mem + (a - BASE), src, n); }

static BridgeCfg cfg(void) {
    BridgeCfg c = {0};
    c.hard_lo = BASE, c.hard_hi = BASE + sizeof mem;
    c.token = "s3cret", c.game = "1.0.1", c.base = BASE;
    c.read = mread, c.write = mwrite;
    assert(bridge_range_add(&c, BASE, BASE + 0x1000, false));          // read-only
    assert(bridge_range_add(&c, BASE + 0x1000, BASE + 0x2000, true));  // read / write
    return c;
}

static char reply[BR_OUT_MAX];
static const char *say(const BridgeCfg *c, BridgeSession *s, const char *line) {
    size_t n = bridge_line(c, s, line, reply, sizeof reply);
    assert(n == strlen(reply) && n > 0 && reply[n - 1] == '\n');
    reply[n - 1] = 0;  // one line per answer, and exactly one
    assert(!strchr(reply, '\n'));
    printf("  %-34.34s -> %.60s\n", line, reply);
    return reply;
}
#define IS(expect) assert(!strcmp(reply, expect))
#define STARTS(expect) assert(!strncmp(reply, expect, strlen(expect)))

int main(void) {
    BridgeCfg c = cfg();
    BridgeSession s = {0};
    for (size_t i = 0; i < sizeof mem; i++) mem[i] = (uint8_t)(i * 7 + 1);

    // greeting, and nothing but AUTH / QUIT before the token
    char g[BR_OUT_MAX];
    bridge_greeting(&c, g, sizeof g);
    assert(!strcmp(g, "SKYBRIDGE 1 1.0.1\n"));
    say(&c, &s, "STATUS"), STARTS("err auth");
    say(&c, &s, "READ 7000000000 4"), STARTS("err auth");
    say(&c, &s, "WRITE 7000001000 00"), STARTS("err auth");
    assert(!s.authed);

    // a wrong token is refused (and counted); the right one opens the session; AUTH needs exactly one word
    say(&c, &s, "AUTH nope"), STARTS("err auth");
    say(&c, &s, "AUTH s3cre"), STARTS("err auth");  // (a prefix is not the token)
    say(&c, &s, "AUTH s3cret!"), STARTS("err auth");
    assert(s.quit);  // the third wrong token closed it
    s = (BridgeSession){0};
    say(&c, &s, "AUTH"), STARTS("err syntax");
    say(&c, &s, "auth s3cret"), IS("ok");  // (commands in any case; the token itself is case-sensitive)
    assert(s.authed && !s.quit);
    BridgeSession up = {0};
    say(&c, &up, "AUTH S3CRET"), STARTS("err auth");

    // status, ranges, ping
    say(&c, &s, "status"), IS("ok proto=1 game=1.0.1 base=7000000000 ranges=2");
    say(&c, &s, "RANGES"), IS("ok 7000000000-7000001000:r 7000001000-7000002000:rw");
    say(&c, &s, "Ping"), IS("ok");

    // READ: hex out, with and without 0x, inside one range only
    say(&c, &s, "READ 7000000000 4"), IS("ok 01080f16");
    say(&c, &s, "READ 0x7000000000 2"), IS("ok 0108");
    say(&c, &s, "READ 7000000ffc 4"), STARTS("ok ");    // (the range's last 4 bytes)
    say(&c, &s, "READ 7000000ffe 4"), STARTS("err range");  // (straddles the end of the first range, not allowed to span)
    say(&c, &s, "READ 7000002000 1"), STARTS("err range");  // (one past the last range)
    say(&c, &s, "READ 6fffffffff 1"), STARTS("err range");
    say(&c, &s, "READ 7000000000 0"), STARTS("err size");
    say(&c, &s, "READ 7000000000 1025"), STARTS("err size");
    say(&c, &s, "READ 7000000000 1024"), STARTS("ok ");
    assert(strlen(reply) == 3 + 2048);
    say(&c, &s, "READ zz 4"), STARTS("err syntax");
    say(&c, &s, "READ 7000000000"), STARTS("err syntax");
    say(&c, &s, "READ 7000000000 x"), STARTS("err syntax");
    say(&c, &s, "READ ffffffffffffffff 4"), STARTS("err range");  // (no wrap-around past the top of the address space)

    // WRITE: only a read/write range, bytes land, bad hex and odd lengths are refused and change nothing
    uint8_t before[8];
    memcpy(before, mem + 0x1000, 8);
    say(&c, &s, "WRITE 7000001000 deadBEEF"), IS("ok");
    assert(mem[0x1000] == 0xde && mem[0x1001] == 0xad && mem[0x1002] == 0xbe && mem[0x1003] == 0xef);
    assert(mem[0x1004] == before[4]);
    say(&c, &s, "READ 7000001000 4"), IS("ok deadbeef");
    say(&c, &s, "WRITE 7000000000 00"), STARTS("err readonly");  // (read-only range)
    assert(mem[0] == 1);
    say(&c, &s, "WRITE 7000002000 00"), STARTS("err range");
    say(&c, &s, "WRITE 7000001ffe 000000"), STARTS("err range");  // (runs past the range)
    say(&c, &s, "WRITE 7000001000 abc"), STARTS("err syntax");
    say(&c, &s, "WRITE 7000001000 zz"), STARTS("err syntax");
    say(&c, &s, "WRITE 7000001000"), STARTS("err syntax");
    say(&c, &s, "WRITE 7000001000 ab cd"), STARTS("err syntax");  // (too many words)
    assert(mem[0x1004] == before[4] && mem[0x1000] == 0xde);
    char big[2 * (BR_MAX_READ + 1) + 1];
    memset(big, 'a', sizeof big), big[sizeof big - 1] = 0;
    char cmd[BR_MAX_LINE + 64];
    snprintf(cmd, sizeof cmd, "WRITE 7000001000 %s", big);
    say(&c, &s, cmd), STARTS("err size");

    // lines: empty, unknown, over-long, CR LF endings
    say(&c, &s, ""), STARTS("err syntax");
    say(&c, &s, "   "), STARTS("err syntax");
    say(&c, &s, "FROB"), STARTS("err syntax");
    say(&c, &s, "PING\r"), IS("ok");
    char longline[BR_MAX_LINE + 40];
    memset(longline, 'x', sizeof longline), longline[sizeof longline - 1] = 0;
    say(&c, &s, longline), STARTS("err size");

    // QUIT ends the session
    say(&c, &s, "QUIT"), IS("ok bye");
    assert(s.quit);

    // the range table: hard bounds, empty ranges, a full table
    BridgeCfg d = {0};
    d.hard_lo = BASE, d.hard_hi = BASE + 0x1000;
    assert(!bridge_range_add(&d, BASE - 1, BASE + 4, false));
    assert(!bridge_range_add(&d, BASE, BASE + 0x1001, false));
    assert(!bridge_range_add(&d, BASE + 8, BASE + 8, false));
    for (int i = 0; i < BR_MAX_RANGES; i++) assert(bridge_range_add(&d, BASE + i, BASE + i + 1, true));
    assert(!bridge_range_add(&d, BASE + 100, BASE + 101, true));

    // the range file: comments, blank lines, both kinds, a bad line reports its number and adds nothing after it
    BridgeCfg e = {0};
    e.hard_lo = BASE, e.hard_hi = BASE + sizeof mem;
    int bad = 0;
    int n = bridge_ranges_parse(&e, "# the item flags\nr 7000000000 7000000100  # read only\n\n  rw 7000001000 0x7000001200\r\n", &bad);
    assert(n == 2 && e.nranges == 2 && e.ranges[0].lo == BASE && !e.ranges[0].write && e.ranges[1].write);
    assert(e.ranges[1].hi == BASE + 0x1200);
    BridgeCfg f = {0};
    f.hard_lo = BASE, f.hard_hi = BASE + sizeof mem;
    assert(bridge_ranges_parse(&f, "r 7000000000 7000000100\nw 7000000200 7000000300\n", &bad) == -1 && bad == 2);
    assert(bridge_ranges_parse(&f, "r 7000000000\n", &bad) == -1 && bad == 1);
    assert(bridge_ranges_parse(&f, "rw 7000000000 8000000000\n", &bad) == -1 && bad == 1);  // (outside the hard bounds)
    assert(bridge_ranges_parse(&f, "r 7000000000 7000000100 extra\n", &bad) == -1 && bad == 1);

    // no token configured: nothing authenticates, not even an empty one
    BridgeCfg h = cfg();
    h.token = NULL;
    BridgeSession hs = {0};
    say(&h, &hs, "AUTH x"), STARTS("err auth");
    h.token = "";
    say(&h, &hs, "AUTH"), STARTS("err syntax");

    puts("bridge proto: ok");
    return 0;
}
