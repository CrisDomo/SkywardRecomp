/* Harness for builder/crates/repotests/tests/archives_bridge.rs (SKY-93): runtime/bridge.c on a real loopback socket over a static buffer that stands
 * in for guest memory. Prints READY with the buffer's address and the token, then polls the bridge until stdin closes.
 * Usage: test_bridge <port> <dir> <on|off|badfile>. No game files. */
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <poll.h>

#include "../runtime/bridge.c"  // (the real server, with the stubs below standing in for the runtime)

Settings g_settings;
Module g_modules[6];
int g_nmodules;
static const GameVersion g_ver = {"v1_0_1", "1.0.1 / 1.1.0", "", NULL};
const GameVersion *game_version(void) { return &g_ver; }
static const char *g_dir;
const char *rt_data_root(void) { return g_dir; }

static uint8_t mem[0x400] __attribute__((aligned(16)));

int main(int argc, char **argv) {
    if (argc != 4) return 2;
    g_dir = argv[2];
    g_settings.bridge = strcmp(argv[3], "off") != 0;
    g_settings.bridge_port = atoi(argv[1]);
    for (size_t i = 0; i < sizeof mem; i++) mem[i] = (uint8_t)(i * 3 + 5);
    uint64_t base = (uint64_t)(uintptr_t)mem;
    g_modules[0] = (Module){.name = "main", .base = base, .size = sizeof mem};
    g_nmodules = 1;
    char path[1024];
    snprintf(path, sizeof path, "%s/bridge.txt", g_dir);
    FILE *f = fopen(path, "wb");
    if (!strcmp(argv[3], "badfile"))  // (a range outside the module: the whole file allows nothing)
        fprintf(f, "r %llx %llx\n", (unsigned long long)base, (unsigned long long)(base + 0x100));
    if (!strcmp(argv[3], "badfile")) fprintf(f, "rw %llx %llx\n", (unsigned long long)(base + 0x200), (unsigned long long)(base + 0x9000));
    else fprintf(f, "r %llx %llx\nrw %llx %llx\n", (unsigned long long)base, (unsigned long long)(base + 0x100),
                 (unsigned long long)(base + 0x100), (unsigned long long)(base + 0x200));
    fclose(f);
    uint64_t ms = 0;
    bool announced = false;
    struct pollfd in = {0, POLLIN, 0};
    for (;;) {
        bridge_poll(ms);
        ms += 2;
        if (!announced && (bridge_listening() || !g_settings.bridge)) {
            printf("READY %llx %s\n", (unsigned long long)base, bridge_token());
            fflush(stdout);
            announced = true;
        }
        if (poll(&in, 1, 2) > 0) {  // stdin: "mem" prints the writable range's first bytes, EOF ends the run
            char line[16];
            if (!fgets(line, sizeof line, stdin)) break;
            printf("MEM");
            for (int i = 0; i < 8; i++) printf(" %02x", mem[0x100 + i]);
            printf("\nLISTEN %d CLIENT %d\n", bridge_listening(), bridge_has_client());
            fflush(stdout);
        }
    }
    bridge_close();
    return 0;
}
