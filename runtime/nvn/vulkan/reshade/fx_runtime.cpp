// Longshot's fx_runtime.cpp (GPL-3.0), used here under MIT per the owner's 2026-11-25 exception.
#include "fx_runtime.h"

#include "fx_files.h"
#include "fx_pipeline_cache.h"
#include "fx_preset.h"
#include "fx_texture.h"

// vk.h, record.h and paths.h declare the runtime's C functions (see fx_pipeline_cache.cpp); the device, the recorder
// and the data root come from there instead of Longshot's dev/vk_internal.h and vk_paths.h.
extern "C" {
#include "../../../game_addresses.h"
#include "../../../paths.h"
#include "../../../reshade_import.h"
#include "../record.h"
#include "../vk.h"
}

#include <algorithm>
#include <array>
#include <charconv>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <future>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <random>
#include <utility>

namespace rt::reshade {

std::atomic<bool> enabled{false};
std::atomic<bool> needs_tick{false};
std::atomic<bool> depth_requested{false};

namespace {

namespace fs = std::filesystem;
constexpr int user_preset = 1;  // the only preset here: the file named by presets/selected.txt
// The backend has no VK_KHR_push_descriptor: Longshot's per-pass push set is a regular set allocated from the current
// submission (vk_alloc_set) and written through rec_UpdateDescriptorSets, so the real limit is the backend's descriptor
// sets, not dev.max_push_descriptors. A pass with more sampled textures than render() writes at once is refused.
constexpr size_t max_sampled_textures = 32;
constexpr VkFormat sdr_format = VK_FORMAT_R8G8B8A8_SRGB;
constexpr VkFormat code_format = VK_FORMAT_R8G8B8A8_UNORM;
constexpr VkFormat hdr_format = VK_FORMAT_R16G16B16A16_SFLOAT;
constexpr VkShaderStageFlags graphics = VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_FRAGMENT_BIT;
constexpr VkImageSubresourceLayers color_layers{VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
static std::atomic<bool> preview_bypassed{false};
static DepthProvider depth_provider = nullptr;
static std::atomic<int> depth_orientation{-1};  // 1 reversed, 0 standard, -1 not known yet

struct Scene {
    uint32_t width, height;
    VkFormat format;
    bool hdr;
    bool depth_reversed = false;
    bool operator==(const Scene& other) const {
        return width == other.width && height == other.height && format == other.format && hdr == other.hdr &&
               depth_reversed == other.depth_reversed;
    }
    bool operator!=(const Scene& other) const { return !(*this == other); }
};

struct Image {
    VkImage image{};
    VmaAllocation allocation{};
    VkImageView code{}, srgb{};    // sampling: every mip level (srgb only for RGBA8)
    VkImageView code0{}, srgb0{};  // level 0 only, for rendering (made when levels > 1)
    VkFormat format = sdr_format;  // the image's format; RGBA8_SRGB keeps the UNORM/SRGB view pair
    VkFormat code_view_format = code_format;
    uint32_t width = 0, height = 0, levels = 1;

    ~Image() {
        for (VkImageView view : {code, srgb, code0, srgb0})
            if (view) vkDestroyImageView(g_vk.dev, view, nullptr);
        if (image) vmaDestroyImage(g_vk.vma, image, allocation);
    }
    Image() = default;
    Image(const Image&) = delete;
    Image& operator=(const Image&) = delete;

    VkImageView attachment_code() const { return code0 ? code0 : code; }
    VkImageView attachment_srgb() const { return srgb0 ? srgb0 : srgb; }

    bool make(uint32_t w, uint32_t h, VkImageUsageFlags usage, VkFormat image_format = sdr_format,
              uint32_t mip_levels = 1) {
        const bool srgb_pair = image_format == sdr_format;
        VkImageCreateInfo ci{VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
        if (srgb_pair) ci.flags = VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT;
        ci.imageType = VK_IMAGE_TYPE_2D;
        ci.format = image_format;
        ci.extent = {w, h, 1};
        this->width = w;
        this->height = h;
        this->levels = mip_levels;
        this->format = image_format;
        ci.mipLevels = mip_levels;
        ci.arrayLayers = 1;
        ci.samples = VK_SAMPLE_COUNT_1_BIT;
        ci.tiling = VK_IMAGE_TILING_OPTIMAL;
        ci.usage = usage;
        ci.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
        VmaAllocationCreateInfo ai{};
        ai.usage = VMA_MEMORY_USAGE_AUTO_PREFER_DEVICE;
        if (vmaCreateImage(g_vk.vma, &ci, &ai, &image, &allocation, nullptr) != VK_SUCCESS) return false;
        VkImageViewCreateInfo vi{VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO};
        vi.image = image;
        vi.viewType = VK_IMAGE_VIEW_TYPE_2D;
        vi.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, mip_levels, 0, 1};
        code_view_format = vi.format = srgb_pair ? code_format : image_format;
        if (vkCreateImageView(g_vk.dev, &vi, nullptr, &code) != VK_SUCCESS) return false;
        if (srgb_pair) {
            vi.format = sdr_format;
            if (vkCreateImageView(g_vk.dev, &vi, nullptr, &srgb) != VK_SUCCESS) return false;
        }
        if (mip_levels == 1) return true;
        vi.subresourceRange.levelCount = 1;
        if (!srgb_pair) return vkCreateImageView(g_vk.dev, &vi, nullptr, &code0) == VK_SUCCESS;
        vi.format = code_format;
        if (vkCreateImageView(g_vk.dev, &vi, nullptr, &code0) != VK_SUCCESS) return false;
        vi.format = sdr_format;
        return vkCreateImageView(g_vk.dev, &vi, nullptr, &srgb0) == VK_SUCCESS;
    }
};

struct Buffer {
    VkBuffer buffer{};
    VmaAllocation allocation{};
    void* mapped = nullptr;  // kept mapped when make(..., true): a uniform block rewritten every frame
    ~Buffer() {
        if (mapped) vmaUnmapMemory(g_vk.vma, allocation);
        if (buffer) vmaDestroyBuffer(g_vk.vma, buffer, allocation);
    }
    Buffer() = default;
    Buffer(const Buffer&) = delete;
    Buffer& operator=(const Buffer&) = delete;

    bool make(const uint8_t* bytes, size_t size, VkBufferUsageFlags usage, bool keep_mapped = false) {
        VkBufferCreateInfo bi{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
        bi.size = size;
        bi.usage = usage;
        bi.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
        VmaAllocationCreateInfo ai{};
        ai.usage = VMA_MEMORY_USAGE_AUTO;
        ai.flags = VMA_ALLOCATION_CREATE_HOST_ACCESS_SEQUENTIAL_WRITE_BIT;
        if (vmaCreateBuffer(g_vk.vma, &bi, &ai, &buffer, &allocation, nullptr) != VK_SUCCESS) return false;
        void* map = nullptr;
        if (vmaMapMemory(g_vk.vma, allocation, &map) != VK_SUCCESS) return false;
        std::memcpy(map, bytes, size);
        if (keep_mapped) mapped = map;
        else vmaUnmapMemory(g_vk.vma, allocation);
        return vmaFlushAllocation(g_vk.vma, allocation, 0, size) == VK_SUCCESS;
    }
};

struct Binding {
    uint32_t binding;
    VkSampler sampler;
    bool srgb;
    bool depth;
    const Image* image;  // null for this pass's COLOR input
    const Image* copy;   // a resource this pass also writes: its previous content, blitted into `image` first
};

struct Pass {
    std::vector<Binding> bindings;
    VkDescriptorSetLayout samples{};
    VkPipelineLayout layout{};
    VkPipeline pipeline{};
    VkBuffer uniform_buffer{};  // set 0, binding 0 (this effect's uniforms)
    VkDeviceSize uniform_size = 0;
    bool srgb_write = false;
    bool copy_scene = false;
    VkAttachmentLoadOp load = VK_ATTACHMENT_LOAD_OP_CLEAR;
    std::array<Image*, 4> targets{};  // named render targets; target_count == 0: the ping-pong scene buffer
    uint32_t target_count = 0;
    size_t technique = 0;  // the index of the technique's first pass: passes of one technique share it

    ~Pass() {
        if (pipeline) vkDestroyPipeline(g_vk.dev, pipeline, nullptr);
        if (layout) vkDestroyPipelineLayout(g_vk.dev, layout, nullptr);
        if (samples) vkDestroyDescriptorSetLayout(g_vk.dev, samples, nullptr);
        for (const auto& b : bindings) vkDestroySampler(g_vk.dev, b.sampler, nullptr);
    }
};

struct Resource {
    Image image;
    std::unique_ptr<Image> shadow;  // previous content, for a pass that reads a texture it also writes
    std::unique_ptr<Buffer> upload;
    bool ready = false;  // a file or a target written by an earlier pass of this effect
};

// A uniform ReShade supplies itself; the block's memory stays mapped so each frame replaces the value.
enum class SourceKind { frametime, framecount, random, pingpong, key, skyward_palette, skyward_palette_flags, unsupported };
struct SourceUniform {
    uint32_t offset = 0;
    bool is_float = false;
    SourceKind kind = SourceKind::frametime;
    uint32_t count = 1;        // vector components (a float2 pingpong uniform fills both)
    int32_t min = 0, max = 0;  // a "random" uniform's bounds
};
struct UniformBlock {
    Buffer* data = nullptr;
    uint32_t size = 0;
    std::vector<SourceUniform> sources;
};

struct Program {
    Scene scene{};
    Image scene_ping[2];
    bool initialized = false;
    bool depth = false;
    bool depth_skip_logged = false;
    std::vector<std::string> skipped;  // techniques left out at prepare: a pass the Vulkan path cannot draw
    uint64_t uploaded_at = 0;
    size_t resource_bytes = 0;
    uint64_t budget = 0;  // what the preset may add, taken once at its first resource (before any of its own)
    bool budget_taken = false;
    VkDescriptorSetLayout uniforms{};
    std::vector<std::unique_ptr<Buffer>> buffers;
    std::vector<UniformBlock> uniform_blocks;
    std::vector<std::unique_ptr<Resource>> resources;
    std::vector<Image*> zero_init;  // sampled before any pass wrote them: cleared once at the first frame
    std::vector<std::unique_ptr<Pass>> passes;

    ~Program() {
        passes.clear();
        if (uniforms) vkDestroyDescriptorSetLayout(g_vk.dev, uniforms, nullptr);
    }
};

struct Request {
    int preset = 0;
    std::string name;
    uint64_t revision = 0;
};

struct Prepared {
    uint64_t revision;
    Scene scene;
    std::unique_ptr<Program> program;
    std::string message;
};

struct State {
    std::mutex mutex;
    Request request;
    std::string message;
    std::future<Prepared> work;
    std::optional<std::pair<uint64_t, Scene>> attempted;
    std::unique_ptr<Program> active;
    uint64_t active_revision = 0;
    Scene settle_scene{};                               // (the picture size last seen; a prepare waits for it to hold)
    std::chrono::steady_clock::time_point settle_at{};  // when the picture became that size
    std::optional<uint64_t> preview_start;
    bool show_requested_only = false;
    std::vector<std::pair<uint64_t, std::unique_ptr<Program>>> retired;
};

State& state() {
    // As for the renderer's other long-lived Vulkan state, the process owns the device and this state.
    static auto* const instance = new State;
    return *instance;
}

fs::path user_root() {
    const char* root = rt_data_root();
    if (!root || !*root) return {};
    return fs::u8path(root) / "reshade";
}

std::string utf8(const fs::path& path) { return path.u8string(); }  // C++17: u8string() is std::string

std::string read_selection() {
    const auto root = user_root();
    if (root.empty()) return {};
    const auto path = fx_asset(root, fs::u8path("selected.txt"));
    if (path.empty()) return {};
    const std::vector<fs::path> roots{root};
    const FxFileScope scope(roots);
    std::string name;
    if (!read_fx_file(path, name) || name.size() > 255 || name.find_first_of("/\\\r\n:") != name.npos) return {};
    return name;
}

bool blend_or_mask(const reshadefx::pass& pass) {
    return pass.blend_enable[0] || pass.render_target_write_mask[0] != 0xf;
}

bool graphics_pass(const reshadefx::pass& pass, const Scene& scene) {
    const bool scene_target = pass.render_target_names[0].empty();
    const bool empty_after_first =
        std::all_of(std::begin(pass.render_target_names) + 1, std::end(pass.render_target_names),
                    [](const auto& name) { return name.empty(); });
    // Named targets: up to four (the most the pipeline can attach). The scene target cannot share a pass with them.
    const bool empty_after_fourth =
        std::all_of(std::begin(pass.render_target_names) + 4, std::end(pass.render_target_names),
                    [](const auto& name) { return name.empty(); });
    return pass.cs_entry_point.empty() && !pass.vs_entry_point.empty() && !pass.ps_entry_point.empty() &&
           pass.num_vertices == 3 && pass.topology == reshadefx::primitive_topology::triangle_list &&
           pass.storage_bindings.empty() && !pass.stencil_enable &&
           (scene_target ? empty_after_first && ((!pass.viewport_width || pass.viewport_width == scene.width) &&
                                                 (!pass.viewport_height || pass.viewport_height == scene.height))
                         : empty_after_fourth);
}

VkBlendFactor blend_factor(reshadefx::blend_factor factor) {
    constexpr VkBlendFactor factors[] = {
        VK_BLEND_FACTOR_ZERO, VK_BLEND_FACTOR_ONE,
        VK_BLEND_FACTOR_SRC_COLOR, VK_BLEND_FACTOR_ONE_MINUS_SRC_COLOR,
        VK_BLEND_FACTOR_DST_COLOR, VK_BLEND_FACTOR_ONE_MINUS_DST_COLOR,
        VK_BLEND_FACTOR_SRC_ALPHA, VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA,
        VK_BLEND_FACTOR_DST_ALPHA, VK_BLEND_FACTOR_ONE_MINUS_DST_ALPHA,
    };
    const auto index = static_cast<unsigned>(factor);
    return index < sizeof(factors) / sizeof(factors[0]) ? factors[index] : VK_BLEND_FACTOR_MAX_ENUM;
}

VkBlendOp blend_op(reshadefx::blend_op op) {
    constexpr VkBlendOp ops[] = {VK_BLEND_OP_ADD, VK_BLEND_OP_SUBTRACT, VK_BLEND_OP_REVERSE_SUBTRACT,
                                 VK_BLEND_OP_MIN, VK_BLEND_OP_MAX};
    const auto index = static_cast<unsigned>(op) - 1;
    return index < sizeof(ops) / sizeof(ops[0]) ? ops[index] : VK_BLEND_OP_MAX_ENUM;
}

template <class T>
bool number(std::string_view value, uint8_t* to) {
    T x{};
    while (!value.empty() && (value.front() == ' ' || value.front() == '\t')) value.remove_prefix(1);
    while (!value.empty() && (value.back() == ' ' || value.back() == '\t')) value.remove_suffix(1);
    if (value.empty()) return false;
    const auto [end, error] = std::from_chars(value.data(), value.data() + value.size(), x);
    if (error != std::errc{} || end != value.data() + value.size()) return false;
    if constexpr (std::is_same<T, float>::value)
        if (!std::isfinite(x)) return false;
    std::memcpy(to, &x, sizeof(x));
    return true;
}

bool uniform_bytes(const reshadefx::uniform& u, const FxPresetSection* values, std::vector<uint8_t>& bytes) {
    const auto count = u.type.rows;
    if (!u.type.is_numeric() || u.type.is_array() || u.type.is_matrix() || count < 1 || count > 4 ||
        u.offset > bytes.size() || count * 4 > bytes.size() - u.offset) return false;
    auto* dst = bytes.data() + u.offset;
    if (u.has_initializer_value) std::memcpy(dst, u.initializer_value.as_uint, count * 4);
    if (!values) return true;
    const auto preset = values->find(u.name);
    if (preset == values->end()) return true;
    std::string_view value = preset->second;
    for (size_t i = 0; i < count; ++i) {
        const auto comma = value.find(',');
        if ((i + 1 == count) != (comma == value.npos)) return false;
        const auto item = value.substr(0, comma);
        const bool written = u.type.is_floating_point() ? number<float>(item, dst) :
                             u.type.is_signed() ? number<int32_t>(item, dst) : number<uint32_t>(item, dst);
        if (!written) return false;
        dst += 4;
        if (comma != value.npos) value.remove_prefix(comma + 1);
    }
    return true;
}

// The effect's uniform values live in a host-visible buffer bound at set 0. Longshot wrote one descriptor set from
// its own pool here; the backend's sets belong to a submission, so the set is made in render() and this keeps the
// bytes instead. Uniforms ReShade fills itself (source = "frametime", "framecount", "random") stay mapped and are
// rewritten every frame.
bool make_uniforms(Program& p, const FxEffect& effect, const FxPresetSection* values, VkBuffer& buffer,
                   VkDeviceSize& size, std::string& error) {
    if (!effect.module.total_uniform_size) return true;
    if (effect.module.total_uniform_size > 16384) return false;
    std::vector<uint8_t> bytes(effect.module.total_uniform_size);
    UniformBlock block;
    for (const auto& u : effect.module.uniforms) {
        const reshadefx::annotation* source = nullptr;
        for (const auto& annotation : u.annotations)
            if (annotation.name == "source") source = &annotation;
        if (!source) {
            if (!uniform_bytes(u, values, bytes)) {
                error = "Unsupported or invalid uniform " + u.name;
                return false;
            }
            continue;
        }
        const std::string& kind = source->value.string_data;
        SourceUniform s;
        s.kind = kind == "frametime" ? SourceKind::frametime
                 : kind == "framecount" ? SourceKind::framecount
                 : kind == "random" ? SourceKind::random : kind == "pingpong" ? SourceKind::pingpong
                                      : kind == "key" ? SourceKind::key
                                      : kind == "skyward_palette" ? SourceKind::skyward_palette
                                      : kind == "skyward_palette_flags" ? SourceKind::skyward_palette_flags
                                      : SourceKind::unsupported;
        if (s.kind == SourceKind::unsupported) {
            error = "Unsupported ReShade source \"" + kind + "\" for " + u.name;
            return false;
        }
        if ((!u.type.is_numeric() && u.type.base != reshadefx::type::t_bool) || u.type.is_array() ||
            u.type.is_matrix() || u.type.rows < 1 || u.type.rows > 4 ||
            u.offset + 4 * (uint32_t)u.type.rows > bytes.size()) {
            error = "Unsupported type for ReShade source uniform " + u.name;
            return false;
        }
        s.offset = u.offset;
        s.count = (uint32_t)u.type.rows;
        s.is_float = u.type.is_floating_point();
        for (const auto& annotation : u.annotations)
            if (annotation.name == "min") s.min = annotation.value.as_int[0];
            else if (annotation.name == "max") s.max = annotation.value.as_int[0];
        block.sources.push_back(s);
    }
    auto data = std::make_unique<Buffer>();
    if (!data->make(bytes.data(), bytes.size(), VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT, !block.sources.empty())) return false;
    block.data = data.get();
    block.size = static_cast<uint32_t>(bytes.size());
    buffer = data->buffer;
    size = static_cast<VkDeviceSize>(bytes.size());
    p.buffers.push_back(std::move(data));
    p.uniform_blocks.push_back(std::move(block));
    return true;
}

VkSamplerAddressMode address(reshadefx::texture_address_mode mode) {
    switch (mode) {
    case reshadefx::texture_address_mode::wrap: return VK_SAMPLER_ADDRESS_MODE_REPEAT;
    case reshadefx::texture_address_mode::mirror: return VK_SAMPLER_ADDRESS_MODE_MIRRORED_REPEAT;
    case reshadefx::texture_address_mode::border: return VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER;
    default: return VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE;
    }
}

using Resources = std::map<std::string, Resource*, std::less<>>;

const reshadefx::texture* find_texture(const FxEffect& effect, const std::string& unique_name) {
    for (const auto& tex : effect.module.textures)
        if (tex.unique_name == unique_name) return &tex;
    return nullptr;
}

// The device's 2D texture limit (Longshot's fixed 4096 refused the full-size resources at 2x on ultrawide: the
// picture there is 5160x2160).
uint32_t max_texture_size() {
    static const uint32_t size = [] {
        VkPhysicalDeviceProperties properties{};
        vkGetPhysicalDeviceProperties(g_vk.phys, &properties);
        return properties.limits.maxImageDimension2D ? properties.limits.maxImageDimension2D : 4096u;
    }();
    return size;
}

Resource* make_resource(Program& p, Resources& resources, const reshadefx::texture& tex,
                        const fs::path& root, std::string& error) {
    if (auto it = resources.find(tex.unique_name); it != resources.end()) return it->second;
    VkFormat format = VK_FORMAT_UNDEFINED;
    switch (tex.format) {
    case reshadefx::texture_format::rgba8: format = sdr_format; break;
    case reshadefx::texture_format::rgba16f: format = hdr_format; break;
    case reshadefx::texture_format::rg16f: format = VK_FORMAT_R16G16_SFLOAT; break;
    case reshadefx::texture_format::r16f: format = VK_FORMAT_R16_SFLOAT; break;
    default: break;
    }
    if (!tex.semantic.empty() || tex.type != reshadefx::texture_type::texture_2d || tex.levels < 1 || tex.levels > 8 ||
        tex.storage_access || format == VK_FORMAT_UNDEFINED || !tex.width || !tex.height ||
        tex.width > max_texture_size() || tex.height > max_texture_size()) {
        error = "Unsupported texture format or dimensions for " + tex.name +
                " (requires 2D RGBA8, RGBA16F, RG16F or R16F, up to 8 mip levels)";
        return nullptr;
    }
    const reshadefx::annotation* source = nullptr;
    for (const auto& annotation : tex.annotations)
        if (annotation.name == "source") source = &annotation;
    const size_t bpp = format == hdr_format ? 8 : format == VK_FORMAT_R16G16_SFLOAT ? 4 : format == VK_FORMAT_R16_SFLOAT ? 2 : 4;
    size_t bytes = 0;
    for (uint32_t level = 0; level < tex.levels; level++)  // the resource holds every level
        bytes += size_t(std::max(tex.width >> level, 1u)) * std::max(tex.height >> level, 1u) * bpp;
    // The picture shares the device-local heap with the game: what is free of three quarters of it when this preset
    // starts (taken before its first allocation), or 6144 MB if the heaps can't be read.
    if (!p.budget_taken) {
        // A preset may hold a quarter of what the device-local heaps still have free, and never more than 1536 MB: the
        // old rule let it take three quarters of the whole heap (vk_device_local_free), which one preset could fill -
        // Henrikos' at 150% render scale reached several GB, mostly full-resolution render targets the game then had to
        // share the heap with. Big presets still fit; the card keeps its memory for textures and the frame's own passes.
        const uint64_t free_now = vk_device_local_free();
        const uint64_t share = free_now == ~0ull ? (768ull << 20) : free_now / 4;
        p.budget = share < (1536ull << 20) ? share : (1536ull << 20);
        p.budget_taken = true;
        fprintf(stderr, "[vk] ReShade: resource budget %llu MB (device-local free %llu MB, three quarters of the heap was %.1f GB)\n",
                (unsigned long long)(p.budget >> 20), (unsigned long long)(free_now == ~0ull ? 0 : free_now >> 20),
                free_now == ~0ull ? 0.0 : (double)(free_now + (free_now / 3)) / 1e9);
    }
    if (p.resources.size() >= 64 || p.resource_bytes + bytes > p.budget) {
        error = "ReShade resources exceed the preset limit";
        return nullptr;
    }
    auto res = std::make_unique<Resource>();
    // Every resource may be cleared, blitted into its shadow copy or mip-generated, so it always carries the transfer
    // bits: a clear needs TRANSFER_DST and a shadow blit needs TRANSFER_SRC on the source, and those commands run on
    // the first recorded frame (a single-level render target used to miss both).
    VkImageUsageFlags usage = VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT |
                              VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    if (source) {
        if (tex.render_target || format != sdr_format) {
            error = "PNG sources require a read-only RGBA8 texture";
            return nullptr;
        }
        const auto pixels = load_png(root, fs::u8path(source->value.string_data), error);
        if (!pixels) return nullptr;
        if (pixels->width != tex.width || pixels->height != tex.height) {
            error = "Texture dimensions do not match " + tex.name;
            return nullptr;
        }
        res->upload = std::make_unique<Buffer>();
        if (!res->upload->make(pixels->rgba.data(), pixels->rgba.size(), VK_BUFFER_USAGE_TRANSFER_SRC_BIT)) return nullptr;
        res->ready = true;
        usage |= VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    } else if (tex.render_target) {
        usage |= VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
    } else {
        // A texture no enabled pass writes (a pyramid level whose pass is commented out): ReShade samples it empty.
        usage |= VK_IMAGE_USAGE_TRANSFER_DST_BIT;  // (the one-time clear in render())
    }
    VkFormatProperties properties{};
    vkGetPhysicalDeviceFormatProperties(g_vk.phys, format, &properties);
    constexpr auto required = VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT;
    if ((properties.optimalTilingFeatures & required) != required) {
        error = "This GPU cannot use format " + std::to_string((int)format) + " for " + tex.name;
        return nullptr;
    }
    if (!res->image.make(tex.width, tex.height, usage, format, static_cast<uint32_t>(tex.levels))) {
        error = "Cannot create " + tex.name;
        return nullptr;
    }
    auto* resource = res.get();
    p.resource_bytes += bytes;
    p.resources.push_back(std::move(res));
    resources.emplace(tex.unique_name, resource);
    return resource;
}

bool make_bindings(Program& program, Pass& out, const FxEffect& effect, const reshadefx::pass& in,
                   Resources& resources, const fs::path& root, std::string& error) {
    VkPhysicalDeviceProperties properties{};
    vkGetPhysicalDeviceProperties(g_vk.phys, &properties);
    if (in.sampler_bindings.size() >
        std::min<size_t>(max_sampled_textures, properties.limits.maxPerStageDescriptorSampledImages)) {
        error = "A pass sampling more than " + std::to_string(max_sampled_textures) + " textures is not supported";
        return false;
    }
    std::vector<VkDescriptorSetLayoutBinding> bindings;
    for (const auto& binding : in.sampler_bindings) {
        const auto& s = effect.module.samplers.at(binding.index);
        const auto* texture = find_texture(effect, s.texture_name);
        if (!texture || (!texture->semantic.empty() && texture->semantic != "COLOR" && texture->semantic != "DEPTH")) {
            error = "Unsupported texture input " + (texture ? texture->semantic : s.texture_name);
            return false;
        }
        const bool depth = texture->semantic == "DEPTH";
        if (depth && s.srgb) {
            error = "Depth is a linear scalar texture";
            return false;
        }
        program.depth |= depth;
        if (program.scene.hdr && texture->semantic == "COLOR" && s.srgb) {
            error = "Linear HDR COLOR cannot be sampled as sRGB";
            return false;
        }
        const Image* image = nullptr;
        const Image* copy = nullptr;
        if (texture->semantic.empty()) {
            auto* resource = make_resource(program, resources, *texture, root, error);
            if (!resource) return false;
            bool written = false;
            for (uint32_t i = 0; i < out.target_count; ++i) written |= out.targets[i] == &resource->image;
            if (written) {
                // The pass reads what it also writes (DRME keeps the previous frame): sample a copy taken just before
                // the draw, the way ReShade's Vulkan runtime duplicates the resource.
                if (resource->image.levels > 1) {
                    error = "Pass reads and writes " + texture->name + " with mip levels";
                    return false;
                }
                if (!resource->shadow) {
                    resource->shadow = std::make_unique<Image>();
                    if (!resource->shadow->make(resource->image.width, resource->image.height,
                                                VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
                                                resource->image.format)) {
                        error = "Cannot make a copy of " + texture->name;
                        return false;
                    }
                }
                image = resource->shadow.get();
                copy = &resource->image;
            } else {
                if (!resource->ready &&
                    std::find(program.zero_init.begin(), program.zero_init.end(), &resource->image) ==
                        program.zero_init.end()) {
                    // ReShade lets a pass read a texture no pass has written yet (a pyramid read as the previous
                    // frame's on the first frame); it sees an empty texture there.
                    program.zero_init.push_back(&resource->image);
                }
                image = &resource->image;
            }
            if (s.srgb && !image->srgb) {
                error = "RGBA16F texture " + texture->name + " cannot be sampled as sRGB";
                return false;
            }
        }
        if (s.filter == reshadefx::filter_mode::anisotropic) {
            error = "Anisotropic filtering is not supported";
            return false;
        }
        const auto filter = static_cast<unsigned>(s.filter);
        VkSamplerCreateInfo si{VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO};
        si.minFilter = (!depth && (filter & 0x10)) ? VK_FILTER_LINEAR : VK_FILTER_NEAREST;
        si.magFilter = (!depth && (filter & 0x4)) ? VK_FILTER_LINEAR : VK_FILTER_NEAREST;
        si.mipmapMode = (!depth && (filter & 1)) ? VK_SAMPLER_MIPMAP_MODE_LINEAR : VK_SAMPLER_MIPMAP_MODE_NEAREST;
        si.maxLod = VK_LOD_CLAMP_NONE;
        si.addressModeU = address(s.address_u);
        si.addressModeV = address(s.address_v);
        si.addressModeW = address(s.address_w);
        VkSampler sampler{};
        if (vkCreateSampler(g_vk.dev, &si, nullptr, &sampler) != VK_SUCCESS) {
            error = "Cannot create a sampler";
            return false;
        }
        out.bindings.push_back({binding.entry_point_binding, sampler, s.srgb, depth, image, copy});
        bindings.push_back({binding.entry_point_binding, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, graphics, nullptr});
    }
    VkDescriptorSetLayoutCreateInfo li{VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO};
    li.bindingCount = static_cast<uint32_t>(bindings.size());
    li.pBindings = bindings.data();
    if (vkCreateDescriptorSetLayout(g_vk.dev, &li, nullptr, &out.samples) != VK_SUCCESS) {
        error = "Cannot create a descriptor set layout";
        return false;
    }
    return true;
}

bool make_pipeline(Program& p, Pass& pass, const FxEffect& effect, const reshadefx::pass& in,
                   VkPipelineCache cache, unsigned& cache_hits, std::string& error) {
    const VkDescriptorSetLayout sets[] = {p.uniforms, pass.samples};
    VkPipelineLayoutCreateInfo li{VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
    li.setLayoutCount = 2;
    li.pSetLayouts = sets;
    if (vkCreatePipelineLayout(g_vk.dev, &li, nullptr, &pass.layout) != VK_SUCCESS) {
        error = "Cannot create the pipeline layout";
        return false;
    }

    struct Modules {
        VkShaderModule modules[2]{};
        ~Modules() {
            for (auto module : modules)
                if (module) vkDestroyShaderModule(g_vk.dev, module, nullptr);
        }
    } modules;
    const std::string* names[] = {&in.vs_entry_point, &in.ps_entry_point};
    VkPipelineShaderStageCreateInfo stages[2]{};
    for (int i = 0; i < 2; i++) {
        const FxShader* shader = nullptr;
        for (const auto& candidate : effect.shaders)
            if (candidate.name == *names[i]) shader = &candidate;
        if (!shader) {
            error = "Missing shader stage " + *names[i];
            return false;
        }
        VkShaderModuleCreateInfo sm{VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO};
        sm.codeSize = shader->spirv.size() * sizeof(uint32_t);
        sm.pCode = shader->spirv.data();
        if (vkCreateShaderModule(g_vk.dev, &sm, nullptr, &modules.modules[i]) != VK_SUCCESS) {
            error = "Cannot create the shader module " + *names[i];
            return false;
        }
        stages[i] = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO};
        stages[i].stage = i ? VK_SHADER_STAGE_FRAGMENT_BIT : VK_SHADER_STAGE_VERTEX_BIT;
        stages[i].module = modules.modules[i];
        stages[i].pName = shader->name.c_str();
    }

    VkPipelineVertexInputStateCreateInfo vi{VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
    VkPipelineInputAssemblyStateCreateInfo ia{VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO};
    ia.topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
    VkPipelineViewportStateCreateInfo vp{VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO};
    vp.viewportCount = vp.scissorCount = 1;
    VkPipelineRasterizationStateCreateInfo rs{VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO};
    rs.polygonMode = VK_POLYGON_MODE_FILL;
    rs.lineWidth = 1.0f;
    VkPipelineMultisampleStateCreateInfo ms{VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO};
    ms.rasterizationSamples = VK_SAMPLE_COUNT_1_BIT;
    const uint32_t attachments = pass.target_count ? pass.target_count : 1;
    std::array<VkPipelineColorBlendAttachmentState, 4> blends{};
    std::array<VkFormat, 4> formats{};
    for (uint32_t i = 0; i < attachments; ++i) {
        auto& blend = blends[i];
        blend.colorWriteMask = in.render_target_write_mask[i] & 0xf;
        blend.blendEnable = in.blend_enable[i];
        blend.srcColorBlendFactor = blend_factor(in.source_color_blend_factor[i]);
        blend.dstColorBlendFactor = blend_factor(in.dest_color_blend_factor[i]);
        blend.colorBlendOp = blend_op(in.color_blend_op[i]);
        blend.srcAlphaBlendFactor = blend_factor(in.source_alpha_blend_factor[i]);
        blend.dstAlphaBlendFactor = blend_factor(in.dest_alpha_blend_factor[i]);
        blend.alphaBlendOp = blend_op(in.alpha_blend_op[i]);
        if (blend.srcColorBlendFactor == VK_BLEND_FACTOR_MAX_ENUM ||
            blend.dstColorBlendFactor == VK_BLEND_FACTOR_MAX_ENUM ||
            blend.srcAlphaBlendFactor == VK_BLEND_FACTOR_MAX_ENUM ||
            blend.dstAlphaBlendFactor == VK_BLEND_FACTOR_MAX_ENUM || blend.colorBlendOp == VK_BLEND_OP_MAX_ENUM ||
            blend.alphaBlendOp == VK_BLEND_OP_MAX_ENUM) {
            error = "Unsupported blend mode";
            return false;
        }
        formats[i] = pass.srgb_write ? sdr_format
                                     : pass.target_count ? pass.targets[i]->code_view_format
                                                         : p.scene_ping[0].code_view_format;
        if (blend.blendEnable) {
            VkFormatProperties properties{};
            vkGetPhysicalDeviceFormatProperties(g_vk.phys, formats[i], &properties);
            if (!(properties.optimalTilingFeatures & VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BLEND_BIT)) {
                error = "This GPU cannot blend into format " + std::to_string((int)formats[i]);
                return false;
            }
        }
    }
    VkPipelineColorBlendStateCreateInfo cb{VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO};
    cb.attachmentCount = attachments;
    cb.pAttachments = blends.data();
    const VkDynamicState dynamics[] = {VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR};
    VkPipelineDynamicStateCreateInfo ds{VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO};
    ds.dynamicStateCount = 2;
    ds.pDynamicStates = dynamics;
    VkPipelineRenderingCreateInfo ri{VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO};
    ri.colorAttachmentCount = attachments;
    ri.pColorAttachmentFormats = formats.data();
    VkGraphicsPipelineCreateInfo gi{VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO};
    VkPipelineCreationFeedback feedback{};
    VkPipelineCreationFeedbackCreateInfo feedback_info{VK_STRUCTURE_TYPE_PIPELINE_CREATION_FEEDBACK_CREATE_INFO};
    feedback_info.pNext = &ri;
    feedback_info.pPipelineCreationFeedback = &feedback;
    gi.pNext = &feedback_info;
    gi.stageCount = 2;
    gi.pStages = stages;
    gi.pVertexInputState = &vi;
    gi.pInputAssemblyState = &ia;
    gi.pViewportState = &vp;
    gi.pRasterizationState = &rs;
    gi.pMultisampleState = &ms;
    gi.pColorBlendState = &cb;
    gi.pDynamicState = &ds;
    gi.layout = pass.layout;
    const VkResult made = vkCreateGraphicsPipelines(g_vk.dev, cache, 1, &gi, nullptr, &pass.pipeline);
    if (made == VK_SUCCESS && (feedback.flags & VK_PIPELINE_CREATION_FEEDBACK_APPLICATION_PIPELINE_CACHE_HIT_BIT))
        ++cache_hits;
    if (made != VK_SUCCESS) {
        error = "Vulkan refused the pipeline (VkResult " + std::to_string((int)made) + ")";
        return false;
    }
    return true;
}

bool make_targets(Program& p) {
    VkFormatProperties properties{};
    vkGetPhysicalDeviceFormatProperties(g_vk.phys, p.scene.format, &properties);
    constexpr auto blit = VK_FORMAT_FEATURE_BLIT_SRC_BIT | VK_FORMAT_FEATURE_BLIT_DST_BIT;
    if ((properties.optimalTilingFeatures & blit) != blit) return false;
    vkGetPhysicalDeviceFormatProperties(g_vk.phys, p.scene.hdr ? hdr_format : sdr_format, &properties);
    constexpr auto color = VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT;
    if ((properties.optimalTilingFeatures & (blit | color)) != (blit | color)) return false;
    vkGetPhysicalDeviceFormatProperties(g_vk.phys, p.scene.hdr ? hdr_format : code_format, &properties);
    if ((properties.optimalTilingFeatures & color) != color) return false;
    for (auto& image : p.scene_ping) {
        if (!image.make(p.scene.width, p.scene.height, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_SAMPLED_BIT |
                                                              VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
                        p.scene.hdr ? hdr_format : sdr_format)) return false;
    }
    VkDescriptorSetLayoutBinding binding{0, VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, 1, graphics, nullptr};
    VkDescriptorSetLayoutCreateInfo li{VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO};
    li.bindingCount = 1;
    li.pBindings = &binding;
    return vkCreateDescriptorSetLayout(g_vk.dev, &li, nullptr, &p.uniforms) == VK_SUCCESS;
}

Prepared prepare(Request request, Scene scene) {
    const auto start = std::chrono::steady_clock::now();
    Prepared result{request.revision, scene, {}, {}};
    try {
        const auto root = user_root();
        if (root.empty()) {
            result.message = "No data folder for ReShade presets";
            return result;
        }
        const auto shaders = root / shaders_folder;
        const auto preset = load_preset(root / presets_folder, fs::u8path(request.name), result.message);
        if (!preset) return result;
        if (scene.hdr != preset->linear_hdr) {
            result.message = scene.hdr ? "This preset is SDR, but the output is HDR" : "This preset needs HDR output";
            return result;
        }
        if (preset->techniques.empty() || preset->techniques.size() > 32) {
            result.message = "Select a preset with 1 to 32 enabled techniques";
            return result;
        }
        auto program = std::make_unique<Program>();
        program->scene = scene;
        if (!make_targets(*program)) {
            result.message = "Cannot make the ReShade targets on this device";
            return result;
        }
        const FxCompileOptions options{scene.width, scene.height, 60000, scene.hdr ? 2u : 1u,
                                       scene.hdr ? 10u : 28u, scene.hdr ? 16u : 8u, scene.depth_reversed};
        struct Compiled {
            FxEffect effect;
            VkBuffer uniform_buffer;
            VkDeviceSize uniform_size;
            Resources resources;
        };
        std::map<std::string, Compiled, std::less<>> compiled;
        const PipelineCache cache;
        unsigned cache_hits = 0;
        for (auto id : preset->techniques) {
            const bool unnamed_file = id.shader.empty();
            if (unnamed_file) id.shader = id.name + ".fx";
            auto it = compiled.find(id.shader);
            if (it == compiled.end()) {
                bool ambiguous = false;
                const auto path = fx_shader(shaders, fs::u8path(id.shader), ambiguous);
                if (path.empty()) {
                    if (ambiguous) result.message = "More than one " + id.shader + "; give the shader's relative path";
                    else if (unnamed_file) result.message = "Name the shader explicitly as " + id.name + "@shader.fx";
                    else result.message = "Missing shader " + id.shader + " in reshade/shaders";
                    return result;
                }
                const auto filename = utf8(path.filename());
                auto effect = compile_fx(path, std::vector<fs::path>{shaders}, options, result.message,
                                         preset_definitions(*preset, filename));
                if (!effect) return result;
                VkBuffer uniform_buffer{};
                VkDeviceSize uniform_size = 0;
                const auto settings = preset->shader_options.find(filename);
                result.message = "Cannot prepare uniforms for " + id.shader;
                if (!make_uniforms(*program, *effect, settings == preset->shader_options.end() ? nullptr : &settings->second,
                                   uniform_buffer, uniform_size, result.message)) return result;
                it = compiled.emplace(id.shader, Compiled{std::move(*effect), uniform_buffer, uniform_size, {}}).first;
            }
            auto& info = it->second;
            const reshadefx::technique* tech = nullptr;
            for (const auto& candidate : info.effect.module.techniques)
                if (candidate.name == id.name) tech = &candidate;
            if (!tech || tech->passes.empty()) {
                result.message = "Missing technique " + id.name + " in " + id.shader;
                return result;
            }
            // Build one pass; returns why it cannot be built, or "" when it is in program->passes.
            auto build_pass = [&](const reshadefx::pass& source, size_t index) -> std::string {
                const std::string where = id.name + " pass " + std::to_string(index) + ": ";
                if (scene.hdr && source.render_target_names[0].empty() && source.srgb_write_enable)
                    return "Linear HDR output cannot use SRGBWriteEnable";
                auto pass = std::make_unique<Pass>();
                pass->srgb_write = source.srgb_write_enable;
                pass->uniform_buffer = info.uniform_buffer;
                pass->uniform_size = info.uniform_size;
                std::vector<Resource*> targets;
                bool targets_ready = true;
                for (size_t i = 0; i < pass->targets.size(); ++i) {
                    if (source.render_target_names[i].empty()) continue;
                    const auto* texture = find_texture(info.effect, source.render_target_names[i]);
                    if (!texture) return where + "missing render target " + source.render_target_names[i];
                    result.message = "Cannot make the render target " + texture->name;
                    Resource* named = make_resource(*program, info.resources, *texture, root / textures_folder, result.message);
                    if (!named) return where + result.message;  // (make_resource says why)
                    if (named->upload || (source.viewport_width && source.viewport_width != named->image.width) ||
                        (source.viewport_height && source.viewport_height != named->image.height) ||
                        (!targets.empty() && (named->image.width != targets[0]->image.width ||
                                              named->image.height != targets[0]->image.height)))
                        return where + "cannot render into " + texture->name;
                    if (pass->srgb_write && !named->image.srgb)
                        return where + "RGBA16F target " + texture->name + " cannot use SRGBWriteEnable";
                    targets_ready &= named->ready;
                    targets.push_back(named);
                    pass->targets[pass->target_count++] = &named->image;
                }
                if (!source.clear_render_targets && blend_or_mask(source)) {
                    pass->copy_scene = !pass->target_count;
                    if (!pass->target_count || targets_ready) pass->load = VK_ATTACHMENT_LOAD_OP_LOAD;
                }
                result.message = "Cannot create Vulkan pipeline for " + id.name;
                const bool bound = make_bindings(*program, *pass, info.effect, source, info.resources,
                                                 root / textures_folder, result.message);
                const bool pipelined = bound && make_pipeline(*program, *pass, info.effect, source, cache.handle(),
                                                              cache_hits, result.message);
                if (!bound || !pipelined) return where + result.message;
                for (auto* target : targets) target->ready = true;
                program->passes.push_back(std::move(pass));
                return {};
            };
            // All or nothing per technique: a half-built one would write an intermediate into the picture. A compute or
            // other pass this path cannot draw, or a target it cannot make, leaves the technique out; the rest still grades.
            const size_t technique_start = program->passes.size();
            std::string skip;
            size_t pass_index = 0;
            for (const auto& source : tech->passes) {
                if (program->passes.size() >= 64) {
                    result.message = "Unsupported pass in " + id.name + " (too many passes)";
                    return result;
                }
                if (!graphics_pass(source, scene)) {
                    skip = "needs a fullscreen graphics pass (compute and others are not drawn)";
                    break;
                }
                skip = build_pass(source, pass_index++);
                if (!skip.empty()) break;
            }
            if (skip.empty())
                for (size_t i = technique_start; i < program->passes.size(); ++i) program->passes[i]->technique = technique_start;
            if (!skip.empty()) {
                program->passes.erase(program->passes.begin() + static_cast<std::ptrdiff_t>(technique_start), program->passes.end());
                program->skipped.push_back(id.name);
                fprintf(stderr, "[vk] ReShade: technique %s left out: %s\n", id.name.c_str(), skip.c_str());
            }
        }
        bool scene_written = false;
        for (const auto& pass : program->passes)
            if (!pass->target_count) scene_written = true;
        if (!scene_written) {
            result.message = "The preset does not write to the gameplay scene";
            return result;
        }
        cache.save();
        const auto elapsed = std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - start);
        fprintf(stderr, "[vk] ReShade: prepared in %.1f ms, Vulkan pipeline cache %u/%zu hits, %zu textures holding %.1f MB\n",
                elapsed.count(), cache_hits, program->passes.size(), program->resources.size(),
                (double)program->resource_bytes / (1024.0 * 1024.0));
        result.message = scene.hdr ? "Ready for linear HDR gameplay" : "Ready for SDR gameplay";
        if (!program->skipped.empty()) {
            std::string names;
            for (const auto& name : program->skipped) names += (names.empty() ? "" : ", ") + name;
            fprintf(stderr, "[vk] ReShade: Unsupported shader skipped: %s\n", names.c_str());
            result.message += ". Unsupported shader skipped: " + names;
        }
        result.program = std::move(program);
    } catch (const std::exception& e) {
        result.message = e.what();
    }
    return result;
}

void retire(State& s) {
    if (s.active) s.retired.emplace_back(vk_pending_seq(), std::move(s.active));
}

void blit_image(VkCommandBuffer cmd, VkImage from, VkImage to, uint32_t width, uint32_t height) {
    const VkOffset3D end{static_cast<int32_t>(width), static_cast<int32_t>(height), 1};
    const VkImageBlit region{color_layers, {{0, 0, 0}, end}, color_layers, {{0, 0, 0}, end}};
    rec_CmdBlitImage(cmd, from, VK_IMAGE_LAYOUT_GENERAL, to, VK_IMAGE_LAYOUT_GENERAL, 1, &region, VK_FILTER_NEAREST);
}

void blit(VkCommandBuffer cmd, VkImage from, VkImage to, const Scene& scene) {
    blit_image(cmd, from, to, scene.width, scene.height);
}

// A texture with MipLevels (Glamayre's GITexture: MipLevels=4) is rendered at level 0 only; the levels a shader reads
// with tex2Dlod are built from it, one linear blit per level, as ReShade's own runtime does.
// Between ReShade passes only what the previous pass wrote (colour attachments, mip blits, copies) has to be visible
// to the next pass (fragment shader samples, colour writes, transfers). vk_full_barrier is ALL_COMMANDS + every memory
// access, so a 46-pass preset (Henriko's, Glamayre + bloom + motion blur) paid 46 full pipeline flushes per frame,
// serialising work that already waits on the same writes; this scopes the dependency to those stages instead. The
// frame's ingress and egress still use the full barrier (the game's own image is involved there).
static void grade_barrier(VkCommandBuffer cmd) {
    VkMemoryBarrier2 mb{VK_STRUCTURE_TYPE_MEMORY_BARRIER_2};
    mb.srcStageMask = VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT | VK_PIPELINE_STAGE_2_TRANSFER_BIT;
    mb.srcAccessMask = VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT | VK_ACCESS_2_TRANSFER_WRITE_BIT;
    mb.dstStageMask = VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT | VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT |
                      VK_PIPELINE_STAGE_2_TRANSFER_BIT;
    mb.dstAccessMask = VK_ACCESS_2_SHADER_SAMPLED_READ_BIT | VK_ACCESS_2_COLOR_ATTACHMENT_READ_BIT |
                       VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT | VK_ACCESS_2_TRANSFER_READ_BIT | VK_ACCESS_2_TRANSFER_WRITE_BIT;
    VkDependencyInfo di{VK_STRUCTURE_TYPE_DEPENDENCY_INFO};
    di.memoryBarrierCount = 1;
    di.pMemoryBarriers = &mb;
    rec_CmdPipelineBarrier2(cmd, &di);
}

void generate_mips(VkCommandBuffer cmd, Image& image) {
    auto extent = [&](uint32_t level, VkOffset3D& out) {
        out = {static_cast<int32_t>(std::max(1u, image.width >> level)),
               static_cast<int32_t>(std::max(1u, image.height >> level)), 1};
    };
    for (uint32_t level = 1; level < image.levels; ++level) {
        grade_barrier(cmd);
        VkImageBlit region{};
        region.srcSubresource.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
        region.srcSubresource.mipLevel = level - 1;
        region.srcSubresource.layerCount = 1;
        extent(level - 1, region.srcOffsets[1]);
        region.dstSubresource.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
        region.dstSubresource.mipLevel = level;
        region.dstSubresource.layerCount = 1;
        extent(level, region.dstOffsets[1]);
        rec_CmdBlitImage(cmd, image.image, VK_IMAGE_LAYOUT_GENERAL, image.image, VK_IMAGE_LAYOUT_GENERAL, 1, &region,
                         VK_FILTER_LINEAR);
    }
    vk_full_barrier(cmd);
}

// Skyward Sword HD's active stage palette (dLightEnv_c::currentSpf, which the game blends between the stage's 20
// palettes by time of day and area): its blur / softness distances, the Wii's watercolor ranges. The stage's 20
// palettes are copied from palette/palette.spf (byte-swapped) to a fixed place in the main program's bss (20 x 0x208
// bytes); currentSpf is the Spf just before them (GA(SS_LIGHT_ENV_CUR_SPF)), as in the Wii's dLightEnv_c (zeldaret/ss
// d_light_env.h: currentSpf at +0x4, spfs[20] at +0x20C). In each Spf, +0x1DC: blur dist, blur diffuse, softness
// dist, softness diffuse (f32); +0x1ED: nonzero turns the effects off. Every value is checked, and anything
// implausible (or no address for this game version) reads as "no palette" (valid = 0) so the effect keeps its own
// settings.
// LARECOMP_RESHADE_GAME_PALETTE=0 turns the read off.
struct GamePalette { float soft, soft_diff, blur, blur_diff, off; bool valid; };
static GamePalette read_game_palette() {
    static const bool on = [] { const char* e = getenv("LARECOMP_RESHADE_GAME_PALETTE"); return !e || atoi(e) != 0; }();
    GamePalette g{0, 0, 0, 0, 0, false};
    const uint64_t at = g_ga ? GA(SS_LIGHT_ENV_CUR_SPF) : 0;
    if (!on || !at) return g;
    const auto* spf = reinterpret_cast<const uint8_t*>(static_cast<uintptr_t>(at));
    float v[4];
    std::memcpy(v, spf + 0x1DC, sizeof v);
    const uint8_t off = spf[0x1ED];
    for (float f : v)
        if (!std::isfinite(f) || f < -1.0e6f || f > 1.0e6f) return g;
    g.blur = v[0]; g.blur_diff = v[1]; g.soft = v[2]; g.soft_diff = v[3];
    g.off = off ? 1.0f : 0.0f;
    g.valid = g.blur > 0.0f && g.blur_diff >= 0.0f;
    static float last[5] = {-1, -1, -1, -1, -1};
    const float now[5] = {g.blur, g.blur_diff, g.soft, g.soft_diff, g.off};
    bool changed = false;
    for (int i = 0; i < 5; ++i) changed |= std::fabs(now[i] - last[i]) > 50.0f || (i == 4 && now[i] != last[i]);
    if (changed) {
        std::memcpy(last, now, sizeof last);
        fprintf(stderr, "[vk] ReShade: game palette blur %g / %g, softness %g / %g, effects %s%s\n", g.blur, g.blur_diff,
                g.soft, g.soft_diff, off ? "off" : "on", g.valid ? "" : " (not plausible: ignored)");
    }
    return g;
}

// The values ReShade fills in (source = "frametime" / "framecount" / "random") change every frame, so the blocks
// stay mapped and are rewritten here before the passes are recorded.
void update_sources(Program& p) {
    static uint64_t frame;
    static auto last = std::chrono::steady_clock::now();
    static std::mt19937 rng;
    // ReShade's "frametime" is the last frame's duration in milliseconds (REFERENCE.md), not time since start.
    const auto now = std::chrono::steady_clock::now();
    const auto frame_ms = std::chrono::duration<double, std::milli>(now - last).count();
    last = now;
    ++frame;
    for (auto& block : p.uniform_blocks) {
        if (block.sources.empty()) continue;
        auto* bytes = static_cast<uint8_t*>(block.data->mapped);
        for (const auto& source : block.sources) {
            auto write = [&](auto value) { std::memcpy(bytes + source.offset, &value, 4); };
            switch (source.kind) {
            case SourceKind::frametime:
                if (source.is_float) write(static_cast<float>(frame_ms));
                else write(static_cast<int32_t>(frame_ms));
                break;
            case SourceKind::framecount:
                if (source.is_float) write(static_cast<float>(frame));
                else write(static_cast<uint32_t>(frame));
                break;
            case SourceKind::random: {
                const auto range = static_cast<uint64_t>(source.max - source.min) + 1;
                const auto value = source.min + static_cast<int32_t>(range ? rng() % range : 0);
                if (source.is_float) write(static_cast<float>(value));
                else write(value);
                break;
            }
            case SourceKind::pingpong:
                // ReShade's pingpong source alternates 0 and 1 every frame (every component of a vector uniform).
                for (uint32_t c = 0; c < source.count; ++c) {
                    if (source.is_float) write(static_cast<float>(frame & 1));
                    else write(static_cast<uint32_t>(frame & 1));
                }
                break;
            case SourceKind::key:
                // A shader's own toggle key reads as not pressed: menus here live in the app, not in the effect.
                if (source.is_float) write(0.0f);
                else write(static_cast<uint32_t>(0));
                break;
            // skyward_palette: x = softness distance, y = softness transition, z = blur distance, w = blur transition
            // (softness first: the near zone, then the far one). skyward_palette_flags: x = valid (1 / 0), y = the
            // palette turns the effects off (1 / 0). An integer or bool uniform gets the values rounded.
            case SourceKind::skyward_palette:
            case SourceKind::skyward_palette_flags: {
                static uint64_t read_frame = ~0ull;
                static GamePalette g;
                if (read_frame != frame) { read_frame = frame; g = read_game_palette(); }
                const float vals[4] = {source.kind == SourceKind::skyward_palette ? g.soft : (g.valid ? 1.0f : 0.0f),
                                       source.kind == SourceKind::skyward_palette ? g.soft_diff : g.off,
                                       source.kind == SourceKind::skyward_palette ? g.blur : 0.0f,
                                       source.kind == SourceKind::skyward_palette ? g.blur_diff : 0.0f};
                for (uint32_t c = 0; c < source.count && c < 4; ++c) {
                    if (source.is_float) {
                        std::memcpy(bytes + source.offset + 4 * c, &vals[c], 4);
                    } else {
                        const int32_t i = static_cast<int32_t>(std::lround(vals[c]));
                        std::memcpy(bytes + source.offset + 4 * c, &i, 4);
                    }
                }
                break;
            }
            case SourceKind::unsupported: break;
            }
        }
        vmaFlushAllocation(g_vk.vma, block.data->allocation, 0, block.size);
    }
}

// LARECOMP_RESHADE_DEBUG: per second, how many DEPTH passes ran and how many were skipped for lack of a depth view.
static struct { unsigned ran, skipped, presents, with_depth; std::chrono::steady_clock::time_point t0; } depth_stats;

void render(VkCommandBuffer cmd, Program& p, VkImage image, VkImageView depth) {
    static const bool stats_on = [] { const char* e = getenv("LARECOMP_RESHADE_DEBUG"); return e && atoi(e) != 0; }();
    if (stats_on) {
        const auto now = std::chrono::steady_clock::now();
        if (depth_stats.t0 == std::chrono::steady_clock::time_point{}) depth_stats.t0 = now;
        depth_stats.presents++;
        if (depth) depth_stats.with_depth++;
        if (now - depth_stats.t0 >= std::chrono::seconds(1)) {
            fprintf(stderr, "[vk] ReShade depth/s: presents %u, depth view %u, DEPTH passes run %u, skipped %u\n",
                    depth_stats.presents, depth_stats.with_depth, depth_stats.ran, depth_stats.skipped);
            depth_stats = {};
            depth_stats.t0 = now;
        }
    }
    update_sources(p);
    if (!p.initialized) {
        std::vector<VkImageMemoryBarrier2> barriers;
        // Every mip level: generate_mips blits into levels 1+, which must already be GENERAL, not UNDEFINED.
        auto transition = [&](VkImage handle, uint32_t levels) {
            VkImageMemoryBarrier2 barrier{VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2};
            barrier.dstStageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;
            barrier.dstAccessMask = VK_ACCESS_2_MEMORY_READ_BIT | VK_ACCESS_2_MEMORY_WRITE_BIT;
            barrier.oldLayout = VK_IMAGE_LAYOUT_UNDEFINED;
            barrier.newLayout = VK_IMAGE_LAYOUT_GENERAL;
            barrier.srcQueueFamilyIndex = barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
            barrier.image = handle;
            barrier.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, levels, 0, 1};
            barriers.push_back(barrier);
        };
        for (const auto& ping : p.scene_ping) transition(ping.image, 1);
        for (const auto& resource : p.resources) {
            transition(resource->image.image, resource->image.levels);
            if (resource->shadow) transition(resource->shadow->image, 1);
        }
        VkDependencyInfo dependency{VK_STRUCTURE_TYPE_DEPENDENCY_INFO};
        dependency.imageMemoryBarrierCount = static_cast<uint32_t>(barriers.size());
        dependency.pImageMemoryBarriers = barriers.data();
        rec_CmdPipelineBarrier2(cmd, &dependency);
        for (const auto& resource : p.resources) {
            if (!resource->upload) continue;
            VkBufferImageCopy copy{};
            copy.imageSubresource = color_layers;
            copy.imageExtent = {resource->image.width, resource->image.height, 1};
            rec_CmdCopyBufferToImage(cmd, resource->upload->buffer, resource->image.image, VK_IMAGE_LAYOUT_GENERAL, 1, &copy);
            if (resource->image.levels > 1) generate_mips(cmd, resource->image);
        }
        for (Image* image : p.zero_init) {
            vk_full_barrier(cmd);
            const VkClearColorValue zero{};
            const VkImageSubresourceRange range{VK_IMAGE_ASPECT_COLOR_BIT, 0, image->levels, 0, 1};
            rec_CmdClearColorImage(cmd, image->image, VK_IMAGE_LAYOUT_GENERAL, &zero, 1, &range);
        }
        p.uploaded_at = vk_pending_seq();
        if (p.uploaded_at) needs_tick.store(true, std::memory_order_release);
        p.initialized = true;
        fprintf(stderr, "[vk] ReShade: recording %zu pass(es) at %ux%u before the HUD (%s%s)\n", p.passes.size(),
                p.scene.width, p.scene.height, p.scene.hdr ? "linear HDR" : "SDR",
                p.depth ? ", gameplay depth" : "");
    }
    vk_full_barrier(cmd);
    blit(cmd, image, p.scene_ping[0].image, p.scene);
    unsigned read = 0;
    const auto samples_depth = [](const Pass& ps) {
        return std::any_of(ps.bindings.begin(), ps.bindings.end(), [](const Binding& b) { return b.depth; });
    };
    // Without this frame's world depth a technique with a DEPTH pass is left out whole: running only its other passes
    // would combine render targets nothing wrote this frame (the blocky blue / black garbage).
    std::vector<size_t> no_depth;
    if (!depth)
        for (const auto& pass : p.passes)
            if (samples_depth(*pass)) no_depth.push_back(pass->technique);
    for (const auto& pass : p.passes) {
        if (!no_depth.empty() && std::find(no_depth.begin(), no_depth.end(), pass->technique) != no_depth.end()) {
            depth_stats.skipped++;
            if (!p.depth_skip_logged) {
                p.depth_skip_logged = true;
                fprintf(stderr, "[vk] ReShade: techniques with a depth pass skipped on frames without world depth\n");
            }
            continue;
        }
        if (depth && samples_depth(*pass)) depth_stats.ran++;
        grade_barrier(cmd);
        const auto& input = p.scene_ping[read];
        const auto& output = pass->target_count ? *pass->targets[0] : p.scene_ping[read ^ 1];
        const auto width = output.width, height = output.height;
        if (pass->copy_scene) {
            const VkImageCopy copy{color_layers, {}, color_layers, {}, {width, height, 1}};
            rec_CmdCopyImage(cmd, input.image, VK_IMAGE_LAYOUT_GENERAL, output.image, VK_IMAGE_LAYOUT_GENERAL, 1, &copy);
            grade_barrier(cmd);
        }
        // A pass reading a texture it also writes sees what was there before the draw.
        for (const auto& b : pass->bindings)
            if (b.copy) {
                grade_barrier(cmd);
                blit_image(cmd, b.copy->image, b.image->image, b.copy->width, b.copy->height);
            }
        // Set 0: this effect's uniforms. Set 1: the pass's sampled textures. Both belong to this submission; the
        // backend's descriptor sets are written and bound through rec_* (record.c's recorder thread makes the calls).
        VkDescriptorSet uniform_set{};
        if (pass->uniform_buffer) {
            uniform_set = vk_alloc_set(p.uniforms);
            const VkDescriptorBufferInfo info{pass->uniform_buffer, 0, pass->uniform_size};
            VkWriteDescriptorSet write{VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET};
            write.dstSet = uniform_set;
            write.descriptorType = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER;
            write.descriptorCount = 1;
            write.pBufferInfo = &info;
            rec_UpdateDescriptorSets(1, &write);
        }
        std::array<VkDescriptorImageInfo, max_sampled_textures> images{};
        std::array<VkWriteDescriptorSet, max_sampled_textures> writes{};
        for (size_t i = 0; i < pass->bindings.size(); ++i) {
            const auto& b = pass->bindings[i];
            const auto& texture = b.image ? *b.image : input;
            images[i] = {b.sampler, b.depth ? depth : b.srgb ? texture.srgb : texture.code, VK_IMAGE_LAYOUT_GENERAL};
            auto& w = writes[i];
            w = {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET};
            w.dstBinding = b.binding;
            w.descriptorCount = 1;
            w.descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER;
            w.pImageInfo = &images[i];
        }
        VkDescriptorSet sample_set{};
        if (!pass->bindings.empty()) {
            sample_set = vk_alloc_set(pass->samples);
            for (size_t i = 0; i < pass->bindings.size(); ++i) writes[i].dstSet = sample_set;
            rec_UpdateDescriptorSets(static_cast<uint32_t>(pass->bindings.size()), writes.data());
        }
        VkRenderingAttachmentInfo attachments[4]{};
        const uint32_t attachment_count = pass->target_count ? pass->target_count : 1;
        for (uint32_t i = 0; i < attachment_count; ++i) {
            const auto& view = pass->target_count ? *pass->targets[i] : output;
            attachments[i] = {VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO};
            attachments[i].imageView = pass->srgb_write ? view.attachment_srgb() : view.attachment_code();
            attachments[i].imageLayout = VK_IMAGE_LAYOUT_GENERAL;
            attachments[i].loadOp = pass->load;
            attachments[i].storeOp = VK_ATTACHMENT_STORE_OP_STORE;
        }
        VkRenderingInfo ri{VK_STRUCTURE_TYPE_RENDERING_INFO};
        ri.renderArea.extent = {width, height};
        ri.layerCount = 1;
        ri.colorAttachmentCount = attachment_count;
        ri.pColorAttachments = attachments;
        rec_CmdBeginRendering(cmd, &ri);
        const VkViewport viewport{0.0f, float(height), float(width), -float(height), 0.0f, 1.0f};
        const VkRect2D scissor{{0, 0}, {width, height}};
        rec_CmdSetViewport(cmd, 0, 1, &viewport);
        rec_CmdSetScissor(cmd, 0, 1, &scissor);
        rec_CmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pass->pipeline);
        if (uniform_set)
            rec_CmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pass->layout, 0, 1, &uniform_set, 0, nullptr);
        if (sample_set)
            rec_CmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pass->layout, 1, 1, &sample_set, 0, nullptr);
        rec_CmdDraw(cmd, 3, 1, 0, 0);
        rec_CmdEndRendering(cmd);
        for (uint32_t i = 0; i < pass->target_count; ++i)
            if (pass->targets[i]->levels > 1) generate_mips(cmd, *pass->targets[i]);
        if (!pass->target_count) read ^= 1;
    }
    vk_full_barrier(cmd);
    blit(cmd, p.scene_ping[read].image, image, p.scene);
    vk_full_barrier(cmd);
}

}  // namespace

void preview_bypass(bool bypass) { preview_bypassed.store(bypass, std::memory_order_relaxed); }

static void request_preset(State& s, int preset, std::string name, bool reload, bool exact) {
    s.show_requested_only = exact;
    if (!reload && s.request.preset == preset && s.request.name == name) return;
    s.request = {preset, std::move(name), s.request.revision + 1};
    s.message = preset ? "Waiting for the gameplay scene" : "Off";
    enabled.store(preset != 0, std::memory_order_release);
    if (!preset) depth_requested.store(false, std::memory_order_release);
    needs_tick.store(true, std::memory_order_release);
}

void select_off() {
    auto& s = state();
    std::lock_guard lock(s.mutex);
    if (!s.request.preset && !enabled.load(std::memory_order_acquire)) return;
    request_preset(s, 0, {}, true, false);
    const char *data = rt_data_root();
    if (data && *data) reshade_import_remember(data, false);
}

bool restore_user() {
    static std::atomic<bool> done{false};
    if (done.exchange(true, std::memory_order_acq_rel)) return enabled.load(std::memory_order_acquire);
    const char *data = rt_data_root();
    const auto root = user_root();
    if (!data || !*data || root.empty() || !reshade_import_wanted(data)) return false;
    const auto name = read_selection();
    if (name.empty()) return false;
    select_user(name);  // (validates that the preset is still staged; rewrites the state when it is)
    return enabled.load(std::memory_order_acquire);
}

void select_user(std::string name) {
    const auto root = user_root();
    if (root.empty() || fx_asset(root / presets_folder, fs::u8path(name)).empty()) return;
    const auto file = root / "selected.txt";
    const auto temporary = root / "selected.tmp";
    std::error_code error;
    if (fs::exists(fs::symlink_status(temporary, error))) fs::remove(temporary, error);
    std::ofstream out(temporary, std::ios::binary | std::ios::trunc);
    out << name;
    out.close();
    if (out) fs::rename(temporary, file, error);
    const char *data = rt_data_root();
    if (data && *data) reshade_import_remember(data, true);
    auto& s = state();
    std::lock_guard lock(s.mutex);
    request_preset(s, user_preset, std::move(name), true, false);
}

void preview_select(int preset, std::string user_file) {
    auto& s = state();
    std::lock_guard lock(s.mutex);
    if (!s.preview_start) s.preview_start = s.request.revision;
    request_preset(s, preset ? user_preset : 0, std::move(user_file), false, true);
}

void preview_end(int saved_preset) {
    auto name = saved_preset ? read_selection() : std::string{};
    auto& s = state();
    std::lock_guard lock(s.mutex);
    const bool changed = s.preview_start && *s.preview_start != s.request.revision;
    s.preview_start.reset();
    request_preset(s, saved_preset ? user_preset : 0, std::move(name), false, changed);
    preview_bypass(false);
}

std::vector<std::string> user_presets() {
    std::vector<std::string> names;
    const auto root = user_root();
    if (root.empty()) return names;
    const auto dir = root / presets_folder;
    std::error_code error;
    for (fs::directory_iterator it(dir, error), end; !error && it != end; it.increment(error)) {
        const auto filename = it->path().filename();
        if (filename.extension() == ".ini" && !fx_asset(dir, filename).empty()) names.push_back(utf8(filename));
    }
    std::sort(names.begin(), names.end());
    return names;
}

std::string user_selection() { return read_selection(); }

std::string status() {
    if (!enabled.load(std::memory_order_acquire)) return {};
    auto& s = state();
    std::lock_guard lock(s.mutex);
    return s.message;
}

void set_depth_provider(DepthProvider provider) { depth_provider = provider; }
void set_depth_orientation(int reversed) { depth_orientation.store(reversed, std::memory_order_release); }

void tick() {
    auto& s = state();
    std::lock_guard lock(s.mutex);
    if (!s.request.preset) retire(s);
    if (s.work.valid() && s.work.wait_for(std::chrono::seconds(0)) == std::future_status::ready) {
        auto done = s.work.get();
        if (s.request.preset && done.revision == s.request.revision) {
            s.message = done.message;
            if (done.program) {
                retire(s);
                s.active = std::move(done.program);
                s.active_revision = done.revision;
                depth_requested.store(s.active->depth, std::memory_order_release);
            }
            fprintf(stderr, "[vk] ReShade: %s\n", s.message.c_str());
        }
    }
    if (!s.retired.empty() || (s.active && s.active->uploaded_at)) {
        const auto completed = vk_completed_seq();
        s.retired.erase(std::remove_if(s.retired.begin(), s.retired.end(),
                                       [completed](const auto& retired) {
                                           return retired.first && retired.first <= completed;
                                       }),
                        s.retired.end());
        if (s.active && s.active->uploaded_at && s.active->uploaded_at <= completed) {
            for (const auto& resource : s.active->resources) resource->upload.reset();
            s.active->uploaded_at = 0;
        }
    }
    needs_tick.store(s.work.valid() || !s.retired.empty() || (s.active && (s.active->uploaded_at || !s.request.preset)),
                     std::memory_order_release);
}

// Starts the preparation for this picture when needed and answers whether record() would grade it now (the present
// path asks before it copies the image).
// The selected preset's file and the .fx / .fxh files under shaders/ are watched (their newest write time, once a
// second, only while a preset is on): an edit or a new shader reloads the preset without a restart. The program in
// use stays on screen until the new one is prepared (tick). Called with s.mutex held.
static void watch_files(State& s) {
    using clock = std::chrono::steady_clock;
    static clock::time_point next;
    static std::string watched;
    static auto seen = fs::file_time_type::min();
    const auto now = clock::now();
    if (now < next) return;
    next = now + std::chrono::seconds(1);
    if (s.request.preset != user_preset || s.request.name.empty()) return;
    const auto root = user_root();
    if (root.empty()) return;
    auto stamp = fs::file_time_type::min();  // (not {}: libstdc++'s file clock counts from 2174, real times are below it)
    auto take = [&stamp](const fs::path& p) {
        std::error_code error;
        const auto t = fs::last_write_time(p, error);
        if (!error && t > stamp) stamp = t;
    };
    const auto preset = fx_asset(root / presets_folder, fs::u8path(s.request.name));
    if (!preset.empty()) take(preset);
    std::error_code error;
    // The shader files are listed rarely (10 s) and only stat'ed once a second: a Henrikos pack is hundreds of files and
    // walking the whole tree every second was a stat storm on the UI thread during play. A shader added to the folder
    // still shows up, at most 10 s later.
    static std::vector<fs::path> shaders;
    static clock::time_point listed;
    if (shaders.empty() || now > listed) {
        shaders.clear();
        listed = now + std::chrono::seconds(10);
        for (fs::recursive_directory_iterator it(root / shaders_folder, fs::directory_options::skip_permission_denied,
                                                 error), end;
             !error && it != end; it.increment(error)) {
            const auto ext = it->path().extension();
            if (ext == ".fx" || ext == ".fxh") shaders.push_back(it->path());
        }
        error.clear();
    }
    for (const auto& p : shaders) take(p);
    if (watched != s.request.name) {  // (a new selection: its files as they are now are the baseline)
        watched = s.request.name, seen = stamp;
        return;
    }
    if (stamp == seen) return;
    seen = stamp;
    fprintf(stderr, "[vk] ReShade: %s or a shader changed on disk: reloading it\n", s.request.name.c_str());
    request_preset(s, user_preset, std::string(s.request.name), true, false);
}

static bool poll(TexBackend* picture, bool native_hdr) {
    // Longshot also checked the image's usage; TexBackend keeps none, and textures.c makes the present image with
    // TRANSFER_SRC | TRANSFER_DST (the present path blits from it and uploads into it).
    // SS presents R8G8B8A8 (Longshot's picture was R11G11B10); render() blits the picture into an RGBA8_SRGB ping
    // whatever it is, so any of these grades alike.
    const VkFormat format = picture ? picture->format : VK_FORMAT_UNDEFINED;
    const bool gradeable = format == VK_FORMAT_R8G8B8A8_UNORM || format == VK_FORMAT_R8G8B8A8_SRGB ||
                           format == VK_FORMAT_B10G11R11_UFLOAT_PACK32 || (native_hdr && format == hdr_format);
    if (!picture || !picture->image || picture->layers != 1 || picture->base_type != VK_IMAGE_VIEW_TYPE_2D ||
        picture->samples != VK_SAMPLE_COUNT_1_BIT || !gradeable) {
        // (once: a silently never-loading preset is this gate, so say what the picture actually is)
        static bool said;
        if (!said && picture && picture->image) {
            said = true;
            fprintf(stderr, "[vk] ReShade: the picture is not gradeable (format 0x%x, %ux%u, layers %u, samples %u, "
                            "type %d, hdr %d)\n", (unsigned)picture->format, picture->width, picture->height,
                    (unsigned)picture->layers, (unsigned)picture->samples, (int)picture->base_type, (int)native_hdr);
        }
        return false;
    }
    const Scene scene{picture->width, picture->height, picture->format, native_hdr,
                      depth_orientation.load(std::memory_order_acquire) == 1};
    auto& s = state();
    std::lock_guard lock(s.mutex);
    if (!s.request.preset) return false;
    watch_files(s);
    // The game's picture alternates between the widescreen and 16:9 sizes (interiors, menus, fades), and every size
    // needs its own prepared program - about a gigabyte of textures at 2x. Preparing on each flip rebuilt the effect
    // over and over and churned GPU memory until a device fault, so a prepare waits for a size to hold; brief flips
    // keep the running program (ungraded while the size differs) instead of rebuilding.
    if (!s.active || s.active->scene != scene) {
        const auto now = std::chrono::steady_clock::now();
        if (scene != s.settle_scene) {
            s.settle_scene = scene;
            s.settle_at = now;
            return false;
        }
        if (now - s.settle_at < std::chrono::milliseconds(2000)) return false;
    }
    const auto key = std::pair<uint64_t, Scene>{s.request.revision, scene};
    if (!s.work.valid() && (!s.attempted || *s.attempted != key)) {
        s.attempted = key;
        try {
            s.work = std::async(std::launch::async, prepare, s.request, scene);
            s.message = "Preparing ReShade preset";
            needs_tick.store(true, std::memory_order_release);
        } catch (const std::exception& e) {
            s.message = e.what();
        }
    }
    if (!s.active || s.active->scene != scene || preview_bypassed.load(std::memory_order_relaxed) ||
        (s.show_requested_only && s.active_revision != s.request.revision)) {
        static bool said;
        if (!said && s.active) {
            said = true;
            fprintf(stderr, "[vk] ReShade: not grading yet (picture %ux%u fmt 0x%x, program %ux%u fmt 0x%x)\n",
                    scene.width, scene.height, (unsigned)scene.format, s.active->scene.width, s.active->scene.height,
                    (unsigned)s.active->scene.format);
        }
        return false;
    }
    // Asked here, before the depth blit in reshade_grade: the provider allocates the picture-sized depth image that
    // blit fills. Without this call the first frame would sample an image nobody has written.
    if (s.active->depth && depth_provider) depth_provider(scene.width, scene.height);
    return true;  // (a DEPTH pass without this frame's depth is skipped in render(), the rest still grades)
}

bool ready(TexBackend* picture, bool native_hdr) { return poll(picture, native_hdr); }

bool record(VkCommandBuffer cmd, TexBackend* picture, uint32_t level, bool native_hdr) {
    if (level || !poll(picture, native_hdr)) return false;
    auto& s = state();
    std::lock_guard lock(s.mutex);
    if (!s.active) return false;
    VkImageView depth = VK_NULL_HANDLE;
    if (s.active->depth && depth_provider) depth = depth_provider(picture->width, picture->height);
    render(cmd, *s.active, picture->image, depth);
    return true;
}

}  // namespace rt::reshade
