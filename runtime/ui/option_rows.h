// Settings pages in two panes (runtime/ui/option_rows.mm): option rows on the left - an uppercase label, the value on
// the right (brighter when it isn't the default) - and the selected (controller) or hovered (mouse) row's description on
// the right, instead of tooltips. A / click changes a row (toggle / next value), left / right step it.
//
//   opt_begin("##general", scale);
//   opt_section("On screen");
//   if (opt_toggle("Show FPS", &g_settings.show_fps, false, "Shows the frame rate in the top right corner.")) settings_save();
//   opt_end();
#pragma once

void opt_begin(const char *id, float scale, float left_share = 0.56f);
void opt_section(const char *title);
bool opt_toggle(const char *label, bool *v, bool def, const char *desc);
// wrap: past the last value back to the first (and the other way); false: stops at the ends
bool opt_choice(const char *label, int *v, const char *const *names, int n, int def, const char *desc, bool wrap = true);
// steps of `step` between lo and hi; fmt formats the value (e.g. "%gx")
bool opt_slider(const char *label, float *v, float lo, float hi, float step, float def, const char *fmt, const char *desc);
// whole numbers lo..hi in steps of `step` (holding left / right speeds up); fmt formats it (e.g. "%d rupees"), lo_name
// (if given) is shown for lo instead (e.g. "Any")
bool opt_int(const char *label, int *v, int lo, int hi, int step, int def, const char *fmt, const char *desc,
             const char *lo_name = NULL);
// an action: true when activated. A button is drawn as a button (a pill around its label), so a page's actions no longer
// look like its read-only rows; opt_button_value carries a value on the right (e.g. "Install")
bool opt_button(const char *label, const char *desc);
bool opt_button_value(const char *label, const char *value, const char *desc);
// the one next thing on a page: the same pill in a filled accent row
bool opt_primary_button(const char *label, const char *desc);
// read-only information (a status, a value): dimmer and without the hover highlight, so it does not read as clickable
void opt_status(const char *label, const char *value, const char *desc);
// an action / item row with a value on the right (upper: the label in capitals, as option rows; false: as written,
// e.g. a seed name); true when activated
bool opt_action(const char *label, const char *value, const char *desc, bool upper = true, bool changed = false);
// a row that opens more (a submenu, a list on the right): a chevron on the right; true on A / click / Right
bool opt_link(const char *label, const char *desc);
// the next row is shown greyed out and can't be changed (e.g. forced by the seed)
void opt_disable_next(void);
// the same, with the reason shown in a small line under the row (e.g. "Needs Mouse combat"; the string must outlive the frame)
void opt_disable_next(const char *reason);
// the next row's setting applies on the next launch: a "Restart" tag left of its value
void opt_restart_next(void);
// the next row is drawn as chosen (a dimmer gold border without the cursor: the list shown beside it)
void opt_mark_next(void);
// the next row stands out: gold fill, border and label (a call to action, e.g. Sponsor)
void opt_highlight_next(void);
// the next row's value in red (a problem: e.g. the same button bound twice)
void opt_warn_next(void);
// rows after this sit one step in (+1) or back out (-1): options that belong to the row above
void opt_indent(int step);
// the last row of a page: "Reset this page". The first press asks (the value reads "Press again to confirm"), the second one,
// inside three seconds, returns true: the caller restores that page's defaults. desc says what is left alone.
bool opt_reset_page(const char *desc);
void opt_end(void);
// Instead of opt_end: the right pane holds rows of the caller's (e.g. the bindings of the category chosen on the left)
// - opt_split ends the left pane and opens the right one (its own nav scope: up / down stay in it), opt_desc_text
// shows the description there instead, opt_split_end closes it.
void opt_split(void);
void opt_desc_text(void);
void opt_split_end(void);
