// Game-free probe for the ReShade FX compile path (runtime/nvn/vulkan/reshade/fx_compile, fx_preset, fx_files) over
// the vendored parser. No Vulkan device: only the compiler and the preset parser run. Driven by builder/crates/repotests/tests/reshade_fx.rs.
//   fx_probe compile <shader root> <name.fx>   prints "technique N passes", "pass i tex samp", "texture NAME WxH"
//   fx_probe preset <shader root> <preset.ini> resolves each technique the way fx_runtime does, prints "ok N" or the
//                                              message it would show
// Exit 0 on success, 1 on a failure (message on stderr / stdout as above).
#include "fx_files.h"
#include "fx_preset.h"

#include <iostream>

using namespace rt::reshade;
namespace fs = std::filesystem;

static const FxCompileOptions options{1920, 1080, 60000, 1, 28, 8};

static int compile(const fs::path& root, const fs::path& name) {
    bool ambiguous = false;
    const auto path = fx_shader(root, name, ambiguous);
    if (path.empty()) {
        std::cerr << "Missing shader " << name.string() << '\n';
        return 1;
    }
    std::string diagnostics;
    const auto fx = compile_fx(path, {root}, options, diagnostics);
    std::cerr << diagnostics;
    if (!fx) return 1;
    for (const auto& tech : fx->module.techniques) {
        std::cout << "technique " << tech.name << ' ' << tech.passes.size() << '\n';
        int i = 0;
        for (const auto& pass : tech.passes) {
            std::cout << "pass " << i++ << ' ' << pass.texture_bindings.size() << ' ' << pass.sampler_bindings.size() << '\n';
            // A graphics pass needs both stages as real SPIR-V (magic number first).
            for (const auto* entry : {&pass.vs_entry_point, &pass.ps_entry_point}) {
                bool found = false;
                for (const auto& s : fx->shaders)
                    found |= s.name == *entry && s.spirv.size() > 5 && s.spirv.front() == 0x07230203;
                if (!found) {
                    std::cerr << "no SPIR-V for " << *entry << '\n';
                    return 1;
                }
            }
        }
    }
    for (const auto& t : fx->module.textures) std::cout << "texture " << t.name << ' ' << t.width << 'x' << t.height << '\n';
    return 0;
}

// Same lookups and messages as fx_runtime's preset loop, minus the GPU work.
static int preset(const fs::path& root, const fs::path& ini) {
    std::string diagnostics;
    const auto p = load_preset(root, ini, diagnostics);
    if (!p) {
        std::cout << diagnostics << '\n';
        return 1;
    }
    for (const auto& id : p->techniques) {
        bool ambiguous = false;
        const auto path = fx_shader(root, id.shader, ambiguous);
        if (path.empty()) {
            std::cout << "Missing shader " << id.shader << '\n';
            return 1;
        }
        const auto fx = compile_fx(path, {root}, options, diagnostics, preset_definitions(*p, path.filename().string()));
        if (!fx) {
            std::cout << diagnostics;
            return 1;
        }
        bool found = false;
        for (const auto& t : fx->module.techniques) found |= t.name == id.name && !t.passes.empty();
        if (!found) {
            std::cout << "Missing technique " << id.name << " in " << id.shader << '\n';
            return 1;
        }
        std::cout << "ok " << id.name << '\n';
    }
    return 0;
}

int main(int argc, char** argv) {
    if (argc != 4) return 2;
    const std::string mode = argv[1];
    if (mode == "compile") return compile(argv[2], argv[3]);
    if (mode == "preset") return preset(argv[2], argv[3]);
    return 2;
}
