// The one colour palette of the launcher and the menus: blue, from the launcher backdrop's sky (runtime/ui/assets/
// backdrop.jpg). Every colour in runtime/ui is a token from here; builder/crates/repotests/tests/text_checks2.rs enforces it.
#pragma once
#include "imgui.h"

#define PAL_A(c, a) (((c) & 0x00FFFFFFu) | ((ImU32)(a) << 24))
#define PAL_WHITE_A(a) PAL_A(0xFFFFFFu, a)
#define PAL_BLACK_A(a) PAL_A(0x000000u, a)
#define PAL_WHITE_V4 ImVec4(1, 1, 1, 1)
#define PAL_WHITE_V4_A(a) ImVec4(1, 1, 1, a)
#define PAL_CLEAR_V4 ImVec4(0, 0, 0, 0)
// deep navy: panels (translucent over the backdrop), the text on them is white
#define PAL_PANEL_U32 IM_COL32(12, 24, 45, 255)
#define PAL_PANEL_V4 ImVec4(0.047f, 0.094f, 0.176f, 0.96f)
#define PAL_PANEL_HOME_V4 ImVec4(0.047f, 0.094f, 0.176f, 0.88f)
#define PAL_PANEL_DARK_V4(a) ImVec4(0.02f, 0.06f, 0.15f, a)
#define PAL_SCRIM IM_COL32(10, 17, 36, 255)
#define PAL_NAVY IM_COL32(16, 32, 62, 255)
#define PAL_NAVY_HI IM_COL32(24, 48, 88, 255)
#define PAL_NAVY_V4 ImVec4(0.063f, 0.125f, 0.243f, 1)
#define PAL_NAVY_HI_V4 ImVec4(0.094f, 0.188f, 0.345f, 1)
#define PAL_HAIRLINE PAL_WHITE_A(38)
#define PAL_HAIRLINE_STRONG PAL_WHITE_A(64)
// light cyan: the one accent (focus, selection, the primary action)
#define PAL_ACCENT IM_COL32(140, 215, 255, 255)
#define PAL_ACCENT_A(a) PAL_A(PAL_ACCENT, a)
#define PAL_ACCENT_V4 ImVec4(0.549f, 0.843f, 1.0f, 1)
#define PAL_ACCENT_V4_A(a) ImVec4(0.549f, 0.843f, 1.0f, a)
#define PAL_ACCENT_DIM_V4 ImVec4(0.36f, 0.62f, 0.86f, 1)
#define PAL_ACCENT_DIM IM_COL32(92, 158, 219, 255)
// text
#define PAL_TEXT IM_COL32(236, 244, 255, 255)
#define PAL_TEXT_V4 ImVec4(0.925f, 0.957f, 1.0f, 1)
#define PAL_TEXT2 IM_COL32(204, 224, 250, 255)
#define PAL_TEXT2_V4 ImVec4(0.8f, 0.878f, 0.98f, 1)
#define PAL_DIM IM_COL32(150, 176, 212, 255)
#define PAL_DIM_V4 ImVec4(0.588f, 0.69f, 0.831f, 1)
#define PAL_OFF IM_COL32(132, 150, 178, 255)
// status
#define PAL_OK IM_COL32(130, 225, 170, 255)
#define PAL_OK_V4 ImVec4(0.51f, 0.882f, 0.667f, 1)
#define PAL_WARN IM_COL32(250, 205, 125, 255)
#define PAL_WARN_V4 ImVec4(0.98f, 0.8f, 0.5f, 1)
#define PAL_ERR IM_COL32(245, 120, 110, 255)
#define PAL_ERR_V4 ImVec4(0.961f, 0.471f, 0.431f, 1)
#define PAL_DANGER_SOFT_V4 ImVec4(0.45f, 0.20f, 0.20f, 0.85f)  // a destructive button at rest (Remove)

// Crest & Pinion emblem colours (the launcher's logo, runtime/ui/launcher.mm draw_crest)
#define PAL_CREST_PRIMARY IM_COL32(244, 247, 251, 255)
#define PAL_CREST_ACCENT IM_COL32(77, 166, 255, 255)
#define PAL_CREST_GOLD IM_COL32(232, 190, 99, 255)

// ImGui's widget colours from the palette (menu.mm and the launcher both call it)
static inline void pal_apply_style(ImGuiStyle &s) {
    ImVec4 *c = s.Colors;
    const ImVec4 hover = PAL_ACCENT_DIM_V4, press = PAL_ACCENT_V4, frame = PAL_NAVY_HI_V4;
    c[ImGuiCol_WindowBg] = PAL_PANEL_V4;
    c[ImGuiCol_ChildBg] = PAL_PANEL_V4;
    c[ImGuiCol_PopupBg] = PAL_PANEL_V4;
    c[ImGuiCol_Text] = PAL_TEXT_V4;
    c[ImGuiCol_TextDisabled] = PAL_DIM_V4;
    c[ImGuiCol_FrameBg] = PAL_NAVY_HI_V4;
    c[ImGuiCol_FrameBgHovered] = PAL_ACCENT_DIM_V4;
    c[ImGuiCol_FrameBgActive] = hover;
    c[ImGuiCol_Button] = frame;
    c[ImGuiCol_ButtonHovered] = hover;
    c[ImGuiCol_ButtonActive] = press;
    c[ImGuiCol_Header] = frame;
    c[ImGuiCol_HeaderHovered] = hover;
    c[ImGuiCol_HeaderActive] = press;
    c[ImGuiCol_Tab] = PAL_NAVY_V4;
    c[ImGuiCol_TabHovered] = hover;
    c[ImGuiCol_TabSelected] = hover;
    c[ImGuiCol_TabSelectedOverline] = PAL_ACCENT_V4;
    c[ImGuiCol_CheckMark] = PAL_ACCENT_V4;
    c[ImGuiCol_SliderGrab] = PAL_ACCENT_DIM_V4;
    c[ImGuiCol_SliderGrabActive] = PAL_ACCENT_V4;
    c[ImGuiCol_NavCursor] = PAL_ACCENT_V4;
    c[ImGuiCol_Separator] = PAL_DIM_V4;
    c[ImGuiCol_TitleBg] = c[ImGuiCol_TitleBgActive] = c[ImGuiCol_WindowBg];
}
