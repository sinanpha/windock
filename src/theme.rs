//! Windows 11 Fluent (WinUI 3) dark design tokens shared by every Glasspier surface:
//! the app window, context menus, the tray overflow drawer, window previews and tooltips.
//! Values are WinUI 3 dark-theme tokens expressed as straight RGBA.

#![allow(dead_code)] // tokens are adopted surface by surface

use crate::gfx::Rgba;

// Text
pub const TEXT_PRIMARY: Rgba = [255, 255, 255, 255];
pub const TEXT_SECONDARY: Rgba = [255, 255, 255, 200];
pub const TEXT_TERTIARY: Rgba = [255, 255, 255, 139];
pub const TEXT_DISABLED: Rgba = [255, 255, 255, 93];

// Fills
pub const FILL_SUBTLE_HOVER: Rgba = [255, 255, 255, 15];
pub const FILL_SUBTLE_PRESSED: Rgba = [255, 255, 255, 11];
pub const FILL_CONTROL: Rgba = [255, 255, 255, 15];
pub const FILL_CONTROL_HOVER: Rgba = [255, 255, 255, 21];
pub const FILL_CARD: Rgba = [255, 255, 255, 13];

// Strokes
pub const STROKE_CARD: Rgba = [0, 0, 0, 26];
pub const STROKE_CONTROL: Rgba = [255, 255, 255, 18];
pub const DIVIDER: Rgba = [255, 255, 255, 21];
pub const STROKE_FLYOUT: Rgba = [0, 0, 0, 51];

// Surfaces
/// Tint painted over DWM Acrylic so flyouts read like the shell menu on any wallpaper.
pub const FLYOUT_TINT: Rgba = [44, 44, 44, 217];
pub const FLYOUT_SOLID: Rgba = [44, 44, 44, 255];
/// DWM border color for flyouts (subtle edge like Windows 11 menus).
pub const FLYOUT_BORDER_RGB: [u8; 3] = [58, 58, 58];
pub const LAYER_ON_MICA: Rgba = [58, 58, 58, 77];
pub const LAYER_SOLID: Rgba = [39, 39, 39, 255];
pub const MICA_FALLBACK: Rgba = [32, 32, 32, 255];

// Shape
pub const RADIUS_CONTROL: f32 = 4.0;
pub const RADIUS_OVERLAY: f32 = 8.0;

// Type ramp (Segoe UI Variable) and icons (Segoe Fluent Icons), logical px
pub const FS_CAPTION: f32 = 12.0;
pub const FS_BODY: f32 = 14.0;
pub const FS_SUBTITLE: f32 = 20.0;
pub const ICON_SIZE: f32 = 16.0;
pub const CHEVRON_SIZE: f32 = 12.0;
