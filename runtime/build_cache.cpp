// The game-code builder's cache: receipts validate completed objects; an OS lock keeps builders apart.
// Generated source and logs survive interruption, but are removed after successful publication.
#include "build_cache.h"
#include "cache_sha256.h"
#include <algorithm>
#include <atomic>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <map>
#include <memory>
#include <mutex>
#include <sstream>
#include <stdexcept>
#include <thread>
#include <system_error>
#include <vector>
#ifdef _WIN32
#include <windows.h>
#else
#include <fcntl.h>
#include <sys/file.h>
#include <unistd.h>
#endif
namespace fs = std::filesystem;
struct BuildCache {
    fs::path root;
    std::string csalt;  // digests of the C headers (build_cache_c_headers): part of a .c unit's source hash only
    std::string build_key, gen_key;  // the identity and generation-identity records' digests
    bool generated = false;  // this build has the generated source (not only last build's objects)
    // Generated files hashed for the generation receipt, so that build_cache_object needn't read them again.
    struct Hashed { uintmax_t size; fs::file_time_type time; std::string digest; };
    std::map<fs::path, Hashed> hashed;
    // The compile pool calls build_cache_object and build_cache_save_object from several threads: reading and hashing go
    // side by side, `hashed` and the shared store of objects one at a time.
    std::mutex hashed_lock, store_lock;
#ifdef _WIN32
    HANDLE handle = INVALID_HANDLE_VALUE;
    ~BuildCache() {
        if (handle != INVALID_HANDLE_VALUE)
            CloseHandle(handle);
    }
#else
    int handle = -1;
    ~BuildCache() {
        if (handle >= 0) {
            flock(handle, LOCK_UN);
            close(handle);
        }
    }
#endif
};
namespace {
void need(bool ok, const char *why) {
    if (!ok)
        throw std::runtime_error(why);
}
void error(char *out, size_t cap, const std::exception &e) {
    if (cap)
        snprintf(out, cap, "%s", e.what());
}
bool is_link(const fs::path &p) {
#ifdef _WIN32
    // Cloud placeholders also have REPARSE_POINT: only symlinks and junctions redirect the path.
    WIN32_FIND_DATAW data;
    HANDLE find = FindFirstFileW(p.c_str(), &data);
    if (find == INVALID_HANDLE_VALUE) return false;
    FindClose(find);
    return (data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) &&
           (data.dwReserved0 == IO_REPARSE_TAG_SYMLINK || data.dwReserved0 == IO_REPARSE_TAG_MOUNT_POINT);
#else
    return fs::is_symlink(fs::symlink_status(p));
#endif
}
void plain(const fs::path &p) {
    fs::path part;
    bool inside = false;
    for (const auto &c : fs::absolute(p)) {
        part /= c;
        if (c == ".gamebuild") inside = true;
        if (inside) need(!is_link(part), "The build cache cannot contain symlinks or junctions.");
    }
    if (!inside) need(!is_link(p), "Build files cannot be symlinks or junctions.");
}
void plain_tree(const fs::path &p) {
    plain(p);
    for (auto it = fs::recursive_directory_iterator(p); it != fs::recursive_directory_iterator(); ++it)
        need(it.depth() < 32 && !is_link(it->path()), "Unsafe build cache entry.");
}
std::string digest(const fs::path &p) {
    plain(p);
    need(fs::is_regular_file(p), "A build input is missing.");
    std::ifstream f(p, std::ios::binary);
    need(bool(f), "Cannot read a build input.");
    CacheSha256 hash;
    char block[65536];
    while (f.read(block, sizeof block) || f.gcount())
        hash.add(block, (size_t)f.gcount());
    need(f.eof(), "Cannot finish reading a build input.");
    return hash.finish();
}
// digest() of many files on every processor; the first failure is thrown.
std::vector<std::string> digests(const std::vector<fs::path> &files) {
    std::vector<std::string> out(files.size());
    std::vector<std::string> failed(files.size());
    std::atomic<size_t> next{0};
    auto work = [&] {
        for (size_t i; (i = next++) < files.size();) {
            try { out[i] = digest(files[i]); }
            catch (const std::exception &e) { failed[i] = e.what(); }
        }
    };
    std::vector<std::thread> threads;
    size_t n = std::min<size_t>({std::max(1u, std::thread::hardware_concurrency()), files.size(), 32});
    for (size_t i = 1; i < n; ++i) {
        try { threads.emplace_back(work); }
        catch (const std::system_error &) { break; }  // (no more threads: the ones there do it all)
    }
    work();
    for (auto &t : threads) t.join();
    for (const auto &f : failed)
        if (!f.empty()) throw std::runtime_error(f);
    return out;
}
// A unit's source hash: the file's bytes, plus the C headers' salt for .c units (the .ll units carry their own copy of
// the layout they were generated with).
std::string source_digest(BuildCache *c, const fs::path &source, bool again) {
    BuildCache::Hashed known{};
    if (!again) {
        std::lock_guard<std::mutex> hold(c->hashed_lock);
        auto at = c->hashed.find(source);
        if (at != c->hashed.end()) known = at->second;
    }
    auto h = !known.digest.empty() && known.size == fs::file_size(source) && known.time == fs::last_write_time(source)
                 ? known.digest
                 : digest(source);
    if (c->csalt.empty() || source.extension() != ".c") return h;
    CacheSha256 k;
    k.add(h.data(), h.size());
    k.add(c->csalt.data(), c->csalt.size());
    return k.finish();
}
std::string read(const fs::path &p, uintmax_t limit = 1 << 20) {
    plain(p);
    need(fs::file_size(p) <= limit, "Invalid build cache record.");
    std::ifstream f(p, std::ios::binary);
    need(bool(f), "Cannot read the build cache.");
    return {std::istreambuf_iterator<char>(f), {}};
}
void replace(const fs::path &from, const fs::path &to) {
    plain(from);
    plain(to);
#ifdef _WIN32
    need(MoveFileExW(from.c_str(), to.c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) != 0,
         "Cannot replace a build file.");
#else
    fs::rename(from, to);
#endif
}
void write(const fs::path &p, const std::string &data) {
    plain(p);
    auto tmp = p;
    tmp += ".writing";
    plain(tmp);
    std::ofstream f(tmp, std::ios::binary | std::ios::trunc);
    f << data;
    f.close();
    need(bool(f), "Cannot write a build cache record.");
    replace(tmp, p);
}
bool valid_stem(const std::string &s) {
    return !s.empty() && s.size() < 64 &&
           s.find_first_not_of("abcdefghijklmnopqrstuvwxyz0123456789_") == std::string::npos;
}
// The generated modules: the game's main and sdk, its subsdk0/subsdk1 (Phase-2 Task 11), and "extra", the
// module a code mod brings of its own (SKY-90).
bool valid_module(const char *m) {
    return !strcmp(m, "main") || !strcmp(m, "sdk") || !strcmp(m, "subsdk0") || !strcmp(m, "subsdk1") ||
           !strcmp(m, "extra");
}
std::string generation(BuildCache *c, const char *module, int chunks) {
    // chunks may be 0 for a module the Rust builder lifted entirely to .ll units.
    need(valid_module(module) && chunks >= 0 && chunks <= 10000,
         "Invalid generated module.");
    std::vector<std::string> names;
    for (int i = 0; i <= chunks; ++i) {
        char name[80];
        if (i == chunks)
            snprintf(name, sizeof name, "%s_table.c", module);
        else
            snprintf(name, sizeof name, "%s_%03d.c", module, i);
        names.push_back(name);
    }
    // Rust-builder .ll units (Task 10), in seq order after the .c lines: a
    // changed or missing unit fails receipt validation and forces
    // regeneration. A module with no .ll units records exactly the lines
    // above, so pre-.ll receipts validate unchanged.
    const auto c_files = (std::ptrdiff_t)names.size();
    std::error_code ec;
    for (auto &e : fs::directory_iterator(c->root / module, ec)) {
        auto name = e.path().filename().u8string();
        auto prefix = std::string("lifted_") + module + "_";
        if (name.rfind(prefix, 0) != 0 || name.size() <= prefix.size() + 3 ||
            name.compare(name.size() - 3, 3, ".ll") != 0)
            continue;
        auto seq = name.substr(prefix.size(), name.size() - prefix.size() - 3);
        if (seq.find_first_not_of("0123456789") != std::string::npos) continue;
        names.push_back(name);
    }
    std::sort(names.begin() + c_files, names.end());
    std::vector<fs::path> files;
    std::vector<BuildCache::Hashed> before;
    for (const auto &name : names) {
        files.push_back(c->root / module / name);
        need(fs::is_regular_file(files.back()), "A build input is missing.");
        before.push_back({fs::file_size(files.back()), fs::last_write_time(files.back()), {}});
    }
    auto hashes = digests(files);
    std::ostringstream out;
    out << "LASGEN1\n" << chunks << '\n';
    for (size_t i = 0; i < names.size(); ++i) {
        out << names[i] << ' ' << hashes[i] << '\n';
        before[i].digest = hashes[i];
        std::lock_guard<std::mutex> hold(c->hashed_lock);
        c->hashed[files[i]] = before[i];
    }
    c->generated = true;
    return out.str();
}
std::unique_ptr<BuildCache> acquire(const char *game_dir) {
    auto c = std::make_unique<BuildCache>();
    // The selected game folder may live below /home's symlink or a Windows junction.
    c->root = fs::weakly_canonical(fs::absolute(fs::u8path(game_dir))) / ".gamebuild";
    plain(c->root);
    fs::create_directories(c->root);
    // Keep the lock file in place: unlinking it would let a second builder lock a different file.
    // Closing the OS handle releases ownership even when the application exits during a build.
    auto lock = c->root / ".lock";
    plain(lock);
#ifdef _WIN32
    c->handle =
        CreateFileW(lock.c_str(), GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    need(c->handle != INVALID_HANDLE_VALUE, "This game folder is already being compiled by another process.");
#else
    c->handle = open(lock.c_str(), O_CREAT | O_RDWR, 0600);
    need(c->handle >= 0 && flock(c->handle, LOCK_EX | LOCK_NB) == 0,
         "This game folder is already being compiled by another process.");
#endif
    plain_tree(c->root);
    return c;
}
bool library_name(const std::string &s) {
    return s == "skywardgame.dll" || s == "skywardgame.so" || s == "skywardgame.dylib";
}
void recover(BuildCache *c) {
    // The library and its ID cannot be replaced together. A remaining journal means restore the old pair
    // before a retry or cleanup can discard the backups; repeatable recovery also survives another exit.
    auto journal = c->root / "install-journal";
    if (!fs::exists(journal))
        return;
    std::istringstream in(read(journal, 256));
    std::string magic, name;
    int had_lib, had_id;
    need(bool(in >> magic >> name >> had_lib >> had_id) && magic == "LASINSTALL1" && library_name(name) &&
             (had_lib == 0 || had_lib == 1) && (had_id == 0 || had_id == 1),
         "Invalid interrupted library installation.");
    const char *old[] = {"previous-library", "previous-id"};
    for (int i = 0; i < 2; ++i) {
        auto destination = c->root.parent_path() / (name + (i ? ".id" : ""));
        plain(destination);
        if (i ? had_id : had_lib) {
            auto tmp = c->root / (std::string(old[i]) + ".restore");
            plain(tmp);
            fs::copy_file(c->root / old[i], tmp, fs::copy_options::overwrite_existing);
            replace(tmp, destination);
        } else if (fs::exists(destination))
            fs::remove(destination);
    }
    fs::remove(journal);
}
void clear_old_zig_cache(BuildCache *c) {
    auto old = c->root.parent_path() / ".zigcache";
    if (fs::exists(old)) { plain_tree(old); fs::remove_all(old); }
}
// §2.8 retention (minimum): copy this build's lifted .ll units and
// per-module addr-map.tsv into cache/lift/<module>/ BEFORE finish()
// removes the generated module dirs, so a player crash after publish
// can be symbolicated against the retained .ll. Moved where that works
// (about 2 GB for the whole game), else copied; a module dir is retained when it has units OR an addr-map (F7:
// fallback-only modules like all-fallback main still need their map
// for symbolication), and a module with neither this build has any
// stale retained dir removed, so the retained set always matches
// the last publish. No content-key/LRU machinery here (that remains
// the §6 design). The explicit clear action removes the whole
// .gamebuild tree, this dir included; finish() below exempts
// "cache" so retention survives it.
void retain_lifted(BuildCache *c) {
    for (const char *module : {"main", "sdk", "subsdk0", "subsdk1", "extra"}) {
        auto src_dir = c->root / module;
        auto dst_dir = c->root / "cache" / "lift" / module;
        std::vector<fs::path> units;
        std::error_code ec;
        if (fs::exists(src_dir)) {
            auto prefix = std::string("lifted_") + module + "_";
            for (auto &e : fs::directory_iterator(src_dir, ec)) {
                auto name = e.path().filename().u8string();
                if (name.rfind(prefix, 0) != 0 || name.size() <= prefix.size() + 3 ||
                    name.compare(name.size() - 3, 3, ".ll") != 0)
                    continue;
                if (name.substr(prefix.size(), name.size() - prefix.size() - 3)
                        .find_first_not_of("0123456789") != std::string::npos)
                    continue;
                need(e.is_regular_file(), "Retained lift unit is not a regular file.");
                units.push_back(e.path());
            }
        }
        std::sort(units.begin(), units.end());
        auto map = src_dir / "addr-map.tsv";
        const bool has_map = fs::exists(map);
        if (units.empty() && !has_map) {
            if (fs::exists(dst_dir)) fs::remove_all(dst_dir);
            continue;
        }
        if (fs::exists(dst_dir)) fs::remove_all(dst_dir);
        fs::create_directories(dst_dir);
        for (const auto &unit : units) {
            plain(unit);
            auto dst = dst_dir / unit.filename();
            plain(dst);
            std::error_code moved;
            fs::rename(unit, dst, moved);
            if (moved) fs::copy_file(unit, dst, fs::copy_options::overwrite_existing);
        }
        if (has_map) {
            plain(map);
            auto dst = dst_dir / "addr-map.tsv";
            plain(dst);
            fs::copy_file(map, dst, fs::copy_options::overwrite_existing);
        }
    }
}
void finish(BuildCache *c) {
    // Only objects and their input identities are useful to the next update. Regeneration is cheap compared
    // with compiling; its receipts cannot remain valid once the generated C has been removed.
    // Keep source/object receipts for content comparison after regeneration, but drop the unfinished-build marker.
    // The retained cache/lift tree (retain_lifted, §2.8) also survives; clear removes it with the tree.
    plain_tree(c->root);
    for (auto &e : fs::directory_iterator(c->root)) {
        auto name = e.path().filename().u8string();
        if (name == ".lock" || name == "owner" || name == "identity" || name == "generation-identity" ||
            name == "cache" || name == "objects" || name == "published")
            continue;
        auto ext = e.path().extension();
        if ((ext == ".o" || ext == ".receipt") && valid_stem(e.path().stem().u8string())) continue;
        fs::remove_all(e.path());
    }
    clear_old_zig_cache(c);
}
} // namespace
extern "C" BuildCache *build_cache_open(const char *game_dir, const char *spec, const char *const *inputs, int n,
                                        char *why, size_t cap) {
    try {
        auto c = acquire(game_dir);
        auto owner = c->root / "owner";
        if (fs::exists(owner))
            need(read(owner, 64) == "LASBUILD3\n", "Unknown build cache; clear it from Game Files and retry.");
        else {
            // Pre-receipt beta_5 caches are ours too; upgrade them without asking every existing player to clear.
            recover(c.get());
            for (auto &e : fs::directory_iterator(c->root))
                if (e.path().filename() != ".lock") fs::remove_all(e.path());
            write(owner, "LASBUILD3\n");
        }
        recover(c.get());
        CacheSha256 key;
        key.add(spec, strlen(spec) + 1);
        for (int i = 0; i < n; ++i) {
            auto h = digest(fs::canonical(fs::u8path(inputs[i])));
            key.add(h.data(), h.size());
        }
        c->build_key = key.finish();
        std::string identity = "LASBUILD3\n" + c->build_key + "\n";
        auto record = c->root / "identity";
        if (!fs::exists(record) || read(record, 128) != identity) {
            // F7: exempt the retained cache/ tree (as finish() does):
            // the still-installed previous library keeps its
            // symbolication artifacts during the upgrade build.
            // Re-retention at publish refreshes it, and stale-module
            // dirs under cache/lift are removed by retain_lifted.
            for (auto &e : fs::directory_iterator(c->root))
                if (e.path().filename() != ".lock" && e.path().filename() != "owner" &&
                    e.path().filename() != "cache")
                    fs::remove_all(e.path());
            write(record, identity);
        }
        write(c->root / "in-progress", "LASBUILD3\n");
        return c.release();
    } catch (const std::exception &e) {
        error(why, cap, e);
        return NULL;
    }
}
// A changed generator invalidates source receipts, but retains object receipts to compare regenerated C.
extern "C" bool build_cache_prepare_generation(BuildCache *c, const char *spec, const char *const *inputs, int n,
                                                char *why, size_t cap) {
    try {
        CacheSha256 key;
        key.add(spec, strlen(spec) + 1);
        for (int i = 0; i < n; ++i) {
            auto h = digest(fs::canonical(fs::u8path(inputs[i])));
            key.add(h.data(), h.size());
        }
        c->gen_key = key.finish();
        std::string identity = "LASGENKEY1\n" + c->gen_key + "\n";
        auto record = c->root / "generation-identity";
        if (!fs::exists(record) || read(record, 128) != identity) {
            for (const char *name : {"main.generation", "sdk.generation", "subsdk0.generation", "subsdk1.generation",
                                     "extra.generation", "main", "sdk", "subsdk0", "subsdk1", "extra"})
                fs::remove_all(c->root / name);
            write(record, identity);
        }
        return true;
    } catch (const std::exception &e) {
        error(why, cap, e);
        return false;
    }
}
extern "C" void build_cache_close(BuildCache *c) {
    delete c;
}
extern "C" void build_cache_failed(BuildCache *c) {
    std::error_code ec;
    fs::remove(c->root / "in-progress", ec); // A reported failure is a normal retry, not an interrupted build.
}
extern "C" bool build_cache_resumable(const char *game_dir) {
    try {
        auto root = fs::weakly_canonical(fs::absolute(fs::u8path(game_dir))) / ".gamebuild";
        return read(root / "owner", 64) == "LASBUILD3\n" && read(root / "in-progress", 64) == "LASBUILD3\n";
    } catch (...) { return false; }
}
extern "C" bool build_cache_present(const char *game_dir) {
    try {
        auto game = fs::weakly_canonical(fs::absolute(fs::u8path(game_dir)));
        if (fs::exists(game / ".zigcache")) return true;
        std::error_code ec;
        for (auto &e : fs::directory_iterator(game / ".gamebuild", ec)) {
            auto name = e.path().filename();
            if (name != ".lock" && name != "owner") return true;
        }
        return false;
    } catch (...) { return false; }
}
extern "C" bool build_cache_generation(BuildCache *c, const char *module, int *chunks) {
    try {
        need(valid_module(module), "Invalid module name.");
        auto record = read(c->root / (std::string(module) + ".generation"));
        std::istringstream in(record);
        std::string magic;
        int n;
        need(bool(in >> magic >> n) && magic == "LASGEN1", "Invalid generation record.");
        if (record != generation(c, module, n))
            return false;
        *chunks = n;
        return true;
    } catch (...) {
        return false;
    }
}
extern "C" bool build_cache_generation_ll(BuildCache *c, const char *module, int *ll_chunks) {
    try {
        need(valid_module(module) && ll_chunks, "Invalid module name.");
        auto record = read(c->root / (std::string(module) + ".generation"));
        std::istringstream in(record);
        std::string magic;
        int n;
        need(bool(in >> magic >> n) && magic == "LASGEN1" && n >= 0, "Invalid generation record.");
        std::string line;
        std::getline(in, line); // rest of the count line
        auto prefix = std::string("lifted_") + module + "_";
        int count = 0;
        while (std::getline(in, line))
            if (line.rfind(prefix, 0) == 0) count++;
        *ll_chunks = count;
        return true;
    } catch (...) {
        return false;
    }
}
extern "C" bool build_cache_save_generation(BuildCache *c, const char *module, int chunks, char *why, size_t cap) {
    try {
        auto data = generation(c, module, chunks);
        write(c->root / (std::string(module) + ".generation"), data);
        return true;
    } catch (const std::exception &e) {
        error(why, cap, e);
        return false;
    }
}
extern "C" void build_cache_c_headers(BuildCache *c, const char *const *files, int n) {
    try {
        CacheSha256 key;
        key.add("LASCHEAD1\n", 11);
        for (int i = 0; i < n; ++i) {
            if (!files[i] || !*files[i]) continue;
            auto h = digest(fs::canonical(fs::u8path(files[i])));
            key.add(h.data(), h.size());
        }
        c->csalt = key.finish();
    } catch (...) {
        c->csalt.clear();
    }
}
extern "C" int build_cache_object(BuildCache *c, const char *stem, const char *source, char source_hash[65]) {
    try {
        auto h = source_digest(c, fs::u8path(source), false);
        memcpy(source_hash, h.c_str(), 65);
    } catch (...) {
        return -1;
    }
    try {
        need(valid_stem(stem), "Invalid object name.");
        auto receipt = c->root / (std::string(stem) + ".receipt");
        auto obj = c->root / (std::string(stem) + ".o");
        std::string expected =
            "LASOBJ1\n" + std::string(source_hash) + "\n" + digest(obj) + "\n";
        if (fs::exists(receipt)) return read(receipt, 256) == expected ? 1 : 0;
        // Content-addressed store: another stem with the same source bytes may already have its object.
        std::lock_guard<std::mutex> hold(c->store_lock);
        auto index = c->root / "objects" / (std::string("src-") + source_hash);
        if (!fs::exists(index)) return 0;
        std::string oh = read(index, 128);
        while (!oh.empty() && (oh.back() == 10 || oh.back() == 13)) oh.pop_back();
        need(oh.size() == 64 && oh.find_first_not_of("0123456789abcdef") == std::string::npos, "Invalid object index.");
        auto store = c->root / "objects" / (oh + ".o");
        need(fs::exists(store) && digest(store) == oh, "Damaged stored object.");
        plain(obj);
        auto tmp = c->root / (std::string(stem) + ".o.tmp");
        plain(tmp);
        fs::copy_file(store, tmp, fs::copy_options::overwrite_existing);
        replace(tmp, obj);
        write(receipt, "LASOBJ1\n" + std::string(source_hash) + "\n" + oh + "\n");
        return 1;
    } catch (...) {
        return 0;
    }
}
extern "C" int build_cache_published_units(BuildCache *c, char (**stems)[64]) {
    *stems = NULL;
    try {
        auto record = c->root / "published";
        if (!fs::exists(record)) return 0;
        std::istringstream in(read(record));
        std::string magic, build, gen, salt;
        size_t n = 0;
        need(bool(in >> magic >> build >> gen >> salt >> n) && magic == "LASPUB1" && n > 0 && n <= 50000,
             "Invalid record of the last build.");
        if (build != c->build_key || gen != c->gen_key || salt != c->csalt) return 0;
        std::vector<std::string> names(n), expected(n);
        std::vector<fs::path> objects;
        for (size_t i = 0; i < n; ++i) {
            std::string source;
            need(bool(in >> names[i] >> source >> expected[i]) && valid_stem(names[i]), "Invalid record of the last build.");
            if (read(c->root / (names[i] + ".receipt"), 256) != "LASOBJ1\n" + source + "\n" + expected[i] + "\n") return 0;
            objects.push_back(c->root / (names[i] + ".o"));
        }
        if (digests(objects) != expected) return 0;
        auto out = (char(*)[64])calloc(n, 64);
        if (!out) return 0;
        for (size_t i = 0; i < n; ++i) snprintf(out[i], 64, "%s", names[i].c_str());
        *stems = out;
        return (int)n;
    } catch (...) {
        return 0;  // (generating again is always right)
    }
}
extern "C" void build_cache_record_units(BuildCache *c, const char (*stems)[64], int n) {
    try {
        std::ostringstream out;
        out << "LASPUB1\n" << c->build_key << '\n' << c->gen_key << '\n' << c->csalt << '\n' << n << '\n';
        for (int i = 0; i < n; ++i) {
            std::istringstream in(read(c->root / (std::string(stems[i]) + ".receipt"), 256));
            std::string magic, source, object;
            need(bool(in >> magic >> source >> object) && magic == "LASOBJ1", "Invalid object receipt.");
            out << stems[i] << ' ' << source << ' ' << object << '\n';
        }
        write(c->root / "published", out.str());
    } catch (const std::exception &e) {  // only the next update's shortcut is lost
        fprintf(stderr, "[gamebuild] record of this build: %s\n", e.what());
        std::error_code ec;
        fs::remove(c->root / "published", ec);
    }
}
extern "C" bool build_cache_save_object(BuildCache *c, const char *stem, const char *source, const char *source_hash,
                                        char *why, size_t cap) {
    try {
        need(valid_stem(stem), "Invalid object name.");
        need(source_digest(c, fs::u8path(source), true) == source_hash, "Generated source changed while being compiled.");
        auto tmp = c->root / (std::string(stem) + ".o.tmp"), obj = c->root / (std::string(stem) + ".o");
        need(fs::file_size(tmp) > 0, "The compiler did not produce an object.");
        auto hash = digest(tmp);
        std::lock_guard<std::mutex> hold(c->store_lock);
        auto dir = c->root / "objects";
        plain(c->root);
        fs::create_directories(dir);
        plain(dir);
        auto store = dir / (hash + ".o");
        if (fs::exists(store)) {
            std::error_code ec;
            fs::remove(tmp, ec);
        } else {
            replace(tmp, store);
        }
        plain(store);
        plain(tmp);
        fs::copy_file(store, tmp, fs::copy_options::overwrite_existing);
        replace(tmp, obj);
        write(dir / (std::string("src-") + source_hash), hash + "\n");
        write(c->root / (std::string(stem) + ".receipt"), "LASOBJ1\n" + std::string(source_hash) + "\n" + hash + "\n");
        return true;
    } catch (const std::exception &e) {
        error(why, cap, e);
        return false;
    }
}
extern "C" bool build_cache_publish(BuildCache *c, const char *name, const char *runtime_id,
                                    char *why, size_t cap) {
    try {
        need(library_name(name), "Invalid game library filename.");
        auto lib = c->root.parent_path() / name, id = lib;
        id += ".id";
        plain(lib);
        plain(id);
        auto tmp = c->root / (std::string(name) + ".tmp");
        need(fs::file_size(tmp) > 0, "The linker did not produce a game library.");
        plain(tmp);
        write(c->root / "next-id", std::string(runtime_id) + "\n");
        bool had_lib = fs::exists(lib), had_id = fs::exists(id);
        if (had_lib)
            fs::copy_file(lib, c->root / "previous-library", fs::copy_options::overwrite_existing);
        if (had_id)
            fs::copy_file(id, c->root / "previous-id", fs::copy_options::overwrite_existing);
        // Record recovery information before replacing either installed file. Removing it commits the pair.
        write(c->root / "install-journal",
              std::string("LASINSTALL1\n") + name + "\n" + (had_lib ? "1" : "0") + " " + (had_id ? "1" : "0") + "\n");
        replace(tmp, lib);
        replace(c->root / "next-id", id);
        fs::remove(c->root / "install-journal");
        std::error_code ec;
        fs::remove(c->root / "previous-library", ec);
        fs::remove(c->root / "previous-id", ec);
        try { if (c->generated) retain_lifted(c); }  // (nothing generated: the retained ones are this build's)
        catch (const std::exception &e) { // The installed library is already good; retention is best-effort.
            fprintf(stderr, "[gamebuild] retained lift artifacts: %s\n", e.what());
        }
        try { finish(c); }
        catch (const std::exception &e) { // The installed library is already good; cleanup can be retried with Clear.
            fprintf(stderr, "[gamebuild] cache cleanup: %s\n", e.what());
            build_cache_failed(c);
        }
        return true;
    } catch (const std::exception &e) {
        error(why, cap, e);
        try {
            recover(c);
        } catch (const std::exception &rollback) {
            error(why, cap, rollback);
        }
        return false;
    }
}

extern "C" bool build_cache_rebuild(const char *game_dir, char *why, size_t cap) {
    try {
        auto game = fs::weakly_canonical(fs::absolute(fs::u8path(game_dir)));
        std::unique_ptr<BuildCache> c;
        if (fs::exists(game / ".gamebuild")) {
            c = acquire(game_dir);  // (a build running: refused)
            recover(c.get());
            fs::remove(c->root / "published");  // (asked for by the player: everything is generated and compared again)
        }
        for (const char *name : {"skywardgame.dll", "skywardgame.so", "skywardgame.dylib"}) {
            auto id = game / (std::string(name) + ".id");
            plain(id);
            if (fs::exists(id)) fs::remove(id);
        }
        return true;
    } catch (const std::exception &e) {
        error(why, cap, e);
        return false;
    }
}

extern "C" bool build_cache_clear(const char *game_dir, char *why, size_t cap) {
    try {
        auto game = fs::weakly_canonical(fs::absolute(fs::u8path(game_dir)));
        if (!fs::exists(game / ".gamebuild")) {  // (nothing to lock: don't create the cache just to clear it)
            auto old = game / ".zigcache";
            if (fs::exists(old)) { plain_tree(old); fs::remove_all(old); }
            return true;
        }
        auto c = acquire(game_dir);
        // Finish rollback before deleting the only copy of a previously working library.
        recover(c.get());
        clear_old_zig_cache(c.get());
        for (auto &e : fs::directory_iterator(c->root))
            if (e.path().filename() != ".lock")
                fs::remove_all(e.path());
        write(c->root / "owner", "LASBUILD3\n");
        return true;
    } catch (const std::exception &e) {
        error(why, cap, e);
        return false;
    }
}
