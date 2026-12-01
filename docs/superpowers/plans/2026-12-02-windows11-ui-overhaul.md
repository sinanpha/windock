# Windows 11 UI Overhaul Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make WinDock's app window look like Windows 11 Task Manager, its context menus like the Windows 11 shell menu, and give it a new Fluent-style app icon from one shared source.

**Architecture:** Restyle in place. A new `theme.rs` holds the Fluent dark tokens used by every WinDock surface. `settings.rs` keeps its data model (Tab / Field / Kind / Act, `build()` rows, `run()` actions) but gets a custom 48px title bar, a collapsible NavigationView, command-bar page headers, WinUI-sized cards, tables for lists and a search mode. Pure geometry/matching functions carry the unit tests; visuals are checked from PNG dumps.

**Tech Stack:** Rust 2021, `windows` 0.62, `tiny-skia` 0.11, `text.rs` (DirectWrite/D2D software text), DWM (Mica Alt, Acrylic, `DwmDefWindowProc`).

**Spec:** `docs/superpowers/specs/2026-12-02-windows11-ui-overhaul-design.md`

## Global Constraints

- Builds offline: `cargo build --offline`; new crates only if already in the cargo cache (`tiny-skia` 0.11 as a build-dependency is allowed).
- Dark only. Type ramp: Caption 12, Body 14, BodyStrong 14 SemiBold (`FontFace::SemiBold`), Subtitle 20 SemiBold. Icons: Segoe Fluent Icons 16, chevrons 12.
- Radii: Control 4, Overlay 8. No animation timers except the search caret blink while focused.
- All lengths are logical px × `scale` (per-monitor DPI); round to whole pixels.
- Every existing setting, quick action, and the autostart / elevation / standby controls stay reachable.
- No red ("danger") styling anywhere in menus or the app window.
- Keyboard: Tab / arrows / Enter / Esc / Ctrl+1..5 keep working; Ctrl+F focuses search.
- `cargo test --offline` stays green after every task (82 tests today).

## Review Focus

- Window at its minimum size (640 × 480) at 125%: the search box shrinks and never overlaps the title text or the caption buttons; the nav is compact. → Task 3 `search_rect_never_overlaps_title_or_caption_buttons`.
- Maximized window with a custom frame: Windows extends a maximized window past the screen by the frame thickness, so the top of the title bar and content get cut off unless inset. → Task 3 `maximized_client_is_inset_by_frame`.
- Vietnamese typing in search: Unikey edits by sending Backspace then the accented character; Telex IME composes then commits. Text must end up exactly as typed. → Task 7 `unikey_backspace_then_char_sequence`.
- Moving the window to the 125% monitor (`WM_DPICHANGED`): title bar height, frame extension and nav widths are recomputed for the new scale. → Task 3 `frame_metrics_scale_with_dpi`.
- Search with no match shows an empty state instead of a blank page; Esc returns to the page the user was on. → Task 7 `no_results_shows_empty_state_and_esc_restores_tab`.

---

### Task 1: Shared Fluent theme and shell-style context menus

**Files:**
- Create: `src/theme.rs`
- Modify: `src/main.rs` (add `mod theme;`), `src/menu.rs`, `src/tray_overflow.rs`, `src/tooltip.rs`, `src/preview.rs` (colors only), `src/dock.rs:1579-1586` (window items use app image)

**Interfaces:**
- Produces (`theme.rs`, all `pub const …: gfx::Rgba` unless noted): `TEXT_PRIMARY [255,255,255,255]`, `TEXT_SECONDARY [255,255,255,200]`, `TEXT_TERTIARY [255,255,255,139]`, `TEXT_DISABLED [255,255,255,93]`, `FILL_SUBTLE_HOVER [255,255,255,15]`, `FILL_SUBTLE_PRESSED [255,255,255,11]`, `FILL_CONTROL [255,255,255,15]`, `FILL_CONTROL_HOVER [255,255,255,21]`, `FILL_CARD [255,255,255,13]`, `STROKE_CARD [0,0,0,26]`, `STROKE_CONTROL [255,255,255,18]`, `DIVIDER [255,255,255,21]`, `STROKE_FLYOUT [0,0,0,51]`, `FLYOUT_TINT [44,44,44,217]`, `FLYOUT_SOLID [44,44,44,255]`, `LAYER_ON_MICA [58,58,58,77]`, `LAYER_SOLID [39,39,39,255]`, `MICA_FALLBACK [32,32,32,255]`; `pub const RADIUS_CONTROL: f32 = 4.0`, `RADIUS_OVERLAY: f32 = 8.0`; `pub const FS_CAPTION: f32 = 12.0`, `FS_BODY: f32 = 14.0`, `FS_SUBTITLE: f32 = 20.0`, `ICON_SIZE: f32 = 16.0`, `CHEVRON_SIZE: f32 = 12.0`.
- Produces (`menu.rs`): `pub fn image_item(id: usize, label: impl Into<String>, image: std::rc::Rc<tiny_skia::Pixmap>) -> Entry` (new `image: Option<Rc<Pixmap>>` field on `Entry::Item`); `fn menu_metrics(scale: f32) -> MenuMetrics` with fields `pad, row_h, sep_h, icon_x, text_x, side_margin: f32`.

- [ ] **Step 1: Write failing tests in `menu.rs`**

```rust
#[test]
fn menu_metrics_match_windows_11_shell_menu() {
    let m = menu_metrics(1.0);
    assert_eq!((m.pad, m.row_h, m.sep_h, m.side_margin), (4.0, 32.0, 9.0, 4.0));
    assert_eq!((m.icon_x, m.text_x), (16.0, 48.0)); // 4 margin + 12, 4 + 44
    assert_eq!(menu_metrics(2.0).row_h, 64.0);
}

#[test]
fn danger_items_are_never_red() {
    for hovered in [false, true] {
        let normal = item_colors(false, false, false, hovered, [0, 120, 212, 255]);
        let danger = item_colors(true, false, false, hovered, [0, 120, 212, 255]);
        assert_eq!(normal, danger);
    }
}
```

- [ ] **Step 2: Run `cargo test --offline menu::` — expect FAIL (`menu_metrics` not defined, danger colors differ).**

- [ ] **Step 3: Implement.** Create `theme.rs` with the constants above. In `menu.rs`: add `menu_metrics`, use it in `measure()` and `render()`; font size `theme::FS_BODY`; when Acrylic is active paint a full-surface `FLYOUT_TINT` rounded (8) layer before items, else `FLYOUT_SOLID`; 1px `STROKE_FLYOUT` border inset 0.5; row hover/pressed `FILL_SUBTLE_HOVER`/`FILL_SUBTLE_PRESSED` inset by `side_margin`, radius 4; separators full width with 4px space above/below; chevron `'\u{E974'}` at 12px; `item_colors` ignores `danger` (remove `DANGER_*` constants); `image` items draw the pixmap at 16px in the icon slot. In `dock.rs` window items: use `menu::image_item` with the entry's small icon when present, fallback to the current glyph item. Replace hard-coded flyout colors in `tray_overflow.rs` (`BG_FALLBACK`, hover), `tooltip.rs` (`[44,44,46,245]`) and the preview card background with theme constants.

- [ ] **Step 4: Run `cargo test --offline` — expect all PASS.**

- [ ] **Step 5: Commit** `git commit -m "feat(ui): shared Fluent theme and Windows 11 shell-style context menus"`

---

### Task 2: New Fluent app icon from one source

**Files:**
- Create: `src/icon_art.rs` (only depends on `tiny_skia`; no `crate::` imports), `examples/icon_preview.rs`
- Modify: `src/app_icon.rs` (`render_pixmap` delegates), `build.rs` (`#[path = "src/icon_art.rs"] mod icon_art;`, replace `sample_icon_pixel` with `icon_art::render`), `Cargo.toml` (`[build-dependencies] tiny-skia = "0.11"`)

**Interfaces:**
- Produces: `pub fn render(size: u32) -> tiny_skia::Pixmap` (premultiplied RGBA); `pub const RESOURCE_SIZES: [u32; 6] = [16, 20, 24, 32, 48, 256]`; `pub fn is_small(size: u32) -> bool` (`size <= 24`).
- Art (spec 5.8): rounded-square tile (radius 22% of tile, 6% inset) with a top-to-bottom gradient `#4F8CFF → #5B4FE8`, a 1px inner top highlight `rgba(255,255,255,0.35)`; thin menu-bar line near the top (`rgba(255,255,255,0.85)`, 7% tall, 70% wide); frosted dock pill at the bottom (`rgba(255,255,255,0.22)` fill, `0.45` top stroke, 30% tall, 80% wide) with a soft shadow beneath; inside it four app tiles `#29B6F6, #66BB6A, #FFB300, #EF5350` (three dots, no menu-bar line, no shadow when `is_small`).

- [ ] **Step 1: Write failing tests in `icon_art.rs`**

```rust
#[test]
fn every_resource_size_renders_a_solid_centered_tile() {
    for &sz in &RESOURCE_SIZES {
        let pm = render(sz);
        assert_eq!((pm.width(), pm.height()), (sz, sz));
        assert_eq!(pm.pixel(0, 0).unwrap().alpha(), 0, "corner must be transparent at {sz}");
        assert_eq!(pm.pixel(sz / 2, sz / 3).unwrap().alpha(), 255, "tile must be opaque at {sz}");
    }
}

#[test]
fn small_sizes_use_simplified_variant() {
    assert!(is_small(16) && is_small(24) && !is_small(32));
}
```

- [ ] **Step 2: Run `cargo test --offline icon_art` — expect FAIL.**
- [ ] **Step 3: Implement `render`, wire `app_icon::render_pixmap` and `build.rs` (build.rs converts the premultiplied pixmap to straight BGRA bottom-up for the DIB; keep its `.res` writer) and add `examples/icon_preview.rs` writing `target/icon_preview/icon_{size}.png` for every size plus a 256px sheet with 16/32/48 rendered side by side.**
- [ ] **Step 4: Run `cargo test --offline` and `cargo run --offline --example icon_preview` — expect PASS and 7 PNGs. Show the sheet to the user and get sign-off before committing (spec 5.8).**
- [ ] **Step 5: Commit** `git commit -m "feat(icon): Fluent-style WinDock icon rendered from one shared source"`

---

### Task 3: Custom 48px title bar (Task Manager frame)

**Files:**
- Create: `src/settings_frame.rs` (pure geometry + hit testing, no Win32 calls)
- Modify: `src/settings.rs` (`open_at`, `wndproc`: `WM_NCCALCSIZE`, `WM_NCHITTEST`, `WM_ACTIVATE` repaint, `WM_DPICHANGED`, `WM_GETMINMAXINFO` min 640 × 480; title bar drawing; content y offset)

**Interfaces:**
- Produces: `pub struct FrameMetrics { pub title_h: f32, pub icon_x: f32, pub icon_size: f32, pub title_x: f32, pub search_h: f32, pub search_max_w: f32, pub caption_w: f32 }`; `pub fn frame_metrics(scale: f32) -> FrameMetrics` (48, 16, 16, 48, 32, 400, 138 = 3 × 46, all × scale); `pub fn search_rect(win_w: f32, title_text_right: f32, m: &FrameMetrics) -> Option<(f32, f32, f32, f32)>` (centered, max 400, ≥ 12px from title text and caption area, None when < 160 wide); `pub enum TitleHit { Caption, Search, CaptionButtons, Client, ResizeTop }`; `pub fn title_hit(x: f32, y: f32, win_w: f32, m: &FrameMetrics, search: Option<(f32, f32, f32, f32)>, resize_border: f32) -> TitleHit`; `pub fn maximized_inset(frame_thickness: i32, maximized: bool) -> i32`.

- [ ] **Step 1: Write failing tests in `settings_frame.rs`**

```rust
#[test]
fn frame_metrics_scale_with_dpi() {
    assert_eq!(frame_metrics(1.25).title_h, 60.0);
    assert_eq!(frame_metrics(2.0).caption_w, 276.0);
}

#[test]
fn search_rect_never_overlaps_title_or_caption_buttons() {
    let m = frame_metrics(1.25);
    let win_w = 640.0 * 1.25;
    let title_right = m.title_x + 60.0 * 1.25;
    if let Some((x, _, w, _)) = search_rect(win_w, title_right, &m) {
        assert!(x >= title_right + 12.0 * 1.25);
        assert!(x + w <= win_w - m.caption_w - 12.0 * 1.25);
    }
    assert_eq!(search_rect(1600.0, 100.0, &frame_metrics(1.0)).unwrap().2, 400.0);
}

#[test]
fn title_hit_regions() {
    let m = frame_metrics(1.0);
    let s = search_rect(1000.0, 110.0, &m);
    assert_eq!(title_hit(300.0, 10.0, 1000.0, &m, s, 6.0), TitleHit::Caption);
    assert_eq!(title_hit(500.0, 24.0, 1000.0, &m, s, 6.0), TitleHit::Search);
    assert_eq!(title_hit(990.0, 10.0, 1000.0, &m, s, 6.0), TitleHit::CaptionButtons);
    assert_eq!(title_hit(300.0, 2.0, 1000.0, &m, s, 6.0), TitleHit::ResizeTop);
    assert_eq!(title_hit(300.0, 60.0, 1000.0, &m, s, 6.0), TitleHit::Client);
}

#[test]
fn maximized_client_is_inset_by_frame() {
    assert_eq!(maximized_inset(8, true), 8);
    assert_eq!(maximized_inset(8, false), 0);
}
```

- [ ] **Step 2: Run `cargo test --offline settings_frame` — expect FAIL.**
- [ ] **Step 3: Implement the module, then wire `settings.rs`:** `WM_NCCALCSIZE` (wParam TRUE) keeps left/right/bottom borders, removes the caption, and applies `maximized_inset(GetSystemMetricsForDpi(SM_CYFRAME)+SM_CXPADDEDBORDER, IsZoomed)` to the top; `DwmExtendFrameIntoClientArea` with top margin = `title_h` (re-applied on `WM_DPICHANGED`); every message first goes through `DwmDefWindowProc` (return its result when it handles one, so caption buttons and Snap Layouts work); `WM_NCHITTEST` maps `TitleHit::Caption → HTCAPTION`, `ResizeTop → HTTOP`, `CaptionButtons →` the DwmDefWindowProc result, others `HTCLIENT`, plus `DefWindowProc` for side/bottom borders. Draw in the title area: app icon (16px, from `icon_art::render`), "WinDock" Caption 12 in `TEXT_PRIMARY` (active) / `TEXT_TERTIARY` (inactive), and the search box (Control fill, 1px `STROKE_CONTROL`, radius 4, magnifier `'\u{E721}'` 16, placeholder "Tìm cài đặt" `TEXT_SECONDARY`). Content and nav start at `title_h`.
- [ ] **Step 4: Run `cargo test --offline` — expect PASS. Run WinDock, open the window: drag by title, Snap Layouts on maximize hover, maximize (nothing cut off), resize all edges, move to the 125% monitor.**
- [ ] **Step 5: Commit** `git commit -m "feat(settings): Task Manager custom title bar with search box"`

---

### Task 4: Collapsible NavigationView

**Files:**
- Modify: `src/settings_frame.rs` (nav geometry), `src/settings.rs` (sidebar render/hit, `pane_geometry`, tooltip in compact mode, remove brand block and badges)

**Interfaces:**
- Consumes: `frame_metrics` (Task 3).
- Produces: `pub struct NavGeom { pub pane_w: f32, pub compact: bool, pub item_h: f32, pub item_margin: f32, pub icon_cx: f32, pub label_x: f32, pub hamburger: (f32, f32, f32, f32) }`; `pub fn nav_geometry(win_w: f32, scale: f32, user_compact: bool) -> NavGeom` (expanded 280, compact 48, item 40, margin 4, icon center 24, label 48, hamburger 40 × 36 at (4, title_h + 4); compact when `user_compact || win_w < 860 × scale`). `Settings` gains `nav_compact: bool` (persisted only in memory).

- [ ] **Step 1: Write failing tests**

```rust
#[test]
fn nav_auto_compacts_below_860_and_on_user_request() {
    assert!(!nav_geometry(1000.0, 1.0, false).compact);
    assert!(nav_geometry(859.0, 1.0, false).compact);
    assert!(nav_geometry(1000.0, 1.0, true).compact);
    assert_eq!(nav_geometry(1000.0, 1.0, false).pane_w, 280.0);
    assert_eq!(nav_geometry(800.0, 2.0, false).pane_w, 96.0);
}
```
  Update `content_width_stays_safe_at_minimum_window_size` to use 640 × scale and the compact pane.

- [ ] **Step 2: Run — expect FAIL.**
- [ ] **Step 3: Implement.** Hamburger glyph `'\u{E700}'` toggles `nav_compact`; items Tổng quan / Dock / Menu bar / App đã ghim / Màn hình with selected fill `FILL_SUBTLE_HOVER` + 3 × 16 accent pill (radius 1.5) at x = item left; footer items "Mở file cấu hình" (`'\u{E8A5}'`) and "Thoát WinDock" (`'\u{E7E8}'`) bottom-aligned after a `DIVIDER`; labels hidden in compact, where hover for 500ms shows `tooltip::show(label, …)`. Remove the brand block and count badges. Content layer x = `pane_w`.
- [ ] **Step 4: Run tests; check expanded, compact, and auto-compact by resizing.**
- [ ] **Step 5: Commit** `git commit -m "feat(settings): collapsible Task Manager NavigationView"`

---

### Task 5: Command-bar headers and WinUI cards / controls

**Files:**
- Modify: `src/settings.rs` (`build()` card heights and spacing, header row, `render_detail_rows`, `render_home`, `draw_win11_switch`, slider/combo/button drawing; remove `Tab::subtitle` from rendering, keep it for search)

**Interfaces:**
- Consumes: theme constants (Task 1), `nav_geometry` (Task 4).
- Produces: `fn header_commands(tab: Tab, active: bool) -> Vec<(char, &'static str, Act)>` (Overview → `[('\u{E7E8}' or '\u{E768}', "Tạm tắt WinDock" / "Bật WinDock", Act::MasterToggle), ('\u{E72C}', "Khởi động lại", Act::Restart)]`, others empty); constants `HEADER_H = 56.0`, `CARD_H_DESC = 64.0`, `CARD_H_PLAIN = 48.0`, `CARD_GAP = 2.0`, `SECTION_TOP = 28.0`, `SECTION_BOTTOM = 8.0`.

- [ ] **Step 1: Write failing tests**

```rust
#[test]
fn cards_use_winui_heights_and_gaps() {
    let s = test_settings(Tab::Dock, 1.0); // helper building a Settings without a window
    let cards: Vec<&Row> = s.rows.iter().filter(|r| !matches!(r.kind, Kind::Section(_))).collect();
    assert!(cards.iter().all(|r| r.h == 64.0 || r.h == 48.0));
    assert_eq!(cards[1].y - (cards[0].y + cards[0].h), 2.0);
    assert!(s.rows[0].y >= 56.0); // below the command bar
}

#[test]
fn header_commands_only_on_overview() {
    assert_eq!(header_commands(Tab::Overview, true).len(), 2);
    assert!(header_commands(Tab::Dock, true).is_empty());
}
```
  (`test_settings` is a `#[cfg(test)]` constructor with `hwnd: HWND::default()`, `scale`, default config and empty lists; it calls `build()` only.)

- [ ] **Step 2: Run — expect FAIL.**
- [ ] **Step 3: Implement** per spec 5.4–5.5: header title Subtitle 20 SemiBold at x = content left + 24 (content padding 24), command buttons right-aligned (icon 16 + label 14, 32 tall, hover `FILL_SUBTLE_HOVER`); cards radius 4 with `FILL_CARD` + 1px `STROKE_CARD`, icon 16 at x+16, title 14, description 12 `TEXT_SECONDARY`; ToggleSwitch 40 × 20 (off: 1px `TEXT_SECONDARY` stroke, 12px knob; on: accent, dark knob 12 → 14 on hover) with "Bật/Tắt" 14 12px to its left; Slider 4px track, 20px `[69,69,69]` thumb + 12px accent dot (14 on hover); ComboBox 32 tall `FILL_CONTROL` + `STROKE_CONTROL`, chevron `'\u{E70D}'` 12; Overview cards restyled with the same tokens (layout unchanged).
- [ ] **Step 4: Run tests; dump and compare each page (Task 8 dump can be pulled forward if helpful).**
- [ ] **Step 5: Commit** `git commit -m "feat(settings): command-bar headers and WinUI cards and controls"`

---

### Task 6: Task Manager tables for pinned apps and tray icons

**Files:**
- Modify: `src/settings.rs` (`Kind::TableHeader(Vec<&'static str>)`, `Kind::Pin` / `Kind::Tray` rows rendered as table rows, hover-only row actions)

**Interfaces:**
- Produces: `TABLE_HEADER_H = 32.0`, `TABLE_ROW_H = 40.0`; pins columns `["Tên", "Vị trí"]`, tray columns `["Tên", "Tiến trình", "Hiển thị"]`; existing `Act::PinMove / PinRemove / PinOpenLocation / SetTrayState` reused.

- [ ] **Step 1: Write failing test**

```rust
#[test]
fn pins_and_tray_render_as_tables() {
    let s = test_settings_with_pins(Tab::Pins, 1.0, 3);
    assert!(matches!(s.rows[0].kind, Kind::TableHeader(_)));
    assert_eq!(s.rows.iter().filter(|r| matches!(r.kind, Kind::Pin(_))).count(), 3);
    assert!(s.rows.iter().filter(|r| matches!(r.kind, Kind::Pin(_))).all(|r| r.h == 40.0));
}
```

  (`test_settings_with_pins(tab, scale, n)` is `test_settings` from Task 5 plus `n` fake `pins` entries `("C:\\x{i}.exe", "App {i}", None, None)`.)

- [ ] **Step 2: Run — expect FAIL.**
- [ ] **Step 3: Implement** spec 5.5 tables: header Caption 12 `TEXT_SECONDARY`, `DIVIDER` under it; rows icon 16 · name 14 · path/exe 12 `TEXT_SECONDARY` ellipsized; hover `FILL_SUBTLE_HOVER` radius 4; pin actions ↑ `'\u{E70E}'` ↓ `'\u{E70D}'` ✕ `'\u{E711}'` as 32px subtle buttons visible on hover; tray "Hiển thị" column keeps the Hiện / Thu gọn / Ẩn segmented control, compact (28 tall).
- [ ] **Step 4: Run tests; check both tables by hand (move a pin, change a tray state).**
- [ ] **Step 5: Commit** `git commit -m "feat(settings): Task Manager tables for pinned apps and tray icons"`

---

### Task 7: Settings search

**Files:**
- Create: `src/search.rs` (pure: folding, matching, text editing)
- Modify: `src/settings.rs` (search state, `WM_CHAR`, `WM_KEYDOWN` Ctrl+F / Esc / Enter / editing keys, caret timer, results page built from every tab's rows)

**Interfaces:**
- Produces (`search.rs`): `pub fn fold(s: &str) -> String` (lowercase, strips Vietnamese diacritics incl. đ → d); `pub fn matches(query: &str, haystack: &str) -> bool` (every whitespace-separated folded query word is a substring of folded haystack); `pub struct EditState { pub text: String, pub caret: usize /* char index */ }`; `pub enum EditKey { Char(char), Backspace, Delete, Home, End, Left, Right, CtrlBackspace, SelectAllThenChar(char) }`; `impl EditState { pub fn apply(&mut self, k: EditKey) }`.
- Settings: `search: Option<SearchState>` where `SearchState { edit: EditState, return_tab: Tab, focused: bool }`; `fn build_search_results(&mut self)` reuses each tab's `build()` rows, keeps cards whose `label`/`sub`/tab title/`Tab::subtitle` match, inserts `Kind::Section(tab title)` per tab, and `Kind::Info("Không tìm thấy cài đặt nào cho “…”")` when empty.

- [ ] **Step 1: Write failing tests in `search.rs` and `settings.rs`**

```rust
#[test]
fn diacritic_insensitive_matching() {
    assert_eq!(fold("Màn hình Đang"), "man hinh dang");
    assert!(matches("man hinh", "Màn hình đang kết nối"));
    assert!(matches("PHONG to", "Phóng to khi rê chuột"));
    assert!(!matches("thung rac", "Nút Start"));
}

#[test]
fn unikey_backspace_then_char_sequence() {
    let mut e = EditState { text: String::new(), caret: 0 };
    for k in [EditKey::Char('m'), EditKey::Char('a'), EditKey::Backspace, EditKey::Char('à'), EditKey::Char('n')] {
        e.apply(k);
    }
    assert_eq!((e.text.as_str(), e.caret), ("màn", 3));
    e.apply(EditKey::CtrlBackspace);
    assert_eq!(e.text, "");
}

#[test]
fn no_results_shows_empty_state_and_esc_restores_tab() {
    let mut s = test_settings(Tab::MenuBar, 1.0);
    s.start_search();
    s.search_type("zzzz");
    assert!(s.rows.iter().any(|r| matches!(&r.kind, Kind::Info(t) if t.contains("Không tìm thấy"))));
    s.end_search();
    assert_eq!(s.tab, Tab::MenuBar);
    assert!(s.search.is_none());
}
```

- [ ] **Step 2: Run — expect FAIL.**
- [ ] **Step 3: Implement** `search.rs`, then the settings wiring: click on the search box or Ctrl+F focuses (`SetFocus`), `WM_CHAR` feeds printable chars (ignore control chars < 0x20), `WM_KEYDOWN` maps editing keys, Enter selects the first result's tab and clears search, Esc clears and restores `return_tab`; caret timer 530ms only while focused; page title becomes `Kết quả cho “{text}”`; results cards stay interactive (same `Act`s).
- [ ] **Step 4: Run tests; type "man hinh" and "phóng to" with Unikey Telex in the running app.**
- [ ] **Step 5: Commit** `git commit -m "feat(settings): diacritic-insensitive settings search in the title bar"`

---

### Task 8: PNG dumps, visual pass, README

**Files:**
- Modify: `src/settings.rs` (after `render()`, save `pm` to `{WINDOCK_DUMP}/WinDock_Settings_{tab}.png`), `src/menu.rs` (save each panel to `{WINDOCK_DUMP}/WinDock_Menu.png`), `README.md`

- [ ] **Step 1: Add the dumps (only when `WINDOCK_DUMP` is set, same pattern as `gfx::Canvas::present`).**
- [ ] **Step 2: Run with `WINDOCK_DUMP` on both monitors (200% and 125%), open every page, the search, a Dock icon menu and a tray menu; compare against the Task Manager and desktop-menu references and fix spacing/colors.**
- [ ] **Step 3: Update README: new app window (title bar search, compact nav, tables), Fluent menus, new icon, and add the 7 missing modules plus `theme.rs`, `icon_art.rs`, `search.rs`, `settings_frame.rs` to the module table.**
- [ ] **Step 4: `cargo test --offline` and `cargo build --release --offline` — expect PASS.**
- [ ] **Step 5: Commit** `git commit -m "docs: README for the Windows 11 UI overhaul; dump app window and menus"`
