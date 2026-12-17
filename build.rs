// Génère l'icône (ICO + PNG) à partir de src/icon.rs et l'intègre au .exe Windows.

#[path = "src/icon.rs"]
mod icon;

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=build.rs");

    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let ico_path = out.join("braise.ico");
    fs::write(&ico_path, make_ico(&[16, 24, 32, 48, 64, 128, 256])).unwrap();
    fs::write(out.join("braise.png"), make_png(256)).unwrap();

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon(ico_path.to_str().unwrap());
        res.set("ProductName", "Braise");
        res.set("CompanyName", "BlaMacfly");
        res.set("LegalCopyright", "Copyright (c) 2026 BlaMacfly, MIT License");
        res.set("OriginalFilename", "Braise.exe");
        res.set("FileDescription", "Braise - assistant de code local");
        if let Err(e) = res.compile() {
            println!("cargo:warning=Icône non intégrée au .exe : {e}");
        }
    }
}

fn make_ico(sizes: &[u32]) -> Vec<u8> {
    let mut images = Vec::new();
    for &s in sizes {
        let rgba = icon::render(s);
        let mut img = Vec::new();
        // BITMAPINFOHEADER
        img.extend(40u32.to_le_bytes());
        img.extend((s as i32).to_le_bytes());
        img.extend((s as i32 * 2).to_le_bytes());
        img.extend(1u16.to_le_bytes());
        img.extend(32u16.to_le_bytes());
        img.extend([0u8; 24]);
        // Pixels BGRA, de bas en haut
        for y in (0..s).rev() {
            for x in 0..s {
                let i = ((y * s + x) * 4) as usize;
                img.extend([rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
            }
        }
        // Masque AND (vide), lignes alignées sur 32 bits
        let row = s.div_ceil(32) * 4;
        img.extend(vec![0u8; (row * s) as usize]);
        images.push((s, img));
    }

    let mut ico = Vec::new();
    ico.extend(0u16.to_le_bytes());
    ico.extend(1u16.to_le_bytes());
    ico.extend((images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (s, img) in &images {
        let b = if *s >= 256 { 0u8 } else { *s as u8 };
        ico.extend([b, b, 0, 0]);
        ico.extend(1u16.to_le_bytes());
        ico.extend(32u16.to_le_bytes());
        ico.extend((img.len() as u32).to_le_bytes());
        ico.extend(offset.to_le_bytes());
        offset += img.len() as u32;
    }
    for (_, img) in images {
        ico.extend(img);
    }
    ico
}

// --- Encodeur PNG minimal (deflate « stocké », sans compression) ---

fn make_png(s: u32) -> Vec<u8> {
    let rgba = icon::render(s);
    let mut raw = Vec::new();
    for y in 0..s {
        raw.push(0u8);
        let a = (y * s * 4) as usize;
        raw.extend(&rgba[a..a + (s * 4) as usize]);
    }
    let mut z = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, c) in chunks.iter().enumerate() {
        z.push(if i + 1 == chunks.len() { 1 } else { 0 });
        z.extend((c.len() as u16).to_le_bytes());
        z.extend((!(c.len() as u16)).to_le_bytes());
        z.extend(*c);
    }
    z.extend(adler32(&raw).to_be_bytes());

    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    ihdr.extend(s.to_be_bytes());
    ihdr.extend(s.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &z);
    chunk(&mut png, b"IEND", &[]);
    png
}

fn chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    png.extend((data.len() as u32).to_be_bytes());
    let mut c = kind.to_vec();
    c.extend(data);
    png.extend(&c);
    png.extend(crc32(&c).to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}
