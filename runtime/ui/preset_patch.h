// Comment-preserving ReShade preset patcher.
//
// A preset is saved by rewriting only the lines the UI owns (`Techniques`,
// `TechniqueSorting`, `PreprocessorDefinitions` and the `key=value` lines of
// sections it edits). Comments, unknown keys, blank lines and ordering survive,
// because the user's own preset files must never lose data to a save.
//
// Header-only and dependency-free so builder/crates/repotests/tests/native_tests.rs can compile and
// check it on its own.
#pragma once

#include <cctype>
#include <cstddef>
#include <map>
#include <set>
#include <string>
#include <utility>
#include <vector>

namespace preset_patch {

inline std::string trim(const std::string &s) {
  size_t a = 0;
  while (a < s.size() && (s[a] == ' ' || s[a] == '\t' || s[a] == '\r' || s[a] == '\n')) a++;
  size_t b = s.size();
  while (b > a && (s[b - 1] == ' ' || s[b - 1] == '\t' || s[b - 1] == '\r' || s[b - 1] == '\n')) b--;
  return s.substr(a, b - a);
}

inline std::string lower(std::string s) {
  for (size_t i = 0; i < s.size(); i++)
    if (s[i] >= 'A' && s[i] <= 'Z') s[i] = (char)(s[i] - 'A' + 'a');
  return s;
}

// Shader defaults come as C literals (`float3(1, 2, 3)`, `true`, `0.5f`); a preset
// stores plain INI values, so convert them when a section is first created.
inline std::string normalize_default(const std::string &raw) {
  std::string s = trim(raw);
  const std::string low = lower(s);
  if (low == "true") return "1";
  if (low == "false") return "0";
  size_t lp = s.find('(');
  if (lp != std::string::npos && lp > 0 && s.back() == ')' &&
      lower(s.substr(0, lp)).compare(0, 5, "float") == 0) {
    const std::string body = s.substr(lp + 1, s.size() - lp - 2);
    std::string out;
    for (size_t i = 0; i < body.size(); i++) {
      char c = body[i];
      if (c == ' ' || c == 'f' || c == 'F' || c == 'h' || c == 'H') continue;
      out.push_back(c);
    }
    return out;
  }
  for (size_t i = 0; i < s.size(); i++) {
    if ((s[i] == 'f' || s[i] == 'F') && i > 0 && (isdigit((unsigned char)s[i - 1]) || s[i - 1] == '.')) {
      s.erase(i, 1);
      break;
    }
  }
  return s;
}

inline std::vector<std::string> split_lines(const std::string &raw) {
  std::vector<std::string> lines;
  size_t p = 0;
  while (p < raw.size()) {
    size_t nl = raw.find('\n', p);
    if (nl == std::string::npos) {
      lines.push_back(raw.substr(p));
      break;
    }
    std::string ln = raw.substr(p, nl - p);
    if (!ln.empty() && ln.back() == '\r') ln.pop_back();
    lines.push_back(ln);
    p = nl + 1;
  }
  return lines;
}

// sections: ordered list of (section name, ordered (key, value) pairs).
inline std::string patch(const std::string &raw, bool crlf, const std::string &pre_defs,
                         const std::string &techniques, const std::string &sorting,
                         const std::vector<std::pair<std::string, std::vector<std::pair<std::string, std::string>>>>
                             &sections) {
  const std::string eol = crlf ? "\r\n" : "\n";
  std::vector<std::string> lines = split_lines(raw);

  bool has_techs = false, has_sort = false, has_pre = false;
  size_t first_section = lines.size();
  for (size_t i = 0; i < lines.size(); i++) {
    std::string t = trim(lines[i]);
    if (!t.empty() && t[0] == '[') {
      first_section = i;
      break;
    }
    if (t.compare(0, 11, "Techniques=") == 0) has_techs = true;
    else if (t.compare(0, 18, "TechniqueSorting=") == 0) has_sort = true;
    else if (t.compare(0, 24, "PreprocessorDefinitions=") == 0) has_pre = true;
  }

  std::vector<std::string> inject;
  if (!has_pre && !pre_defs.empty()) inject.push_back("PreprocessorDefinitions=" + pre_defs);
  if (!has_techs) inject.push_back("Techniques=" + techniques);
  if (!has_sort && !sorting.empty()) inject.push_back("TechniqueSorting=" + sorting);

  std::map<std::string, const std::vector<std::pair<std::string, std::string>> *> sec_map;
  for (size_t i = 0; i < sections.size(); i++) sec_map[lower(sections[i].first)] = &sections[i].second;

  std::map<std::string, std::set<std::string>> written;
  std::set<std::string> seen_secs;
  std::string out;

  auto emit_inject = [&]() {
    for (size_t i = 0; i < inject.size(); i++) out += inject[i] + eol;
    inject.clear();
  };

  std::string cur_low;
  auto emit_missing = [&]() {
    if (cur_low.empty()) return;
    auto it = sec_map.find(cur_low);
    if (it == sec_map.end()) return;
    const std::vector<std::pair<std::string, std::string>> &kvs = *it->second;
    for (size_t i = 0; i < kvs.size(); i++) {
      if (written[cur_low].count(kvs[i].first)) continue;
      out += kvs[i].first + "=" + kvs[i].second + eol;
      written[cur_low].insert(kvs[i].first);
    }
  };

  if (first_section == lines.size()) emit_inject();

  for (size_t i = 0; i < lines.size(); i++) {
    if (i == first_section) emit_inject();
    std::string t = trim(lines[i]);
    if (t.empty()) {
      out += eol;
      continue;
    }
    if (t[0] == ';' || t[0] == '#') {
      out += lines[i] + eol;
      continue;
    }
    if (t[0] == '[' && t.back() == ']') {
      emit_missing();
      cur_low = lower(trim(t.substr(1, t.size() - 2)));
      seen_secs.insert(cur_low);
      out += lines[i] + eol;
      continue;
    }
    size_t eq = t.find('=');
    if (eq == std::string::npos) {
      out += lines[i] + eol;
      continue;
    }
    std::string k = trim(t.substr(0, eq));

    if (cur_low.empty()) {
      if (k == "Techniques") {
        out += "Techniques=" + techniques + eol;
        continue;
      }
      if (k == "TechniqueSorting") {
        out += "TechniqueSorting=" + sorting + eol;
        continue;
      }
      if (k == "PreprocessorDefinitions") {
        out += "PreprocessorDefinitions=" + pre_defs + eol;
        continue;
      }
      out += lines[i] + eol;
      continue;
    }

    auto it = sec_map.find(cur_low);
    bool replaced = false;
    if (it != sec_map.end()) {
      const std::string cur_val = trim(t.substr(eq + 1));
      const std::vector<std::pair<std::string, std::string>> &kvs = *it->second;
      for (size_t j = 0; j < kvs.size(); j++) {
        if (kvs[j].first == k) {
          // Untouched values keep their original line, spacing and all.
          out += (kvs[j].second == cur_val) ? lines[i] : (kvs[j].first + "=" + kvs[j].second);
          out += eol;
          written[cur_low].insert(kvs[j].first);
          replaced = true;
          break;
        }
      }
    }
    if (!replaced) out += lines[i] + eol; // unknown key: keep verbatim
  }

  emit_missing();

  // Sections the preset did not have yet (e.g. a shader whose uniforms the UI exposed).
  for (size_t i = 0; i < sections.size(); i++) {
    const std::string low = lower(sections[i].first);
    if (seen_secs.count(low) || sections[i].second.empty()) continue;
    out += "[" + sections[i].first + "]" + eol;
    for (size_t j = 0; j < sections[i].second.size(); j++)
      out += sections[i].second[j].first + "=" + sections[i].second[j].second + eol;
    out += eol;
  }

  return out;
}

} // namespace preset_patch
