//! Embeds Glasspier's multi-resolution application icon, its name and its version into
//! `glasspier.exe` as a standard Win32 `.res` file (pure Rust). The artwork comes from `src/icon_art.rs`, the same
//! code the app uses at runtime, so the exe icon and the in-app icon always match.

use std::env;
use std::fs;
use std::path::PathBuf;

#[path = "src/icon_art.rs"]
mod icon_art;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon_art.rs");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let icons: Vec<(u32, Vec<u8>)> = icon_art::RESOURCE_SIZES
        .iter().map(|&sz| (sz, encode_icon_dib(sz))).collect();
    let res = build_res_file(&icons);

    // Sanity check: 32-byte Win32 .res null header + non-empty payload
    assert!(res.len() > 64 && &res[0..8] == &[0, 0, 0, 0, 32, 0, 0, 0]);

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let res_path = out_dir.join("glasspier.res");
    fs::write(&res_path, &res).expect("write glasspier.res");
    println!("cargo:rustc-link-arg-bin=glasspier={}", res_path.display());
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

    let pm = icon_art::render(size);
    let mut and_mask = vec![0u8; (and_stride * size) as usize];
    // Bottom-up 32-bit BGRA
    for row in 0..size {
        for col in 0..size {
            let c = pm.pixel(col, size - 1 - row).expect("in bounds").demultiply();
            let px = [c.red(), c.green(), c.blue(), c.alpha()];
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

    // RT_VERSION = 16 (ID 1)
    push_res_entry(&mut res, 16, 1, &version_info());
    res
}

/// A block of a version resource: its length, its value's length (in characters when it is `text`,
/// else in bytes), its name, its value and the blocks in it, each starting at a multiple of 4.
fn version_block(name: &str, text: bool, value: &[u8], inside: &[Vec<u8>]) -> Vec<u8> {
    let pad = |b: &mut Vec<u8>| b.resize(b.len().next_multiple_of(4), 0);
    let mut block = vec![0u8; 2];
    block.extend_from_slice(&((if text { value.len() / 2 } else { value.len() }) as u16).to_le_bytes());
    block.extend_from_slice(&(text as u16).to_le_bytes());
    block.extend(utf16z(name));
    pad(&mut block);
    block.extend_from_slice(value);
    for b in inside {
        pad(&mut block);
        block.extend_from_slice(b);
    }
    let len = (block.len() as u16).to_le_bytes();
    block[..2].copy_from_slice(&len);
    block
}

fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// VS_VERSIONINFO: what Explorer (Properties > Details) and the Task Manager show of the program.
fn version_info() -> Vec<u8> {
    let part = |name: &str| env::var(format!("CARGO_PKG_VERSION_{name}")).ok().and_then(|v| v.parse::<u32>().ok()).expect("a version");
    let (high, low) = (part("MAJOR") << 16 | part("MINOR"), part("PATCH") << 16);
    // VS_FIXEDFILEINFO: signature, structure version, file version, product version, flags mask, flags,
    // VOS_NT_WINDOWS32, VFT_APP, subtype, date
    let fixed: Vec<u8> =
        [0xFEEF04BD, 0x10000, high, low, high, low, 0x3F, 0, 0x40004, 1, 0, 0, 0].into_iter().flat_map(u32::to_le_bytes).collect();
    let version = env::var("CARGO_PKG_VERSION").expect("a version");
    let strings = [
        ("CompanyName", "Glasspier contributors"),
        ("FileDescription", "Glasspier"), // (the name the Task Manager shows)
        ("FileVersion", &version),
        ("InternalName", "glasspier"),
        ("LegalCopyright", "\u{a9} 2026 Glasspier contributors. MIT License."),
        ("OriginalFilename", "glasspier.exe"),
        ("ProductName", "Glasspier"),
        ("ProductVersion", &version),
    ]
    .map(|(name, value)| version_block(name, true, &utf16z(value), &[]));
    // US English, Unicode
    let table = version_block("040904b0", true, &[], &strings);
    let translation: Vec<u8> = [0x0409u16, 0x04B0].into_iter().flat_map(u16::to_le_bytes).collect();
    version_block(
        "VS_VERSION_INFO",
        false,
        &fixed,
        &[
            version_block("StringFileInfo", true, &[], &[table]),
            version_block("VarFileInfo", true, &[], &[version_block("Translation", false, &translation, &[])]),
        ],
    )
}
