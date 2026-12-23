// The randomizer generator's settings (runtime/mods/rando.h, SKY-95): the settings list is read, the player's values kept, and the
// generator's config written. argv[1] (optional): a real settings list to dump as name|default|keys|labels for comparison by hand.
#include <assert.h>
#include <unistd.h>

#include "../runtime/mods/rando.h"

static void put(const char *path, const char *text) {
    FILE *f = fopen(path, "wb");
    assert(f && fwrite(text, 1, strlen(text), f) == strlen(text));
    fclose(f);
}

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "-")) {  // a real list: dump it
        RandoSchema sc;
        char why[200];
        assert(rando_schema_load(argv[1], &sc, why, sizeof why));
        for (int i = 0; i < sc.n; i++) {
            RandoSetting *s = &sc.s[i];
            printf("%s|%s|%s|%s|%d|", s->name, s->label, s->range ? "range" : s->o[s->def].key, sc.section[s->section], s->n);
            if (s->range) printf("%d-%d def %d\n", s->lo, s->hi, s->def);
            if (s->range) continue;
            for (int k = 0; k < s->n; k++) printf("%s%s", k ? "," : "", s->o[k].key);
            printf("|");
            for (int k = 0; k < s->n; k++) printf("%s%s", k ? "," : "", s->o[k].label);
            printf("|%d\n", rando_category(&sc, i));
        }
        // every built-in style against this list (a wrong name or option shows here), its config next to argv[2] if given
        int wrong = 0;
        for (int i = 0; i < RANDO_PRESETS_N; i++) {
            RandoConfig c = {0};
            int bad = rando_preset_apply(&sc, &c, &rando_presets[i]);
            fprintf(stderr, "preset %s: %d not understood\n", rando_presets[i].id, bad);
            wrong += bad;
            if (argc > 2) {
                char p[600];
                snprintf(p, sizeof p, "%s/%s.yaml", argv[2], rando_presets[i].id);
                assert(rando_config_write(p, &sc, &c, argc > 3 ? argv[3] : "test"));
            }
            rando_config_free(&c);
        }
        return wrong != 0;
    }
    char dir[] = "/tmp/rando-test-XXXXXX", list[300], vals[300], conf[300], text[16384];
    assert(mkdtemp(dir));
    snprintf(list, sizeof list, "%s/settings_list.yaml", dir);
    snprintf(vals, sizeof vals, "%s/settings.txt", dir);
    snprintf(conf, sizeof conf, "%s/config.yaml", dir);
    put(list,
        "######################\n## Gameplay Options ##\n######################\n\n"
        "- name: item_pool\n  default_option: standard\n  pretty_name: Item Pool\n  pretty_options:\n    - Minimal\n    - Standard\n"
        "  options:\n    - minimal: \"No item upgrades: only a few.\"\n    - standard: \"All of Gondo's upgrades.\"\n\n"
        "# a comment between entries\n"
        "- name: gratitude_crystal_shuffle\n  tracker_important: true\n  default_option: \"on\"\n  pretty_name: Gratitude Crystal Shuffle\n"
        "  pretty_options:\n    - \"Off\"\n    - \"On\"\n  options:\n    - \"off\": \"Single crystals stay.\"\n    - \"on\": \"Any item.\"\n\n"
        "##################\n## Cosmetic Options ##\n##################\n"
        "- name: tunic_color\n  type: Cosmetic\n  default_option: default\n  pretty_name: Tunic Color\n  pretty_options:\n   - Default\n   - 0-10\n"
        "  options:\n    - default: Plain value help\n    - '0-10': 'Single ''quoted'' help'\n"
        "- name: damage\n  default_option: x1\n  pretty_name: Damage\n  pretty_options:\n    - x1\n    - x2\n  options:\n"
        "    - x1: \"First line\n        second line: here.\"\n    - x2: \"Double.\"\n"
        "- name: hearts\n  default_option: 6\n  pretty_name: Hearts\n  pretty_options:\n    - 6-18\n  options:\n    - 6-18: \"A number.\"\n");
    RandoSchema sc;
    char why[200];
    assert(rando_schema_load(list, &sc, why, sizeof why));
    assert(sc.n == 5 && sc.nsections == 2 && !strcmp(sc.section[0], "Gameplay Options") && !strcmp(sc.section[1], "Cosmetic Options"));
    assert(!strcmp(sc.s[0].name, "item_pool") && !strcmp(sc.s[0].label, "Item Pool") && sc.s[0].n == 2 && sc.s[0].def == 1 && sc.s[0].section == 0);
    assert(!strcmp(sc.s[0].o[0].key, "minimal") && !strcmp(sc.s[0].o[0].label, "Minimal") && !strcmp(sc.s[0].o[0].help, "No item upgrades: only a few."));
    assert(!strcmp(sc.s[1].o[0].key, "off") && !strcmp(sc.s[1].o[1].label, "On") && sc.s[1].def == 1);  // (quoted keys, default "on")
    assert(sc.s[2].section == 1 && sc.s[2].n == 2 && !strcmp(sc.s[2].o[1].key, "0-10") && !strcmp(sc.s[2].o[1].help, "Single 'quoted' help"));
    assert(!strcmp(sc.s[2].o[0].help, "Plain value help") && !strcmp(sc.s[2].o[1].label, "0-10"));
    assert(sc.s[3].n == 2 && !strcmp(sc.s[3].o[0].help, "First line second line: here.") && !strcmp(sc.s[3].o[1].help, "Double."));  // (a help over two lines)
    assert(sc.s[4].range && sc.s[4].lo == 6 && sc.s[4].hi == 18 && sc.s[4].def == 6 && !sc.s[0].range);
    assert(rando_schema_find(&sc, "tunic_color") == 2 && rando_schema_find(&sc, "nope") < 0);

    // the player's config: defaults, a change, saved and read back; a name or option that is gone is ignored
    RandoConfig c = {0}, d = {0};
    assert(!rando_config_load(vals, &sc, &c));  // (no file: the defaults)
    assert(c.choice[0] == 1 && c.choice[1] == 1 && c.choice[4] == 6 && !c.seed[0] && c.spoiler && c.skip.n == RANDO_SKIPS_N);
    // untouched lists are left to the generator: writing them empty took the shield, the pouch and the maps away
    assert(rando_config_write(conf, &sc, &c, "s"));
    char *y = rando_read_text(conf, 100000);
    assert(!strstr(y, "starting_inventory") && !strstr(y, "excluded_locations") && strstr(y, "generate_spoiler_log: true"));
    free(y);
    rando_config_copy(&sc, &d, &c);
    assert(rando_config_diff(&sc, &c, &d) == 0);
    c.choice[0] = 0, c.choice[1] = RANDO_RANDOM, c.choice[2] = 1, c.choice[4] = 12, c.spoiler = false;
    rando_copy(c.seed, sizeof c.seed, "it's a seed"), rando_copy(c.preset, sizeof c.preset, "classic");
    assert(rando_config_line(&sc, &c, "start Progressive Pouch*9") && rando_config_line(&sc, &c, "start Hylian Shield*0"));
    assert(rando_config_line(&sc, &c, "skip Bazaar - Gondo's Junk") && rando_config_line(&sc, &c, "unskip Bug Heaven - 10 Bugs in 3 Minutes"));
    assert(rando_config_diff(&sc, &c, &d) == 8);
    assert(rando_config_save(vals, &sc, &c, true));
    RandoConfig e = {0};
    assert(rando_config_load(vals, &sc, &e) && rando_config_diff(&sc, &c, &e) == 0 && !strcmp(e.seed, "it's a seed") && !strcmp(e.preset, "classic"));
    // a share code carries all of it; text that isn't one is refused
    char *code = rando_code_make(&sc, &c, "ver2.2"), ver[32];
    int bad = -1;
    RandoConfig s = {0};
    assert(!strchr(code, '\n') && rando_code_read(&sc, &s, code, ver, sizeof ver, &bad) && !bad && !strcmp(ver, "ver2.2"));
    assert(rando_config_diff(&sc, &c, &s) == 0 && !strcmp(s.seed, "it's a seed"));
    assert(!rando_code_read(&sc, &s, "hello", ver, sizeof ver, &bad));
    assert(rando_code_read(&sc, &s, RANDO_CODE "version x;set gone on;set item_pool minimal", ver, sizeof ver, &bad) && bad == 1 && s.choice[0] == 0);
    free(code);
    // a settings file from before presets: its rolled seed goes, the settings stay
    put(vals, "seed X\nset item_pool plentiful\nset gone_setting x\nset damage x2\nset hearts 99\nnot a line\n");
    assert(rando_config_load(vals, &sc, &e) && e.choice[0] == 1 && e.choice[3] == 1 && e.choice[4] == 18 && !e.seed[0]);
    char rs[64];
    rando_random_seed(rs, sizeof rs, 12345);
    assert(strlen(rs) > 6);

    // the generator's config: every setting by option key, quoted; and read back as a file someone shares
    assert(rando_config_write(conf, &sc, &c, c.seed));
    FILE *f = fopen(conf, "rb");
    size_t n = fread(text, 1, sizeof text - 1, f);
    fclose(f);
    text[n] = 0;
    assert(strstr(text, "seed: 'it''s a seed'\n") && strstr(text, "World 1:\n  item_pool: 'minimal'\n  gratitude_crystal_shuffle: 'random'\n"));
    assert(strstr(text, "  hearts: '12'\n") && strstr(text, "  tunic_color: '0-10'\n") && strstr(text, "generate_spoiler_log: false"));
    assert(strstr(text, "  starting_inventory:\n  - 'Progressive Pouch'\n  - 'Progressive Pouch'\n") && strstr(text, "  - 'Bazaar - Gondo''s Junk'\n"));
    assert(rando_yaml_read(conf, &sc, &e, true) && rando_config_diff(&sc, &c, &e) == 0 && !strcmp(e.seed, "it's a seed"));
    // no items at all and nothing skipped is an empty list, not a missing one
    assert(rando_config_line(&sc, &c, "nostart") && rando_config_line(&sc, &c, "noskip") && rando_config_write(conf, &sc, &c, "x"));
    y = rando_read_text(conf, 100000);
    assert(strstr(y, "starting_inventory: []") && strstr(y, "excluded_locations: []"));
    free(y);
    assert(rando_category(&sc, 0) == RANDO_CAT_ITEMS && rando_category(&sc, 2) == RANDO_CAT_LOOKS && rando_category(&sc, 1) == RANDO_CAT_ITEMS);
    rando_config_free(&c), rando_config_free(&d), rando_config_free(&e), rando_config_free(&s);
    rando_schema_free(&sc);
    unlink(list), unlink(vals), unlink(conf), rmdir(dir);
    puts("rando: ok");
    return 0;
}
