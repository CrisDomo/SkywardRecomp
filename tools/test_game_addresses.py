"""Check the game-address tables of every game version and the patch output, without any game files.

Optional:
  --game KEY=FOLDER (repeatable, e.g. --game v1_0_0=extracted --game v1_0_1=/path/to/1.0.1): extracted game files of
    that version. Every RomFS file must be one of that version's (romfs_files.h), every patch's instruction check and
    every hook word then runs on that version's main program, the start screen's release label is checked, and with v1_0_0 and another version the committed
    tables must equal tools/version_map.py's output.
  --compare-generated BEFORE AFTER: compares two complete generation directories made from the same player-provided
    exefs before/after a change.
"""
import argparse
import ast
import hashlib
import importlib
import os
from pathlib import Path
import re
import shlex
import shutil
import struct
import subprocess
import sys
import tempfile
from types import SimpleNamespace

import game_addresses
from game_addresses import (ADDRESS, TABLE_DIR, VERSIONS, UnknownGameVersion, addr_text, load_table, load_versions,
                            select_version, table_path, version_for_build_id)

ROOT = Path(__file__).resolve().parent.parent
MAIN_BASE = 0x7000000000
parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument('--compare-generated', type=Path, nargs=2, metavar=('BEFORE', 'AFTER'))
parser.add_argument('--game', action='append', default=[], metavar='KEY=FOLDER')
args = parser.parse_args()

# ---- every version: the same names, one header each, distinct non-zero values
SS_NAMES = {'FRAME_CTRL_INTERVAL_SITE', 'FRAME_TIMESTEP', 'G3D_CULL_ASPECT_SITE', 'ACTOR_CULL_ASPECT_SITE',
            'SS_INVINCIBLE_SITE', 'SS_MOVE_SPEED_SITE', 'SS_RUN_SPEED_SITE', 'SS_BEETLE_TIME_SITE',
            'SS_HIT_RANGE_SITE', 'SS_GAME_SPEED_SITE',
            'SS_RAM_HEARTS_CUR', 'SS_RAM_HEARTS_MAX', 'SS_RAM_RUPEES', 'SS_RAM_TYCOON_WALLET',
            'SS_RAM_STAMINA', 'SS_RAM_SHIELD_SLOT', 'SS_RAM_LOFTWING_A', 'SS_RAM_LOFTWING_B', 'SS_RAM_MOONJUMP_Y',
            'SS_RAM_SKYWARD_A', 'SS_RAM_SKYWARD_B', 'SS_RAM_SKYWARD_C', 'SOUND_LIST_WALK_1', 'SOUND_LIST_WALK_2',
            'SOUND_LIST_WALK_3', 'SOUND_LIST_WALK_4', 'SOUND_LIST_WALK_5', 'NPC_SOUND_INFO_APPEND_SITE', 'GAME_SCENE_PTR',
            'MOUSELOOK_POLAR_SITE', 'SS_LIGHT_ENV_CUR_SPF'}  # the names of the table: each has a verified SS value; a name is added with its feature
SS_NAMES.update({'AR_READER', 'AR_TAG', 'AR_GLYPH', 'AR_PRINT_IMPL', 'AR_CHAR_PRINT', 'AR_SUBMIT',
                 'AR_QUAD_COUNT', 'AR_BUTTON_MANAGER', 'AR_MODE', 'AR_SCALE', 'AR_VECTOR'})
for group, count in [('ALIGN', 27), ('PRINT', 9), ('FLUSH', 8)]:
    SS_NAMES.update(f'AR_{group}{i}' for i in range(1, count + 1))
LATER_ONLY = {'MOUSELOOK_POLAR_SITE'}  # found on a later build only: 0 in v1_0_0 (no site, no hook there), verified elsewhere
FIRST_ONLY = {'SS_LIGHT_ENV_CUR_SPF'}  # verified on v1_0_0 only so far: 0 in the later builds turns their feature off
HOOK_SITES = {'MOUSELOOK_POLAR_SITE', 'AR_READER', 'AR_TAG', 'AR_GLYPH', 'AR_MODE', 'AR_SCALE', 'AR_VECTOR'}  # the names of tools/patches.py HOOKS: a version's hooks are exactly its non-zero ones
for group, count in [('ALIGN', 27), ('PRINT', 9), ('FLUSH', 8)]:
    HOOK_SITES.update(f'AR_{group}{i}' for i in range(1, count + 1))
assert list(VERSIONS)[0] == 'v1_0_0'
tables = {}
for key in VERSIONS:
    patch_values, runtime_values = load_table(table_path(key)), load_table(table_path(key, 'runtime'))
    assert not patch_values.keys() & runtime_values.keys(), f'{key}: define each address in one header'
    values = patch_values | runtime_values
    assert values.keys() == SS_NAMES, f'{key}: only verified SS names (extra {sorted(values.keys() - SS_NAMES)}, missing {sorted(SS_NAMES - values.keys())})'
    assert all(v or (key == 'v1_0_0' and n in LATER_ONLY) or (key != 'v1_0_0' and n in FIRST_ONLY)
               for n, v in values.items()), \
        f'{key}: every name needs a verified non-zero value (only {sorted(LATER_ONLY)} may be 0 in v1_0_0, ' \
        f'{sorted(FIRST_ONLY)} in the later builds)'
    assert key != 'v1_0_0' or all(values[n] for n in FIRST_ONLY), f'v1_0_0: {sorted(FIRST_ONLY)} need their address'
    assert key == 'v1_0_0' or all(values[n] for n in LATER_ONLY), f'{key}: {sorted(LATER_ONLY)} need their own address'
    nonzero = [v for v in values.values() if v]
    assert len(nonzero) == len(set(nonzero)), f'{key}: use the existing name for shared addresses'
    tables[key] = (patch_values, runtime_values)
    if key != 'v1_0_0':  # same names in the same order (the C struct is laid out from v1_0_0's)
        assert list(patch_values) == list(tables['v1_0_0'][0]), f'patches_{key}.h names differ from v1_0_0'
        assert list(runtime_values) == list(tables['v1_0_0'][1]), f'runtime_{key}.h names differ from v1_0_0'
assert len({bid for _, bid in VERSIONS.values()}) == len(VERSIONS)
assert version_for_build_id('D824D4B1BBD45D03668380D6D041BA4CA00A64FF') == 'v1_0_0'
assert version_for_build_id('5441AF3C89F97E1D25A8CCF14C742BF82336D8A8') == 'v1_0_1'  # the update's main
assert list(VERSIONS) == ['v1_0_0', 'v1_0_1']
for bad in ('', 'ae16f71e002af8cb059a9a74c4d90f34ba984892', 'ae16f71e002af8cb', 'ae16f71e002af8cb059a9a74c4d90f34ba98489200000001', '00' * 20):
    try:
        version_for_build_id(bad)
    except UnknownGameVersion:
        pass
    else:
        raise AssertionError(f'An unknown build ID was accepted: {bad}')

# ---- the 1.0.0 patch output, unchanged since the refactor's baseline
try:
    import patches  # noqa: F401 (nothing selected: the tables can't be built)
except AttributeError:
    pass
else:
    raise AssertionError('patches.py built its tables without a selected game version')
sys.modules.pop('patches', None)
select_version('v1_0_0')
import patches  # noqa: E402
patch_values, runtime_values = tables['v1_0_0']
frame_ctrl = patch_values['FRAME_CTRL_INTERVAL_SITE']  # (SS's own: the frame rate setting's two sites, nothing of LA's)
g3d_cull = patch_values['G3D_CULL_ASPECT_SITE']  # (and the culling frustum's aspect, ultrawide)
actor_cull = patch_values['ACTOR_CULL_ASPECT_SITE']  # (and the camera's own culling frustum, ultrawide)
walks = [(patch_values[f'SOUND_LIST_WALK_{k}'], node, sent, nxt)  # (and the five sound list walks, issues #56 #62 #69)
         for k, (node, sent, nxt) in enumerate(((21, 20, 0x1c), (21, 20, 0x1c), (22, 21, 0x1c), (22, 20, 0x20),
                                                (21, 20, 0x30)), 1)]
assert [w[1:] for w in walks] == [w[1:] for w in patches.SOUND_LIST_WALKS]
assert frame_ctrl and g3d_cull and actor_cull and all(w[0] for w in walks) and len(patches.HOOKS) == 50 and \
    set(patches.PATCHES) == {frame_ctrl, frame_ctrl + 0x64, frame_ctrl + 0x88, g3d_cull, actor_cull,
                             *(w[0] for w in walks), *(w[0] + w[3] for w in walks), patch_values['NPC_SOUND_INFO_APPEND_SITE'],
                             patch_values['SS_INVINCIBLE_SITE'], patch_values['SS_MOVE_SPEED_SITE'],
                             patch_values['SS_RUN_SPEED_SITE'], patch_values['SS_BEETLE_TIME_SITE'],
                             patch_values['SS_HIT_RANGE_SITE'], patch_values['SS_GAME_SPEED_SITE']}, \
    'Unexpected text hooks or gameplay patches'
# the sound list walk patches: each checks its own registers (the head select's node and sentinel, the next load's
# node, the cmp after it) and hands them to runtime/hle/sound_list.c; another walk's registers are refused
for _site, _node, _sent, _nxt in walks:
    _img = bytearray(_nxt + 8)
    struct.pack_into('<I', _img, 0, 0x9a800000 | 8 << 16 | _sent << 5 | _node)  # csel node, sent, x8, eq
    struct.pack_into('<II', _img, _nxt, 0xf9401400 | _node << 5 | _node, 0xeb00001f | _sent << 16 | _node << 5)
    _gen = SimpleNamespace(nso=SimpleNamespace(image=_img), base=_site)
    _first, _next = patches.PATCHES[_site](_gen, _site), patches.PATCHES[_site + _nxt](_gen, _site + _nxt)
    assert f'c->x[{_node}] = rt_sound_list_first(c->x[8], c->x[{_sent}])' in _first, _first
    assert f'c->x[{_node}] = rt_sound_list_next(c->x[{_node}], c->x[{_sent}])' in _next, _next
    _other = 21 if _node == 22 else 22
    for _off, _bad in ((0, 0x9a800000 | 8 << 16 | _sent << 5 | _other), (_nxt, 0xf9401400 | _other << 5 | _other)):
        _keep = _img[_off:_off + 4]
        struct.pack_into('<I', _img, _off, _bad)
        try:
            patches.PATCHES[_site + _off](_gen, _site + _off)
        except AssertionError:
            pass
        else:
            raise AssertionError('a sound list walk patch accepted another register')
        _img[_off:_off + 4] = _keep
# the NPC initSource append check: checks its load and initSource's frame (lr at sp+0x18), loads x10 as the game did
_site = patch_values['NPC_SOUND_INFO_APPEND_SITE']
_img = bytearray(0x28)
struct.pack_into('<I', _img, 0, 0xa9017bfd)     # stp x29, x30, [sp, #0x10]
struct.pack_into('<I', _img, 0x24, 0xf9421a6a)  # ldr x10, [x19, #0x430]
_gen = SimpleNamespace(nso=SimpleNamespace(image=_img), base=_site - 0x24)
_code = patches.PATCHES[_site](_gen, _site)
assert 'c->x[10] = v' in _code and 'rt_sound_info_append_check(c->x[19] + 0x428, v, lr)' in _code and 'c->sp + 0x18' in _code, _code
struct.pack_into('<I', _img, 0x24, 0xf9421a6b)  # (another register: refused)
try:
    patches.PATCHES[_site](_gen, _site)
except AssertionError:
    pass
else:
    raise AssertionError('the initSource append check accepted another instruction')
# the culling aspect patch: checks its word, reads the camera field s10 was loaded from and writes s10 only
_img = bytearray(16)
struct.pack_into('<I', _img, 4, 0xbd41c50a)  # ldr s10, [x8, #0x1c4]
_gen = SimpleNamespace(nso=SimpleNamespace(image=_img), base=g3d_cull - 4)
_code = patches.PATCHES[g3d_cull](_gen, g3d_cull)
assert 'c->x[8] + 0x1c4' in _code and 'rt_g3d_cull_aspect(o)' in _code and 'memcpy(&c->v[10], &f, 4)' in _code, _code
struct.pack_into('<I', _img, 4, 0xbd41c50b)  # (another register: refused)
try:
    patches.PATCHES[g3d_cull](_gen, g3d_cull)
except AssertionError:
    pass
else:
    raise AssertionError('the culling aspect patch accepted a different instruction')
# the camera culling aspect patch: checks its word, divides s1 by s2 as the fdiv did and writes s10 only
struct.pack_into('<I', _img, 4, 0x1e22182a)  # fdiv s10, s1, s2
_gen = SimpleNamespace(nso=SimpleNamespace(image=_img), base=actor_cull - 4)
_code = patches.PATCHES[actor_cull](_gen, actor_cull)
assert 'rt_actor_cull_aspect(n / d)' in _code and 'memcpy(&c->v[10], &f, 4)' in _code, _code
struct.pack_into('<I', _img, 4, 0x1e22182b)  # (another register: refused)
try:
    patches.PATCHES[actor_cull](_gen, actor_cull)
except AssertionError:
    pass
else:
    raise AssertionError('the camera culling aspect patch accepted a different instruction')
assert addr_text('f_@FRAME_CTRL_INTERVAL_SITE@(c);') == f'f_{ADDRESS.FRAME_CTRL_INTERVAL_SITE:x}(c);'
try:
    addr_text('@UNKNOWN_ADDRESS@')
except AttributeError:
    pass
else:
    raise AssertionError('An unknown address name was accepted')
assert all(a < 0x7004000000 for a in list(patches.PATCHES) + list(patches.HOOKS)), 'patch sites are main addresses'
# the hook sites of every version come from its table: those with an address are there, in main, and nothing else
for _key in VERSIONS:
    select_version(_key)
    _p = importlib.reload(patches)
    _want = {tables[_key][0][n] for n in HOOK_SITES if tables[_key][0][n]}
    assert set(_p.HOOKS) == _want, f'{_key}: hooks {sorted(map(hex, _p.HOOKS))} are not the table\'s {sorted(map(hex, _want))}'
    assert all(MAIN_BASE < a < 0x7004000000 for a in _p.HOOKS), f'{_key}: hook sites are main addresses'
select_version('v1_0_0')
patches = importlib.reload(patches)

# ---- the native side: the same values, selected by build ID; release labels
_tmp = tempfile.TemporaryDirectory()  # (kept to the end: the native helper checks the game files too)
tmp = Path(_tmp.name)
source = tmp/'addresses.c'
source.write_text(r'''#include "game_addresses.h"
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
void rt_log(const char *fmt, ...) { va_list a; va_start(a, fmt); vfprintf(stderr, fmt, a); va_end(a); }
static int hex(const char *s, uint8_t *id) {
for (int k = 0; k < 20; k++) { unsigned b; if (sscanf(s + 2 * k, "%2x", &b) != 1) return 0; id[k] = (uint8_t)b; }
return 1;
}
int main(int argc, char **argv) {
if (argc == 3 && !strcmp(argv[1], "id")) {  // id <40 hex>: the version's table, one address a line
    uint8_t id[20];
    const GameVersion *v = hex(argv[2], id) ? game_version_by_build_id(id) : NULL;
    if (!v) { puts("none"); return 0; }
    printf("%s\n", v->key);
    for (size_t i = 0; i < sizeof(GameAddrs) / 8; i++) printf("%llx\n", (unsigned long long)((const uint64_t *)v->addrs)[i]);
    return 0;
}
if (argc == 3 && !strcmp(argv[1], "totals")) {  // totals <40 hex>: the version's RomFS file count and bytes
    uint8_t id[20];
    const GameVersion *v = hex(argv[2], id) ? game_version_by_build_id(id) : NULL;
    printf("%d %llu\n", game_romfs_files(v), (unsigned long long)game_romfs_bytes(v));
    return 0;
}
if (argc == 3 && !strcmp(argv[1], "label")) {  // label <exefs folder>
    char b[32];
    const char *l = game_release_label(argv[2], b, sizeof b);
    puts(l ? l : "none");
    return 0;
}
if (argc == 3 && !strcmp(argv[1], "select")) {  // select <game folder>
    char why[256] = "";
    int ok = game_version_select(argv[2], why, sizeof why);
    printf("%d %s %s\n", ok, ok ? game_version()->key : "-", why);
    if (ok && GA(FRAME_CTRL_INTERVAL_SITE) != g_ga->FRAME_CTRL_INTERVAL_SITE) return 1;
    return 0;
}
if ((argc == 3 || argc == 4) && !strcmp(argv[1], "romfs")) {
    // romfs <build ID, "-": none> [game folder: copies of the game code at its romfs root are skipped], then
    // "<size> <path>" lines on stdin
    uint8_t id[20];
    const GameVersion *v = hex(argv[2], id) ? game_version_by_build_id(id) : NULL;
    GameRomfsCheck *c = game_romfs_check_begin(v);
    char line[1100], path[1024];
    unsigned long long size;
    while (fgets(line, sizeof line, stdin)) {
        if (sscanf(line, "%llu %1023[^\n]", &size, path) != 2) continue;
        if (argc == 4 && game_romfs_exefs_copy(argv[3], path, size)) printf("copy %s\n", path);
        else if (!game_romfs_check_file(c, path, size)) printf("odd %s %llu\n", path, size);
    }
    printf("missing %d\n", game_romfs_check_end(c));
    return 0;
}
if (argc == 4 && !strcmp(argv[1], "hash")) {  // hash <path> <size>
    printf("%016llx\n", (unsigned long long)game_romfs_hash(argv[2], strtoull(argv[3], NULL, 10)));
    return 0;
}
return 2;
}
''')
exe = tmp/('addresses.exe' if os.name == 'nt' else 'addresses')
cc = shlex.split(os.environ.get('CC', 'clang'))
cxx = shlex.split(os.environ.get('CXX', 'clang++'))
objs = []
for i, (compiler, src, std) in enumerate(((cc, source, '-std=gnu11'), (cc, ROOT/'runtime/game_addresses.c', '-std=gnu11'),
                                         (cxx, ROOT/'runtime/game_release.cpp', '-std=c++17'))):
    obj = tmp/f'{i}.o'
    subprocess.run(compiler+[std, '-Wall', '-Werror', '-Iruntime', '-c', str(src), '-o', str(obj)], cwd=ROOT, check=True)
    objs.append(str(obj))
subprocess.run(cxx+objs+['-o', str(exe)], cwd=ROOT, check=True)
native = lambda *a: subprocess.check_output([str(exe), *map(str, a)], text=True).split()  # noqa: E731
for key, (label, bid) in VERSIONS.items():
    out = native('id', bid)
    assert out[0] == key, (key, out[0])
    assert [int(x, 16) for x in out[1:]] == list((tables[key][0] | tables[key][1]).values()), key
assert native('id', '00' * 20) == ['none']
# game folders made up for the selection and the labels: an NSO header with the build ID, an npdm
def fake_game(name, bid, npdm=b'fixture npdm'):
    d = tmp/name/'exefs'
    d.mkdir(parents=True)
    (d/'main').write_bytes(b'NSO0' + bytes(0x3c) + bytes.fromhex(bid) + bytes(0x0c) + bytes(0x20))
    (d/'main.npdm').write_bytes(npdm)
    return d.parent
g0 = fake_game('g0', VERSIONS['v1_0_0'][1])
gx = fake_game('gx', '11' * 20)
g1 = fake_game('g1', VERSIONS['v1_0_1'][1])
assert native('label', g0/'exefs') == ['1.0.0']
assert native('label', g1/'exefs') == ['1.0.1']
assert native('select', g1)[:2] == ['1', 'v1_0_1']
assert native('select', g0)[:2] == ['1', 'v1_0_0']
assert native('label', gx/'exefs') == ['none']
assert native('label', tmp/'missing') == ['none']
assert native('id', 'ae16f71e002af8cb059a9a74c4d90f34ba984892') == ['none']  # LA's 1.0.0 is refused
out = native('select', gx)
assert out[0] == '0' and 'unsupported version' in ' '.join(out), out
assert native('select', tmp/'missing')[0] == '0'

# ---- the RomFS file check (runtime/game_addresses/romfs_files.h, from tools/romfs_files.py): hashes only
import romfs_files  # noqa: E402
romfs_header = (TABLE_DIR/'romfs_files.h').read_text()
entries = re.findall(r'^\{0x([0-9a-f]{16})ull, ([0-9]+)\},$', romfs_header, re.M)
hashes = [int(h, 16) for h, _ in entries]
assert hashes == sorted(set(hashes)), 'romfs_files.h: not sorted, or a hash twice'
totals = re.findall(r'X\((v\d+_\d+_\d+), (\d+), (\d+)ull\)', romfs_header)
assert [t[0] for t in totals] == list(VERSIONS), 'romfs_files.h: one total per version of versions.h'
for bit, (key, files, size) in enumerate(totals):
    assert sum(int(m) >> bit & 1 for _, m in entries) == int(files), f'romfs_files.h: {key} file count'
    assert native('totals', VERSIONS[key][1]) == [files, size], f'{key}: native totals'
assert not sum(int(m) >> len(totals) for _, m in entries), 'romfs_files.h: a bit of no version'
assert native('totals', '00' * 20) == ['0', '0']  # (unknown version: no check)
for rel, size in (('region_common/event/x.bfevfl', 2712), ('a', 0), ('b c/d.bin', 6232003695)):
    assert int(native('hash', rel, size)[0], 16) == romfs_files.entry_hash(rel, size), rel


def romfs_check(build_id, files, game=None):
    out = subprocess.run([str(exe), 'romfs', build_id] + ([str(game)] if game else []),
                         input=''.join(f'{n} {p}\n' for p, n in files), encoding='utf-8',
                         capture_output=True, check=True).stdout.splitlines()
    assert out[-1].startswith('missing '), out
    return out[:-1], int(out[-1].split()[1])


made_up = [('region_common/made_up.bin', 12), ('Ä/ü.bin', 3)]
assert romfs_check('-', made_up) == ([], 0)  # (no version: no check)
for key, (label, bid) in VERSIONS.items():  # (romfs_files.h is LA's list: no SS version is checked yet)
    assert romfs_check(bid, made_up) == ([], 0), key

# copies of the game code's six exefs files at the romfs root (#389: 3842 files) are skipped, only when each is the
# same file as its exefs one; any other extra there is still odd
EXEFS = ('main', 'main.npdm', 'rtld', 'sdk', 'subsdk0', 'subsdk1')
gc = tmp/'gc'
(gc/'exefs').mkdir(parents=True)
(gc/'romfs/region_common').mkdir(parents=True)
for i, name in enumerate(EXEFS):
    data = bytes([i]) * (70000 * i + 5)  # (main.npdm etc. of several sizes, past one compare chunk)
    (gc/'exefs'/name).write_bytes(data)
    (gc/'romfs'/name).write_bytes(data)
copies = [(name, (gc/'romfs'/name).stat().st_size) for name in EXEFS]
bid0 = VERSIONS['v1_0_0'][1]
assert romfs_check(bid0, copies, gc) == ([f'copy {n}' for n in EXEFS], 0)
assert romfs_check(bid0, copies) == ([], 0)  # (no game folder: not checked)
assert romfs_check('-', copies, gc) == ([f'copy {n}' for n in EXEFS], 0)
(gc/'romfs/sdk').write_bytes(b'\xff' + (gc/'exefs/sdk').read_bytes()[1:])  # same size, other bytes
(gc/'romfs/rtld').write_bytes((gc/'exefs/rtld').read_bytes() + b'!')  # longer
(gc/'romfs/subsdk1').unlink()  # listed but not there
(gc/'romfs/subsdk2').write_bytes((gc/'exefs/subsdk1').read_bytes())  # not one of the six names
(gc/'romfs/region_common/main').write_bytes((gc/'exefs/main').read_bytes())  # not at the root
(gc/'exefs/subsdk0').unlink()  # no exefs file to match
others = [(n, (gc/'romfs'/n).stat().st_size if (gc/'romfs'/n).exists() else 9)
          for n in ('sdk', 'rtld', 'subsdk1', 'subsdk2', 'region_common/main', 'subsdk0')]
assert romfs_check(bid0, others + [('main', copies[0][1]), ('main', copies[0][1] + 1)], gc) == (['copy main'], 0)

# Same resource location used by tools/skywardgen.spec in the frozen helper.
bundled = tmp/'bundle/runtime/game_addresses'
bundled.mkdir(parents=True)
shutil.copyfile(TABLE_DIR/'versions.h', bundled/'versions.h')
for key in VERSIONS:
    shutil.copyfile(table_path(key), bundled/table_path(key).name)
check = ('import sys; sys._MEIPASS=sys.argv[1]; sys.path.insert(0,sys.argv[2]); '
         'import game_addresses as g; g.select_build_id(sys.argv[3]); print(g.ADDRESS.FRAME_CTRL_INTERVAL_SITE)')
for key, (label, bid) in VERSIONS.items():
    output = subprocess.check_output([sys.executable, '-c', check, str(tmp/'bundle'), str(ROOT/'tools'), bid])
    assert int(output) == tables[key][0]['FRAME_CTRL_INTERVAL_SITE']
bad = tmp/'bad.h'
for content in ('', 'GA_ADDR(BAD, 123)\n', 'GA_ADDR(DUP, 0x123)\n'*2):
    bad.write_text(content)
    try:
        load_table(bad)
    except ValueError:
        pass
    else:
        raise AssertionError('Malformed table accepted')
for content in ('', 'GA_VERSION(v1_0_0, "1.0.0", "AE16")\n'):
    bad.write_text(content)
    try:
        load_versions(bad)
    except ValueError:
        pass
    else:
        raise AssertionError('Malformed version list accepted')

# New hard-coded sites should not silently escape the shared table. Guest VM
# bases/range checks are runtime layout constants, not addresses of game objects.
values = patch_values | runtime_values
strip_c = re.compile(r'/\*.*?\*/|//[^\n]*|"(?:\\.|[^"\\])*"', re.S)
for path in (ROOT/'runtime').rglob('*'):
    if path.suffix not in ('.c', '.h', '.m', '.mm', '.cpp') or path.parent.name == 'game_addresses':
        continue
    code = strip_c.sub('', path.read_text(encoding='utf-8'))
    assert not re.search(r'\bGA_(?!ADDR\b|VERSION\b|RELEASE\b|FIELD\b|AT\b)[A-Z]', code), f'{path}: use GA(NAME)'
    assert set(re.findall(r'\bGA(?:_FIELD)?\(([A-Z][A-Z0-9_]*)\)', code)) <= values.keys(), str(path)
    for match in re.finditer(r'0x(700[0-9a-fA-F]{7})', code):
        assert int(match[1], 16) in (0x7000000000, 0x7004000000), str(path)
    assert not re.search(r'(?:MAIN_BASE|SDK_BASE)\s*\+\s*0x[0-9a-fA-F]+', code), str(path)
tree = ast.parse((ROOT/'tools/patches.py').read_text(encoding='utf-8'))
used = {n.attr for n in ast.walk(tree) if isinstance(n, ast.Attribute) and isinstance(n.value, ast.Name) and n.value.id == 'A'}
used.update(re.findall(r'@([A-Z][A-Z0-9_]*)@', (ROOT/'tools/patches.py').read_text(encoding='utf-8')))
assert used == patch_values.keys(), 'Keep runtime-only entries out of the generated-code table'
docstring = tree.body[0].value
for node in ast.walk(tree):
    if isinstance(node, ast.Constant) and node is not docstring:
        if isinstance(node.value, int):
            assert not 0x7000000000 < node.value < 0x7100000000
        elif isinstance(node.value, str):
            assert not re.search(r'(?:0x|f_|L_)700[0-9a-fA-F]{7}', node.value)

# ---- with game files
games = {}
for g in args.game:
    key, _, folder = g.partition('=')
    assert key in VERSIONS, f'--game {g}: unknown version {key}'
    games[key] = Path(folder)
if games:
    # every RomFS file is one of its version's, every one of them there
    for key, folder in games.items():
        files = romfs_files.romfs_files(folder/'index.json')
        out, missing = romfs_check(VERSIONS[key][1], sorted(files.items()), folder)
        copies = [line for line in out if line.startswith('copy ')]
        assert out == copies and not missing, (key, out[:20], missing)
        print(f'{key}: {len(files) - len(copies)} RomFS files, all the game\'s' +
              (f' ({len(copies)} copies of the game code at the root, ignored)' if copies else ''))
    from nso import Nso
    for key, folder in games.items():
        n = Nso(str(folder/'exefs/main'))
        assert version_for_build_id(n.build_id) == key, f'{folder}: not {key}'
        select_version(key)
        p = importlib.reload(patches)
        gen = SimpleNamespace(nso=n, base=MAIN_BASE)
        for site, fn in p.PATCHES.items():
            fn(gen, site)  # (each one asserts the instruction it replaces)
        for site, (word, targets, what) in p.HOOKS.items():
            assert struct.unpack_from('<I', n.image, site - MAIN_BASE)[0] == word, f'{key}: hook {site:#x} ({what})'
        reader = ADDRESS.AR_READER - MAIN_BASE
        assert struct.unpack_from('<I', n.image, reader + 16)[0] == 0xd65f03c0  # ret
        print(f'{key}: {len(p.PATCHES)} patch checks and {len(p.HOOKS)} hook words pass on {folder}')
    select_version('v1_0_0')
    patches = importlib.reload(patches)
    # the start screen's release label from the real files
    for key, folder in games.items():
        label = ' '.join(native('label', folder/'exefs'))
        print(f'{key}: {folder} is release {label}')
        assert label in (VERSIONS[key][0], *VERSIONS[key][0].split(' / ')), (key, label)
    # the committed tables are version_map.py's output
    if 'v1_0_0' in games:
        import version_map
        for key in games:
            if key == 'v1_0_0':
                continue
            mapper = version_map.Mapper(games['v1_0_0'], games[key])
            for kind in ('patches', 'runtime'):
                src = table_path('v1_0_0', kind)
                text, _ = version_map.map_header(src.read_text(encoding='utf-8'), load_table(src), mapper, VERSIONS[key][0],
                                                 load_table(table_path(key, kind)))
                assert text == table_path(key, kind).read_text(encoding='utf-8'), f'{kind}_{key}.h: run tools/version_map.py'
            print(f'{key}: the committed tables match tools/version_map.py')

if args.compare_generated:
    def hashes(folder):
        result = {p.relative_to(folder).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
                  for p in folder.rglob('*.c')}
        assert result, f'No generated C in {folder}'
        return result
    before, after = map(hashes, args.compare_generated)
    assert before == after, 'Generated file names or contents changed'
    print(f'{len(before)} generated C files are byte-identical')
print(f'{len(VERSIONS)} game versions; {len(patch_values)} patch addresses, {len(runtime_values)} runtime constants, '
      f'{len(patches.PATCHES)} patch outputs and {len(patches.HOOKS)} hooks passed')
