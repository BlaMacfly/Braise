//! Icône de Braise, dessinée par le code (aucune image externe).
//! Une flamme orange sur un carré sombre arrondi.
//! Ce fichier est utilisé à la fois par `build.rs` (icône du .exe) et par l'appli (fenêtre + logo).

#![allow(dead_code)]

/// Rend l'icône en RGBA (non prémultiplié), `size` x `size` pixels.
pub fn render(size: u32) -> Vec<u8> {
    let s = size as f32;
    let ss = 4u32; // sur-échantillonnage pour l'anticrénelage
    let mut out = vec![0u8; (size * size * 4) as usize];
    for py in 0..size {
        for px in 0..size {
            let mut acc = [0f32; 4];
            for sy in 0..ss {
                for sx in 0..ss {
                    let x = (px as f32 + (sx as f32 + 0.5) / ss as f32) / s;
                    let y = (py as f32 + (sy as f32 + 0.5) / ss as f32) / s;
                    let c = shade(x, y);
                    for i in 0..4 {
                        acc[i] += c[i];
                    }
                }
            }
            let n = (ss * ss) as f32;
            let a = acc[3] / n;
            let idx = ((py * size + px) * 4) as usize;
            if a > 0.0 {
                for i in 0..3 {
                    out[idx + i] = ((acc[i] / n / a).clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            }
            out[idx + 3] = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    out
}

type Rgb = [f32; 3];

fn hex(c: u32) -> Rgb {
    [
        ((c >> 16) & 0xff) as f32 / 255.0,
        ((c >> 8) & 0xff) as f32 / 255.0,
        (c & 0xff) as f32 / 255.0,
    ]
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// Couleur prémultipliée d'un point (x, y) dans [0,1]².
fn shade(x: f32, y: f32) -> [f32; 4] {
    // Carré arrondi
    let d = rounded_rect_sdf(x - 0.5, y - 0.5, 0.46, 0.2);
    if d > 0.0 {
        return [0.0; 4];
    }

    // Fond : dégradé sombre
    let mut col = mix(hex(0x2b2e38), hex(0x121318), y);

    // Lueur de braise autour de la base de la flamme
    let gx = x - 0.5;
    let gy = (y - 0.70) * 1.3;
    let gd = (gx * gx + gy * gy).sqrt();
    let glow = (1.0 - gd / 0.45).clamp(0.0, 1.0);
    col = mix(col, hex(0xff6a1a), glow * glow * 0.45);

    // Braises (petit lit de charbons en bas)
    let ember_y = 0.84;
    if (y - ember_y).abs() < 0.035 && (x - 0.5).abs() < 0.26 {
        let t = ((x - 0.5).abs() / 0.26).powf(2.0);
        col = mix(hex(0xff8c2e), col, t);
    }

    // Flamme extérieure
    if in_flame(x, y, 0.5, 0.82, 0.215, 0.66, 0.07) {
        let t = ((y - 0.16) / 0.66).clamp(0.0, 1.0);
        col = mix(hex(0xffb347), hex(0xe8460c), t.powf(0.8));
    }
    // Flamme intérieure
    if in_flame(x, y, 0.5, 0.82, 0.115, 0.38, 0.035) {
        let t = ((y - 0.44) / 0.38).clamp(0.0, 1.0);
        col = mix(hex(0xfff3bf), hex(0xffc14d), t);
    }

    [col[0], col[1], col[2], 1.0]
}

/// Distance signée à un rectangle arrondi centré (demi-taille `h`, rayon `r`).
fn rounded_rect_sdf(x: f32, y: f32, h: f32, r: f32) -> f32 {
    let qx = x.abs() - (h - r);
    let qy = y.abs() - (h - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// Forme de flamme : un bol circulaire en bas + des côtés qui se rejoignent en pointe.
fn in_flame(x: f32, y: f32, cx: f32, base_y: f32, r: f32, height: f32, lean: f32) -> bool {
    let cy = base_y - r;
    let dx = x - cx;
    let dy = y - cy;
    if dx * dx + dy * dy <= r * r {
        return true;
    }
    let tip_y = base_y - height;
    if y < tip_y || y > cy {
        return false;
    }
    let t = (y - tip_y) / (cy - tip_y); // 0 à la pointe, 1 au centre du bol
    let w = r * t.powf(1.25);
    let xc = cx + lean * (1.0 - t).powf(2.0) - lean * 0.3 * (t * std::f32::consts::PI).sin();
    (x - xc).abs() <= w
}
