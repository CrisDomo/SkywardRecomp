
static void add(void *ctx, uint32_t off, uint32_t size) { printf("%u %u\n", off, size); }
int main(int argc, char **argv) {
    FILE *f = fopen(argv[1], "rb");
    static uint8_t a[1 << 20];
    size_t n = fread(a, 1, sizeof a, f);
    printf("n %d\n", ss_arc_each(a, n, add, NULL));
    printf("cut %d\n", ss_arc_each(a, n - 0x40, add, NULL) <= 2);  // (a cut archive: what is inside it, no reads past)
    return 0;
}
