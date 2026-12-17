//! Journal d'une tâche : chaque étape du modèle et de ses outils, sa durée et la raison de l'arrêt.
//! Écrit en JSON (une ligne par étape) sur ce PC seulement, et montré dans la fenêtre Diagnostic.

use crate::i18n::tr;
use crate::theme::p as pal;
use eframe::egui::{self, RichText, ScrollArea};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Nombre de journaux gardés (les plus anciens sont supprimés).
const KEEP: usize = 50;
/// Taille maximale des arguments et des résultats recopiés.
const CLIP: usize = 2_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Start,
    /// Une réponse du modèle (= une itération)
    Model,
    Tool,
    /// Boucle détectée ou réponse interrompue
    Loop,
    /// Mémoire du modèle raccourcie ou résumée
    Memory,
    Info,
    Error,
    End,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Step {
    /// Millisecondes depuis le début de la tâche
    pub at: u64,
    pub kind: Kind,
    /// Nom de l'outil, ou raison de l'arrêt
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Arguments, message
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub result: String,
    pub ms: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub error: bool,
    /// Combien de fois ce même appel a donné ce même résultat
    #[serde(skip_serializing_if = "is_zero")]
    pub repeat: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<u64>,
    #[serde(skip_serializing_if = "is_zero")]
    pub reasoning_chars: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

pub fn clip(s: &str) -> String {
    match s.char_indices().nth(CLIP) {
        Some((i, _)) => format!("{}… ({} caractères)", &s[..i], s.chars().count()),
        None => s.to_string(),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub iterations: u32,
    pub tools: u32,
    pub errors: u32,
    pub repeats: u32,
    pub loops: u32,
    pub model_ms: u64,
    pub tools_ms: u64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub reason: String,
}

pub fn totals(steps: &[Step]) -> Totals {
    let mut t = Totals::default();
    for s in steps {
        match s.kind {
            Kind::Model => {
                t.iterations += 1;
                t.model_ms += s.ms;
                t.tokens_in += s.prompt_tokens.unwrap_or(0);
                t.tokens_out += s.completion_tokens.unwrap_or(0);
            }
            Kind::Tool => {
                t.tools += 1;
                t.tools_ms += s.ms;
                t.errors += s.error as u32;
                t.repeats += (s.repeat > 1) as u32;
            }
            Kind::Loop => t.loops += 1,
            Kind::End => t.reason = s.name.clone(),
            _ => {}
        }
    }
    t
}

/// Dossier des journaux.
pub fn dir() -> PathBuf {
    crate::engine::data_dir().join("journaux")
}

/// Suit les événements d'une tâche et en fait des étapes datées.
pub struct Tracer {
    start: Instant,
    file: Option<std::fs::File>,
    /// Outils en cours : (id, nom, arguments, départ)
    open: Vec<(String, String, String, Instant)>,
    /// Attente d'une réponse de l'utilisateur, à ne pas compter dans la durée de l'outil
    pub waited: u64,
    pub repeat: u32,
}

impl Tracer {
    /// `dir` = None : pas de fichier (l'affichage marche quand même).
    pub fn new(dir: Option<&Path>, turn: u64) -> Self {
        let file = dir.and_then(|d| {
            std::fs::create_dir_all(d).ok()?;
            prune(d);
            std::fs::File::create(d.join(format!("{}-{turn}.jsonl", crate::agent::today()))).ok()
        });
        Self { start: Instant::now(), file, open: Vec::new(), waited: 0, repeat: 0 }
    }

    pub fn tool_start(&mut self, id: &str, name: &str, args: &Value) {
        self.waited = 0;
        self.repeat = 0;
        self.open.push((id.into(), name.into(), args.to_string(), Instant::now()));
    }

    pub fn tool_end(&mut self, id: &str, output: &str, error: bool) -> Option<Step> {
        let i = self.open.iter().rposition(|o| o.0 == id)?;
        let (_, name, args, t) = self.open.remove(i);
        Some(self.step(Step {
            kind: Kind::Tool,
            name,
            detail: clip(&args),
            result: clip(output),
            ms: (t.elapsed().as_millis() as u64).saturating_sub(self.waited),
            error,
            repeat: self.repeat,
            ..Default::default()
        }))
    }

    /// Date l'étape et l'écrit dans le journal.
    pub fn step(&mut self, mut s: Step) -> Step {
        s.at = self.start.elapsed().as_millis() as u64;
        if let Some(f) = &mut self.file {
            if let Ok(line) = serde_json::to_string(&s) {
                let _ = writeln!(f, "{line}");
            }
        }
        s
    }
}

fn prune(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<PathBuf> =
        rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect();
    files.sort(); // le nom commence par la date, puis le numéro de tour croissant
    let extra = (files.len() + 1).saturating_sub(KEEP);
    for f in &files[..extra] {
        let _ = std::fs::remove_file(f);
    }
}

/// « 12 étapes · 18 outils · 3 min 20 · 45 k tokens · terminé »
pub fn summary(t: &Totals, total_ms: u64) -> String {
    let mut s = format!(
        "{} · {} · {}",
        tr("{n} étapes").replace("{n}", &t.iterations.to_string()),
        tr("{n} outils").replace("{n}", &t.tools.to_string()),
        duration(total_ms)
    );
    if t.tokens_out > 0 {
        s.push_str(&format!(" · {}", tr("{n} tokens écrits").replace("{n}", &t.tokens_out.to_string())));
    }
    if t.repeats > 0 {
        s.push_str(&format!(" · {}", tr("{n} appels répétés").replace("{n}", &t.repeats.to_string())));
    }
    if !t.reason.is_empty() {
        s.push_str(&format!(" · {}", label(&t.reason)));
    }
    s
}

/// Raisons d'arrêt et états, dans la langue de l'interface (le journal, lui, reste en français).
fn label(s: &str) -> &str {
    match s {
        "terminé" => tr("terminé"),
        "arrêt demandé" => tr("arrêt demandé"),
        "erreur" => tr("erreur"),
        "boucle détectée" => tr("boucle détectée"),
        "réflexion en boucle" => tr("réflexion en boucle"),
        "réponse coupée" => tr("réponse coupée"),
        "réponses vides" => tr("réponses vides"),
        "limite d'étapes" => tr("limite d'étapes"),
        "limite d'outils" => tr("limite d'outils"),
        "coupée" => tr("coupée"),
        "répétition" => tr("répétition"),
        s => s,
    }
}

fn duration(ms: u64) -> String {
    match ms {
        0..=999 => format!("{ms} ms"),
        1_000..=59_999 => format!("{:.1} s", ms as f64 / 1000.0),
        _ => format!("{} min {:02}", ms / 60_000, ms / 1000 % 60),
    }
}

/// Dernier journal enregistré (après un redémarrage de Braise).
pub fn last() -> Vec<Step> {
    let files = std::fs::read_dir(dir()).into_iter().flatten().flatten().map(|e| e.path());
    files
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .max()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
        .unwrap_or_default()
}

/// Fenêtre Diagnostic : pourquoi la tâche a pris ce temps, et pourquoi elle s'est arrêtée.
pub fn window(ctx: &egui::Context, open: &mut bool, steps: &[Step], running: bool) {
    if !*open {
        return;
    }
    egui::Window::new(tr("Diagnostic de la tâche")).open(open).default_size([760.0, 500.0]).collapsible(false).show(ctx, |ui| {
        ui.horizontal(|ui| {
            if ui.small_button(tr("Ouvrir le dossier des journaux")).clicked() {
                let _ = std::fs::create_dir_all(dir());
                let tool = if cfg!(windows) { "explorer" } else { "xdg-open" };
                let _ = std::process::Command::new(tool).arg(dir()).spawn();
            }
            ui.label(RichText::new(tr("Les journaux restent sur ce PC.")).color(pal().weak).small());
        });
        if steps.is_empty() {
            ui.label(RichText::new(tr("Aucune tâche à montrer pour l'instant.")).color(pal().weak));
            return;
        }
        let t = totals(steps);
        let total = steps.last().map_or(0, |s| s.at).max(1);
        let state = if running { tr("en cours") } else if t.reason.is_empty() { tr("interrompue") } else { label(&t.reason) };
        let good = running || t.reason == "terminé";
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(state).strong().color(if good { pal().ok } else { pal().err }));
            for (n, label) in [(t.iterations, tr("{n} étapes")), (t.tools, tr("{n} outils")), (t.errors, tr("{n} erreurs d'outils")), (t.repeats, tr("{n} appels répétés")), (t.loops, tr("{n} alertes de boucle"))] {
                if n > 0 {
                    ui.label(format!("· {}", label.replace("{n}", &n.to_string())));
                }
            }
        });
        ui.label(
            tr("Durée {total} : modèle {m} %, outils {o} %. Tokens lus {i}, écrits {w}.")
                .replace("{total}", &duration(total))
                .replace("{m}", &(t.model_ms * 100 / total).min(100).to_string())
                .replace("{o}", &(t.tools_ms * 100 / total).min(100).to_string())
                .replace("{i}", &t.tokens_in.to_string())
                .replace("{w}", &t.tokens_out.to_string()),
        );
        ui.separator();
        // durées relatives à l'étape la plus longue
        let longest = steps.iter().map(|s| s.ms).max().unwrap_or(1).max(1);
        ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(running).show_rows(ui, 20.0, steps.len(), |ui, range| {
            for s in &steps[range] {
                row(ui, s, longest);
            }
        });
    });
}

fn row(ui: &mut egui::Ui, s: &Step, longest: u64) {
    let (title, color) = match s.kind {
        Kind::Start => (tr("Début").to_string(), pal().weak),
        Kind::Model if s.name.is_empty() => (tr("Modèle").to_string(), pal().info),
        Kind::Model => (format!("{} ({})", tr("Modèle"), label(&s.name)), pal().run),
        Kind::Tool => (s.name.clone(), if s.error { pal().err } else { pal().text }),
        Kind::Loop => (tr("Boucle").to_string(), pal().err),
        Kind::Memory => (tr("Mémoire").to_string(), pal().weak),
        Kind::Info => (tr("Info").to_string(), pal().weak),
        Kind::Error => (tr("Erreur").to_string(), pal().err),
        Kind::End => (tr("Fin").to_string(), if s.name == "terminé" { pal().ok } else { pal().err }),
    };
    let mut line = match s.kind {
        Kind::End => label(&s.name).to_string(),
        _ => s.detail.replace('\n', " "),
    };
    if s.kind == Kind::Model {
        let mut parts = Vec::new();
        if let Some(n) = s.completion_tokens {
            parts.push(tr("{n} tokens").replace("{n}", &n.to_string()));
        }
        parts.push(if s.reasoning_chars == 0 {
            tr("sans réflexion").to_string()
        } else {
            tr("réflexion : {n} caractères").replace("{n}", &s.reasoning_chars.to_string())
        });
        line = format!("{}  {line}", parts.join(" · "));
    }
    ui.horizontal(|ui| {
        ui.set_height(16.0);
        let cell = |ui: &mut egui::Ui, w: f32, t: RichText| {
            ui.add_sized([w, 16.0], egui::Label::new(t.size(12.5)).truncate().halign(egui::Align::LEFT));
        };
        cell(ui, 52.0, RichText::new(duration(s.at)).color(pal().weak));
        cell(ui, 120.0, RichText::new(&title).strong().color(color));
        let (rect, _) = ui.allocate_exact_size(egui::vec2(60.0, 6.0), egui::Sense::hover());
        if s.ms > 0 {
            let w = (60.0 * s.ms as f32 / longest as f32).max(1.0);
            ui.painter().rect_filled(egui::Rect::from_min_size(rect.min, egui::vec2(w, 6.0)), 3.0, color);
        }
        cell(ui, 60.0, RichText::new(if s.ms > 0 { duration(s.ms) } else { String::new() }).color(pal().weak));
        if s.repeat > 1 {
            ui.label(RichText::new(format!("×{}", s.repeat)).size(12.5).strong().color(pal().err))
                .on_hover_text(tr("Même appel, même résultat : nombre de fois"));
        }
        let r = ui.add(egui::Label::new(RichText::new(line).size(12.5)).truncate().sense(egui::Sense::hover()));
        let full = if s.result.is_empty() { s.detail.clone() } else { format!("{}\n\n→ {}", s.detail, s.result) };
        if !full.is_empty() {
            r.on_hover_text(full);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn writes_steps_and_totals() {
        let d = std::env::temp_dir().join(format!("braise_trace_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for i in 0..KEEP + 5 {
            std::fs::write(d.join(format!("2020-01-01-{i:03}.jsonl")), "").unwrap();
        }
        let mut t = Tracer::new(Some(&d), 7);
        let mut steps = vec![t.step(Step { kind: Kind::Model, ms: 10, prompt_tokens: Some(100), completion_tokens: Some(20), ..Default::default() })];
        t.tool_start("a", "run_command", &json!({"command": "dir"}));
        t.repeat = 3;
        steps.push(t.tool_end("a", &"é".repeat(5_000), true).unwrap());
        assert!(t.tool_end("inconnu", "", false).is_none());
        steps.push(t.step(Step { kind: Kind::End, name: "terminé".into(), ..Default::default() }));
        drop(t);

        let tot = totals(&steps);
        assert_eq!((tot.iterations, tot.tools, tot.errors, tot.repeats, tot.tokens_in, tot.tokens_out), (1, 1, 1, 1, 100, 20));
        assert_eq!(tot.reason, "terminé");
        assert!(steps[1].result.len() < 4_200);
        let files: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.path()).collect();
        assert_eq!(files.len(), KEEP, "les plus anciens sont supprimés");
        let log = files.iter().find(|f| f.to_string_lossy().ends_with("-7.jsonl")).unwrap();
        let back: Vec<Step> = std::fs::read_to_string(log).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!((back.len(), back[1].name.as_str(), back[1].repeat), (3, "run_command", 3));
        let _ = std::fs::remove_dir_all(&d);
    }
}
