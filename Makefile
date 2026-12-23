# SkywardRecomp build
# macOS: Homebrew clang/SDL3/FFmpeg, Metal renderer.
# Windows: MSYS2 UCRT64 shell (see docs/BUILD-windows.md), clang + Vulkan renderer.
# Linux: clang + Vulkan renderer, x86-64 or aarch64 (see docs/linux.md).
UNAME := $(shell uname -s)
comma := ,
ifneq ($(filter MINGW% MSYS% CYGWIN% Windows_NT,$(UNAME) $(OS)),)
PLATFORM := windows
else ifeq ($(UNAME),Linux)
PLATFORM := linux
else
PLATFORM := macos
endif
# Android (experimental): NDK app. arm64-v8a is for Snapdragon; x86_64 is only for the Linux emulator smoke run.
ifeq ($(PLATFORM),android)
ANDROID_API ?= 33
ANDROID_ABI ?= arm64-v8a
ifeq ($(ANDROID_ABI),arm64-v8a)
ANDROID_TRIPLE := aarch64-linux-android
ANDROID_ARCH   := arm64
GENARCH        := -mcpu=generic
GENSIMD        := --simd asm
GEN            := generated-android
B              ?= build/android/game
else ifeq ($(ANDROID_ABI),x86_64)
ANDROID_TRIPLE := x86_64-linux-android
ANDROID_ARCH   := x86_64
GENARCH        := -march=x86-64
GENSIMD        := --simd c
GEN            := generated-android-x86_64
B              ?= build/android/x86_64/game
else
$(error Android ABI must be arm64-v8a or x86_64)
endif
NDK            ?= $(or $(ANDROID_NDK_HOME),$(ANDROID_NDK_ROOT))
NDK_PREBUILT   := $(firstword $(wildcard $(NDK)/toolchains/llvm/prebuilt/*))
ifeq ($(NDK_PREBUILT),)
$(error Android NDK not found; set ANDROID_NDK_HOME)
endif
NDK_CC         := $(NDK_PREBUILT)/bin/$(ANDROID_TRIPLE)$(ANDROID_API)-clang
NDK_CXX        := $(NDK_PREBUILT)/bin/$(ANDROID_TRIPLE)$(ANDROID_API)-clang++
ifeq ($(wildcard $(NDK_CC)),)
$(error Android NDK API $(ANDROID_API) C compiler not found under $(NDK_PREBUILT)/bin)
endif
ifeq ($(wildcard $(NDK_CXX)),)
$(error Android NDK API $(ANDROID_API) C++ compiler not found under $(NDK_PREBUILT)/bin)
endif
CROSS          := --target=$(ANDROID_TRIPLE)$(ANDROID_API) --sysroot=$(NDK_PREBUILT)/sysroot -fuse-ld=lld
endif

# Linux: ARCH (x86_64 / aarch64, default this machine's) picks the target, separately from PLATFORM. The generated code
# differs per arch (AArch64 hosts run the guest's FP/SIMD as inline asm, others use the portable C of simd.h), so a
# cross build has its own generated-<arch>/ and build/<arch>/; SYSROOT is the target's root filesystem (headers, libs).
GEN      ?= generated
ifeq ($(PLATFORM),linux)
HOSTARCH := $(patsubst arm64,aarch64,$(shell uname -m))
ARCH     ?= $(HOSTARCH)
ifneq ($(ARCH),$(HOSTARCH))
CROSS    := --target=$(ARCH)-linux-gnu $(if $(SYSROOT),--sysroot=$(SYSROOT))
GEN      := generated-$(ARCH)
B        ?= build/$(ARCH)
endif
GENSIMD  := --simd $(if $(filter aarch64,$(ARCH)),asm,c)
endif

# Windows: same split as Linux. UCRT64 on x64 cross-builds ARM64 with --target=aarch64-windows-gnu; a clangarm64
# shell builds natively. The generator and helpers stay on the host machine either way, so GENSIMD follows the target.
ifeq ($(PLATFORM),windows)
HOSTARCH := $(patsubst arm64,aarch64,$(shell uname -m))
ifneq (,$(findstring CLANGARM64,$(MSYSTEM)))  # (MSYS2's uname -m says x86_64 even in CLANGARM64: that shell is native ARM64)
HOSTARCH := aarch64
endif
ARCH     ?= $(HOSTARCH)
ifneq ($(ARCH),$(HOSTARCH))
CROSS    := --target=$(ARCH)-windows-gnu $(if $(SYSROOT),--sysroot=$(SYSROOT))
# MinGW-w64 sysroots have no libgcc; use compiler-rt and the clang builtin headers copied by setup_windows_arm64.sh.
ifneq ($(filter aarch64,$(ARCH)),)
CROSS    += --rtlib=compiler-rt $(if $(SYSROOT),-resource-dir=$(SYSROOT)/lib/clang/$(shell clang -dumpversion 2>/dev/null | cut -d. -f1))
endif
GEN      := generated-$(ARCH)
B        ?= build/$(ARCH)
endif
GENSIMD  := --simd $(if $(filter aarch64,$(ARCH)),asm,c)
endif

# B: build dir. MACOS_MIN: oldest macOS to run on (default: this one). DEPS: prefix with SDL3 / FFmpeg instead of
# Homebrew's (make deps). `make app` sets all three (build/mac15, 15.0, build/deps); plain `make` uses none.
B         ?= build
MACOS_MIN ?=
DEPS      ?=
MINFLAG  := $(if $(MACOS_MIN),-mmacosx-version-min=$(MACOS_MIN))
# CCACHE: set to "ccache" to cache compiles (CI does; empty = unchanged local behaviour)
CCACHE   ?=
CC       := $(CCACHE) $(if $(filter android,$(PLATFORM)),$(NDK_CC),clang) $(MINFLAG) $(CROSS)
CXX      := $(CCACHE) $(if $(filter android,$(PLATFORM)),$(NDK_CXX),clang++) $(MINFLAG) $(CROSS)
CLANG    ?= clang  # (.ll units in dev builds; the player path uses the pinned toolchain clang, Task 10)
IMGUI    := third_party/imgui
# SkywardRecomp: the game code is -O2 (it ran at -O0, 3-5x slower), but generated files reach 3.8 MB each and LLVM's time
# on the biggest functions blows up (main_513.c: >45 min at -O1, 9 s at -O0): the generator marks a function of more than
# 30000 bytes of C GEN_BIG (runtime/cpu.h: optnone), so those stay -O0 and the whole code builds in about 1.4x the -O0 time
# (builder/crates/lift). The runtime has its own -O2 (RTFLAGS).
# -fwrapv -ffp-contract=off -fno-strict-aliasing: AArch64 signed overflow wraps, fmul + fadd stay two roundings (not an
# fmadd the guest didn't have), guest addresses are host pointers through casts.
# -fno-sanitize=undefined: zig cc turns UBSan on at -O0, and the slim zig's link (tools/zig_slim.sh) has no ubsan_rt, so
# the link failed with undefined __ubsan_handle_* symbols (players' logs).
GENFLAGS := -O2 -fwrapv -ffp-contract=off -fno-sanitize=undefined -fno-strict-aliasing -Wno-return-type -Wno-unused-label -fvisibility=hidden -Iruntime
# x86-64 instruction-set baseline for the recompiled game code: v3 = AVX2+FMA+BMI2 (default, Intel
# Haswell / 2013 or newer, AMD Excavator / Zen or newer); v2 = AVX1 (Sandy Bridge / 2011 or newer).
# The default is unchanged; on a machine without AVX2 build and run with `make GAME_ISA=v2` (the
# startup CPU check follows this). macOS / ARM64 are unaffected.
GAME_ISA ?= v3
$(if $(filter v2 v3,$(GAME_ISA)),,$(error GAME_ISA must be v2 or v3))

# The game code (made by `make gen` from your own game files) is its own library next to the app (runtime/gamelib.h);
# the app itself holds none of it
# (strip: with no generated code the space between the two would be all that's left, and $(if) takes a lone space as
# true. No comment after the value: make keeps the spaces before it)
GEN_SRC  := $(strip $(wildcard $(GEN)/main/*.c) $(wildcard $(GEN)/sdk/*.c) $(wildcard $(GEN)/subsdk0/*.c) $(wildcard $(GEN)/subsdk1/*.c))  # SkywardRecomp: SS HD has four code modules (LAS had two)
# Rust-builder .ll units (Task 10) compile beside the .c chunks; the shim object joins the link only when .ll units exist
GEN_LL_SRC := $(strip $(wildcard $(GEN)/main/*.ll) $(wildcard $(GEN)/sdk/*.ll) $(wildcard $(GEN)/subsdk0/*.ll) $(wildcard $(GEN)/subsdk1/*.ll))
GEN_OBJ  := $(patsubst %.c,$(B)/obj/%.o,$(patsubst $(GEN)/%,%,$(GEN_SRC))) $(patsubst %.ll,$(B)/obj/%.o,$(patsubst $(GEN)/%,%,$(GEN_LL_SRC))) $(B)/obj/tools/gamelib_entry.o $(if $(GEN_LL_SRC),$(B)/obj/simd_ffi.o $(B)/obj/excl_ffi.o)
RT_SRC   := $(wildcard runtime/*.c runtime/*.cpp) $(wildcard runtime/hle/*.c runtime/hle/*.cpp) $(wildcard runtime/services/*.c) \
            $(wildcard runtime/mods/*.c) $(wildcard runtime/nvn/*.c) $(wildcard runtime/nvn/maxwell/*.c) \
            runtime/platform/$(PLATFORM).c $(if $(filter windows linux android,$(PLATFORM)),$(wildcard runtime/renhdrum/*.c))
# The runtime pieces written in Rust (builder/crates/runtime, linked as libskyward_runtime.a with the functions and
# layouts of the C headers). RUST_RT=0 builds the C files they replaced instead, for a target without a Rust library.
# Android keeps the C mods_http.c: that build has no online downloads (Rust's certificate check needs Java code there).
RUST_RT  ?= 1
RUST_RT_C := runtime/mods/mods_json.c runtime/compile_pool.c runtime/crash_class.c runtime/crash_watch.c $(if $(filter android,$(PLATFORM)),,runtime/mods/mods_http.c)
ifeq ($(RUST_RT),1)
RT_SRC   := $(filter-out $(RUST_RT_C),$(RT_SRC))
# Empty: this machine's own. A cross build needs the target's Rust library: rustup target add $(RUST_TARGET), and CARGO
# must be rustup's cargo ("rustup run stable cargo" where the system has one of its own).
ifeq ($(PLATFORM),android)
RUST_TARGET ?= $(ANDROID_TRIPLE)
else ifneq ($(filter linux windows,$(PLATFORM)),)
ifneq ($(ARCH),$(HOSTARCH))
RUST_TARGET ?= $(ARCH)-$(if $(filter windows,$(PLATFORM)),pc-windows-gnullvm,unknown-linux-gnu)
else ifneq ($(findstring msvc,$(if $(filter windows,$(PLATFORM)),$(shell rustc -vV))),)
# (rustup's default Rust on Windows makes MSVC libraries, which MinGW can't link; MSYS2's own rust package needs nothing)
RUST_TARGET ?= $(if $(filter aarch64,$(ARCH)),aarch64-pc-windows-gnullvm,x86_64-pc-windows-gnu)
endif
endif
RUST_TARGET ?=
CARGO       ?= cargo
# (in this build's own folder: Windows and Linux builds of one checkout would overwrite each other's in builder/target)
RUST_RT_DIR := $(B)/rust
RUST_RT_LIB := $(RUST_RT_DIR)/$(if $(RUST_TARGET),$(RUST_TARGET)/)release/libskyward_runtime.a
# what rustc's --print native-static-libs lists for the target's std
RUST_RT_LIBS_linux   := -lgcc_s -lutil -lrt -lpthread -lm -ldl
RUST_RT_LIBS_windows := -lbcrypt -ladvapi32 -lkernel32 -lntdll -luserenv -lws2_32 -ldbghelp -lsynchronization
RUST_RT_LIBS_macos   := -framework Security -framework CoreFoundation -liconv -lm
RUST_RT_LIBS_android := -ldl -llog -lm
endif
# ReShade FX (third_party/reshade_fx, BSD-3-Clause): the vendored parser, preprocessor and SPIR-V generator has its own
# source list and object path, so the runtime's globs stay as they are. Vulkan platforms only: the pass that will use it
# is Vulkan, and Metal has no path. It includes <spirv.hpp> the way Vulkan-Headers lays it out (spirv/unified1).
FX_HDRS  := $(wildcard third_party/reshade_fx/source/*.hpp) third_party/reshade_fx/source/effect_symbol_table_intrinsics.inl
ifeq ($(filter macos android,$(PLATFORM)),macos)
FX_SRC   :=
else ifeq ($(PLATFORM),android)
FX_SRC   :=  # NDK libc++ has no floating std::from_chars; ReShade FX compiler is disabled on Android.
else
FX_SRC   := $(wildcard third_party/reshade_fx/source/*.cpp)
# (SH_DENYWR for _fsopen/_wfsopen: the vendored Windows branches include no <share.h>, which MinGW needs, so include it
# first as Longshot's build does; the rest is Vulkan-Headers' spirv/unified1 layout for <spirv.hpp>)
# (Linux: the system's headers, and the deps prefix's own when the AppImage build brought them: tools/linux/build_deps.sh)
FX_FLAGS := -I$(if $(filter windows,$(PLATFORM)),$(if $(findstring CLANGARM64,$(MSYSTEM)),/clangarm64,/ucrt64),/usr)/include/spirv/unified1 \
            $(if $(and $(DEPS),$(filter-out windows,$(PLATFORM))),-I$(DEPS)/include/spirv/unified1) \
            $(if $(filter windows,$(PLATFORM)),-include share.h)
endif
FX_OBJ   := $(patsubst third_party/%.cpp,$(B)/third_party/%.o,$(FX_SRC))
RT_HDRS  := $(wildcard runtime/*.h runtime/game_addresses/*.h) $(wildcard runtime/platform/*.h) $(wildcard runtime/mods/*.h) \
            $(wildcard runtime/nvn/*.h) $(wildcard runtime/nvn/maxwell/*.h) $(wildcard runtime/nvn/vulkan/*.h) \
            $(wildcard runtime/nvn/vulkan/reshade/*.h) $(wildcard runtime/ui/*.h) $(wildcard runtime/renhdrum/*.h) $(wildcard runtime/hle/*.h) $(FX_HDRS)
UI_SRC   := $(wildcard runtime/ui/*.mm)
UI_OBJ   := $(patsubst runtime/%.mm,$(B)/rt/%.o,$(UI_SRC))
IMGUI_OBJ := $(B)/imgui/imgui.o $(B)/imgui/imgui_draw.o $(B)/imgui/imgui_tables.o $(B)/imgui/imgui_widgets.o \
             $(B)/imgui/imgui_impl_sdl3.o

ifeq ($(PLATFORM),macos)
SDL      := $(or $(DEPS),/opt/homebrew/opt/sdl3)
FFMPEG   := $(or $(DEPS),/opt/homebrew/opt/ffmpeg)
ARCHIVE  := $(or $(DEPS),/opt/homebrew/opt/libarchive)
EXE      := $(B)/skywardrecomp
DEPINC   := -I$(SDL)/include -I$(FFMPEG)/include -I$(ARCHIVE)/include
LDFLAGS  := -L$(SDL)/lib -lSDL3 -Wl,-rpath,$(SDL)/lib -L$(FFMPEG)/lib -lavformat -lavcodec -lavutil -lswscale -Wl,-rpath,$(FFMPEG)/lib \
            -L$(ARCHIVE)/lib -larchive -Wl,-rpath,$(ARCHIVE)/lib \
            -framework CoreFoundation -framework CFNetwork -framework Foundation -framework Metal -framework MetalFX -framework QuartzCore -framework AppKit -framework ImageIO -framework CoreGraphics -framework UniformTypeIdentifiers -lz
BACKEND_SRC := $(wildcard runtime/nvn/*.m)
BACKEND_OBJ := $(patsubst runtime/%.m,$(B)/rt/%.o,$(BACKEND_SRC))
IMGUI_OBJ += $(B)/imgui/imgui_impl_metal.o
UIFLAGS  := -fobjc-arc
GAMELIB  := $(B)/skywardgame.dylib
GAMELIB_LDFLAGS := -dynamiclib -undefined dynamic_lookup  # (the runtime functions it calls: the app's own)
GAMELIB_SHARED := -shared -Wl,-undefined,dynamic_lookup  # (the same, for the start screen's build: zig cc)
else ifeq ($(PLATFORM),linux)
EXE      := $(B)/skywardrecomp
DEPINC   := $(if $(DEPS),-I$(DEPS)/include)
ifeq ($(ARCH),x86_64)
GENARCH  ?= -march=x86-64-$(GAME_ISA)  # as on Windows: AVX2 + FMA for the lifted FP/SIMD code (checked at startup)
endif
GENFLAGS += $(GENARCH) -fPIC
OSFLAGS  := -Wno-format  # (%llx for uint64_t, which is unsigned long here: the same size)
# shaderc as the system's pkg-config file names it (Arch / Fedora / AOSC ship only libshaderc_shared, issue #22);
# without one -lshaderc (Debian / Ubuntu's libshaderc.so). SHADERC=... overrides it.
SHADERC  ?= $(shell pkg-config --libs shaderc 2>/dev/null || echo -lshaderc)
# -rdynamic: crash backtraces name host functions (runtime/platform/linux.c)
LDFLAGS  := -fuse-ld=lld -rdynamic $(if $(DEPS),-L$(DEPS)/lib) -lSDL3 -lavformat -lavcodec -lavutil -lswscale \
            -lvulkan $(SHADERC) -lpthread -ldl -lm -lz $(if $(filter 1,$(RUST_RT)),,-lcurl) -larchive
# (the globs do not recurse: the ported ReShade runtime has its own subdirectory)
BACKEND_SRC := $(wildcard runtime/nvn/vulkan/*.c) $(wildcard runtime/nvn/vulkan/*.cpp) $(wildcard runtime/nvn/vulkan/reshade/*.cpp)
BACKEND_OBJ := $(patsubst runtime/%.cpp,$(B)/rt/%.o,$(patsubst runtime/%.c,$(B)/rt/%.o,$(BACKEND_SRC)))
IMGUI_OBJ += $(B)/imgui/imgui_impl_vulkan.o
UIFLAGS  := -x c++  # the .mm UI sources are plain C++ apart from __APPLE__ blocks
GAMELIB  := $(B)/skywardgame.so
GAMELIB_LDFLAGS := -shared -fuse-ld=lld  # (the runtime functions it calls: the app's own, -rdynamic)
GAMELIB_SHARED := -shared
else ifeq ($(PLATFORM),android)
EXE      := $(B)/libmain.so
DEPINC   := $(if $(DEPS),-I$(DEPS)/include)
# ARM uses generic ARMv8-A code; the x86_64 AVD has its own generic build for smoke testing.
GENFLAGS += $(GENARCH) -fPIC
OSFLAGS  := -Wno-format -D_FILE_OFFSET_BITS=64
SHADERC  ?= -lshaderc_shared
LDFLAGS  := -shared -fuse-ld=lld -Wl,-z,max-page-size=16384 -Wl,--no-undefined \
            $(if $(DEPS),-L$(DEPS)/lib) -lSDL3 -lavformat -lavcodec -lavutil -lswscale \
            -lvulkan $(SHADERC) -landroid -llog -pthread -ldl -lm -lz -larchive
BACKEND_SRC := $(wildcard runtime/nvn/vulkan/*.c) $(wildcard runtime/nvn/vulkan/*.cpp)
BACKEND_OBJ := $(patsubst runtime/%.cpp,$(B)/rt/%.o,$(patsubst runtime/%.c,$(B)/rt/%.o,$(BACKEND_SRC)))
IMGUI_OBJ += $(B)/imgui/imgui_impl_vulkan.o
UIFLAGS  := -x c++
GAMELIB  := $(B)/skywardgame.so
# SDLActivity loads libmain.so in its JNI namespace. NEEDED on that soname resolves the guest code's host
# symbols in the same namespace; dlopen(RTLD_GLOBAL) alone cannot cross Android's linker namespaces.
GAMELIB_LDFLAGS := -shared -fuse-ld=lld -L$(B) -l:libmain.so
GAMELIB_SHARED := -shared
else
EXE      := $(B)/skywardrecomp.exe
DEPINC   := $(if $(DEPS),-I$(DEPS)/include)
OSFLAGS  := -D_FILE_OFFSET_BITS=64 -D_POSIX_THREAD_SAFE_FUNCTIONS -D_CRT_RAND_S -DWIN32_LEAN_AND_MEAN -DNOMINMAX \
            $(if $(RELEASE),-DLARECOMP_ZIP_BUILD)  # (the log's [info] line: the release zip)
GENARCH  ?= $(if $(filter aarch64,$(ARCH)),-mcpu=generic,-march=x86-64-$(GAME_ISA))  # x64: AVX2 + FMA for the lifted FP/SIMD code (simd.h); ARM64: a valid clang CPU, never -march=x86-64-v3
GENFLAGS += -D_FILE_OFFSET_BITS=64 $(GENARCH)
LDFLAGS  := -fuse-ld=lld $(if $(filter aarch64,$(ARCH)),-stdlib=libc++) -Wl,--stack,16777216 $(if $(DEPS),-L$(DEPS)/lib) -lSDL3 -lavformat -lavcodec -lavutil -lswscale \
            -lvulkan-1 -lws2_32 -lwinmm -lole32 -lshell32 -lcomdlg32 -luuid -lshaderc_shared -lz -larchive -lwinhttp -lwinpthread \
            $(if $(RELEASE),-Wl$(comma)--subsystem$(comma)windows -Wl$(comma)--strip-debug)  # release: no console window (log -> skywardrecomp.log + skywardrecomp-backup-*.log), no debug info
BACKEND_SRC := $(wildcard runtime/nvn/vulkan/*.c) $(wildcard runtime/nvn/vulkan/*.cpp) $(wildcard runtime/nvn/vulkan/reshade/*.cpp)
BACKEND_OBJ := $(patsubst runtime/%.cpp,$(B)/rt/%.o,$(patsubst runtime/%.c,$(B)/rt/%.o,$(BACKEND_SRC)))
# The icon resource is skipped on ARM64: the x64 windres has no aarch64 COFF target, and skipping keeps cross and
# native builds identical (the icon is cosmetic).
BACKEND_OBJ += $(if $(filter aarch64,$(ARCH)),,$(B)/rt/platform/windows_rc.o)  # the .exe's icon (Explorer, taskbar)
WINDRES  ?= windres
IMGUI_OBJ += $(B)/imgui/imgui_impl_vulkan.o
UIFLAGS  := -x c++ $(OSFLAGS)  # the .mm UI sources are plain C++ apart from __APPLE__ blocks
GAMELIB  := $(B)/skywardgame.dll
# the runtime functions it calls: exported by the .exe, linked through its import library
LDFLAGS  += -Wl,--export-all-symbols -Wl,--out-implib,$(B)/skywardrecomp.dll.a
GAMELIB_LDFLAGS := -shared -fuse-ld=lld $(B)/skywardrecomp.dll.a
GAMELIB_SHARED := -shared  # (+ the import library: runtime/gamebuild.c)
endif

# GENFLAGS_HOT: the profile-listed hot functions (`make gen` passes --hot build/hot_funcs.txt when it exists:
# runtime/hotsample.c, skytools perf-sweep) are written to <name>_hot_NNN.c and built with it, the rest with GENFLAGS
# as before. After the platform endif: GENFLAGS is final here. GENFLAGS is -O2 at every level today, so the subst is a
# no-op now (it only matters if the base level becomes -O0 again); it goes into both ids below either way, so a flag
# change never leaves a stale library. HOT_OBJ: $(filter) takes only one %, hence the foreach.
# The ids hash DISTINCT effective flags, not two copies of the same list: at BASE GENFLAGS_HOT equals GENFLAGS, so
# hashing both changes GAMELIB_BASE_ID and makes build_cache_open drop every object for no code change. Appending only
# flags that differ keeps the old id (and its cached objects) now, and still invalidates when hot flags really differ.
GENFLAGS_HOT := $(subst -O0,-O2,$(GENFLAGS))
GENFLAGS_ID  := $(strip $(GENFLAGS) $(filter-out $(GENFLAGS),$(GENFLAGS_HOT)))
HOT_OBJ      := $(foreach o,$(GEN_OBJ),$(if $(findstring _hot_,$(notdir $(o))),$(o)))

# GAMELIB_ID: what the game code library is built from (the generator, the headers it is compiled against, the
# flags). A library with another id is rebuilt by the start screen, never loaded. Only the crates skywardgen is made of
# (repotests text_checks.rs compares this list with its Cargo.toml): an edit to skytools or a test is not an update.
GEN_CRATES := a64 build-tools cfg image lift llvm mir passes sem skywardgen
GAMELIB_SRCS := runtime/game_addresses/versions.h $(wildcard runtime/game_addresses/patches_v*.h) \
                tools/gamelib_entry.c runtime/hle/hle_symbols.txt \
                runtime/cpu.h runtime/simd.h runtime/simd_fp.h runtime/gamelib.h runtime/simd_ffi.c runtime/simd_ffi.h runtime/excl_ffi.c runtime/excl_ffi.h \
                $(sort $(wildcard $(GEN_CRATES:%=builder/crates/%/src/*.rs)))
GAMELIB_ID := $(shell (cat $(GAMELIB_SRCS); echo '$(GENFLAGS_ID)') | (shasum -a 256 2>/dev/null || sha256sum) | cut -c1-16)
# The library's own id adds the game's main build ID (what `make gen` generated from: $(GEN)/main/main_build_id.txt),
# so game code for another game version is never loaded (runtime/gamelib.h gamelib_full_id). It also adds the subsdk
# presence suffix (-S<0/1><0/1>, only when at least one subsdk table was generated) exactly as gamelib_full_id does
# from the exefs files — here the GEN tables are the presence record this build path has.
GAMELIB_BUILD := $(shell cut -c1-16 $(GEN)/main/main_build_id.txt 2>/dev/null)
GAMELIB_SUB0 := $(if $(wildcard $(GEN)/subsdk0/subsdk0_table.c),1,0)
GAMELIB_SUB1 := $(if $(wildcard $(GEN)/subsdk1/subsdk1_table.c),1,0)
GAMELIB_FULL_ID := $(GAMELIB_ID)-$(or $(GAMELIB_BUILD),unknown)$(if $(filter 1,$(GAMELIB_SUB0) $(GAMELIB_SUB1)),-S$(GAMELIB_SUB0)$(GAMELIB_SUB1))
# GAMELIB_BASE_ID: what every compiled piece of it depends on (the flags, the pinned compiler). The same base keeps the
# start screen's earlier build pieces: only the pieces whose source changed are compiled again (runtime/gamebuild.c).
# Another base: everything is compiled again. The headers are not in it: they count in the source hash of the C units,
# and the .ll units carry the layout they were generated with (build_cache_c_headers).
GAMELIB_BASE_SRCS := tools/fetch_zig.sh
GAMELIB_BASE_ID := $(shell (cat $(GAMELIB_BASE_SRCS); echo '$(GENFLAGS_ID) $(GAMELIB_SHARED)') | \
                     (shasum -a 256 2>/dev/null || sha256sum) | cut -c1-16)

RT_OBJ   := $(patsubst runtime/%.cpp,$(B)/rt/%.o,$(patsubst runtime/%.c,$(B)/rt/%.o,$(RT_SRC)))
# no path of this machine in what ships: debug info and __FILE__ name the checkout as "." (Windows: its C:/ form too)
PATHMAP  := -ffile-prefix-map=$(CURDIR)=. $(if $(filter windows,$(PLATFORM)),-ffile-prefix-map=$(shell cygpath -m '$(CURDIR)')=.)
RTFLAGS  := -O2 -g -fno-strict-aliasing -Wall -Wno-unused-function -Iruntime -Iruntime/nvn $(DEPINC) $(OSFLAGS) $(PATHMAP)
ifeq ($(PLATFORM),android)
RTFLAGS += -fPIC  # libmain.so is loaded by SDLActivity
endif
# The startup CPU check (runtime/platform/linux.c, windows.c) matches the baseline the game code was
# built for: v3 requires AVX2+FMA+BMI2, v2 AVX only.
$(B)/rt/platform/linux.o: RTFLAGS += -DGAMELIB_REQUIRE_AVX2=$(if $(filter v3,$(GAME_ISA)),1,0)
$(B)/rt/platform/windows.o: RTFLAGS += -DGAMELIB_REQUIRE_AVX2=$(if $(filter v3,$(GAME_ISA)),1,0)
# NVIDIA DLSS (SKY-28): export LARECOMP_NGX_SDK=<folder with include/ and lib/nvsdk_ngx_s.lib> to compile the engine
# in and link NVIDIA's static loader (never committed: NVIDIA's license). The same folder holds Frame Generation's runtime
# (nvngx_dlssg.dll; tools/fetch_ngx.sh) is the player's download, not shipped by make dist. Unset: dlss.c's stubs.
ifeq ($(PLATFORM),windows)
NGX_SDK ?= $(LARECOMP_NGX_SDK)
ifneq ($(NGX_SDK),)
RTFLAGS += -DLARECOMP_NGX -I$(NGX_SDK)/include
NGX_CXX := -DLARECOMP_NGX -I$(NGX_SDK)/include  # (ngx_msvc_rt.cpp: added to its rule below, after CXXFLAGS is set)
# (NVIDIA's static loader was built with MSVC: its objects ask the linker for MSVC's CRT libs by default-lib
# directives. The mingw CRT provides the symbols; the directives are suppressed.)
LDFLAGS += $(NGX_SDK)/lib/nvsdk_ngx_s.lib -Wl,/NODEFAULTLIB:libLIBCMT.a -Wl,/NODEFAULTLIB:libOLDNAMES.a -Wl,/NODEFAULTLIB:liblibcpmt.a
# The static loader's objects name MSVC's CRT archives in default-lib directives the GNU driver does not let us
# suppress: empty archives by those names satisfy the lookup (the symbols come from MinGW's CRT and ngx_msvc_*).
NGX_EXTRA_DEPS := $(B)/ngx/libLIBCMT.a $(B)/ngx/libOLDNAMES.a $(B)/ngx/liblibcpmt.a
$(B)/ngx/lib%.a:
	@mkdir -p $(dir $@)
	ar rcs $@
LDFLAGS += -L$(B)/ngx
endif
else ifeq ($(PLATFORM)-$(ARCH),linux-x86_64)
# (Linux x86-64: <folder> with include/ and lib/libnvsdk_ngx.a, tools/fetch_ngx.sh <folder> linux; a GCC-built C++
# archive, so libstdc++. NVIDIA ships no aarch64 build)
NGX_SDK ?= $(LARECOMP_NGX_SDK)
ifneq ($(NGX_SDK),)
RTFLAGS += -DLARECOMP_NGX -I$(NGX_SDK)/include
LDFLAGS += $(NGX_SDK)/lib/libnvsdk_ngx.a -lstdc++
endif
endif
CXXFLAGS := -O2 -g -std=c++17 -I$(IMGUI) -I$(IMGUI)/backends -Iruntime -Iruntime/nvn $(DEPINC) $(PATHMAP) \
            $(if $(and $(filter windows,$(PLATFORM)),$(filter aarch64,$(ARCH))),-stdlib=libc++)
ifeq ($(PLATFORM),android)
CXXFLAGS += -fPIC
endif
$(B)/rt/nvn/vulkan/ngx_msvc_rt.o: CXXFLAGS += $(NGX_CXX)  # (empty without LARECOMP_NGX_SDK)
# The ported ReShade runtime includes the vendored parser's headers by name (effect_module.hpp, ...): its source folder
# is on the include path for these objects only.
$(B)/rt/nvn/vulkan/reshade/%.o: CXXFLAGS += -Ithird_party/reshade_fx/source

all: $(EXE) $(if $(GEN_SRC),$(GAMELIB))

$(HOT_OBJ): GENFLAGS := $(GENFLAGS_HOT)  # (only _hot_ objects match HOT_OBJ)
$(B)/obj/%.o: $(GEN)/%.c runtime/cpu.h runtime/simd.h runtime/simd_fp.h
	@mkdir -p $(dir $@)
	@$(CC) $(GENFLAGS) -c $< -o $@

# .ll units (Task 10): the same flags as .c units, with the unit's own opt level (the header
# comment's trailing token, written by the LLVM writer) in place of GENFLAGS' -O2
$(B)/obj/%.o: $(GEN)/%.ll runtime/cpu.h runtime/simd.h runtime/simd_fp.h runtime/simd_ffi.h runtime/excl_ffi.h
	@mkdir -p $(dir $@)
	@opt=$$(head -1 $< | awk '{print $$NF}'); case "$$opt" in O0|O1|O2) ;; *) opt=O2 ;; esac; $(CLANG) $(subst -O2,,$(GENFLAGS)) -$$opt -c $< -o $@

# The FP/SIMD shim support object the .ll units call into (runtime/simd_ffi.c, Task 10)
$(B)/obj/simd_ffi.o: runtime/simd_ffi.c runtime/simd_ffi.h runtime/cpu.h runtime/simd.h runtime/simd_fp.h
	@mkdir -p $(dir $@)
	$(CC) $(GENFLAGS) -c $< -o $@

# The exclusives shim support object the .ll units call into (runtime/excl_ffi.c, Phase-2 Task 8)
$(B)/obj/excl_ffi.o: runtime/excl_ffi.c runtime/excl_ffi.h runtime/cpu.h
	@mkdir -p $(dir $@)
	$(CC) $(GENFLAGS) -c $< -o $@

$(B)/obj/tools/gamelib_entry.o: tools/gamelib_entry.c $(GAMELIB_SRCS) $(wildcard $(GEN)/main/main_build_id.txt) $(wildcard $(GEN)/subsdk0/subsdk0_table.c) $(wildcard $(GEN)/subsdk1/subsdk1_table.c)
	@mkdir -p $(dir $@)
	$(CC) $(GENFLAGS) -DGAMELIB_ID='"$(GAMELIB_FULL_ID)"' $(if $(wildcard $(GEN)/subsdk0/subsdk0_table.c),-DGAMELIB_SUBSDK0) $(if $(wildcard $(GEN)/subsdk1/subsdk1_table.c),-DGAMELIB_SUBSDK1) -c $< -o $@
$(B)/rt/gamelib.o: $(GAMELIB_SRCS) Makefile  # (Makefile: GENFLAGS are in the id; a stale object made the start screen think the built game code was missing)
$(B)/rt/gamelib.o: RTFLAGS += -DGAMELIB_ID='"$(GAMELIB_ID)"'
# the start screen's build of it (runtime/gamebuild.c) uses the same flags
$(B)/rt/gamebuild.o: $(GAMELIB_SRCS) $(GAMELIB_BASE_SRCS) Makefile
$(B)/rt/gamebuild.o: RTFLAGS += -DGAMELIB_ID='"$(GAMELIB_ID)"' -DGAMELIB_BASE_ID='"$(GAMELIB_BASE_ID)"' \
                                -DGAMELIB_CFLAGS='"$(strip $(filter-out -Iruntime,$(GENFLAGS)))"' \
                                -DGAMELIB_SHARED='"$(GAMELIB_SHARED)"'

# RenHDrum's library inside the exe (runtime/hd_rumble_embed.c): fetched at the pinned version (tools/fetch_renhdrum.sh, sha256
# checked) and embedded, so HD Rumble needs no download by the player. x86-64 Windows / Linux only (the library is x86-64);
# when the fetch fails the exe is built without it and the Controls tab offers the download instead.
ifneq ($(filter windows linux,$(PLATFORM)),)
ifneq ($(ARCH),aarch64)
RH_LIB := $(B)/renhdrum/$(if $(filter windows,$(PLATFORM)),renhdrum.dll,librenhdrum.so)
$(RH_LIB): tools/fetch_renhdrum.sh
	@mkdir -p $(dir $@)
	@tools/fetch_renhdrum.sh $@ || { echo "renhdrum: couldn't fetch the library: built without it (the Controls tab offers the download)"; rm -f $@; }
# (its own recipe: the flag is looked at when the recipe runs, after the fetch above, not when this file is read)
RH_EMBED_FLAG = $(if $(shell test -s $(RH_LIB) && echo y),'-DRENHDRUM_EMBED_FILE="$(RH_LIB)"')
$(B)/rt/hd_rumble_embed.o: runtime/hd_rumble_embed.c $(RH_LIB)
	@mkdir -p $(dir $@)
	$(CC) $(RTFLAGS) $(RH_EMBED_FLAG) -c $< -o $@
endif
endif

# the vendored RenHDrum bridge (runtime/renhdrum/) defines WIN32_LEAN_AND_MEAN itself, as OSFLAGS does
$(B)/rt/renhdrum/renhdrum_recomp_bridge.o: RTFLAGS += -Wno-macro-redefined

$(B)/rt/%.o: runtime/%.c $(RT_HDRS)
	@mkdir -p $(dir $@)
	$(CC) $(RTFLAGS) -c $< -o $@

# SMAA (third_party/smaa, MIT): the reference shader as a C string for runtime/nvn/smaa_data.c (both backends build
# their passes from it); the non-ASCII bytes in its comments become '?', and its CRLF line ends plain LF (a CR left in
# the string literals ends them early on macOS clang)
$(B)/inc/smaa_hlsl.inc: third_party/smaa/SMAA.hlsl
	@mkdir -p $(dir $@)
	LC_ALL=C tr -d '\r' < $< | LC_ALL=C tr '\200-\377' '?' | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/^/"/' -e 's/$$/\\n"/' > $@
$(B)/rt/nvn/smaa_data.o: $(B)/inc/smaa_hlsl.inc
$(B)/rt/nvn/smaa_data.o: RTFLAGS += -I$(B)/inc -Ithird_party/smaa/Textures

# The shader preparation's variant list (runtime/nvn/shader_prep.h: no shader code, hashes and pipeline state only)
# as a C string for runtime/nvn/shader_prep.c
$(B)/inc/shader_variants.inc: runtime/nvn/shader_variants.txt
	@mkdir -p $(dir $@)
	(LC_ALL=C tr -d '\r' < $< | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/^/"/' -e 's/$$/\\n"/'; echo '""') > $@
$(B)/rt/nvn/shader_prep.o: $(B)/inc/shader_variants.inc
$(B)/rt/nvn/shader_prep.o: RTFLAGS += -I$(B)/inc
# the shader translator's id: part of the shader caches' tag (shader_cache_tag), so a changed translator rebuilds them
TRANSLATOR_SRCS := runtime/nvn/maxwell/translate.c runtime/nvn/maxwell/shader.h
TRANSLATOR_ID := $(shell cat $(TRANSLATOR_SRCS) | (shasum -a 256 2>/dev/null || sha256sum) | cut -c1-12)
$(B)/rt/nvn/shader_prep.o: $(TRANSLATOR_SRCS)
$(B)/rt/nvn/shader_prep.o: RTFLAGS += -DSHADER_TRANSLATOR_ID='"$(TRANSLATOR_ID)"'

$(B)/rt/hle/arabic.o: runtime/hle/rtl_core.h runtime/hle/arabic_tables.inc
$(B)/rt/%.o: runtime/%.cpp $(RT_HDRS)
	@mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) $(OSFLAGS) -c $< -o $@

# Vendored ReShade FX: its own tree and object path ($(B)/third_party/), separate from $(B)/rt/. Its warnings are
# upstream's: report them, never edit third_party/reshade_fx (PROVENANCE.md).
$(B)/third_party/%.o: third_party/%.cpp $(RT_HDRS)
	@mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) $(OSFLAGS) $(FX_FLAGS) -c $< -o $@

$(B)/rt/%.o: runtime/%.m $(RT_HDRS)
	@mkdir -p $(dir $@)
	$(CC) $(RTFLAGS) -fobjc-arc -c $< -o $@

# linked to a temp file, then renamed over: a copy of the game still running keeps its (old) file - relinking in
# place gets running copies killed by macOS (code signature of the changed pages). The temp file keeps the real name
# (in a folder of its own): on Windows the import library records the name the game code library loads it by.
$(EXE): $(RT_OBJ) $(BACKEND_OBJ) $(UI_OBJ) $(IMGUI_OBJ) $(FX_OBJ) $(NGX_EXTRA_DEPS) $(RUST_RT_LIB)
	@mkdir -p $(dir $@)link
	$(CXX) -o $(dir $@)link/$(notdir $@) $^ $(LDFLAGS) $(if $(RUST_RT_LIB),$(RUST_RT_LIBS_$(PLATFORM)))
	mv -f $(dir $@)link/$(notdir $@) $@

ifneq ($(RUST_RT_LIB),)
$(RUST_RT_LIB): builder/crates/runtime/Cargo.toml $(wildcard builder/crates/runtime/src/*.rs) builder/Cargo.lock
	$(if $(MACOS_MIN),MACOSX_DEPLOYMENT_TARGET=$(MACOS_MIN)) $(CARGO) build --release --locked --manifest-path builder/Cargo.toml \
	  -p skyward-runtime --target-dir $(RUST_RT_DIR) $(if $(RUST_TARGET),--target $(RUST_TARGET))
endif

# its id file (<library>.id) says what it was built from without loading it (runtime/gamelib.c)
$(GAMELIB): $(GEN_OBJ) | $(EXE)
	@mkdir -p $(dir $@)tmp
	@for f in $^; do $(if $(filter windows,$(PLATFORM)),cygpath -m "$$f",echo "$$f"); done > $@.rsp  # (cygpath: MSYS2 only)
	TMP=$(CURDIR)/$(dir $@)tmp $(CC) $(GAMELIB_LDFLAGS) -o $@.tmp @$@.rsp
	mv -f $@.tmp $@
	echo $(GAMELIB_FULL_ID) > $@.id

$(B)/rt/ui/%.o: runtime/ui/%.mm $(RT_HDRS)
	@mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) $(UIFLAGS) -c $< -o $@

$(B)/rt/ui/launcher.o: runtime/ui/assets/backdrop_data.h runtime/ui/assets/fonts_data.h
$(B)/rt/ui/menu.o: runtime/ui/assets/fonts_data.h
$(B)/rt/nvn/texpatch.o: runtime/nvn/assets/prompt_icons_data.h

$(B)/imgui/%.o: $(IMGUI)/%.cpp
	@mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) -c $< -o $@

$(B)/imgui/imgui_impl_%.o: $(IMGUI)/backends/imgui_impl_%.cpp
	@mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) -c $< -o $@

$(B)/imgui/imgui_impl_metal.o: $(IMGUI)/backends/imgui_impl_metal.mm
	@mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) -fobjc-arc -c $< -o $@

# `make gen`: the Rust skywardgen (builder/crates/skywardgen): it lifts every discovered function to .ll units.
SKYWARDGEN_BIN := builder/target/debug/skywardgen$(if $(filter windows,$(PLATFORM)),.exe)
gen:
	@cargo build -q --manifest-path builder/Cargo.toml -p skywardgen
	$(SKYWARDGEN_BIN) sdk extracted/exefs/sdk 0x7040000000 $(GEN)/sdk --hle runtime/hle/hle_symbols.txt $(GENSIMD)
	$(SKYWARDGEN_BIN) main extracted/exefs/main 0x7000000000 $(GEN)/main $(GENSIMD) $(if $(wildcard build/hot_funcs.txt),--hot build/hot_funcs.txt)
	@if [ -f extracted/exefs/subsdk0 ]; then $(SKYWARDGEN_BIN) subsdk0 extracted/exefs/subsdk0 0x702d033000 $(GEN)/subsdk0 $(GENSIMD); fi
	@if [ -f extracted/exefs/subsdk1 ]; then $(SKYWARDGEN_BIN) subsdk1 extracted/exefs/subsdk1 0x702d9fb000 $(GEN)/subsdk1 $(GENSIMD); fi

gen-objs: $(GEN_OBJ)

# Runtime objects only (no generated code, no link): quick compile check
runtime-objs: $(RT_OBJ) $(BACKEND_OBJ) $(UI_OBJ)

$(B)/rt/platform/windows_rc.o: runtime/platform/windows.rc docs/icon/icon.ico runtime/platform/windows.manifest runtime/ui/launcher.mm
	@mkdir -p $(dir $@)
	$(WINDRES) '-DAPP_VERSION_STR=\"$(VERSION)\"' -DAPP_VERSION_NUM=$(shell echo '$(VERSION)' | sed -nE 's/^v?([0-9]+)\.([0-9]+)\.([0-9]+).*/\1,\2,\3,0/p;t;s/.*/0,0,0,0/p') -I docs/icon -I runtime/platform -O coff $< -o $@

VERSION  := $(shell sed -n 's/^\#define LARECOMP_VERSION "\(.*\)"/\1/p' runtime/ui/launcher.mm)

# macOS: build/SkywardRecomp.app, runs on macOS $(APP_MIN)+: the game rebuilt for that in build/mac15 against build/deps
# (`make deps`: SDL3, LGPL FFmpeg, Python, from pinned sources), the generator helper when built
# (`make gen-helper` after `make deps`), packaged by tools/bundle_macos.sh. No game files or fonts.
APP_MIN  := 15.0
APP_B    := build/mac15
deps:
	MACOS_MIN=$(APP_MIN) tools/build_deps_macos.sh
app:
	@[ -f build/deps/lib/libSDL3.0.dylib ] || { echo "make deps first"; exit 1; }
	$(MAKE) B=$(APP_B) MACOS_MIN=$(APP_MIN) DEPS=$(CURDIR)/build/deps $(APP_B)/skywardrecomp
	MACOS_MIN=$(APP_MIN) tools/bundle_macos.sh $(APP_B)/skywardrecomp

# macOS release disk image (the .app + an Applications shortcut to drag it onto): build/dist/SkywardRecomp-<v>-macOS.dmg
dmg: app
	tools/make_dmg.sh

# Windows: build/dist/SkywardRecomp-<version>-windows.zip, top folder "SkywardRecomp/": the exe, the game package
# extractor (make extract-helper) and what the start screen builds the game code with on the player's machine (make
# gen-helper, tools/fetch_zig.sh slimmed by tools/zig_slim.sh into zig.7z (its runtime built ahead of time), gamelib-src/, the
# exe's import library)
# and the DLLs they load (runs without MSYS2). No game code. The exe is a release build in $(WIN_B):
# linked against the LGPL FFmpeg from `make deps-windows` (MSYS2's is a GPLv3 build) and without a console window
# (RELEASE=1: the log goes next to the exe - skywardrecomp.log is the latest run, plus up to five recent
# skywardrecomp-backup-*.log - and fatal errors show a message box). Its DLLs are looked up
# with build/deps-win/bin first (the FFmpeg DLL names are the same as MSYS2's GPL ones). vulkan-1.dll is left
# out: every Vulkan driver installs the loader in System32. Saves, seeds and game files go next to the exe at run time.
# Needs: Windows 10+ x64, a Vulkan 1.3 driver, an AVX2 CPU (GENARCH x86-64-v3; checked at startup).
DIST     := build/dist/SkywardRecomp$(if $(filter aarch64,$(ARCH)),-aarch64,)
WIN_B    := build/win-release$(if $(filter aarch64,$(ARCH)),-aarch64,)
DEPS_WIN := build/deps-win$(if $(filter aarch64,$(ARCH)),-aarch64,)
deps-windows:
	$(if $(filter aarch64,$(ARCH)),tools/build_deps_windows_arm64.sh,tools/build_deps_windows.sh)
dist:
	@[ -f $(DEPS_WIN)/lib/libavcodec.dll.a ] || { echo "make deps-windows first (LGPL FFmpeg, $(ARCH))"; exit 1; }
	@[ -d build/helper/skywardgen ] || { echo "make gen-helper first (the game code generator)"; exit 1; }
	@[ -x build/zig/zig.exe ] || { echo "tools/fetch_zig.sh first (ZIG_TARGET=$(ARCH)-windows)"; exit 1; }
	$(MAKE) B=$(WIN_B) DEPS=$(CURDIR)/$(DEPS_WIN) RELEASE=1 $(WIN_B)/skywardrecomp.exe
	! nm $(WIN_B)/skywardrecomp.exe | grep ' f_70' >/dev/null  # (no game code inside)
	rm -rf build/dist && mkdir -p "$(DIST)/gamelib-src"
	cp $(WIN_B)/skywardrecomp.exe $(WIN_B)/skywardrecomp.dll.a "$(DIST)/"
	ZIG_MACHINE=$(if $(filter aarch64,$(ARCH)),arm64,i386:x86-64) tools/zig_slim.sh $(strip $(filter-out -Iruntime,$(GENFLAGS)))  # (zig with its runtime built ahead of time)
	cp -R build/helper/skywardgen "$(DIST)/"
	cp -R build/helper/skywardextract "$(DIST)/"  # (the .nsp / .xci extractor "Set Up Game" runs: built with the exe)
	cp build/zig-slim.7z "$(DIST)/zig.7z"
	cp runtime/cpu.h runtime/simd.h runtime/simd_fp.h runtime/gamelib.h runtime/codemods.h runtime/simd_ffi.c runtime/simd_ffi.h runtime/excl_ffi.c runtime/excl_ffi.h tools/gamelib_entry.c runtime/hle/hle_symbols.txt \
	    "$(DIST)/gamelib-src/"
	cp docs/icon/icon_1024.png "$(DIST)/icon.png"
	cp third_party/fonts/Baloo2/OFL.txt "$(DIST)/Baloo2-OFL.txt"  # (start screen font, inside the exe: runtime/ui/assets/fonts_data.h)
	cp third_party/fonts/DejaVu/DejaVuSans.ttf third_party/fonts/DejaVu/DejaVuSans-Bold.ttf "$(DIST)/"  # (last-resort fonts, free license)
	cp third_party/fonts/DejaVu/LICENSE "$(DIST)/DejaVu-LICENSE.txt"
	cp third_party/fonts/MaterialDesignIcons/LICENSE "$(DIST)/MaterialDesignIcons-LICENSE.txt"  # (launcher icons, inside the exe)
	cp runtime/renhdrum/LICENSE-MIT "$(DIST)/RenHDrum-LICENSE.txt"  # (RenHDrum is inside the exe: runtime/hd_rumble_embed.c)
	@$(if $(filter aarch64,$(ARCH)),,[ -s $(B)/renhdrum/renhdrum.dll ] || echo "WARNING: RenHDrum was not embedded (tools/fetch_renhdrum.sh failed): this build offers the download in Controls instead")
	cp README.md LICENSE "$(DIST)/"  # (licenses and source links of the bundled components: README "License")
	[ -f "$(DEPS_WIN)/dav1d-COPYING" ] && cp "$(DEPS_WIN)/dav1d-COPYING" "$(DIST)/" || true  # (BSD-2-Clause: the AV1 decoder)
	cp -R third_party/reshade_defaults "$(DIST)/reshade-defaults"  # (starter ReShade set, MIT; runtime/reshade_import.h reshade_import_seed)
	# NVIDIA DLSS / DLSS Frame Generation and AMD FSR runtimes are the player's download, not in the zip:
	# nvngx_dlss.dll / nvngx_dlssg.dll go beside the exe or in the data folder; AMD's signed amd_fidelityfx_*_vk.dll
	# beside the exe or in <data folder>/fsr. The build still compiles the DLSS engine in when LARECOMP_NGX_SDK is set
	# (the release workflows fetch the SDK to build, not to ship).
	# RecompLauncher's setup (recomplauncher.json): the launcher re-runs the setup step itself after every new release
	cp recomplauncher.json "$(DIST)/recomplauncher.json"
	# ARM64: copy DLLs from the target prefixes explicitly; ldd on a cross-built ARM64 exe cannot resolve them on x64.
ifeq ($(filter aarch64,$(ARCH)),aarch64)
	@for d in "$(DEPS_WIN)/bin" /c/msys64/clangarm64/bin; do \
	    [ -d "$$d" ] || continue; \
	    for f in "$$d"/*.dll; do \
	        [ -f "$$f" ] || continue; \
	        [ "$$(basename "$$f")" = vulkan-1.dll ] && continue; \
	        cp -u "$$f" "$(DIST)/"; \
	    done; \
	done
else
	PATH="$(CURDIR)/build/deps-win/bin:$$PATH" ldd $(WIN_B)/skywardrecomp.exe | awk '(/ucrt64/ || /deps-win/) && !/vulkan-1/ {print $$3}' | sort -u | \
	    xargs -I{} cp -u {} "$(DIST)/"
endif
	! ls "$(DIST)" | grep -iE 'x264|x265|xvid|postproc'  # (no GPL codec libraries in the release)
	# (no path of this machine inside: build/deps-win, debug info, zig's runtime. Not on CI: its paths name no one)
	if [ "$${CI:-}" != true ]; then \
	    case "$$(basename "$$(cygpath -u "$$USERPROFILE")")" in runner|runneradmin) h= ;; *) h=$$(cygpath -m "$$USERPROFILE") ;; esac; \
	    ! grep -rlaiF -e "$(CURDIR)" -e "$$(cygpath -m '$(CURDIR)')" -e "$$(cygpath -w '$(CURDIR)')" \
	        $${h:+-e "$$h" -e "$$(cygpath -w "$$h")"} "$(DIST)"; fi
	cd build/dist && if command -v zip >/dev/null; then zip -qr "SkywardRecomp-$(VERSION)-windows$(if $(filter aarch64,$(ARCH)),-aarch64,).zip" "$(notdir $(DIST))"; \
	    else /c/Windows/System32/tar.exe -a -cf "SkywardRecomp-$(VERSION)-windows$(if $(filter aarch64,$(ARCH)),-aarch64,).zip" "$(notdir $(DIST))"; fi
	@echo "build/dist/SkywardRecomp-$(VERSION)-windows$(if $(filter aarch64,$(ARCH)),-aarch64,).zip"

# (panic messages name source files: not with this machine's folders)
HELPER_HOME := $(or $(CARGO_HOME),$(if $(filter windows,$(PLATFORM)),$(shell cygpath -w "$$USERPROFILE/.cargo"),$(HOME)/.cargo))
HELPER_RUSTFLAGS := $(if $(word 2,$(HELPER_HOME)),,--remap-path-prefix=$(HELPER_HOME)=cargo)  # (RUSTFLAGS takes no spaces)

# The game code generator: the Rust skywardgen binary (built by cargo, like extract-helper, no Python venv or
# PyInstaller), staged to build/helper/skywardgen/ and shipped as skywardgen/ next to the exe (or in the .app's
# Resources). The start screen's setup runs it on the player's own game files (runtime/gamebuild.c).
gen-helper:
	RUSTFLAGS="$(HELPER_RUSTFLAGS)" cargo build --profile dist --locked --manifest-path builder/Cargo.toml -p skywardgen
	@rm -rf build/helper/skywardgen && mkdir -p build/helper/skywardgen
	cp builder/target/dist/skywardgen$(if $(filter windows,$(PLATFORM)),.exe) build/helper/skywardgen/
	@du -sh build/helper/skywardgen

# The game package extractor: the Rust skywardextract binary (builder/crates/extractor, built by cargo — no
# and no Python venv on this path). Staged to build/helper/skywardextract/, shipped as skywardextract/ next to the exe
# (or in the .app's Resources), with tools/data/ beside the exe — the first layout its data-dir resolution
# prefers. The start screen's setup runs it on a picked .nsp (runtime/ui/launcher.mm, extract_nsp).
extract-helper:
	RUSTFLAGS="$(HELPER_RUSTFLAGS)" cargo build --profile dist --locked --manifest-path builder/Cargo.toml -p skyward-extractor
	@rm -rf build/helper/skywardextract && mkdir -p build/helper/skywardextract/tools/data
	cp builder/target/dist/skywardextract$(if $(filter windows,$(PLATFORM)),.exe) build/helper/skywardextract/
	cp tools/data/expected-v*.json build/helper/skywardextract/tools/data/
	@du -sh build/helper/skywardextract

# Built with the executable (order-only: a new extractor doesn't relink the app), so every build - a source checkout's
# too - has what the start screen's "Set Up Game" runs; before, only the release jobs built it, and a checkout's setup
# stopped at "The extractor is missing"
EXTRACT_HELPER := build/helper/skywardextract/skywardextract$(if $(filter windows,$(PLATFORM)),.exe)
$(EXTRACT_HELPER): builder/crates/extractor/Cargo.toml $(wildcard builder/crates/extractor/src/*.rs builder/crates/extractor/src/*/*.rs) \
                   builder/Cargo.lock $(wildcard tools/data/expected-v*.json)
	$(MAKE) extract-helper
# The game code generator ("Set Up Game" runs it, runtime/gamebuild.c): built with the executable too, for the same
# reason, staged where a source checkout's find_tools looks (build/helper/skywardgen)
GEN_HELPER := build/helper/skywardgen/skywardgen$(if $(filter windows,$(PLATFORM)),.exe)
$(GEN_HELPER): builder/Cargo.lock builder/crates/skywardgen/Cargo.toml $(wildcard builder/crates/skywardgen/src/*.rs builder/crates/skywardgen/src/*/*.rs) \
               $(wildcard builder/crates/build-tools/src/*.rs)
	$(MAKE) gen-helper
$(EXE): | $(EXTRACT_HELPER) $(GEN_HELPER)

# Linux: build/dist/SkywardRecomp-<version>-linux-<arch>.AppImage, built in Ubuntu 22.04 containers (podman) with SDL3, LGPL
# FFmpeg, shaderc and the seed generator helper inside; the Vulkan loader and GPU drivers are the system's.
# `make appimage` (ARCH: this machine's, or aarch64 cross-compiled), `make appimages` both. See docs/linux.md.
appimage:
	tools/linux/appimage.sh $(ARCH)
appimages:
	tools/linux/appimage.sh x86_64
	tools/linux/appimage.sh aarch64
.PHONY: dmg all gen gen-helper extract-helper gen-objs runtime-objs deps deps-windows app dist appimage appimages test_texpack test_audio_downmix test_fatal_timeout test-builder test-repo

build/test_shaders: tools/test_shaders.m runtime/nvn/maxwell/translate.c runtime/nvn/maxwell/shader.h
	clang -O1 -fobjc-arc -framework Metal -framework Foundation -o $@ tools/test_shaders.m runtime/nvn/maxwell/translate.c

test_audio_downmix:
	mkdir -p build
	clang -O1 -std=gnu11 -Wall -I. -o build/test_audio_downmix tools/test_audio_downmix.c -lm
	./build/test_audio_downmix

# (the harness checks the kill was the watchdog's own and came within seconds, which make cannot see in an exit code)
test_fatal_timeout:
	cargo test --manifest-path builder/Cargo.toml -p skyward-repotests --test native_tests fatal_timeout

test_mouse_drag:
	mkdir -p build
	clang -O1 -std=gnu11 -Wall -I. -Iruntime -o build/test_mouse_drag tools/test_mouse_drag.c
	./build/test_mouse_drag

# The Rust builder's tests (builder/: the cargo workspace without the repo tests, which need the app's own build dependencies).
test-builder:
	cargo test --workspace --exclude skyward-repotests --manifest-path builder/Cargo.toml

# The repo's own tests, once Python scripts (tools/test_*.py): compile-and-run C checks, source rules, fixtures and the build
# scheduler, in builder/crates/repotests (SDL3, FFmpeg, libarchive, libcurl, zlib and SPIR-V headers; DEPS=<SDL3 prefix>).
test-repo:
	cargo test --manifest-path builder/Cargo.toml -p skyward-repotests
test_texpack:
	mkdir -p build
	clang -O1 -std=c11 -Wall -I. -Iruntime -Iruntime/nvn -o build/test_xxh3_128 tools/test_xxh3_128.c runtime/nvn/xxh3_128.c
	clang -O1 -std=c11 -Wall -I. -Iruntime -Iruntime/nvn -o build/test_texpack_packs tools/test_texpack_packs.c runtime/nvn/texpack_packs.c -lz
	./build/test_xxh3_128
	./build/test_texpack_packs
