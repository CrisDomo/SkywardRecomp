// Property test for runtime/cache_sha256.h (the build cache's integrity digest).
// Invariants under test (from past build-cache bugs around chunked hashing and padding):
//   1. Known vectors: "" and "abc" match the FIPS 180-4 digests.
//   2. Streaming == one-shot for every split point, on deterministic pseudo-random buffers
//      (lengths concentrated around the 55/56/64-byte padding boundaries).
//   3. The digest is always 64 lowercase hex chars, and different inputs give different digests.
#include <cstdint>
#include <cstdio>
#include <string>
#include <vector>

#include "cache_sha256.h"

static int failures;
#define CHECK(cond, ...) do { if (!(cond)) { printf("FAIL " __VA_ARGS__); putchar('\n'); failures++; } } while (0)

static uint64_t rng_state = 0x9e3779b97f4a7c15ull;
static uint32_t rnd() {  // xorshift64*: deterministic, no <random> needed
    rng_state ^= rng_state >> 12; rng_state ^= rng_state << 25; rng_state ^= rng_state >> 27;
    return (uint32_t)((rng_state * 0x2545f4914f6cdd1dull) >> 32);
}

static std::string digest_oneshot(const std::vector<unsigned char> &data) {
    CacheSha256 h;
    if (!data.empty()) h.add(data.data(), data.size());
    return h.finish();
}
static std::string digest_chunked(const std::vector<unsigned char> &data, size_t chunk) {
    CacheSha256 h;
    for (size_t off = 0; off < data.size();) {
        size_t n = chunk < data.size() - off ? chunk : data.size() - off;
        h.add(data.data() + off, n);
        off += n;
    }
    return h.finish();
}

int main() {
    CHECK(digest_oneshot({}) == "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "empty vector");
    CHECK(digest_oneshot({'a', 'b', 'c'}) == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", "abc vector");

    static const size_t lens[] = {0, 1, 55, 56, 57, 63, 64, 65, 119, 120, 127, 128, 129, 191, 192, 255, 256, 1000};
    for (size_t len : lens) {
        std::vector<unsigned char> buf(len);
        for (auto &b : buf) b = (unsigned char)rnd();
        const std::string want = digest_oneshot(buf);
        CHECK(want.size() == 64, "digest size at len %zu", len);
        for (char c : want) CHECK((c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'), "hex char at len %zu", len);
        for (size_t chunk = 1; chunk <= 130; chunk++)
            CHECK(digest_chunked(buf, chunk) == want, "streaming != one-shot len=%zu chunk=%zu", len, chunk);
    }
    // Random lengths/splits beyond the boundary set.
    for (int i = 0; i < 200; i++) {
        std::vector<unsigned char> buf(rnd() % 600);
        for (auto &b : buf) b = (unsigned char)rnd();
        const std::string want = digest_oneshot(buf);
        for (int k = 0; k < 4; k++)
            CHECK(digest_chunked(buf, 1 + rnd() % 300) == want, "random split mismatch i=%d", i);
    }
    // Avalanche sanity: flipping one input bit changes the digest.
    {
        std::vector<unsigned char> a(100, 0x41), b = a;
        b[50] ^= 1;
        CHECK(digest_oneshot(a) != digest_oneshot(b), "one-bit flip kept the digest");
    }
    if (failures) { printf("cache_sha256_prop: %d failures\n", failures); return 1; }
    printf("cache_sha256_prop: ok\n");
    return 0;
}
