
#include <stdio.h>
#include <string.h>
#include "shader.h"
#define PT (7ull << 16)
int main(void) {
    uint64_t p[16] = {0}, m = 0;
    const uint64_t ins[] = {
        0x0100000000000000ull | 0x10000ull << 20 | 0xFull << 12 | PT | 2,                     // MOV32I R2, 0x10000
        0x0100000000000000ull | 0x72ull << 20 | 0xFull << 12 | PT | 3,                        // MOV32I R3, 0x72
        0xeed0000000000000ull | 4ull << 48 | 1ull << 45 | PT | 2ull << 8 | 4,                 // LDG.E R4, [R2]
        0xeed0000000000000ull | 1ull << 51 | 4ull << 48 | 1ull << 45 | 16ull << 20 | PT | 2ull << 8 | 4,  // STG.E [R2+16], R4
        0};
    for (const uint64_t *w = ins; *w; w++) { if (m % 4 == 0) p[m++] = 0; p[m++] = *w; }
    if (m % 4 == 0) p[m++] = 0;
    p[m++] = 0xe30000000007000full;  // EXIT
    while (m % 4) p[m++] = 0x50b0000000070f00ull;
    maxwell_gmem_base = 0x7200000000ull, maxwell_gmem_size = 0x400000000ull;
    ShaderKey key = {0};
    key.glsl = 1;
    ShaderInfo *s = maxwell_translate((const uint8_t *)p, m * 8, STAGE_COMPUTE, &key);
    if (!s->msl) { printf("translation failed: %s\\n", s->error); return 1; }
    fputs(s->msl, stdout);
    return 0;
}
