//! Embeds WinDock's multi-resolution application icon into `windock.exe` as a
//! standard Win32 `.res` file (pure Rust, zero external build tools or crates).

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let sizes: [u32; 4] = [16, 32, 48, 256];
    let icons: Vec<(u32, Vec<u8>)> = sizes.iter().map(|&sz| (sz, encode_icon_dib(sz))).collect();
    let res = build_res_file(&icons);

    // Sanity check: 32-byte Win32 .res null header + non-empty payload
    assert!(res.len() > 64 && &res[0..8] == &[0, 0, 0, 0, 32, 0, 0, 0]);

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let res_path = out_dir.join("windock.res");
    fs::write(&res_path, &res).expect("write windock.res");
    println!("cargo:rustc-link-arg-bin=windock={}", res_path.display());
}

fn sdf_rounded_rect(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let r = r.min(w * 0.5).min(h * 0.5);
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let qx = (px - cx).abs() - (w * 0.5 - r);
    let qy = (py - cy).abs() - (h * 0.5 - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

fn blend_over(dst: &mut [f32; 4], src: [u8; 4], cov: f32) {
    let a = (src[3] as f32 / 255.0) * cov.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let out_a = a + dst[3] * (1.0 - a);
    if out_a <= 0.0 {
        return;
    }
    for i in 0..3 {
        let sc = src[i] as f32 / 255.0;
        dst[i] = (sc * a + dst[i] * dst[3] * (1.0 - a)) / out_a;
    }
    dst[3] = out_a;
}

fn sample_icon_pixel(x: f32, y: f32, s: f32) -> [u8; 4] {
    let mut col = [0.0f32; 4]; // straight RGBA in 0..1
    let pad = (s * 0.05).max(0.5);
    let body = s - 2.0 * pad;
    let rad = body * 0.24;

    // Base rounded square + subtle rim
    let d_body = sdf_rounded_rect(x, y, pad, pad, body, body, rad);
    let body_cov = (0.5 - d_body).clamp(0.0, 1.0);
    blend_over(&mut col, [26, 31, 48, 255], body_cov);
    let stroke_w = (s * 0.03).max(1.0);
    let rim_cov = (0.5 - (d_body.abs() - stroke_w * 0.5)).clamp(0.0, 1.0);
    blend_over(&mut col, [120, 185, 255, 72], rim_cov);

    // Top menu bar accent
    let mb_x = pad + body * 0.14;
    let mb_y = pad + body * 0.15;
    let mb_w = body * 0.72;
    let mb_h = (body * 0.09).max(1.5);
    let d_mb = sdf_rounded_rect(x, y, mb_x, mb_y, mb_w, mb_h, mb_h * 0.5);
    blend_over(&mut col, [255, 255, 255, 165], (0.5 - d_mb).clamp(0.0, 1.0));

    // Soft glass window hint
    let wx = pad + body * 0.18;
    let wy = pad + body * 0.31;
    let ww = body * 0.64;
    let wh = body * 0.24;
    let d_w = sdf_rounded_rect(x, y, wx, wy, ww, wh, (body * 0.06).max(1.0));
    blend_over(&mut col, [76, 194, 255, 38], (0.5 - d_w).clamp(0.0, 1.0));

    // Bottom frosted dock pill
    let dx = pad + body * 0.10;
    let dw = body * 0.80;
    let dh = (body * 0.29).max(4.0);
    let dy = pad + body - dh - body * 0.11;
    let d_dock = sdf_rounded_rect(x, y, dx, dy, dw, dh, dh * 0.38);
    blend_over(&mut col, [255, 255, 255, 42], (0.5 - d_dock).clamp(0.0, 1.0));
    let dock_rim = (0.5 - (d_dock.abs() - (s * 0.022).max(0.75) * 0.5)).clamp(0.0, 1.0);
    blend_over(&mut col, [255, 255, 255, 85], dock_rim);

    // Three app tiles inside dock pill
    let tile_colors = [[76, 194, 255, 255], [48, 209, 88, 255], [255, 159, 10, 255]];
    let tw = (dw * 0.22).max(2.0);
    let th = (dh * 0.64).max(2.0);
    let gap = dw * 0.075;
    let total_w = 3.0 * tw + 2.0 * gap;
    let start_x = dx + (dw - total_w) / 2.0;
    let ty = dy + (dh - th) / 2.0;
    for (i, tc) in tile_colors.into_iter().enumerate() {
        let tx = start_x + i as f32 * (tw + gap);
        let d_t = sdf_rounded_rect(x, y, tx, ty, tw, th, (tw * 0.28).max(0.8));
        blend_over(&mut col, tc, (0.5 - d_t).clamp(0.0, 1.0));
    }

    [
        (col[0] * 255.0).round().clamp(0.0, 255.0) as u8,
        (col[1] * 255.0).round().clamp(0.0, 255.0) as u8,
        (col[2] * 255.0).round().clamp(0.0, 255.0) as u8,
        (col[3] * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

fn encode_icon_dib(size: u32) -> Vec<u8> {
    let and_stride = ((size + 31) / 32) * 4;
    let image_bytes = size * size * 4 + and_stride * size;
    let mut out = Vec::with_capacity(40 + image_bytes as usize);

    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(size as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
    out.extend_from_slice(&image_bytes.to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    let s = size as f32;
    let mut and_mask = vec![0u8; (and_stride * size) as usize];
    // Bottom-up 32-bit BGRA
    for row in 0..size {
        let y = (size - 1 - row) as f32 + 0.5;
        for col in 0..size {
            let x = col as f32 + 0.5;
            let px = sample_icon_pixel(x, y, s);
            out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            if px[3] == 0 {
                let byte_idx = (row * and_stride + col / 8) as usize;
                and_mask[byte_idx] |= 0x80 >> (col % 8);
            }
        }
    }
    out.extend_from_slice(&and_mask);
    out
}

fn push_res_entry(buf: &mut Vec<u8>, res_type: u16, res_id: u16, data: &[u8]) {
    buf.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
    buf.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    buf.extend_from_slice(&0xFFFFu16.to_le_bytes()); // Type ordinal marker
    buf.extend_from_slice(&res_type.to_le_bytes());
    buf.extend_from_slice(&0xFFFFu16.to_le_bytes()); // Name ordinal marker
    buf.extend_from_slice(&res_id.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    buf.extend_from_slice(&0x1030u16.to_le_bytes()); // MemoryFlags
    buf.extend_from_slice(&0x0409u16.to_le_bytes()); // LanguageId (en-US)
    buf.extend_from_slice(&0u32.to_le_bytes()); // Version
    buf.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    buf.extend_from_slice(data);
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

fn build_res_file(icons: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut res = Vec::new();
    // 32-byte null header required at the start of every 32-bit .res file
    res.extend_from_slice(&0u32.to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes());
    res.extend_from_slice(&0xFFFFu16.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&0xFFFFu16.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&[0u8; 16]);

    // RT_ICON = 3 (IDs 1..=N)
    for (idx, (_, data)) in icons.iter().enumerate() {
        push_res_entry(&mut res, 3, (idx + 1) as u16, data);
    }

    // RT_GROUP_ICON = 14 (ID 1)
    let mut grp = Vec::with_capacity(6 + icons.len() * 14);
    grp.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    grp.extend_from_slice(&1u16.to_le_bytes()); // idType (1 = icon)
    grp.extend_from_slice(&(icons.len() as u16).to_le_bytes());
    for (idx, &(sz, ref data)) in icons.iter().enumerate() {
        let dim = if sz >= 256 { 0u8 } else { sz as u8 };
        grp.push(dim); // bWidth
        grp.push(dim); // bHeight
        grp.push(0); // bColorCount
        grp.push(0); // bReserved
        grp.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        grp.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        grp.extend_from_slice(&(data.len() as u32).to_le_bytes()); // dwBytesInRes
        grp.extend_from_slice(&((idx + 1) as u16).to_le_bytes()); // nID
    }
    push_res_entry(&mut res, 14, 1, &grp);
    res
}
