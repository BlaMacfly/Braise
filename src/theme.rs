//! Thèmes de couleur de l'interface (clair, sombre, Tokyo Night, Dracula…).

use eframe::egui::{self, Color32, Stroke};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Toutes les couleurs utilisées par l'interface.
pub struct Palette {
    pub dark: bool,
    /// fond principal
    pub bg: Color32,
    /// fond des zones de saisie, du code, des barres
    pub bg_deep: Color32,
    /// barre latérale
    pub sidebar: Color32,
    /// fenêtres (réglages…)
    pub window: Color32,
    /// bulles des messages de l'utilisateur
    pub user_bg: Color32,
    /// cartes (plan, tâches, file d'attente…)
    pub card: Color32,
    /// cartes « attention » (autorisation, mise à jour)
    pub card_warm: Color32,
    pub hover: Color32,
    pub selected: Color32,
    /// fond des jauges
    pub track: Color32,
    pub text: Color32,
    pub weak: Color32,
    pub accent: Color32,
    /// fond des boutons principaux (Envoyer, onglet actif…)
    pub accent_dim: Color32,
    pub selection: Color32,
    pub ok: Color32,
    pub err: Color32,
    pub run: Color32,
    /// questions de cadrage
    pub info: Color32,
    /// carte du plan
    pub plan: Color32,
    /// `code` dans le texte
    pub code: Color32,
}

pub struct Theme {
    pub key: &'static str,
    pub label: &'static str,
    pub pal: Palette,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub const THEMES: &[Theme] = &[
    Theme {
        key: "braise",
        label: "Braise (sombre)",
        pal: Palette {
            dark: true,
            bg: rgb(22, 23, 28),
            bg_deep: rgb(15, 16, 20),
            sidebar: rgb(19, 20, 24),
            window: rgb(28, 30, 36),
            user_bg: rgb(36, 38, 46),
            card: rgb(30, 32, 38),
            card_warm: rgb(46, 34, 24),
            hover: rgb(34, 36, 44),
            selected: rgb(64, 40, 24),
            track: rgb(45, 47, 56),
            text: rgb(222, 224, 230),
            weak: rgb(140, 144, 156),
            accent: rgb(255, 140, 50),
            accent_dim: rgb(140, 66, 20),
            selection: rgb(150, 75, 20),
            ok: rgb(90, 200, 120),
            err: rgb(240, 90, 90),
            run: rgb(240, 190, 70),
            info: rgb(140, 190, 255),
            plan: rgb(190, 170, 255),
            code: rgb(255, 190, 130),
        },
    },
    Theme {
        key: "clair",
        label: "Clair",
        pal: Palette {
            dark: false,
            bg: rgb(250, 250, 252),
            bg_deep: rgb(238, 239, 243),
            sidebar: rgb(243, 244, 247),
            window: rgb(255, 255, 255),
            user_bg: rgb(229, 233, 241),
            card: rgb(230, 233, 240),
            card_warm: rgb(253, 239, 226),
            hover: rgb(228, 231, 237),
            selected: rgb(252, 224, 202),
            track: rgb(215, 218, 225),
            text: rgb(30, 32, 38),
            weak: rgb(105, 110, 122),
            accent: rgb(212, 96, 18),
            accent_dim: rgb(248, 196, 156),
            selection: rgb(250, 205, 168),
            ok: rgb(28, 135, 66),
            err: rgb(200, 45, 45),
            run: rgb(176, 116, 0),
            info: rgb(36, 96, 196),
            plan: rgb(108, 76, 188),
            code: rgb(168, 68, 8),
        },
    },
    Theme {
        key: "tokyo-night",
        label: "Tokyo Night",
        pal: Palette {
            dark: true,
            bg: rgb(26, 27, 38),
            bg_deep: rgb(22, 22, 30),
            sidebar: rgb(22, 22, 30),
            window: rgb(31, 35, 53),
            user_bg: rgb(36, 40, 59),
            card: rgb(36, 40, 59),
            card_warm: rgb(41, 46, 66),
            hover: rgb(41, 46, 66),
            selected: rgb(51, 70, 124),
            track: rgb(59, 66, 97),
            text: rgb(192, 202, 245),
            weak: rgb(115, 122, 162),
            accent: rgb(122, 162, 247),
            accent_dim: rgb(61, 89, 161),
            selection: rgb(51, 70, 124),
            ok: rgb(158, 206, 106),
            err: rgb(247, 118, 142),
            run: rgb(224, 175, 104),
            info: rgb(125, 207, 255),
            plan: rgb(187, 154, 247),
            code: rgb(255, 158, 100),
        },
    },
    Theme {
        key: "dracula",
        label: "Dracula",
        pal: Palette {
            dark: true,
            bg: rgb(40, 42, 54),
            bg_deep: rgb(33, 34, 44),
            sidebar: rgb(33, 34, 44),
            window: rgb(52, 55, 70),
            user_bg: rgb(68, 71, 90),
            card: rgb(52, 55, 70),
            card_warm: rgb(60, 58, 74),
            hover: rgb(68, 71, 90),
            selected: rgb(80, 84, 110),
            track: rgb(68, 71, 90),
            text: rgb(248, 248, 242),
            weak: rgb(140, 150, 190),
            accent: rgb(189, 147, 249),
            accent_dim: rgb(98, 72, 160),
            selection: rgb(68, 71, 90),
            ok: rgb(80, 250, 123),
            err: rgb(255, 85, 85),
            run: rgb(241, 250, 140),
            info: rgb(139, 233, 253),
            plan: rgb(255, 121, 198),
            code: rgb(255, 184, 108),
        },
    },
    Theme {
        key: "nord",
        label: "Nord",
        pal: Palette {
            dark: true,
            bg: rgb(46, 52, 64),
            bg_deep: rgb(39, 44, 54),
            sidebar: rgb(39, 44, 54),
            window: rgb(59, 66, 82),
            user_bg: rgb(59, 66, 82),
            card: rgb(59, 66, 82),
            card_warm: rgb(67, 76, 94),
            hover: rgb(67, 76, 94),
            selected: rgb(76, 86, 106),
            track: rgb(76, 86, 106),
            text: rgb(236, 239, 244),
            weak: rgb(160, 170, 190),
            accent: rgb(136, 192, 208),
            accent_dim: rgb(94, 129, 172),
            selection: rgb(76, 86, 106),
            ok: rgb(163, 190, 140),
            err: rgb(191, 97, 106),
            run: rgb(235, 203, 139),
            info: rgb(129, 161, 193),
            plan: rgb(180, 142, 173),
            code: rgb(208, 135, 112),
        },
    },
    Theme {
        key: "gruvbox",
        label: "Gruvbox",
        pal: Palette {
            dark: true,
            bg: rgb(40, 40, 40),
            bg_deep: rgb(29, 32, 33),
            sidebar: rgb(29, 32, 33),
            window: rgb(50, 48, 47),
            user_bg: rgb(60, 56, 54),
            card: rgb(50, 48, 47),
            card_warm: rgb(60, 56, 54),
            hover: rgb(60, 56, 54),
            selected: rgb(80, 73, 69),
            track: rgb(80, 73, 69),
            text: rgb(235, 219, 178),
            weak: rgb(168, 153, 132),
            accent: rgb(254, 128, 25),
            accent_dim: rgb(175, 58, 3),
            selection: rgb(80, 73, 69),
            ok: rgb(184, 187, 38),
            err: rgb(251, 73, 52),
            run: rgb(250, 189, 47),
            info: rgb(131, 165, 152),
            plan: rgb(211, 134, 155),
            code: rgb(142, 192, 124),
        },
    },
    Theme {
        key: "catppuccin",
        label: "Catppuccin Mocha",
        pal: Palette {
            dark: true,
            bg: rgb(30, 30, 46),
            bg_deep: rgb(24, 24, 37),
            sidebar: rgb(24, 24, 37),
            window: rgb(49, 50, 68),
            user_bg: rgb(49, 50, 68),
            card: rgb(49, 50, 68),
            card_warm: rgb(69, 71, 90),
            hover: rgb(69, 71, 90),
            selected: rgb(88, 91, 112),
            track: rgb(69, 71, 90),
            text: rgb(205, 214, 244),
            weak: rgb(147, 153, 178),
            accent: rgb(203, 166, 247),
            accent_dim: rgb(110, 80, 160),
            selection: rgb(88, 91, 112),
            ok: rgb(166, 227, 161),
            err: rgb(243, 139, 168),
            run: rgb(249, 226, 175),
            info: rgb(137, 180, 250),
            plan: rgb(245, 194, 231),
            code: rgb(250, 179, 135),
        },
    },
    Theme {
        key: "solarized-clair",
        label: "Solarized clair",
        pal: Palette {
            dark: false,
            bg: rgb(253, 246, 227),
            bg_deep: rgb(238, 232, 213),
            sidebar: rgb(238, 232, 213),
            window: rgb(253, 246, 227),
            user_bg: rgb(238, 232, 213),
            card: rgb(245, 239, 220),
            card_warm: rgb(245, 230, 207),
            hover: rgb(230, 223, 200),
            selected: rgb(232, 217, 184),
            track: rgb(221, 214, 193),
            text: rgb(40, 60, 70),
            weak: rgb(115, 130, 135),
            accent: rgb(203, 75, 22),
            accent_dim: rgb(240, 205, 180),
            selection: rgb(238, 214, 180),
            ok: rgb(110, 128, 0),
            err: rgb(220, 50, 47),
            run: rgb(165, 120, 0),
            info: rgb(38, 139, 210),
            plan: rgb(108, 113, 196),
            code: rgb(211, 54, 130),
        },
    },
];

static CURRENT: AtomicUsize = AtomicUsize::new(0);

/// Palette du thème actif.
pub fn p() -> &'static Palette {
    &THEMES[CURRENT.load(Ordering::Relaxed).min(THEMES.len() - 1)].pal
}

pub fn current_key() -> &'static str {
    THEMES[CURRENT.load(Ordering::Relaxed).min(THEMES.len() - 1)].key
}

pub fn label(key: &str) -> &'static str {
    THEMES.iter().find(|t| t.key == key).map(|t| t.label).unwrap_or(THEMES[0].label)
}

/// Couleur du texte mis en valeur (titres, gras, élément sélectionné).
pub fn strong() -> Color32 {
    if p().dark { Color32::WHITE } else { p().text }
}

/// Active un thème (par sa clé) et l'applique à l'interface.
pub fn apply(ctx: &egui::Context, key: &str) {
    let idx = THEMES.iter().position(|t| t.key == key).unwrap_or(0);
    CURRENT.store(idx, Ordering::Relaxed);
    let p = p();
    ctx.set_theme(if p.dark { egui::Theme::Dark } else { egui::Theme::Light });
    let mut v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = p.bg;
    v.window_fill = p.window;
    v.extreme_bg_color = p.bg_deep;
    v.faint_bg_color = p.card;
    v.code_bg_color = p.bg_deep;
    v.selection.bg_fill = p.selection;
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.hyperlink_color = p.accent;
    v.override_text_color = Some(p.text);
    v.warn_fg_color = p.run;
    v.error_fg_color = p.err;
    v.widgets.noninteractive.bg_fill = p.bg;
    v.widgets.noninteractive.weak_bg_fill = p.card;
    v.widgets.inactive.bg_fill = p.card;
    v.widgets.inactive.weak_bg_fill = p.card;
    v.widgets.hovered.bg_fill = p.hover;
    v.widgets.hovered.weak_bg_fill = p.hover;
    v.widgets.active.bg_fill = p.selected;
    v.widgets.active.weak_bg_fill = p.selected;
    v.widgets.open.bg_fill = p.selected;
    v.widgets.open.weak_bg_fill = p.selected;
    ctx.set_visuals(v);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Contraste suffisant entre le texte et le fond dans chaque thème (lisibilité).
    #[test]
    fn every_theme_is_readable() {
        fn lum(c: Color32) -> f32 {
            let f = |x: u8| {
                let s = x as f32 / 255.0;
                if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
        }
        fn contrast(a: Color32, b: Color32) -> f32 {
            let (x, y) = (lum(a), lum(b));
            (x.max(y) + 0.05) / (x.min(y) + 0.05)
        }
        for t in THEMES {
            let p = &t.pal;
            assert!(contrast(p.text, p.bg) >= 7.0, "{} : texte peu lisible", t.key);
            assert!(contrast(p.weak, p.bg) >= 3.0, "{} : texte secondaire peu lisible", t.key);
            assert!(contrast(p.text, p.accent_dim) >= 3.0, "{} : boutons peu lisibles", t.key);
            assert!(contrast(p.text, p.user_bg) >= 4.5, "{} : messages peu lisibles", t.key);
        }
    }
}
