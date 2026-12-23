// Guest-memory bridge (SKY-93): see bridge.c and docs/bridge.md.
#pragma once
#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

void bridge_poll(uint64_t now_ms);  // every input poll: opens / closes by the setting, serves the client, never blocks
void bridge_close(void);
const char *bridge_token(void);     // this launch's token ("" until the port was first opened)
bool bridge_listening(void);
bool bridge_has_client(void);
int bridge_ranges(void);            // how many ranges bridge.txt allowed (0 while closed)

#ifdef __cplusplus
}
#endif
