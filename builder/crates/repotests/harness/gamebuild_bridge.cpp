
#include "platform.h"
#include <chrono>
#include <thread>
#include <filesystem>
#include <string>
#include <cstdio>
#include <cstring>
static std::string root;
static intptr_t (*start_cb)(const char *const *, const char *, bool);
static int (*wait_cb)(intptr_t, bool);
static void (*kill_cb)(intptr_t);
extern "C" void test_init(const char *r, intptr_t (*s)(const char *const *,const char *,bool),
                          int (*w)(intptr_t,bool), void (*k)(intptr_t)) { root=r;start_cb=s;wait_cb=w;kill_cb=k; }
extern "C" bool rt_resource(const char *,const char *dev,char *out,size_t n) {
    if(!dev)return false;
    std::string p=root+"/"+dev;
    return std::filesystem::exists(std::filesystem::u8path(p)) && snprintf(out,n,"%s",p.c_str())<(int)n;
}
extern "C" bool rt_dev_mode() { return false; }
extern "C" const char *settings_isa_march() { return ""; }  // (gamebuild's -march rewrite: the fixture's flags have none)
static uint64_t g_ram;
extern "C" void test_set_ram(uint64_t r) { g_ram = r; }
extern "C" void plat_system_info(PlatSysInfo *si) { memset(si, 0, sizeof *si); si->ram = g_ram; }
extern "C" uint64_t plat_now_ns() { return std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now().time_since_epoch()).count(); }
extern "C" void plat_sleep_until_ns(uint64_t t) { auto now=plat_now_ns(); if(t>now)std::this_thread::sleep_for(std::chrono::nanoseconds(t-now)); }
extern "C" intptr_t plat_spawn(const char *const *a,const char *l,bool append) { return start_cb(a,l,append); }
extern "C" intptr_t plat_spawn_no_cfg(const char *const *a,const char *l,bool append,unsigned long *e) { if(e)*e=0; return start_cb(a,l,append); }
extern "C" intptr_t plat_spawn_stdin(const char *const *a,const char *l,bool append,const char *in) {
    const char *b[256]; int n=0;
    for (; a[n] && n<255; n++) b[n] = (a[n][0] == '-' && a[n][1] == 0 && in) ? in : a[n];
    b[n]=NULL; return start_cb(b,l,append); // (test stub: clang reads the file, not stdin)
}
extern "C" int plat_proc_wait(intptr_t p,bool block) { return wait_cb(p,block); }
extern "C" void plat_proc_kill(intptr_t p) { kill_cb(p); }
extern "C" bool plat_remove_tree(const char *dir) { (void)dir; return true; }
extern "C" const char *rt_data_root(void) { return ""; }
