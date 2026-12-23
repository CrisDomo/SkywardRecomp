// Visuals page (launcher start screen + in-game F1 overlay):
// Master-detail ReShade preset & shader tuning UI.
// Left pane  (38%): Master toggle, search/filter, grouped preset list (with load badge & active indicator), file actions.
// Right pane (62%): Selected preset header, anomaly banner, 3 sub-tabs (Pipeline, Tuning, Source/Info),
//                   and sticky action bar (Save & Apply, Save As Copy, Reset).
// Purely uses palette.h tokens (PAL_*) so builder/crates/repotests/tests/text_checks2.rs passes; all labels short & plain.

#include <SDL3/SDL.h>
#include <ctype.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

#include <algorithm>
#include <map>
#include <memory>
#include <set>
#include <string>
#include <utility>
#include <vector>

#include "imgui.h"
#include "option_rows.h"
#include "preset_patch.h"
#include "palette.h"
#include "platform.h" // mkdir(p, m) on Windows
#include "shell.h"

extern "C" {
#include "../paths.h"
#include "../reshade_import.h"
#ifndef __APPLE__
#include "nvn/vulkan/reshade/fx_c.h"
#else
// ReShade effects ride the Vulkan hook; the Metal build has no host for them, so
// the page stays in its disabled state instead of failing to build.
extern "C" {
static inline bool las_reshade_enabled(void) { return false; }
static inline void las_reshade_tick(void) {}
static inline bool las_reshade_select(const char *) { return false; }
static inline void las_reshade_select_off(void) {}
static inline bool las_reshade_restore(void) { return false; }
static inline void las_reshade_user_selection(char *out, size_t n) {
  if (out && n) out[0] = '\0';
}
static inline void las_reshade_status(char *out, size_t n) {
  if (out && n) out[0] = '\0';
}
}
#endif
}

namespace {

struct ShaderParamMeta {
  std::string name;
  std::string type;     // float, float2, float3, float4, int, uint, bool
  std::string ui_type;  // slider, drag, combo, checkbox, radio, color, input
  std::string label;
  std::string tooltip;
  std::string category;
  std::vector<std::string> items;
  std::string def_raw;
  float lo = 0.0f;
  float hi = 1.0f;
  float step = 0.01f;
  bool has_range = false;
  bool hidden = false;
  bool is_source = false;
};

struct ShaderMeta {
  std::string fx_name;
  std::string full_path;
  bool found = false;
  std::vector<ShaderParamMeta> params;
  std::map<std::string, size_t> by_name;
  std::vector<std::string> techniques;  // its "technique Name" declarations (listed even when the preset omits them)
};

struct TechniqueEntry {
  std::string tech;   // e.g. MXAO
  std::string fx;     // e.g. qUINT_mxao.fx
  bool enabled = true;
  bool listed = true;  // false: a shader in the folder the preset never mentions (added switched off)
};

struct PresetDoc {
  std::string filename;   // e.g. "Mix_Balanced_Cinematic_v1.ini"
  std::string raw_text;   // original text loaded from disk
  bool use_crlf = false;
  bool loaded = false;
  bool dirty = false;

  // Ordered pipeline: enabled techniques + known disabled techniques (from TechniqueSorting / sections)
  std::vector<TechniqueEntry> pipeline;
  std::string preprocessor_defs;
  // section (fx filename) -> ordered list of (key, value)
  std::map<std::string, std::map<std::string, std::string>> values;
  std::map<std::string, std::vector<std::string>> key_order;
  std::vector<std::string> section_order;
  // Snapshot of initial loaded values for Reset / diff detection
  std::map<std::string, std::map<std::string, std::string>> orig_values;
  std::vector<TechniqueEntry> orig_pipeline;
  std::string orig_preprocessor;
};

enum LoadTier { LOAD_LIGHT = 0, LOAD_MEDIUM = 1, LOAD_HEAVY = 2 };

struct PresetSummary {
  std::string name;      // without .ini
  std::string filename;  // with .ini
  int tech_count = 0;
  int heavy_count = 0;
  LoadTier tier = LOAD_LIGHT;
  int group = 0; // 0 = Official/Featured, 1 = Custom/User, 2 = Experimental/RT
};

struct AnomalyInfo {
  bool high_sharpen = false;
  bool stacked_color = false;
  bool heavy_rt = false;
  std::string summary;
};

// ---------------- String / Path helpers ----------------

static std::string trim_str(const std::string &s) {
  size_t a = 0;
  while (a < s.size() && (s[a] == ' ' || s[a] == '\t' || s[a] == '\r' || s[a] == '\n')) a++;
  size_t b = s.size();
  while (b > a && (s[b - 1] == ' ' || s[b - 1] == '\t' || s[b - 1] == '\r' || s[b - 1] == '\n')) b--;
  return s.substr(a, b - a);
}

static std::string to_lower_ascii(const std::string &s) {
  std::string out = s;
  for (size_t i = 0; i < out.size(); i++)
    out[i] = (char)tolower((unsigned char)out[i]);
  return out;
}

static bool contains_icase(const std::string &hay, const std::string &needle) {
  if (needle.empty()) return true;
  return to_lower_ascii(hay).find(to_lower_ascii(needle)) != std::string::npos;
}

static std::string pretty_var_name(const std::string &raw) {
  std::string out;
  out.reserve(raw.size() + 4);
  bool cap_next = true;
  for (size_t i = 0; i < raw.size(); i++) {
    char c = raw[i];
    if (c == '_') {
      if (!out.empty() && out.back() != ' ') out.push_back(' ');
      cap_next = true;
    } else {
      out.push_back(cap_next ? (char)toupper((unsigned char)c) : c);
      cap_next = false;
    }
  }
  return out;
}

static std::string strip_fx_ext(const std::string &fx) {
  if (fx.size() > 3 && to_lower_ascii(fx.substr(fx.size() - 3)) == ".fx")
    return fx.substr(0, fx.size() - 3);
  return fx;
}

static std::vector<std::string> split_csv(const std::string &s) {
  std::vector<std::string> out;
  std::string cur;
  for (size_t i = 0; i < s.size(); i++) {
    if (s[i] == ',') {
      if (i + 1 < s.size() && s[i + 1] == ',') {
        cur.push_back(',');
        i++;
      } else {
        std::string t = trim_str(cur);
        if (!t.empty()) out.push_back(t);
        cur.clear();
      }
    } else {
      cur.push_back(s[i]);
    }
  }
  std::string t = trim_str(cur);
  if (!t.empty()) out.push_back(t);
  return out;
}

static bool parse_tech_token(const std::string &tok, std::string &tech, std::string &fx) {
  size_t at = tok.find('@');
  if (at == std::string::npos) {
    tech = trim_str(tok);
    fx.clear();
    return !tech.empty();
  }
  tech = trim_str(tok.substr(0, at));
  fx = trim_str(tok.substr(at + 1));
  return !tech.empty();
}

static bool is_heavy_shader(const std::string &fx_or_tech) {
  std::string low = to_lower_ascii(fx_or_tech);
  return low.find("radiantgi") != std::string::npos ||
         low.find("rtgi") != std::string::npos ||
         low.find("pcgi") != std::string::npos ||
         low.find("mxao") != std::string::npos ||
         low.find("ssr") != std::string::npos ||
         low.find("martysmods_rt") != std::string::npos ||
         low.find("global_illumination") != std::string::npos;
}

static std::string shader_category_tag(const std::string &fx) {
  std::string low = to_lower_ascii(fx);
  if (low.find("mxao") != std::string::npos || low.find("ssao") != std::string::npos ||
      low.find("radiant") != std::string::npos || low.find("rtgi") != std::string::npos ||
      low.find("ssr") != std::string::npos || low.find("gi") != std::string::npos)
    return "Lighting / GI";
  if (low.find("bloom") != std::string::npos || low.find("flare") != std::string::npos ||
      low.find("glare") != std::string::npos)
    return "Bloom / Glow";
  if (low.find("tonemap") != std::string::npos || low.find("dpx") != std::string::npos ||
      low.find("lightroom") != std::string::npos || low.find("technicolor") != std::string::npos ||
      low.find("lut") != std::string::npos || low.find("color") != std::string::npos ||
      low.find("vibrance") != std::string::npos || low.find("curves") != std::string::npos ||
      low.find("levels") != std::string::npos || low.find("contrast") != std::string::npos)
    return "Color Grade";
  if (low.find("sharpen") != std::string::npos || low.find("cas") != std::string::npos ||
      low.find("lumasharpen") != std::string::npos || low.find("clarity") != std::string::npos)
    return "Sharpen";
  if (low.find("smaa") != std::string::npos || low.find("fxaa") != std::string::npos ||
      low.find("deband") != std::string::npos)
    return "Anti-Alias";
  if (low.find("dof") != std::string::npos || low.find("blur") != std::string::npos ||
      low.find("vignette") != std::string::npos || low.find("aspect") != std::string::npos ||
      low.find("grain") != std::string::npos || low.find("chromatic") != std::string::npos)
    return "Camera / Lens";
  return "Effect";
}

// ---------------- Shader File Index & Annotation Parser ----------------

static std::map<std::string, std::string> g_shader_index; // lower(basename) -> full path
static std::string g_shader_index_root;
// Shared: a rescan clears the cache while the Tune loop may still be reading an entry (visuals_draw keeps its own
// reference, so the entry lives on until that loop is done).
static std::map<std::string, std::shared_ptr<const ShaderMeta>> g_shader_meta_cache;

static void scan_shader_dir_recursive(const std::string &dir) {
  // Use SDL_EnumerateDirectory so it works cleanly across Windows/Linux/macOS without <dirent.h> quirks
  struct Ctx { std::vector<std::string> subdirs; };
  Ctx ctx;
  auto cb = [](void *userdata, const char *dirname, const char *fname) -> SDL_EnumerationResult {
    Ctx *c = (Ctx *)userdata;
    if (!fname || fname[0] == '.') return SDL_ENUM_CONTINUE;
    std::string full = std::string(dirname) + "/" + fname;
    SDL_PathInfo info;
    if (SDL_GetPathInfo(full.c_str(), &info)) {
      if (info.type == SDL_PATHTYPE_DIRECTORY) {
        c->subdirs.push_back(full);
      } else if (info.type == SDL_PATHTYPE_FILE) {
        std::string low = to_lower_ascii(fname);
        if (low.size() > 3 && low.substr(low.size() - 3) == ".fx") {
          g_shader_index[low] = full;
        }
      }
    }
    return SDL_ENUM_CONTINUE;
  };
  SDL_EnumerateDirectory(dir.c_str(), cb, &ctx);
  for (size_t i = 0; i < ctx.subdirs.size(); i++)
    scan_shader_dir_recursive(ctx.subdirs[i]);
}

static void ensure_shader_index(const char *root, bool force) {
  std::string sdir = std::string(root) + "/reshade/shaders";
  if (!force && g_shader_index_root == sdir && !g_shader_index.empty()) return;
  g_shader_index.clear();
  g_shader_meta_cache.clear();
  g_shader_index_root = sdir;
  scan_shader_dir_recursive(sdir);
}

static std::string extract_quoted_attr(const std::string &blk, const char *attr) {
  size_t pos = 0;
  size_t alen = strlen(attr);
  while ((pos = blk.find(attr, pos)) != std::string::npos) {
    // Check word boundary before attr
    if (pos > 0 && (isalnum((unsigned char)blk[pos - 1]) || blk[pos - 1] == '_')) {
      pos += alen;
      continue;
    }
    size_t p = pos + alen;
    while (p < blk.size() && (blk[p] == ' ' || blk[p] == '\t' || blk[p] == '\r' || blk[p] == '\n')) p++;
    if (p >= blk.size() || blk[p] != '=') { pos = p; continue; }
    p++;
    while (p < blk.size() && (blk[p] == ' ' || blk[p] == '\t' || blk[p] == '\r' || blk[p] == '\n')) p++;
    if (p >= blk.size() || blk[p] != '"') { pos = p; continue; }
    std::string out;
    // Handle concatenated string literals ("a" "b" or "a\0b\0")
    while (p < blk.size() && blk[p] == '"') {
      p++;
      while (p < blk.size() && blk[p] != '"') {
        if (blk[p] == '\\' && p + 1 < blk.size()) {
          char nxt = blk[p + 1];
          if (nxt == 'n') { out.push_back('\n'); p += 2; continue; }
          if (nxt == '0') { out.push_back('\0'); p += 2; continue; }
          if (nxt == 't') { out.push_back(' '); p += 2; continue; }
          if (nxt == '"' || nxt == '\\') { out.push_back(nxt); p += 2; continue; }
        }
        out.push_back(blk[p++]);
      }
      if (p < blk.size() && blk[p] == '"') p++;
      while (p < blk.size() && (blk[p] == ' ' || blk[p] == '\t' || blk[p] == '\r' || blk[p] == '\n')) p++;
    }
    return out;
  }
  return "";
}

static bool extract_number_attr(const std::string &blk, const char *attr, float *out_val) {
  size_t pos = 0;
  size_t alen = strlen(attr);
  while ((pos = blk.find(attr, pos)) != std::string::npos) {
    if (pos > 0 && (isalnum((unsigned char)blk[pos - 1]) || blk[pos - 1] == '_')) {
      pos += alen;
      continue;
    }
    size_t p = pos + alen;
    while (p < blk.size() && (blk[p] == ' ' || blk[p] == '\t' || blk[p] == '\r' || blk[p] == '\n')) p++;
    if (p >= blk.size() || blk[p] != '=') { pos = p; continue; }
    p++;
    while (p < blk.size() && (blk[p] == ' ' || blk[p] == '\t' || blk[p] == '\r' || blk[p] == '\n')) p++;
    char *end = NULL;
    float v = strtof(blk.c_str() + p, &end);
    if (end != blk.c_str() + p) {
      *out_val = v;
      return true;
    }
    pos = p;
  }
  return false;
}

static bool extract_bool_attr(const std::string &blk, const char *attr) {
  size_t pos = blk.find(attr);
  if (pos == std::string::npos) return false;
  size_t p = pos + strlen(attr);
  while (p < blk.size() && (blk[p] == ' ' || blk[p] == '\t' || blk[p] == '=')) p++;
  return blk.compare(p, 4, "true") == 0 || (p < blk.size() && blk[p] == '1');
}

static std::shared_ptr<const ShaderMeta> get_shader_meta_shared(const char *root, const std::string &fx_name) {
  std::string key = to_lower_ascii(fx_name);
  auto it = g_shader_meta_cache.find(key);
  if (it != g_shader_meta_cache.end()) return it->second;
  if (!root || !*root || fx_name.empty()) {
    auto res = g_shader_meta_cache.emplace(key, std::make_shared<const ShaderMeta>());
    return res.first->second;
  }

  ensure_shader_index(root, false);
  ShaderMeta meta;
  meta.fx_name = fx_name;

  auto fit = g_shader_index.find(key);
  if (fit == g_shader_index.end()) {
    // Direct fallback path
    std::string direct = std::string(root) + "/reshade/shaders/" + fx_name;
    SDL_PathInfo info;
    if (SDL_GetPathInfo(direct.c_str(), &info) && info.type == SDL_PATHTYPE_FILE) {
      meta.full_path = direct;
      meta.found = true;
    }
  } else {
    meta.full_path = fit->second;
    meta.found = true;
  }

  if (meta.found) {
    if (FILE *f = fopen(meta.full_path.c_str(), "rb")) {
      std::string src;
      char buf[16384];
      size_t n;
      while ((n = fread(buf, 1, sizeof buf, f)) > 0) src.append(buf, n);
      fclose(f);

      // Its techniques: "technique Name ...". A preset that never mentions this shader leaves these to the list at
      // the end of load_preset_doc, switched off, so a shader in the folder can be turned on from here.
      for (size_t t = 0; (t = src.find("technique", t)) != std::string::npos;) {
        const size_t after = t + 9;
        if (t > 0 && (isalnum((unsigned char)src[t - 1]) || src[t - 1] == '_')) {
          t = after;
          continue;
        }
        size_t q = after;
        while (q < src.size() && isspace((unsigned char)src[q])) q++;
        size_t b = q;
        while (q < src.size() && (isalnum((unsigned char)src[q]) || src[q] == '_')) q++;
        if (q > b) meta.techniques.push_back(src.substr(b, q - b));
        t = q > after ? q : after;
      }

      size_t p = 0;
      while ((p = src.find("uniform", p)) != std::string::npos) {
        if (p > 0 && (isalnum((unsigned char)src[p - 1]) || src[p - 1] == '_')) {
          p += 7;
          continue;
        }
        size_t q = p + 7;
        if (q >= src.size() || !isspace((unsigned char)src[q])) { p = q; continue; }
        while (q < src.size() && isspace((unsigned char)src[q])) q++;

        // Read type token
        size_t tb = q;
        while (q < src.size() && (isalnum((unsigned char)src[q]) || src[q] == '_')) q++;
        std::string ty = src.substr(tb, q - tb);
        if (ty != "float" && ty != "float2" && ty != "float3" && ty != "float4" &&
            ty != "int" && ty != "int2" && ty != "int3" && ty != "int4" &&
            ty != "uint" && ty != "bool" && ty != "string") {
          p = q;
          continue;
        }
        while (q < src.size() && isspace((unsigned char)src[q])) q++;
        size_t nb = q;
        while (q < src.size() && (isalnum((unsigned char)src[q]) || src[q] == '_')) q++;
        std::string nm = src.substr(nb, q - nb);
        if (nm.empty()) { p = q; continue; }

        while (q < src.size() && isspace((unsigned char)src[q])) q++;
        std::string blk;
        if (q < src.size() && src[q] == '<') {
          size_t gt = src.find('>', q + 1);
          if (gt == std::string::npos) break;
          blk = src.substr(q + 1, gt - q - 1);
          q = gt + 1;
        }

        // Optional default value up to ';'
        size_t semi = src.find(';', q);
        std::string def_raw;
        if (semi != std::string::npos && semi - q < 200) {
          size_t eq = src.find('=', q);
          if (eq != std::string::npos && eq < semi) {
            def_raw = trim_str(src.substr(eq + 1, semi - eq - 1));
          }
        }

        ShaderParamMeta pm;
        pm.name = nm;
        pm.type = ty;
        pm.ui_type = to_lower_ascii(extract_quoted_attr(blk, "ui_type"));
        pm.label = extract_quoted_attr(blk, "ui_label");
        if (pm.label.empty()) pm.label = pretty_var_name(nm);
        pm.tooltip = extract_quoted_attr(blk, "ui_tooltip");
        pm.category = extract_quoted_attr(blk, "ui_category");
        pm.hidden = extract_bool_attr(blk, "hidden");
        pm.is_source = !extract_quoted_attr(blk, "source").empty();
        pm.def_raw = preset_patch::normalize_default(def_raw);

        std::string items_raw = extract_quoted_attr(blk, "ui_items");
        if (!items_raw.empty()) {
          size_t is = 0;
          while (is < items_raw.size()) {
            size_t z = items_raw.find('\0', is);
            std::string it_s = (z == std::string::npos) ? items_raw.substr(is) : items_raw.substr(is, z - is);
            it_s = trim_str(it_s);
            if (!it_s.empty()) pm.items.push_back(it_s);
            if (z == std::string::npos) break;
            is = z + 1;
          }
        }

        float lo = 0.0f, hi = 1.0f, st = 0.01f;
        bool ok_lo = extract_number_attr(blk, "ui_min", &lo);
        bool ok_hi = extract_number_attr(blk, "ui_max", &hi);
        if (ok_lo && ok_hi && hi > lo) {
          pm.has_range = true;
          pm.lo = lo;
          pm.hi = hi;
          pm.step = extract_number_attr(blk, "ui_step", &st) && st > 0.0f ? st : (hi - lo) / 100.0f;
        }
        if (pm.ui_type.empty()) {
          if (ty == "bool") pm.ui_type = "checkbox";
          else if (!pm.items.empty()) pm.ui_type = "combo";
          else if (pm.has_range) pm.ui_type = "slider";
          else pm.ui_type = "drag";
        }

        if (!pm.is_source) {
          meta.by_name[pm.name] = meta.params.size();
          meta.params.push_back(std::move(pm));
        }
        p = (semi != std::string::npos) ? semi + 1 : q;
      }
    }
  }

  auto res = g_shader_meta_cache.emplace(key, std::make_shared<const ShaderMeta>(std::move(meta)));
  return res.first->second;
}

// (valid until the next rescan: a caller that can trigger one while still reading keeps get_shader_meta_shared's pointer)
static const ShaderMeta &get_shader_meta(const char *root, const std::string &fx_name) {
  return *get_shader_meta_shared(root, fx_name);
}

// ---------------- Preset Parser, Writer & Analyzer ----------------

// The list's short name: the pack's group prefix goes (it is the same on every row), underscores become spaces, and
// "NoBlur" reads as "(No Blur)": "HenrikoMagnifico_Ultra_NoBlur" -> "Ultra (No Blur)". The file name stays as it is.
static std::string preset_label(const std::string &name) {
  std::string s = name;
  const std::string grp = "HenrikoMagnifico_";
  if (s.compare(0, grp.size(), grp) == 0) s.erase(0, grp.size());
  for (char &c : s) if (c == '_') c = ' ';
  size_t nb = s.find("NoBlur");
  if (nb != std::string::npos) s.replace(nb, 6, "(No Blur)");
  return s;
}

static PresetSummary summarize_preset_file(const char *root, const char *name_no_ext) {
  PresetSummary sum;
  sum.name = name_no_ext;
  sum.filename = std::string(name_no_ext) + ".ini";

  std::string low = to_lower_ascii(sum.name);
  if (low.find("henriko") != std::string::npos || low.find("vanilla") != std::string::npos ||
      low.find("default") != std::string::npos) {
    sum.group = 0; // Official / Featured
  } else if (low.find("rt") != std::string::npos || low.find("radiant") != std::string::npos ||
             low.find("rtx") != std::string::npos || low.find("ssil") != std::string::npos) {
    sum.group = 2; // Experimental / RT
  } else {
    sum.group = 1; // Custom / User
  }

  char path[1200];
  snprintf(path, sizeof path, "%s/reshade/presets/%s", root, sum.filename.c_str());
  if (FILE *f = fopen(path, "rb")) {
    char buf[8192];
    size_t n = fread(buf, 1, sizeof buf - 1, f);
    buf[n] = 0;
    fclose(f);
    std::string head(buf, n);
    size_t p = 0;
    while (p < head.size()) {
      size_t nl = head.find('\n', p);
      std::string line = trim_str(head.substr(p, nl == std::string::npos ? std::string::npos : nl - p));
      p = (nl == std::string::npos) ? head.size() : nl + 1;
      if (line.compare(0, 11, "Techniques=") == 0) {
        auto list = split_csv(line.substr(11));
        sum.tech_count = (int)list.size();
        for (size_t i = 0; i < list.size(); i++)
          if (is_heavy_shader(list[i])) sum.heavy_count++;
        break;
      }
      if (!line.empty() && line[0] == '[') break;
    }
  }

  if (sum.heavy_count > 0 || sum.tech_count >= 10) sum.tier = LOAD_HEAVY;
  else if (sum.tech_count >= 5) sum.tier = LOAD_MEDIUM;
  else sum.tier = LOAD_LIGHT;
  return sum;
}

// Every shader in reshade/shaders the preset does not mention, its techniques added switched off (listed == false).
// Before, such a shader simply never appeared, so an effect the preset left out could not be turned on from here at
// all (the "undetected shader" complaint). They stay out of the default view: "Show inactive shaders" (advanced) shows
// them, and switching one on writes it into the preset like any other. Nothing is compiled until it is switched on.
static void append_unlisted_shaders(const char *root, PresetDoc &doc) {
  if (!root || !*root) return;
  ensure_shader_index(root, false);
  std::set<std::string> have;
  for (size_t i = 0; i < doc.pipeline.size(); i++)
    if (!doc.pipeline[i].fx.empty()) have.insert(to_lower_ascii(doc.pipeline[i].fx));
  int added = 0;
  for (auto it = g_shader_index.begin(); it != g_shader_index.end() && added < 400; ++it) {
    if (!have.insert(it->first).second) continue;
    const ShaderMeta &meta = get_shader_meta(root, it->first);
    if (!meta.found) continue;
    for (size_t t = 0; t < meta.techniques.size() && added < 400; t++) {
      TechniqueEntry te;
      te.tech = meta.techniques[t];
      te.fx = it->first;
      te.enabled = false;
      te.listed = false;
      doc.pipeline.push_back(te);
      added++;
    }
  }
  if (added)
    fprintf(stderr, "[shaders] %d technique(s) of shaders this preset does not mention, listed switched off\n", added);
}

static bool load_preset_doc(const char *root, const std::string &filename, PresetDoc &doc) {
  doc = PresetDoc{};
  doc.filename = filename;

  char path[1200];
  snprintf(path, sizeof path, "%s/reshade/presets/%s", root, filename.c_str());
  FILE *f = fopen(path, "rb");
  if (!f) return false;

  std::string text;
  char buf[16384];
  size_t n;
  while ((n = fread(buf, 1, sizeof buf, f)) > 0) text.append(buf, n);
  fclose(f);

  if (text.size() >= 3 && (unsigned char)text[0] == 0xEF && (unsigned char)text[1] == 0xBB && (unsigned char)text[2] == 0xBF)
    text.erase(0, 3);

  doc.raw_text = text;
  doc.use_crlf = text.find("\r\n") != std::string::npos;

  std::vector<std::string> enabled_tokens;
  std::vector<std::string> sort_tokens;
  std::string cur_sec;

  size_t p = 0;
  while (p < text.size()) {
    size_t nl = text.find('\n', p);
    std::string line = trim_str(text.substr(p, nl == std::string::npos ? std::string::npos : nl - p));
    p = (nl == std::string::npos) ? text.size() : nl + 1;
    if (line.empty() || line[0] == '#' || line[0] == ';') continue;
    if (line.size() > 2 && line.front() == '[' && line.back() == ']') {
      cur_sec = trim_str(line.substr(1, line.size() - 2));
      if (doc.values.find(cur_sec) == doc.values.end()) {
        doc.section_order.push_back(cur_sec);
        doc.values[cur_sec] = {};
      }
      continue;
    }
    size_t eq = line.find('=');
    if (eq == std::string::npos) continue;
    std::string k = trim_str(line.substr(0, eq));
    std::string v = trim_str(line.substr(eq + 1));
    if (cur_sec.empty()) {
      if (k == "Techniques") enabled_tokens = split_csv(v);
      else if (k == "TechniqueSorting") sort_tokens = split_csv(v);
      else if (k == "PreprocessorDefinitions") doc.preprocessor_defs = v;
    } else {
      if (doc.values[cur_sec].find(k) == doc.values[cur_sec].end())
        doc.key_order[cur_sec].push_back(k);
      doc.values[cur_sec][k] = v;
    }
  }

  // Build ordered pipeline: active techniques first (in their exact execution order),
  // followed by any extra techniques present in TechniqueSorting or sections so users can toggle them back on.
  std::set<std::string> seen;
  for (size_t i = 0; i < enabled_tokens.size(); i++) {
    TechniqueEntry te;
    if (parse_tech_token(enabled_tokens[i], te.tech, te.fx)) {
      te.enabled = true;
      std::string id = to_lower_ascii(te.tech + "@" + te.fx);
      if (seen.insert(id).second) doc.pipeline.push_back(te);
    }
  }
  // Only include disabled entries from TechniqueSorting if that shader also has a section in this preset
  // (avoids flooding with 80 unrelated shaders from bloated TechniqueSorting lines).
  std::set<std::string> preset_secs_low;
  for (size_t i = 0; i < doc.section_order.size(); i++)
    preset_secs_low.insert(to_lower_ascii(doc.section_order[i]));

  for (size_t i = 0; i < sort_tokens.size(); i++) {
    TechniqueEntry te;
    if (parse_tech_token(sort_tokens[i], te.tech, te.fx)) {
      if (!te.fx.empty() && preset_secs_low.count(to_lower_ascii(te.fx)) == 0) continue;
      te.enabled = false;
      std::string id = to_lower_ascii(te.tech + "@" + te.fx);
      if (seen.insert(id).second) doc.pipeline.push_back(te);
    }
  }

  append_unlisted_shaders(root, doc);
  doc.orig_values = doc.values;
  doc.orig_pipeline = doc.pipeline;
  doc.orig_preprocessor = doc.preprocessor_defs;
  doc.loaded = true;
  doc.dirty = false;
  return true;
}

static std::string serialize_preset_doc(const PresetDoc &doc) {
  std::string techs, sorting;
  for (size_t i = 0; i < doc.pipeline.size(); i++) {
    const TechniqueEntry &te = doc.pipeline[i];
    const std::string tok = te.fx.empty() ? te.tech : (te.tech + "@" + te.fx);
    if (!sorting.empty()) sorting += ",";
    sorting += tok;
    if (te.enabled) {
      if (!techs.empty()) techs += ",";
      techs += tok;
    }
  }

  std::vector<std::pair<std::string, std::vector<std::pair<std::string, std::string>>>> sections;
  std::set<std::string> added;
  auto add_sec = [&](const std::string &sec) {
    if (!added.insert(to_lower_ascii(sec)).second) return;
    auto sit = doc.values.find(sec);
    if (sit == doc.values.end()) return;
    std::vector<std::pair<std::string, std::string>> kvs;
    auto oit = doc.key_order.find(sec);
    if (oit != doc.key_order.end()) {
      for (size_t i = 0; i < oit->second.size(); i++) {
        auto vit = sit->second.find(oit->second[i]);
        if (vit != sit->second.end()) kvs.push_back(std::make_pair(vit->first, vit->second));
      }
    }
    for (auto it = sit->second.begin(); it != sit->second.end(); ++it) {
      bool have = false;
      for (size_t i = 0; i < kvs.size(); i++)
        if (kvs[i].first == it->first) {
          have = true;
          break;
        }
      if (!have) kvs.push_back(std::make_pair(it->first, it->second));
    }
    if (!kvs.empty()) sections.push_back(std::make_pair(sec, kvs));
  };
  for (size_t i = 0; i < doc.section_order.size(); i++) add_sec(doc.section_order[i]);
  for (auto it = doc.values.begin(); it != doc.values.end(); ++it) add_sec(it->first);

  return preset_patch::patch(doc.raw_text, doc.use_crlf, doc.preprocessor_defs, techs, sorting, sections);
}
static bool save_preset_doc(const char *root, PresetDoc &doc, const std::string &target_filename) {
  std::string content = serialize_preset_doc(doc);
  char path[1200];
  snprintf(path, sizeof path, "%s/reshade/presets/%s", root, target_filename.c_str());
  FILE *f = fopen(path, "wb");
  if (!f) return false;
  size_t w = fwrite(content.data(), 1, content.size(), f);
  fclose(f);
  if (w != content.size()) return false;
  if (target_filename == doc.filename) {
    doc.raw_text = content;
    doc.orig_values = doc.values;
    doc.orig_pipeline = doc.pipeline;
    doc.orig_preprocessor = doc.preprocessor_defs;
    doc.dirty = false;
  }
  return true;
}

static AnomalyInfo analyze_preset_anomalies(const PresetDoc &doc) {
  AnomalyInfo info;
  int color_graders = 0;
  int heavy_gi = 0;
  for (size_t i = 0; i < doc.pipeline.size(); i++) {
    if (!doc.pipeline[i].enabled) continue;
    std::string low = to_lower_ascii(doc.pipeline[i].fx + " " + doc.pipeline[i].tech);
    if (low.find("dpx") != std::string::npos || low.find("technicolor") != std::string::npos ||
        low.find("lightroom") != std::string::npos || low.find("tonemap") != std::string::npos ||
        low.find("lut") != std::string::npos)
      color_graders++;
    if (is_heavy_shader(low)) heavy_gi++;
    if (low.find("sharpen") != std::string::npos) {
      auto sit = doc.values.find(doc.pipeline[i].fx);
      if (sit != doc.values.end()) {
        for (auto it = sit->second.begin(); it != sit->second.end(); ++it) {
          std::string kl = to_lower_ascii(it->first);
          if (kl == "curve_height" || kl == "sharp_strength" || kl == "contrast") {
            float v = strtof(it->second.c_str(), NULL);
            if ((kl == "curve_height" && v > 0.85f) || (kl == "sharp_strength" && v > 1.2f))
              info.high_sharpen = true;
          }
        }
      }
    }
  }
  if (color_graders >= 4) info.stacked_color = true;
  if (heavy_gi >= 2) info.heavy_rt = true;

  std::vector<std::string> notes;
  if (info.high_sharpen) notes.push_back("Sharpening intensity is high (may cause haloing)");
  if (info.stacked_color) notes.push_back("Multiple color graders active: watch for oversaturation");
  if (info.heavy_rt) notes.push_back("Multiple heavy GI/AO/SSR effects active (high GPU cost)");
  for (size_t i = 0; i < notes.size(); i++) {
    if (i > 0) info.summary += " | ";
    info.summary += notes[i];
  }
  return info;
}

static bool parse_float_vec(const std::string &val, float *out, int count) {
  auto parts = split_csv(val);
  if ((int)parts.size() < count) return false;
  for (int i = 0; i < count; i++) {
    char *end = NULL;
    out[i] = strtof(parts[i].c_str(), &end);
    if (end == parts[i].c_str()) return false;
  }
  return true;
}

static std::string format_float_vec(const float *v, int count, int prec = 6) {
  std::string out;
  char buf[48];
  for (int i = 0; i < count; i++) {
    if (i > 0) out += ",";
    snprintf(buf, sizeof buf, "%.*f", prec, v[i]);
    out += buf;
  }
  return out;
}

// ---------------- UI State ----------------

static ReshadeImportScan g_scan;
static bool g_scanned = false;
static bool g_select_failed = false;
static char g_sel[256]; // remembered active preset filename ("name.ini")

static std::vector<PresetSummary> g_summaries;
static PresetDoc g_doc;
static char g_preset_search[96] = "";
static char g_param_search[96] = "";
static char g_save_as_name[128] = "";
static bool g_open_save_as_popup = false;
static int g_right_tab = 0; // 0 = Pipeline, 1 = Tuning, 2 = Info & Files
static int g_filter_group = 0; // 0 = All, 1 = Light, 2 = Heavy/RT
static bool g_show_disabled_techs = true;
static bool g_only_modified_params = false;
static bool g_show_advanced_params = false;
static bool g_adv_mode = false; // Advanced off: only the preset list, the enabled effects and Save/Reset (progressive disclosure)
static std::string g_selected_fx; // active shader highlighted in Pipeline -> jump to Tuning
static std::string g_toast_msg;
static double g_toast_until = 0.0;
static bool g_toast_is_err = false;
static std::string g_inspect_filename; // currently inspected preset in right pane (can differ from active if browsing)

static void set_toast(const std::string &msg, bool err = false) {
  g_toast_msg = msg;
  g_toast_is_err = err;
  g_toast_until = ImGui::GetTime() + 4.0;
}

static void visuals_rescan(bool force) {
  static double loaded_at = -1e9;
  double now = ImGui::GetTime();
  if (!force && g_scanned && now - loaded_at < 2.0) return;

  const char *root = rt_data_root();
  memset(&g_scan, 0, sizeof g_scan);
  g_summaries.clear();
  if (root && *root) {
    reshade_import_scan(root, &g_scan);
    ensure_shader_index(root, force);
    for (int i = 0; i < g_scan.presets_n; i++)
      g_summaries.push_back(summarize_preset_file(root, g_scan.presets[i]));
  }
#ifndef __APPLE__
  las_reshade_user_selection(g_sel, sizeof g_sel);
#endif
  g_scanned = true;
  loaded_at = now;
}

static void open_reshade_folder(const char *root, const char *sub) {
  char dir[1100];
  snprintf(dir, sizeof dir, "%s/reshade/%s", root, sub);
  mkdir(dir, 0755);
  SDL_OpenURL(("file:///" + std::string(dir)).c_str());
}

static void draw_badge(const char *text, ImU32 bg, ImU32 fg, float scale) {
  ImVec2 ts = ImGui::CalcTextSize(text);
  float px = 6.0f * scale, py = 2.0f * scale;
  ImVec2 p = ImGui::GetCursorScreenPos();
  ImVec2 sz(ts.x + px * 2.0f, ts.y + py * 2.0f);
  ImDrawList *dl = ImGui::GetWindowDrawList();
  dl->AddRectFilled(p, ImVec2(p.x + sz.x, p.y + sz.y), bg, 4.0f * scale);
  dl->AddText(ImVec2(p.x + px, p.y + py), fg, text);
  ImGui::Dummy(sz);
}

// Compute list of shaders belonging to the currently enabled pipeline (plus all sections when advanced is on)
static std::vector<std::string> collect_tunable_shaders(const PresetDoc &doc) {
  std::vector<std::string> out;
  std::set<std::string> seen;
  for (size_t i = 0; i < doc.pipeline.size(); i++) {
    if (!doc.pipeline[i].enabled && !g_show_advanced_params) continue;
    if (!doc.pipeline[i].fx.empty() && seen.insert(to_lower_ascii(doc.pipeline[i].fx)).second)
      out.push_back(doc.pipeline[i].fx);
  }
  if (g_show_advanced_params) {
    for (size_t i = 0; i < doc.section_order.size(); i++) {
      if (seen.insert(to_lower_ascii(doc.section_order[i])).second)
        out.push_back(doc.section_order[i]);
    }
  }
  return out;
}

static void apply_and_save_current(const char *root, bool turn_on) {
  if (!g_doc.loaded || g_doc.filename.empty()) return;
  if (!save_preset_doc(root, g_doc, g_doc.filename)) {
    set_toast("Failed to write preset file.", true);
    return;
  }
#ifndef __APPLE__
  if (turn_on || (las_reshade_enabled() && g_doc.filename == g_sel)) {
    g_select_failed = !las_reshade_select(g_doc.filename.c_str());
    visuals_rescan(true);
    if (g_select_failed) set_toast("Saved, but ReShade failed to load preset.", true);
    else set_toast("Saved & applied " + g_doc.filename);
  } else {
    visuals_rescan(true);
    set_toast("Saved " + g_doc.filename);
  }
#else
  set_toast("Saved " + g_doc.filename);
#endif
}

static void render_param_control(const char *root, const std::string &sec, const std::string &key,
                                 const ShaderParamMeta *meta, float scale) {
  auto &val = g_doc.values[sec][key];
  std::string orig_val;
  auto osit = g_doc.orig_values.find(sec);
  if (osit != g_doc.orig_values.end()) {
    auto okit = osit->second.find(key);
    if (okit != osit->second.end()) orig_val = okit->second;
  }
  bool modified = (val != orig_val);

  std::string label = meta ? meta->label : pretty_var_name(key);
  std::string tooltip = meta ? meta->tooltip : "";
  std::string ui_type = meta ? meta->ui_type : "";
  std::string ty = meta ? meta->type : "";

  if (!g_param_search[0] || contains_icase(label, g_param_search) || contains_icase(key, g_param_search) ||
      contains_icase(sec, g_param_search) || (meta && contains_icase(meta->category, g_param_search))) {
    // visible
  } else {
    return;
  }
  if (g_only_modified_params && !modified) return;

  ImGui::PushID((sec + "::" + key).c_str());

  float avail_w = ImGui::GetContentRegionAvail().x;
  float reset_w = 24.0f * scale;
  float ctrl_w = avail_w * 0.48f;
  if (ctrl_w < 130.0f * scale) ctrl_w = 130.0f * scale;
  float label_w = avail_w - ctrl_w - reset_w - 14.0f * scale;
  if (label_w < 90.0f * scale) label_w = 90.0f * scale;

  // Label column (highlights in accent when modified)
  ImGui::AlignTextToFramePadding();
  ImGui::PushStyleColor(ImGuiCol_Text, modified ? PAL_ACCENT_V4 : PAL_TEXT_V4);
  ImGui::TextUnformatted(label.c_str());
  ImGui::PopStyleColor();
  if (ImGui::IsItemHovered() && (!tooltip.empty() || key != label)) {
    ImGui::BeginTooltip();
    ImGui::PushTextWrapPos(340.0f * scale);
    ImGui::TextColored(PAL_ACCENT_V4, "%s", label.c_str());
    ImGui::TextColored(PAL_DIM_V4, "%s [%s]", key.c_str(), sec.c_str());
    if (!tooltip.empty()) {
      ImGui::Separator();
      ImGui::TextUnformatted(tooltip.c_str());
    }
    ImGui::PopTextWrapPos();
    ImGui::EndTooltip();
  }

  ImGui::SameLine(label_w + 6.0f * scale);
  ImGui::SetNextItemWidth(ctrl_w);

  bool changed = false;
  bool is_vec = val.find(',') != std::string::npos;

  // Text uniforms (ui_type = "input": LUT paths, customer names) edit in place.
  if (!is_vec && (ty == "string" || ui_type == "input")) {
    char buf[256];
    snprintf(buf, sizeof buf, "%s", val.c_str());
    ImGui::InputText("##v", buf, sizeof buf);
    if (ImGui::IsItemDeactivatedAfterEdit()) {
      val = buf;
      changed = true;
    }
  }
  // 1) Color picker (float3 / float4 with ui_type == color)
  else if (is_vec && (ui_type == "color" || ty == "float3" || ty == "float4")) {
    float c[4] = {0, 0, 0, 1};
    int comps = (ty == "float4" || split_csv(val).size() >= 4) ? 4 : 3;
    if (parse_float_vec(val, c, comps)) {
      if (ui_type == "color") {
        bool hit = (comps == 4)
                       ? ImGui::ColorEdit4("##v", c, ImGuiColorEditFlags_NoInputs | ImGuiColorEditFlags_Float)
                       : ImGui::ColorEdit3("##v", c, ImGuiColorEditFlags_NoInputs | ImGuiColorEditFlags_Float);
        if (hit) {
          val = format_float_vec(c, comps, 6);
          changed = true;
        }
      } else {
        bool hit = (comps == 4) ? ImGui::DragFloat4("##v", c, 0.01f, 0.0f, 0.0f, "%.3f")
                                : ImGui::DragFloat3("##v", c, 0.01f, 0.0f, 0.0f, "%.3f");
        if (hit) {
          val = format_float_vec(c, comps, 6);
          changed = true;
        }
      }
    } else {
      char buf[128];
      snprintf(buf, sizeof buf, "%s", val.c_str());
      if (ImGui::InputText("##v", buf, sizeof buf)) { val = buf; changed = true; }
    }
  }
  // 2) Vector2
  else if (is_vec) {
    float c[2] = {0, 0};
    if (parse_float_vec(val, c, 2)) {
      if (ImGui::DragFloat2("##v", c, 0.01f, 0.0f, 0.0f, "%.3f")) {
        val = format_float_vec(c, 2, 6);
        changed = true;
      }
    } else {
      char buf[128];
      snprintf(buf, sizeof buf, "%s", val.c_str());
      if (ImGui::InputText("##v", buf, sizeof buf)) { val = buf; changed = true; }
    }
  }
  // 3) Combo / Radio (ui_items)
  else if (meta && !meta->items.empty()) {
    int cur = atoi(val.c_str());
    if (cur < 0 || cur >= (int)meta->items.size()) cur = 0;
    const char *preview = meta->items[cur].c_str();
    if (ImGui::BeginCombo("##v", preview)) {
      for (int idx = 0; idx < (int)meta->items.size(); idx++) {
        bool sel = (idx == cur);
        if (ImGui::Selectable(meta->items[idx].c_str(), sel)) {
          char nb[32];
          snprintf(nb, sizeof nb, "%d", idx);
          val = nb;
          changed = true;
        }
        if (sel) ImGui::SetItemDefaultFocus();
      }
      ImGui::EndCombo();
    }
  }
  // 4) Checkbox (bool)
  else if (ty == "bool" || ui_type == "checkbox" || ui_type == "boolean" ||
           (!meta && (val == "0" || val == "1"))) {
    bool b = (val == "1" || to_lower_ascii(val) == "true");
    if (ImGui::Checkbox("##v", &b)) {
      val = b ? "1" : "0";
      changed = true;
    }
  }
  // 5) Integer slider / drag
  else if (ty == "int" || ty == "uint" || val.find('.') == std::string::npos) {
    int iv = atoi(val.c_str());
    if (meta && meta->has_range) {
      int ilo = (int)lroundf(meta->lo);
      int ihi = (int)lroundf(meta->hi);
      if (ihi > ilo && ImGui::SliderInt("##v", &iv, ilo, ihi)) {
        char nb[32];
        snprintf(nb, sizeof nb, "%d", iv);
        val = nb;
        changed = true;
      }
    } else {
      if (ImGui::DragInt("##v", &iv, 1.0f)) {
        char nb[32];
        snprintf(nb, sizeof nb, "%d", iv);
        val = nb;
        changed = true;
      }
    }
  }
  // 6) Float slider / drag
  else {
    float fv = strtof(val.c_str(), NULL);
    if (meta && meta->has_range) {
      if (ImGui::SliderFloat("##v", &fv, meta->lo, meta->hi, "%.3f")) {
        char nb[48];
        snprintf(nb, sizeof nb, "%.6f", fv);
        val = nb;
        changed = true;
      }
    } else {
      if (ImGui::DragFloat("##v", &fv, 0.01f, 0.0f, 0.0f, "%.3f")) {
        char nb[48];
        snprintf(nb, sizeof nb, "%.6f", fv);
        val = nb;
        changed = true;
      }
    }
  }

  if (changed) {
    g_doc.dirty = true;
    // Live-apply on discrete edits (checkbox/combo) or when releasing slider drag so GPU doesn't recompile mid-drag
    if (ImGui::IsItemDeactivatedAfterEdit() || ty == "bool" || ui_type == "checkbox" || (meta && !meta->items.empty())) {
      apply_and_save_current(root, false);
    }
  }

  // Per-parameter reset button (only active when modified)
  ImGui::SameLine();
  if (!modified) ImGui::BeginDisabled();
  if (ImGui::Button("R##rst", ImVec2(reset_w, 0))) {
    val = orig_val;
    g_doc.dirty = true;
    apply_and_save_current(root, false);
  }
  if (!modified) ImGui::EndDisabled();
  if (modified && ImGui::IsItemHovered())
    ImGui::SetTooltip("Reset to %s", orig_val.c_str());

  ImGui::PopID();
}

static bool matches_shell_and_local(const std::string &hay, const char *local_q) {
  if (local_q && *local_q && !contains_icase(hay, local_q)) return false;
  return shell_search_match(hay.c_str(), "");
}

// Cut text with "..." so it fits max_w. ASCII only: the font atlas has no glyph for bullets or dashes.
static std::string fit_text(const std::string &s, float max_w) {
  if (ImGui::CalcTextSize(s.c_str()).x <= max_w) return s;
  std::string t = s;
  while (!t.empty() && ImGui::CalcTextSize((t + "...").c_str()).x > max_w) t.pop_back();
  return t + "...";
}

static void draw_visuals_footer_bar(float scale) {
  ImVec2 p = ImGui::GetCursorScreenPos();
  float w = ImGui::GetContentRegionAvail().x;
  float h = ImGui::GetFrameHeight();
  ImDrawList *dl = ImGui::GetWindowDrawList();
  dl->AddRectFilled(p, ImVec2(p.x + w, p.y + h), PAL_SCRIM, 4.0f * scale);
  dl->AddLine(p, ImVec2(p.x + w, p.y), PAL_HAIRLINE, 1.0f);

  const char *hint = "Enter: Apply | Esc: Back";
  ImVec2 ts = ImGui::CalcTextSize(hint);
  dl->AddText(ImVec2(p.x + 8.0f * scale, p.y + (h - ts.y) * 0.5f), PAL_DIM, hint);
  ImGui::Dummy(ImVec2(w, h));
}

} // namespace

extern "C" void visuals_draw(float scale) {
#ifdef __APPLE__
  opt_begin("##visuals", scale);
  opt_disable_next();
  opt_action("Vulkan only", "", "Post-processing presets need the Vulkan renderer and do not run with Metal yet.");
  opt_end();
  return;
#else
  const char *root = rt_data_root();
  bool can_act = root && *root;
  visuals_rescan(false);

  // Sync saved ON/OFF choice once per session
  static bool restored = false;
  if (!restored) {
    restored = true;
    if (las_reshade_restore()) visuals_rescan(true);
  }

  bool is_on = las_reshade_enabled();
  std::string active_file = g_sel;

  // Ensure an inspected preset is loaded when presets exist
  if (g_inspect_filename.empty()) {
    if (!active_file.empty()) g_inspect_filename = active_file;
    else if (!g_summaries.empty()) g_inspect_filename = g_summaries[0].filename;
  }
  if (can_act && !g_inspect_filename.empty() && (!g_doc.loaded || g_doc.filename != g_inspect_filename)) {
    load_preset_doc(root, g_inspect_filename, g_doc);
    g_selected_fx.clear();
  }

  ImVec2 avail = ImGui::GetContentRegionAvail();
  // Runtime status, shortened to a header tag; the long text is dropped (launcher shows the same state)
  char st[256];
  st[0] = 0;
  las_reshade_status(st, sizeof st);
  bool waiting = is_on && strstr(st, "Waiting") != NULL;

  float footer_bar_h = ImGui::GetFrameHeight() + 2.0f * ImGui::GetStyle().ItemSpacing.y;
  float body_total_h = avail.y - footer_bar_h;
  if (body_total_h < 220.0f * scale) body_total_h = 220.0f * scale;
  float gap = 12.0f * scale;
  float left_w = avail.x * 0.34f;
  if (left_w < 300.0f * scale) left_w = 300.0f * scale;
  if (left_w > 420.0f * scale) left_w = 420.0f * scale;
  float right_w = avail.x - left_w - gap;
  if (right_w < 260.0f * scale) right_w = 260.0f * scale;

  ImGui::PushID("##visuals_studio");
  ImGui::PushStyleVar(ImGuiStyleVar_FrameRounding, 5.0f * scale);
  ImGui::PushStyleVar(ImGuiStyleVar_ChildRounding, 6.0f * scale);
  // Panel spacing: applies to this panel only (the menu's global style is left as it is)
  ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(14.0f * scale, 14.0f * scale));
  ImGui::PushStyleVar(ImGuiStyleVar_FramePadding, ImVec2(10.0f * scale, 6.0f * scale));

  // ==================== LEFT PANE: MASTER CONTROL + PRESET BROWSER ====================
  // Outer panes never scroll: only the inner lists do, so there is a single scrollbar per list
  ImGui::PushStyleColor(ImGuiCol_ChildBg, PAL_PANEL_DARK_V4(0.55f));
  ImGui::PushStyleColor(ImGuiCol_Border, PAL_HAIRLINE);
  ImGui::BeginChild("##vis_left", ImVec2(left_w, body_total_h), ImGuiChildFlags_Borders,
                    ImGuiWindowFlags_NoScrollbar);
  ImGui::PopStyleColor(2);

  ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(8.0f * scale, 8.0f * scale));

  // --- Master Power Switch Row ---
  {
    if (g_summaries.empty()) ImGui::BeginDisabled();
    ImGui::PushStyleColor(ImGuiCol_Button, is_on ? PAL_NAVY_HI_V4 : PAL_NAVY_V4);
    ImGui::PushStyleColor(ImGuiCol_ButtonHovered, PAL_ACCENT_DIM_V4);
    if (ImGui::Button(is_on ? "Post-Processing: On##pwr" : "Post-Processing: Off##pwr",
                      ImVec2(-FLT_MIN, ImGui::GetFrameHeight() + 4.0f * scale))) {
      g_select_failed = false;
      if (is_on) {
        las_reshade_select_off();
        visuals_rescan(true);
        set_toast("Post-processing disabled.");
      } else {
        std::string target = !g_inspect_filename.empty() ? g_inspect_filename
                                                         : (!g_summaries.empty() ? g_summaries[0].filename : "");
        if (!target.empty()) {
          g_select_failed = !las_reshade_select(target.c_str());
          visuals_rescan(true);
          set_toast(g_select_failed ? "Failed to load preset." : ("Enabled " + target), g_select_failed);
        }
      }
      is_on = las_reshade_enabled();
      active_file = g_sel;
    }
    ImGui::PopStyleColor(2);
    if (ImGui::IsItemHovered(ImGuiHoveredFlags_AllowWhenDisabled))
      ImGui::SetTooltip(is_on ? "Turn all post-processing effects off." : "Turn post-processing on with the picked preset.");
    if (g_summaries.empty()) ImGui::EndDisabled();

    if (is_on && waiting) ImGui::TextColored(PAL_DIM_V4, "Applies in-game");
    // (the runtime's status names the techniques it left out; the Vulkan path skips them, the rest still grades)
    if (is_on && strstr(st, "Unsupported shader skipped") != NULL) ImGui::TextColored(PAL_WARN_V4, "Unsupported shader skipped");
    if (g_select_failed) ImGui::TextColored(PAL_ERR_V4, "Preset load failed.");
  }

  ImGui::Separator();

  // Search and filter only when the list is long enough to need them
  const bool many_presets = g_scan.presets_n > 15;
  if (!many_presets) g_filter_group = 0;
  if (many_presets) {
    ImGui::SetNextItemWidth(-FLT_MIN);
    ImGui::InputTextWithHint("##psearch", "Search presets...", g_preset_search, sizeof g_preset_search);

    const char *flabels[3] = {"All", "Light/Med", "Heavy/RT"};
    float bw = (ImGui::GetContentRegionAvail().x - 12.0f * scale) / 3.0f;
    for (int f = 0; f < 3; f++) {
      if (f > 0) ImGui::SameLine();
      bool sel = (g_filter_group == f);
      ImGui::PushStyleColor(ImGuiCol_Button, sel ? PAL_ACCENT_DIM_V4 : PAL_NAVY_V4);
      ImGui::PushStyleColor(ImGuiCol_Text, sel ? PAL_WHITE_V4 : PAL_TEXT2_V4);
      if (ImGui::Button(flabels[f], ImVec2(bw, ImGui::GetFrameHeight()))) g_filter_group = f;
      ImGui::PopStyleColor(2);
    }
  }

  // --- Flat preset list (one row per preset, scrolls; leaves room for the bottom buttons) ---
  float footer_h = ImGui::GetFrameHeightWithSpacing() + 2.0f * ImGui::GetStyle().ItemSpacing.y;
  float list_h = ImGui::GetContentRegionAvail().y - footer_h;
  if (list_h < 100.0f * scale) list_h = 100.0f * scale;

  ImGui::BeginChild("##vis_preset_list", ImVec2(-FLT_MIN, list_h), ImGuiChildFlags_None);
  if (g_summaries.empty()) {
    ImGui::TextColored(PAL_DIM_V4, "No presets found.");
    ImGui::TextWrapped("Put .ini files in reshade/presets and shaders in reshade/shaders, then click Rescan.");
  } else {
    for (size_t i = 0; i < g_summaries.size(); i++) {
      const auto &s = g_summaries[i];
      if (!matches_shell_and_local(s.name, g_preset_search)) continue;
      if (g_filter_group == 1 && s.tier == LOAD_HEAVY) continue;
      if (g_filter_group == 2 && s.tier != LOAD_HEAVY) continue;

      bool is_active_live = (is_on && s.filename == active_file);
      bool is_inspected = (s.filename == g_inspect_filename);

      ImGui::PushID((int)i);
      ImVec2 row_pos = ImGui::GetCursorScreenPos();
      float row_w = ImGui::GetContentRegionAvail().x;
      float row_h = ImGui::GetTextLineHeight() + 16.0f * scale; // one line, about 36 px at this scale

      if (ImGui::InvisibleButton("##prow", ImVec2(row_w, row_h))) {
        g_inspect_filename = s.filename;
        if (can_act) {
          load_preset_doc(root, s.filename, g_doc);
          g_selected_fx.clear();
          // Clicking a preset directly activates it when Post-Processing is ON, or selects it cleanly
          g_select_failed = !las_reshade_select(s.filename.c_str());
          visuals_rescan(true);
          is_on = las_reshade_enabled();
          active_file = g_sel;
          if (g_select_failed) set_toast("Could not load " + s.name, true);
          else set_toast("Active preset: " + s.name);
        }
      }
      bool hov = ImGui::IsItemHovered();
      ImDrawList *dl = ImGui::GetWindowDrawList();

      ImU32 bg = is_inspected ? PAL_NAVY_HI : (hov ? PAL_NAVY : PAL_SCRIM);
      dl->AddRectFilled(row_pos, ImVec2(row_pos.x + row_w, row_pos.y + row_h), bg, 5.0f * scale);
      if (is_active_live) {
        // Thin accent bar marks the preset that is running
        dl->AddRectFilled(row_pos, ImVec2(row_pos.x + 3.5f * scale, row_pos.y + row_h), PAL_OK, 2.0f * scale);
      } else if (is_inspected) {
        dl->AddRectFilled(row_pos, ImVec2(row_pos.x + 3.0f * scale, row_pos.y + row_h), PAL_ACCENT, 2.0f * scale);
      }
      if (is_inspected || hov) {
        dl->AddRect(row_pos, ImVec2(row_pos.x + row_w, row_pos.y + row_h),
                    is_inspected ? PAL_ACCENT_A(160) : PAL_HAIRLINE_STRONG, 5.0f * scale);
      }

      float pad = 10.0f * scale;
      dl->AddText(ImVec2(row_pos.x + pad, row_pos.y + 8.0f * scale), is_inspected ? PAL_TEXT : PAL_TEXT2,
                  fit_text(preset_label(s.name), row_w - 2.0f * pad).c_str());
      ImGui::PopID();
    }
  }
  ImGui::EndChild();

  // --- Bottom buttons: low-key, always present ---
  ImGui::Separator();
  {
    float bw2 = (ImGui::GetContentRegionAvail().x - ImGui::GetStyle().ItemSpacing.x) * 0.5f;
    ImGui::PushStyleColor(ImGuiCol_Button, PAL_NAVY_V4);
    if (ImGui::Button("Rescan##vis", ImVec2(bw2, 0.0f))) {
      visuals_rescan(true);
      if (can_act && !g_inspect_filename.empty()) load_preset_doc(root, g_inspect_filename, g_doc);
      set_toast("Rescanned presets & shaders.");
    }
    ImGui::SameLine();
    if (!can_act) ImGui::BeginDisabled();
    if (ImGui::Button("Folder##vis", ImVec2(bw2, 0.0f))) open_reshade_folder(root, "presets");
    if (!can_act) ImGui::EndDisabled();
    ImGui::PopStyleColor();
  }

  ImGui::PopStyleVar(); // ItemSpacing
  ImGui::EndChild();    // ##vis_left

  // ==================== RIGHT PANE: INSPECTOR (PIPELINE + TUNING + INFO) ====================
  ImGui::SameLine(0.0f, gap);
  ImGui::PushStyleColor(ImGuiCol_ChildBg, PAL_PANEL_DARK_V4(0.45f));
  ImGui::PushStyleColor(ImGuiCol_Border, PAL_HAIRLINE);
  ImGui::BeginChild("##vis_right", ImVec2(right_w, body_total_h), ImGuiChildFlags_Borders,
                    ImGuiWindowFlags_NoScrollbar);
  ImGui::PopStyleColor(2);
  ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(8.0f * scale, 8.0f * scale));

  if (!g_doc.loaded) {
    ImGui::TextColored(PAL_DIM_V4, "Select a preset on the left.");
  } else {
    // --- Header Bar: Preset Name + Active/Dirty Badges + Quick Activate ---
    std::string disp_name = g_doc.filename;
    if (disp_name.size() > 4 && disp_name.substr(disp_name.size() - 4) == ".ini")
      disp_name.resize(disp_name.size() - 4);

    // Header: the name, one badge when the preset is heavy, and the Advanced switch at the right
    bool doc_heavy = false;
    for (const auto &s : g_summaries)
      if (s.filename == g_doc.filename) doc_heavy = (s.tier == LOAD_HEAVY);

    ImGui::AlignTextToFramePadding();
    ImGui::TextColored(PAL_TEXT_V4, "%s", fit_text(disp_name, ImGui::GetContentRegionAvail().x * 0.5f).c_str());
    if (doc_heavy) {
      ImGui::SameLine();
      draw_badge("High GPU", PAL_NAVY_HI, PAL_WARN, scale);
    }
    if (g_doc.dirty) {
      ImGui::SameLine();
      ImGui::TextColored(PAL_WARN_V4, "(unsaved)");
    }
    {
      const char *adv_lbl = g_adv_mode ? "Advanced: On##mode" : "Advanced##mode";
      float adv_w = ImGui::CalcTextSize("Advanced: On").x + 2.0f * ImGui::GetStyle().FramePadding.x;
      float ax = ImGui::GetContentRegionMax().x - adv_w;
      ImGui::SameLine();
      if (ax > ImGui::GetCursorPosX()) ImGui::SetCursorPosX(ax);
      ImGui::PushStyleColor(ImGuiCol_Button, g_adv_mode ? PAL_ACCENT_DIM_V4 : PAL_NAVY_V4);
      if (ImGui::Button(adv_lbl, ImVec2(adv_w, 0.0f))) {
        g_adv_mode = !g_adv_mode;
        if (!g_adv_mode) g_right_tab = 0;
      }
      ImGui::PopStyleColor();
      if (ImGui::IsItemHovered()) ImGui::SetTooltip("Show shader order, tuning sliders and extra actions.");
    }

    // --- Toast feedback line ---
    if (!g_toast_msg.empty() && ImGui::GetTime() < g_toast_until) {
      ImGui::TextColored(g_toast_is_err ? PAL_ERR_V4 : PAL_OK_V4, "%s", g_toast_msg.c_str());
    }

    // --- Anomaly / performance note: drawn only when there is text, sized to its content ---
    AnomalyInfo anom = analyze_preset_anomalies(g_doc);
    if (!anom.summary.empty()) {
      ImGui::PushStyleColor(ImGuiCol_ChildBg, PAL_NAVY_V4);
      ImGui::PushStyleColor(ImGuiCol_Border, PAL_WARN);
      ImGui::BeginChild("##vis_warn", ImVec2(-FLT_MIN, 0.0f),
                        ImGuiChildFlags_Borders | ImGuiChildFlags_AutoResizeY | ImGuiChildFlags_AlwaysUseWindowPadding,
                        ImGuiWindowFlags_NoScrollbar);
      ImGui::TextWrapped("Note: %s", anom.summary.c_str());
      ImGui::EndChild();
      ImGui::PopStyleColor(2);
    }

    // --- Sub-tabs: Pipeline | Tune | Info (Advanced only) ---
    if (g_adv_mode) {
      const char *tlabels[3] = {"Pipeline", "Tune", "Info"};
      float tw = (ImGui::GetContentRegionAvail().x - 2.0f * ImGui::GetStyle().ItemSpacing.x) / 3.0f;
      for (int t = 0; t < 3; t++) {
        if (t > 0) ImGui::SameLine();
        bool active_t = (g_right_tab == t);
        ImGui::PushStyleColor(ImGuiCol_Button, active_t ? PAL_ACCENT_DIM_V4 : PAL_NAVY_V4);
        ImGui::PushStyleColor(ImGuiCol_Text, active_t ? PAL_WHITE_V4 : PAL_TEXT2_V4);
        if (ImGui::Button(tlabels[t], ImVec2(tw, ImGui::GetFrameHeight()))) g_right_tab = t;
        ImGui::PopStyleColor(2);
      }
    }
    ImGui::Separator();

    // --- Scrollable Body above Sticky Action Footer ---
    float action_bar_h = ImGui::GetFrameHeightWithSpacing() + 2.0f * ImGui::GetStyle().ItemSpacing.y;
    float body_h = ImGui::GetContentRegionAvail().y - action_bar_h;
    if (body_h < 100.0f * scale) body_h = 100.0f * scale;

    ImGui::BeginChild("##vis_right_body", ImVec2(-FLT_MIN, body_h), ImGuiChildFlags_None);

    // ===== SUB-TAB 0: SHADER PIPELINE (Enable/Disable + Execution Order + Jump to Tune) =====
    if (!g_adv_mode) g_right_tab = 0;
    if (g_right_tab == 0) {
      if (g_adv_mode) {
        ImGui::Checkbox("Show inactive shaders", &g_show_disabled_techs);
        ImGui::Spacing();
      }

      if (g_doc.pipeline.empty()) {
        ImGui::TextColored(PAL_DIM_V4, "This preset has no Techniques= entries.");
      } else {
        int move_from = -1, move_to = -1;
        for (size_t i = 0; i < g_doc.pipeline.size(); i++) {
          auto &te = g_doc.pipeline[i];
          // An entry stays listed when it is switched off: that row is how it is switched back on. Only a shader the
          // preset never mentions (listed == false) is hidden until "Show inactive shaders" is on.
          if (!te.enabled && !te.listed && (!g_adv_mode || !g_show_disabled_techs)) continue;

          ImGui::PushID((int)i);
          const ShaderMeta *meta = (can_act && !te.fx.empty()) ? &get_shader_meta(root, te.fx) : NULL;
          bool fx_missing = (meta && !meta->found);

          // Card: one frame row plus 10 px, so the checkbox and buttons never clip
          ImVec2 cp = ImGui::GetCursorScreenPos();
          float cw = ImGui::GetContentRegionAvail().x;
          float fh = ImGui::GetFrameHeight();
          float ch = fh + 10.0f * scale;
          ImDrawList *dl = ImGui::GetWindowDrawList();
          dl->AddRectFilled(cp, ImVec2(cp.x + cw, cp.y + ch), te.enabled ? PAL_NAVY : PAL_SCRIM, 5.0f * scale);
          if (fx_missing) {
            dl->AddRect(cp, ImVec2(cp.x + cw, cp.y + ch), PAL_ERR, 5.0f * scale);
          } else if (te.enabled) {
            dl->AddRectFilled(cp, ImVec2(cp.x + 3.0f * scale, cp.y + ch),
                              is_heavy_shader(te.fx + te.tech) ? PAL_WARN : PAL_ACCENT, 2.0f * scale);
          }

          // Right block: Up | Down | Tune. The name gets whatever width is left.
          float up_w = fh;
          float tune_w = ImGui::CalcTextSize("Tune").x + 2.0f * ImGui::GetStyle().FramePadding.x;
          float btn_block_w = g_adv_mode ? up_w * 2.0f + tune_w + 2.0f * ImGui::GetStyle().ItemSpacing.x : 0.0f;
          float right_x = cp.x + cw - btn_block_w - 6.0f * scale;

          ImGui::SetCursorScreenPos(ImVec2(cp.x + 6.0f * scale, cp.y + 5.0f * scale));
          bool en = te.enabled;
          if (ImGui::Checkbox("##en", &en)) {
            te.enabled = en;
            g_doc.dirty = true;
            apply_and_save_current(root, false);
          }

          ImGui::SameLine();
          ImGui::AlignTextToFramePadding();
          if (g_adv_mode) {
            ImGui::TextColored(PAL_DIM_V4, "%2d.", (int)(i + 1));
            ImGui::SameLine();
          }
          float name_max = right_x - ImGui::GetCursorScreenPos().x - 8.0f * scale;
          std::string nm = te.fx.empty() ? te.tech : strip_fx_ext(te.fx);
          if (fx_missing) nm += " (missing)";
          ImGui::TextColored(fx_missing ? PAL_ERR_V4 : (te.enabled ? PAL_TEXT_V4 : PAL_DIM_V4), "%s",
                             fit_text(nm, name_max).c_str());

          if (g_adv_mode) {
            ImGui::SetCursorScreenPos(ImVec2(right_x, cp.y + 5.0f * scale));
            if (i == 0) ImGui::BeginDisabled();
            if (ImGui::Button("^##up", ImVec2(up_w, fh))) {
              move_from = (int)i;
              move_to = (int)i - 1;
            }
            if (i == 0) ImGui::EndDisabled();

            ImGui::SameLine();
            if (i + 1 >= g_doc.pipeline.size()) ImGui::BeginDisabled();
            if (ImGui::Button("v##dn", ImVec2(up_w, fh))) {
              move_from = (int)i;
              move_to = (int)i + 1;
            }
            if (i + 1 >= g_doc.pipeline.size()) ImGui::EndDisabled();

            ImGui::SameLine();
            bool has_params = !te.fx.empty() && g_doc.values.count(te.fx) > 0;
            if (!has_params && (!meta || meta->params.empty())) ImGui::BeginDisabled();
            if (ImGui::Button("Tune##t", ImVec2(tune_w, fh))) {
              g_selected_fx = te.fx;
              g_param_search[0] = 0;
              g_right_tab = 1;
            }
            if (!has_params && (!meta || meta->params.empty())) ImGui::EndDisabled();
          }

          // Advance cursor cleanly below card
          ImGui::SetCursorScreenPos(ImVec2(cp.x, cp.y + ch + 4.0f * scale));
          ImGui::PopID();
        }
        if (move_from >= 0 && move_to >= 0 && move_to < (int)g_doc.pipeline.size()) {
          std::swap(g_doc.pipeline[move_from], g_doc.pipeline[move_to]);
          g_doc.dirty = true;
          apply_and_save_current(root, false);
        }
      }
    }

    // ===== SUB-TAB 1: PARAMETER TUNING (Grouped by Shader -> ui_category, Smart Widgets) =====
    else if (g_right_tab == 1) {
      // Search & Filter Toolbar
      ImGui::SetNextItemWidth(ImGui::GetContentRegionAvail().x * 0.48f);
      ImGui::InputTextWithHint("##ksearch", "Filter...", g_param_search, sizeof g_param_search);
      ImGui::SameLine();
      ImGui::Checkbox("Modified", &g_only_modified_params);
      ImGui::SameLine();
      ImGui::Checkbox("Advanced", &g_show_advanced_params);

      if (!g_selected_fx.empty()) {
        ImGui::TextColored(PAL_ACCENT_V4, "Focused shader: %s", g_selected_fx.c_str());
        ImGui::SameLine();
        if (ImGui::SmallButton("Show all shaders")) g_selected_fx.clear();
      }
      ImGui::Separator();

      auto shaders = collect_tunable_shaders(g_doc);
      if (shaders.empty()) {
        ImGui::TextColored(PAL_DIM_V4, "No active shaders with parameters.");
      } else {
        int rendered_shaders = 0;
        for (size_t si = 0; si < shaders.size(); si++) {
          const std::string &sec = shaders[si];
          if (!g_selected_fx.empty() && to_lower_ascii(sec) != to_lower_ascii(g_selected_fx)) continue;

          // Shared ownership: changing a parameter below saves and rescans (apply_and_save_current ->
          // visuals_rescan(true) -> ensure_shader_index), which clears g_shader_meta_cache; a plain reference into it
          // would dangle for the rest of this loop (the crash when changing any parameter but the last one).
          const std::shared_ptr<const ShaderMeta> meta_ref = get_shader_meta_shared(root, sec);
          const ShaderMeta &meta = *meta_ref;
          auto sec_it = g_doc.values.find(sec);
          bool has_ini_keys = (sec_it != g_doc.values.end() && !sec_it->second.empty());
          if (!has_ini_keys && meta.params.empty()) continue;

          // Build unified key list: keys from preset INI in order (fallback: shader defaults if section absent in INI)
          std::vector<std::string> keys;
          if (has_ini_keys) {
            auto oit = g_doc.key_order.find(sec);
            if (oit != g_doc.key_order.end()) keys = oit->second;
            else {
              for (auto kv = sec_it->second.begin(); kv != sec_it->second.end(); ++kv)
                keys.push_back(kv->first);
            }
          } else {
            // Shader active in Techniques= but no [section] yet (like Radiant GI.ini): expose shader's own uniforms
            for (size_t pi = 0; pi < meta.params.size(); pi++) {
              if (meta.params[pi].hidden) continue;
              keys.push_back(meta.params[pi].name);
              if (g_doc.values[sec].find(meta.params[pi].name) == g_doc.values[sec].end()) {
                std::string dval = meta.params[pi].def_raw.empty() ? "0.000000" : meta.params[pi].def_raw;
                g_doc.values[sec][meta.params[pi].name] = dval;
                g_doc.orig_values[sec][meta.params[pi].name] = dval;
                g_doc.key_order[sec].push_back(meta.params[pi].name);
                if (std::find(g_doc.section_order.begin(), g_doc.section_order.end(), sec) == g_doc.section_order.end())
                  g_doc.section_order.push_back(sec);
              }
            }
          }

          // Count matching visible keys for this shader
          int visible_cnt = 0;
          for (size_t ki = 0; ki < keys.size(); ki++) {
            auto mit = meta.by_name.find(keys[ki]);
            const ShaderParamMeta *pm = (mit != meta.by_name.end()) ? &meta.params[mit->second] : NULL;
            if (pm && pm->hidden && !g_show_advanced_params) continue;
            std::string lbl = pm ? pm->label : pretty_var_name(keys[ki]);
            if (g_param_search[0] && !contains_icase(lbl, g_param_search) &&
                !contains_icase(keys[ki], g_param_search) && !contains_icase(sec, g_param_search))
              continue;
            if (g_only_modified_params) {
              std::string ov = g_doc.orig_values[sec][keys[ki]];
              if (g_doc.values[sec][keys[ki]] == ov) continue;
            }
            visible_cnt++;
          }
          if (visible_cnt == 0) continue;

          rendered_shaders++;
          char hdr[192];
          snprintf(hdr, sizeof hdr, "%s | %s (%d)###sec_%s", strip_fx_ext(sec).c_str(),
                   shader_category_tag(sec).c_str(), visible_cnt, sec.c_str());

          ImGuiTreeNodeFlags flags = ImGuiTreeNodeFlags_Framed | ImGuiTreeNodeFlags_SpanAvailWidth;
          if (!g_selected_fx.empty() || g_param_search[0] || rendered_shaders <= 2)
            flags |= ImGuiTreeNodeFlags_DefaultOpen;

          ImGui::PushStyleColor(ImGuiCol_Header, PAL_NAVY_V4);
          ImGui::PushStyleColor(ImGuiCol_HeaderHovered, PAL_NAVY_HI_V4);
          ImGui::PushStyleColor(ImGuiCol_HeaderActive, PAL_ACCENT_DIM_V4);
          bool open = ImGui::CollapsingHeader(hdr, flags);
          ImGui::PopStyleColor(3);

          if (open) {
            ImGui::Indent(6.0f * scale);
            std::string last_cat;

            int shader_changes = 0;
            for (size_t ki = 0; ki < keys.size(); ki++) {
              auto ovit = g_doc.orig_values.find(sec);
              auto vit = g_doc.values.find(sec);
              if (ovit == g_doc.orig_values.end() || vit == g_doc.values.end()) continue;
              auto ovk = ovit->second.find(keys[ki]);
              auto nvk = vit->second.find(keys[ki]);
              if (ovk != ovit->second.end() && nvk != vit->second.end() && ovk->second != nvk->second)
                shader_changes++;
            }
            if (shader_changes > 0) {
              ImGui::TextColored(PAL_WARN_V4, "%d changed", shader_changes);
              ImGui::SameLine();
              if (ImGui::SmallButton("Reset this shader##rs")) {
                for (size_t ki = 0; ki < keys.size(); ki++) {
                  auto ovit = g_doc.orig_values.find(sec);
                  if (ovit == g_doc.orig_values.end()) continue;
                  auto ovk = ovit->second.find(keys[ki]);
                  if (ovk != ovit->second.end()) g_doc.values[sec][keys[ki]] = ovk->second;
                }
                g_doc.dirty = true;
                apply_and_save_current(root, false);
                set_toast("Reset " + strip_fx_ext(sec) + " to saved values.");
              }
              ImGui::Spacing();
            }
            for (size_t ki = 0; ki < keys.size(); ki++) {
              const std::string &k = keys[ki];
              auto mit = meta.by_name.find(k);
              const ShaderParamMeta *pm = (mit != meta.by_name.end()) ? &meta.params[mit->second] : NULL;
              if (pm && pm->hidden && !g_show_advanced_params) continue;
              if (pm && !pm->category.empty() && pm->category != last_cat) {
                last_cat = pm->category;
                ImGui::Spacing();
                ImGui::TextColored(PAL_DIM_V4, "%s", last_cat.c_str());
              }
              render_param_control(root, sec, k, pm, scale);
            }
            ImGui::Unindent(6.0f * scale);
            ImGui::Spacing();
          }
        }
        if (rendered_shaders == 0) {
          ImGui::TextColored(PAL_DIM_V4, "No parameters match your current filter.");
        }
      }
    }

    // ===== SUB-TAB 2: PRESET INFO, PREPROCESSOR & DIAGNOSTICS =====
    else {
      ImGui::TextColored(PAL_DIM_V4, "FILE LOCATION");
      ImGui::TextWrapped("%s/reshade/presets/%s", root ? root : "", g_doc.filename.c_str());
      ImGui::Spacing();

      ImGui::TextColored(PAL_DIM_V4, "LIBRARY SCAN");
      ImGui::Text("%d %s, %d %s, %d %s",
                  g_scan.presets_n, g_scan.presets_n == 1 ? "preset" : "presets",
                  g_scan.shaders, g_scan.shaders == 1 ? "shader" : "shaders",
                  g_scan.textures, g_scan.textures == 1 ? "texture" : "textures");
      ImGui::Spacing();

      ImGui::TextColored(PAL_DIM_V4, "PREPROCESSOR DEFINITIONS");
      if (g_doc.preprocessor_defs.empty()) {
        ImGui::TextColored(PAL_DIM_V4, "(none)");
      } else {
        auto defs = split_csv(g_doc.preprocessor_defs);
        for (size_t i = 0; i < defs.size(); i++)
          ImGui::BulletText("%s", defs[i].c_str());
      }
      ImGui::Spacing();

      ImGui::TextColored(PAL_DIM_V4, "ACTIVE PIPELINE SUMMARY");
      int missing_cnt = 0;
      for (size_t i = 0; i < g_doc.pipeline.size(); i++) {
        if (!g_doc.pipeline[i].enabled) continue;
        const ShaderMeta &m = get_shader_meta(root, g_doc.pipeline[i].fx);
        if (!m.found) missing_cnt++;
        ImGui::TextColored(m.found ? PAL_TEXT2_V4 : PAL_ERR_V4, "  %2d. %s @ %s %s",
                           (int)(i + 1), g_doc.pipeline[i].tech.c_str(), g_doc.pipeline[i].fx.c_str(),
                           m.found ? "" : "[MISSING]");
      }
      if (missing_cnt > 0) {
        ImGui::Spacing();
        ImGui::TextColored(PAL_ERR_V4, "%d shader file(s) missing from reshade/shaders.", missing_cnt);
      }
    }

    ImGui::EndChild(); // ##vis_right_body

    // --- Sticky Action Footer Bar ---
    // Simple mode shows Save / Reset only while there are unsaved changes
    if (g_adv_mode || g_doc.dirty) {
    ImGui::Separator();
    {
      bool is_live_this = (is_on && g_doc.filename == active_file);
      // Labels are sized by their text (width 0) and the height is one frame plus a little
      float act_h = ImGui::GetFrameHeight() + 4.0f * scale;
      ImGui::PushStyleColor(ImGuiCol_Button, PAL_ACCENT_DIM_V4);
      ImGui::PushStyleColor(ImGuiCol_Text, PAL_WHITE_V4);
      if (ImGui::Button(is_live_this ? "Save##act" : "Apply##act", ImVec2(0.0f, act_h))) {
        apply_and_save_current(root, true);
      }
      ImGui::PopStyleColor(2);

      if (g_adv_mode) {
        ImGui::SameLine();
        if (ImGui::Button("Save Copy##act", ImVec2(0.0f, act_h))) {
          snprintf(g_save_as_name, sizeof g_save_as_name, "%s_custom", disp_name.c_str());
          g_open_save_as_popup = true;
        }
      }

      ImGui::SameLine();
      if (!g_doc.dirty) ImGui::BeginDisabled();
      if (ImGui::Button("Reset##act", ImVec2(0.0f, act_h))) {
        g_doc.values = g_doc.orig_values;
        g_doc.pipeline = g_doc.orig_pipeline;
        g_doc.preprocessor_defs = g_doc.orig_preprocessor;
        g_doc.dirty = false;
        apply_and_save_current(root, false);
        set_toast("Reverted unsaved changes.");
      }
      if (!g_doc.dirty) ImGui::EndDisabled();
    }
    }
  }

  ImGui::PopStyleVar(); // ItemSpacing
  ImGui::EndChild();    // ##vis_right

  // Dedicated bottom shortcut & status bar (never overlaps content)
  ImGui::Spacing();
  draw_visuals_footer_bar(scale);

  // --- Save As Copy Modal ---
  if (g_open_save_as_popup) {
    ImGui::OpenPopup("Save Preset Copy");
    g_open_save_as_popup = false;
  }
  if (ImGui::BeginPopupModal("Save Preset Copy", NULL, ImGuiWindowFlags_AlwaysAutoResize)) {
    ImGui::Text("New preset name (.ini added automatically):");
    ImGui::SetNextItemWidth(280.0f * scale);
    ImGui::InputText("##newname", g_save_as_name, sizeof g_save_as_name);
    ImGui::Spacing();
    if (ImGui::Button("Save & Use", ImVec2(110.0f * scale, 0))) {
      std::string nm = trim_str(g_save_as_name);
      if (!nm.empty() && nm.find('/') == std::string::npos && nm.find('\\') == std::string::npos &&
          nm.find("..") == std::string::npos) {
        if (nm.size() < 4 || to_lower_ascii(nm.substr(nm.size() - 4)) != ".ini") nm += ".ini";
        if (can_act && save_preset_doc(root, g_doc, nm)) {
          g_inspect_filename = nm;
          load_preset_doc(root, nm, g_doc);
          g_select_failed = !las_reshade_select(nm.c_str());
          visuals_rescan(true);
          set_toast("Created & activated " + nm);
          ImGui::CloseCurrentPopup();
        } else {
          set_toast("Could not write new preset file.", true);
        }
      }
    }
    ImGui::SameLine();
    if (ImGui::Button("Cancel", ImVec2(90.0f * scale, 0))) ImGui::CloseCurrentPopup();
    ImGui::EndPopup();
  }

  ImGui::PopStyleVar(4);
  ImGui::PopID();
#endif
}
