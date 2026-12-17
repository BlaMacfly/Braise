//! Catalogue de modèles : conseils selon le matériel, recherche sur Hugging Face, modèles installés.

use crate::engine::{self, State as EngineState, fmt_size};
use crate::hardware::{self, Fit, Hardware, Load, Plan};
use crate::i18n::{self, tr};
use crate::theme::{self, p as pal};
use eframe::egui::{self, RichText, ScrollArea, TextEdit};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

/// Liste conseillée livrée avec Braise ; celle du dépôt, plus récente, la remplace si elle est joignable.
const BUILT_IN: &str = include_str!("../catalog/models.json");
const REMOTE: &str = "https://raw.githubusercontent.com/BlaMacfly/Braise/main/catalog/models.json";

#[derive(Clone, Debug, Deserialize)]
pub struct Variant {
    pub quant: String,
    pub files: Vec<(String, u64)>,
    /// Octets qui restent en mémoire vive ou sur le SSD
    #[serde(default)]
    pub spill: u64,
}

impl Variant {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.1).sum()
    }

    /// Bits par poids d'après le nom (Q4_K_M → 4).
    fn bits(&self) -> u32 {
        static BITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:q|fp)(\d)").unwrap());
        match BITS.captures(&self.quant) {
            Some(c) => c[1].parse().unwrap_or(4),
            None if self.quant.contains("16") => 16,
            None if self.quant.contains("32") => 32,
            None => 4,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Model {
    pub repo: String,
    pub name: String,
    #[serde(default)]
    pub fr: String,
    #[serde(default)]
    pub en: String,
    #[serde(default)]
    pub uses: Vec<String>,
    #[serde(default)]
    pub rank: i32,
    /// Milliards de paramètres actifs par token (vitesse)
    #[serde(default)]
    pub active: f32,
    #[serde(default)]
    pub params: f32,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub mmproj: Option<(String, u64)>,
    #[serde(default)]
    pub variants: Vec<Variant>,
    // --- résultats de recherche seulement
    #[serde(skip)]
    pub downloads: u64,
    #[serde(skip)]
    pub gated: bool,
    /// Le modèle annonce-t-il savoir utiliser des outils ? (None = inconnu)
    #[serde(skip)]
    pub tools: Option<bool>,
}

impl Model {
    fn load(&self, v: &Variant) -> Load {
        Load {
            weights: v.size().saturating_sub(v.spill),
            spill: v.spill,
            mmproj: self.mmproj.as_ref().map(|m| m.1).unwrap_or(0),
            params: self.params,
            arch: self.arch.clone(),
        }
    }

    fn valid(&self) -> bool {
        static REPO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\w.-]+/[\w.-]+$").unwrap());
        let safe = |f: &str| f.to_lowercase().ends_with(".gguf") && !f.contains("..") && !f.contains('\\');
        REPO.is_match(&self.repo)
            && self.mmproj.as_ref().is_none_or(|m| safe(&m.0))
            && self.variants.iter().all(|v| !v.files.is_empty() && v.files.iter().all(|f| safe(&f.0)))
    }

    /// Version à proposer sur cette machine : la plus précise qui reste confortable.
    fn best(&self, hw: &Hardware, kv: bool) -> Option<(usize, Plan)> {
        let mut best: Option<(i64, usize, Plan)> = None;
        for (i, v) in self.variants.iter().enumerate() {
            let plan = self.load(v).plan(hw, kv);
            let bits = v.bits() as i64;
            if plan.fit == Fit::No || bits > 8 {
                continue;
            }
            let gb = (v.size() / 100_000_000) as i64; // dixièmes de Go
            let mut s = match plan.fit {
                // tout sur la carte : plus gros = plus précis
                Fit::Gpu => 100_000 + gb,
                // sinon, plus petit = plus rapide
                _ => 50_000 - gb,
            };
            if bits < 4 {
                s -= if plan.fit == Fit::Gpu { 30_000 } else { 20_000 };
            }
            if plan.fit == Fit::Gpu && plan.ctx < 32_768 {
                s -= 10_000;
            }
            if !plan.vision && self.mmproj.is_some() {
                s -= 5_000;
            }
            if best.as_ref().is_none_or(|b| s > b.0) {
                best = Some((s, i, plan));
            }
        }
        best.map(|(_, i, p)| (i, p))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Role {
    Main,
    Light,
    Other,
}

#[derive(Clone, Debug)]
pub struct Advice {
    pub role: Role,
    pub model: usize,
    pub variant: usize,
}

/// Choisit jusqu'à trois modèles pour cette machine.
pub fn advise(hw: &Hardware, models: &[Model], kv: bool) -> Vec<Advice> {
    let mut ranked: Vec<(f32, Advice, u64)> = Vec::new();
    for (i, m) in models.iter().enumerate() {
        let Some((v, plan)) = m.best(hw, kv) else { continue };
        let var = &m.variants[v];
        let mut score = m.rank as f32;
        match plan.fit {
            Fit::Gpu => {}
            // plus le modèle calcule à chaque mot, plus la mémoire vive le ralentit
            Fit::Shared => score -= 15.0 + 2.0 * m.active,
            _ => score -= 3.0 * m.active,
        }
        if var.bits() < 4 {
            score -= 12.0;
        }
        if plan.ctx < 32_768 {
            score -= 5.0;
        }
        if !plan.vision && m.mmproj.is_some() {
            score -= 3.0;
        }
        ranked.push((score, Advice { role: Role::Other, model: i, variant: v }, var.size()));
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let Some((_, mut main, main_size)) = ranked.first().cloned() else { return Vec::new() };
    main.role = Role::Main;
    let mut out = vec![main.clone()];
    if let Some((_, a, _)) = ranked.iter().skip(1).find(|(_, _, size)| *size * 10 <= main_size * 6) {
        out.push(Advice { role: Role::Light, ..a.clone() });
    }
    let taken: Vec<usize> = out.iter().map(|a| a.model).collect();
    if let Some((_, a, _)) = ranked.iter().find(|(s, a, _)| !taken.contains(&a.model) && *s > 0.0) {
        out.push(a.clone());
    }
    out
}

fn parse_list(text: &str) -> Option<Vec<Model>> {
    #[derive(Deserialize)]
    struct File {
        version: u32,
        models: Vec<Model>,
    }
    let f: File = serde_json::from_str(text).ok()?;
    let models: Vec<Model> = f.models.into_iter().filter(|m| m.valid() && !m.variants.is_empty()).collect();
    (f.version == 1 && !models.is_empty()).then_some(models)
}

/// Regroupe les fichiers d'un dépôt en versions, et repère le fichier de vision.
fn group_files(files: &[(String, u64)]) -> (Vec<Variant>, Option<(String, u64)>) {
    static PART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-(\d{5})-of-(\d{5})$").unwrap());
    static QUANT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(?:ud-)?(?:iq|q|tq)\d(?:_[a-z0-9]+)*|bf16|f16|f32|(?:mx|nv)fp\d\w*").unwrap());
    let mut mmproj: Option<(String, u64)> = None;
    let mut groups: Vec<(String, usize, Variant)> = Vec::new();
    for (path, size) in files {
        let lower = path.to_lowercase();
        let Some(stem) = lower.strip_suffix(".gguf") else { continue };
        let base = stem.rsplit('/').next().unwrap_or(stem);
        if base.contains("mmproj") {
            // F16 de préférence, sinon le premier trouvé
            let exact = base.contains("f16") && !base.contains("bf16");
            if mmproj.is_none() || exact {
                mmproj = Some((path.clone(), *size));
            }
            continue;
        }
        let helper = ["mtp-", "dflash", "dspark", "imatrix", "draft"].iter().any(|w| base.starts_with(w))
            || lower.starts_with("mtp/")
            || base.contains("imatrix") && *size < 100_000_000;
        if helper {
            continue;
        }
        let total = PART.captures(stem).and_then(|c| c[2].parse().ok()).unwrap_or(1);
        let key = PART.replace(stem, "").into_owned();
        let name = path.rsplit('/').next().unwrap_or(path);
        let quant = QUANT
            .find_iter(name)
            .last()
            .map(|m| m.as_str().to_string())
            .unwrap_or_else(|| name.trim_end_matches(".gguf").to_string());
        match groups.iter_mut().find(|g| g.0 == key) {
            Some(g) => g.2.files.push((path.clone(), *size)),
            None => groups.push((key, total, Variant { quant, files: vec![(path.clone(), *size)], spill: 0 })),
        }
    }
    let mut out: Vec<Variant> = groups
        .into_iter()
        .filter(|(_, total, v)| v.files.len() == *total && v.size() > 300_000_000)
        .map(|(_, _, mut v)| {
            v.files.sort();
            v
        })
        .collect();
    out.sort_by_key(|v| v.size());
    (out, mmproj)
}

/// Un résultat de l'API de recherche de Hugging Face.
fn parse_hit(v: &Value) -> Option<Model> {
    let repo = v["id"].as_str()?.to_string();
    // seulement les modèles de texte (avec ou sans images)
    if !matches!(v["pipeline_tag"].as_str(), None | Some("text-generation" | "image-text-to-text" | "any-to-any")) {
        return None;
    }
    let g = &v["gguf"];
    let tag = |p: &str| {
        v["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str()).find_map(|t| t.strip_prefix(p)).map(String::from)
    };
    let m = Model {
        name: repo.rsplit('/').next().unwrap_or(&repo).to_string(),
        license: tag("license:").unwrap_or_default(),
        arch: g["architecture"].as_str().unwrap_or("").to_string(),
        params: (g["total"].as_f64().unwrap_or(0.0) / 1e9) as f32,
        downloads: v["downloads"].as_u64().unwrap_or(0),
        // false, ou "auto" / "manual"
        gated: !matches!(v["gated"], Value::Bool(false) | Value::Null),
        tools: g["chat_template"].as_str().map(|t| t.contains("tools")),
        repo,
        fr: String::new(),
        en: String::new(),
        uses: Vec::new(),
        rank: 0,
        active: 0.0,
        mmproj: None,
        variants: Vec::new(),
    };
    m.valid().then_some(m)
}

fn get_json(url: &str) -> Result<Value, String> {
    let fail = |e: String| tr("Hugging Face injoignable : {e}").replace("{e}", &e);
    engine::http()
        .get(url)
        .timeout(Duration::from_secs(25))
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| fail(e.without_url().to_string()))?
        .json()
        .map_err(|e| fail(e.without_url().to_string()))
}

fn search(query: &str, sort: &str) -> Result<Vec<Model>, String> {
    let mut args = vec![("filter", "gguf"), ("sort", sort), ("direction", "-1"), ("limit", "40")];
    if !query.trim().is_empty() {
        args.push(("search", query.trim()));
    }
    for f in ["gguf", "downloads", "gated", "tags", "pipeline_tag"] {
        args.push(("expand[]", f));
    }
    let url = url::Url::parse_with_params("https://huggingface.co/api/models", &args).map_err(|e| e.to_string())?;
    let v = get_json(url.as_str())?;
    Ok(v.as_array().into_iter().flatten().filter_map(parse_hit).collect())
}

fn details(repo: &str) -> Result<(Vec<Variant>, Option<(String, u64)>), String> {
    let v = get_json(&format!("https://huggingface.co/api/models/{repo}/tree/main?recursive=true"))?;
    let files: Vec<(String, u64)> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| Some((f["path"].as_str()?.to_string(), f["size"].as_u64()?)))
        .collect();
    Ok(group_files(&files))
}

// ------------------------------------------------------------------ interface

/// Téléchargement demandé depuis le catalogue, avec les réglages à appliquer ensuite.
#[derive(Clone, Debug, PartialEq)]
pub struct Install {
    pub repo: String,
    pub files: Vec<(String, u64)>,
    /// Fichier à charger (la première partie si le modèle est découpé)
    pub main: String,
    pub ctx: u32,
    /// Laisser llama.cpp répartir le modèle entre carte et mémoire vive
    pub auto_layers: bool,
    pub vision: bool,
}

pub enum Action {
    Install(Install),
    /// Modèle déjà présent ; true = laisser llama.cpp le répartir
    Use(PathBuf, bool),
    Delete(PathBuf),
    Refresh,
    Cancel,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Advice,
    Search,
    Installed,
}

#[derive(Default)]
struct Shared {
    hw: Option<Hardware>,
    detecting: bool,
    models: Vec<Model>,
    results: Vec<Model>,
    searching: bool,
    /// Numéro de la dernière recherche : les réponses en retard sont ignorées
    search_id: u64,
    error: Option<String>,
    /// Détails d'un dépôt : None = en cours
    details: HashMap<String, Option<Result<(), String>>>,
    /// Mémoire exacte des modèles installés : None = en cours ou illisible
    exact: HashMap<(PathBuf, u32, bool), Option<u64>>,
}

pub struct Catalog {
    pub open: bool,
    tab: Tab,
    query: String,
    sort: &'static str,
    /// Version choisie à la main, par dépôt
    picked: HashMap<String, usize>,
    confirm_delete: Option<PathBuf>,
    started: bool,
    searched: bool,
    shared: Arc<Mutex<Shared>>,
}

/// Ce que la fenêtre doit connaître du reste de l'application.
pub struct Env<'a> {
    pub state: &'a EngineState,
    pub current: &'a Path,
    pub ctx_size: u32,
    pub kv_quant: bool,
    pub local: &'a [(PathBuf, u64)],
    /// Une tâche tourne : changer de modèle maintenant la couperait
    pub working: bool,
}

impl Catalog {
    pub fn new() -> Self {
        let shared = Shared { models: parse_list(BUILT_IN).unwrap_or_default(), ..Default::default() };
        Self {
            open: false,
            tab: Tab::Advice,
            query: String::new(),
            sort: "downloads",
            picked: HashMap::new(),
            confirm_delete: None,
            started: false,
            searched: false,
            shared: Arc::new(Mutex::new(shared)),
        }
    }

    /// Relance la détection du matériel (après l'installation de llama.cpp, par exemple).
    pub fn detect(&mut self, ctx: &egui::Context) {
        let mut s = self.shared.lock().unwrap();
        if s.detecting {
            return;
        }
        s.detecting = true;
        drop(s);
        let (shared, ctx) = (self.shared.clone(), ctx.clone());
        std::thread::spawn(move || {
            let hw = hardware::detect();
            let mut s = shared.lock().unwrap();
            s.hw = Some(hw);
            s.detecting = false;
            drop(s);
            ctx.request_repaint();
        });
    }

    fn start(&mut self, ctx: &egui::Context) {
        self.started = true;
        self.detect(ctx);
        let (shared, ctx) = (self.shared.clone(), ctx.clone());
        std::thread::spawn(move || {
            let text = engine::http().get(REMOTE).timeout(Duration::from_secs(15)).send().and_then(|r| r.error_for_status()).and_then(|r| r.text());
            if let Some(list) = text.ok().and_then(|t| parse_list(&t)) {
                shared.lock().unwrap().models = list;
                ctx.request_repaint();
            }
        });
    }

    fn run_search(&mut self, ctx: &egui::Context) {
        self.searched = true;
        let id = {
            let mut s = self.shared.lock().unwrap();
            s.searching = true;
            s.error = None;
            s.search_id += 1;
            s.search_id
        };
        let (shared, ctx, q, sort) = (self.shared.clone(), ctx.clone(), self.query.clone(), self.sort);
        std::thread::spawn(move || {
            let res = search(&q, sort);
            let mut s = shared.lock().unwrap();
            if s.search_id != id {
                return;
            }
            s.searching = false;
            match res {
                Ok(r) => {
                    s.details.clear();
                    s.results = r;
                }
                Err(e) => s.error = Some(e),
            }
            drop(s);
            ctx.request_repaint();
        });
    }

    fn fetch_details(&self, repo: &str, ctx: &egui::Context) {
        {
            let mut s = self.shared.lock().unwrap();
            if matches!(s.details.get(repo), Some(None | Some(Ok(())))) {
                return;
            }
            s.details.insert(repo.to_string(), None);
        }
        let (shared, ctx, repo) = (self.shared.clone(), ctx.clone(), repo.to_string());
        std::thread::spawn(move || {
            let res = details(&repo);
            let mut s = shared.lock().unwrap();
            let done = res.map(|(variants, mmproj)| {
                if let Some(m) = s.results.iter_mut().find(|m| m.repo == repo) {
                    // le nombre de paramètres annoncé est parfois faux (fichiers annexes comptés) : taille / bits
                    if let Some(v) = variants.last() {
                        m.params = (v.size() as f64 * 8.0 / (v.bits() as f64 + 0.5) / 1e9) as f32;
                    }
                    m.variants = variants;
                    m.mmproj = mmproj;
                }
            });
            s.details.insert(repo, Some(done));
            drop(s);
            ctx.request_repaint();
        });
    }

    /// Mesure exacte des modèles installés, un par un.
    fn measure(&self, local: &[(PathBuf, u64)], ctx_size: u32, kv: bool, ctx: &egui::Context) {
        let todo: Vec<PathBuf> = {
            let mut s = self.shared.lock().unwrap();
            let todo: Vec<PathBuf> =
                local.iter().map(|l| l.0.clone()).filter(|p| !s.exact.contains_key(&(p.clone(), ctx_size, kv))).collect();
            for p in &todo {
                s.exact.insert((p.clone(), ctx_size, kv), None);
            }
            todo
        };
        if todo.is_empty() {
            return;
        }
        let (shared, ctx) = (self.shared.clone(), ctx.clone());
        std::thread::spawn(move || {
            for p in todo {
                let need = hardware::exact_need(&p, ctx_size, kv).map(|n| {
                    let vision = engine::find_mmproj(&p).and_then(|m| m.metadata().ok()).map(|m| m.len()).unwrap_or(0);
                    n + vision
                });
                shared.lock().unwrap().exact.insert((p, ctx_size, kv), need);
                ctx.request_repaint();
            }
        });
    }

    pub fn window(&mut self, ctx: &egui::Context, env: &Env) -> Option<Action> {
        if !self.open {
            return None;
        }
        if !self.started {
            self.start(ctx);
        }
        let mut open = true;
        let mut action = None;
        let height = ctx.content_rect().height();
        egui::Window::new(tr("Catalogue de modèles"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(720.0)
            .default_height((height - 120.0).min(640.0))
            .show(ctx, |ui| {
                self.hardware_banner(ui, ctx);
                engine_state(ui, env.state, &mut action);
                ui.separator();
                ui.horizontal(|ui| {
                    for (t, label) in [
                        (Tab::Advice, tr("Conseillés pour ce PC")),
                        (Tab::Search, tr("Rechercher")),
                        (Tab::Installed, tr("Installés")),
                    ] {
                        ui.selectable_value(&mut self.tab, t, label);
                    }
                });
                ui.add_space(4.0);
                match self.tab {
                    Tab::Advice => self.advice_tab(ui, env, &mut action),
                    Tab::Search => self.search_tab(ui, ctx, env, &mut action),
                    Tab::Installed => self.installed_tab(ui, ctx, env, &mut action),
                }
            });
        self.open = open;
        action
    }

    fn hardware_banner(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let (hw, detecting) = {
            let s = self.shared.lock().unwrap();
            (s.hw.clone(), s.detecting)
        };
        ui.horizontal_wrapped(|ui| {
            let Some(hw) = hw else {
                ui.spinner();
                ui.label(tr("Détection de ton matériel…"));
                return;
            };
            ui.label(RichText::new(tr("Ton PC :")).strong());
            let cards: Vec<String> = hw.dedicated().map(|g| format!("{} ({})", g.name, gib(g.total))).collect();
            if cards.is_empty() {
                let name = hw.gpus.first().map(|g| g.name.clone());
                ui.label(match name {
                    Some(n) => tr("{name} (puce intégrée, sans mémoire dédiée)").replace("{name}", &n),
                    None => tr("aucune carte graphique détectée").to_string(),
                });
            } else {
                ui.label(cards.join(" + "));
            }
            ui.label(format!("·  {} {}", gib(hw.ram), tr("de mémoire vive")));
            if !hw.cpu.is_empty() {
                ui.label(format!("·  {}", hw.cpu));
            }
            if let Some(free) = disk_free_cached(ui) {
                ui.label(format!("·  {}", tr("{free} libres sur le disque").replace("{free}", &fmt_size(free))));
            }
            if detecting {
                ui.spinner();
            } else if ui.small_button("↻").on_hover_text(tr("Détecter à nouveau")).clicked() {
                self.detect(ctx);
            }
        });
    }

    fn advice_tab(&mut self, ui: &mut egui::Ui, env: &Env, action: &mut Option<Action>) {
        let (hw, models) = {
            let s = self.shared.lock().unwrap();
            (s.hw.clone(), s.models.clone())
        };
        let Some(hw) = hw else { return };
        let advice = advise(&hw, &models, env.kv_quant);
        ScrollArea::vertical().id_salt("catalog_advice").auto_shrink([false, false]).show(ui, |ui| {
            if hw.vram() == 0 {
                ui.label(
                    RichText::new(tr("Sans carte graphique dédiée, les réponses seront lentes et l'onglet Codage limité. Commence par un petit modèle."))
                        .color(pal().run),
                );
            }
            if advice.is_empty() {
                ui.label(RichText::new(tr("Aucun modèle conseillé ne tient sur ce PC.")).color(pal().err));
            }
            for a in &advice {
                let m = &models[a.model];
                let title = match a.role {
                    Role::Main => tr("Conseillé"),
                    Role::Light => tr("Plus léger"),
                    Role::Other => tr("Autre choix"),
                };
                self.card(ui, Some((title, a.role == Role::Main)), m, Some(a.variant), &hw, env, action);
            }
            let rest: Vec<&Model> =
                models.iter().enumerate().filter(|(i, _)| !advice.iter().any(|a| a.model == *i)).map(|(_, m)| m).collect();
            if !rest.is_empty() {
                egui::CollapsingHeader::new(tr("Autres modèles de la sélection")).id_salt("catalog_rest").show(ui, |ui| {
                    for m in rest {
                        self.card(ui, None, m, None, &hw, env, action);
                    }
                });
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new(tr("La place nécessaire est une estimation prudente. Après l'installation, lance « Tester mon installation » dans les réglages pour mesurer la vitesse réelle."))
                    .color(pal().weak)
                    .small(),
            );
        });
    }

    fn search_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, env: &Env, action: &mut Option<Action>) {
        let mut go = !self.searched;
        ui.horizontal(|ui| {
            let r = ui.add(TextEdit::singleline(&mut self.query).hint_text(tr("Nom d'un modèle, par exemple « coder »")).desired_width(330.0));
            go |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            go |= ui.button(tr("Rechercher")).clicked();
            let label = |s: &str| if s == "downloads" { tr("Les plus téléchargés") } else { tr("Les tendances") };
            egui::ComboBox::from_id_salt("catalog_sort").selected_text(label(self.sort)).show_ui(ui, |ui| {
                for s in ["downloads", "trendingScore"] {
                    go |= ui.selectable_value(&mut self.sort, s, label(s)).changed();
                }
            });
        });
        ui.label(
            RichText::new(tr("Les mots recherchés sont envoyés à huggingface.co. Ces modèles ne sont pas vérifiés par Braise."))
                .color(pal().weak)
                .small(),
        );
        if go {
            self.run_search(ctx);
        }
        let (hw, results, searching, error) = {
            let s = self.shared.lock().unwrap();
            (s.hw.clone(), s.results.clone(), s.searching, s.error.clone())
        };
        if searching {
            ui.spinner();
        }
        if let Some(e) = error {
            ui.label(RichText::new(e).color(pal().err));
        } else if results.is_empty() && !searching {
            ui.label(RichText::new(tr("Aucun résultat.")).color(pal().weak));
        }
        let Some(hw) = hw else { return };
        ScrollArea::vertical().id_salt("catalog_search").auto_shrink([false, false]).show(ui, |ui| {
            for m in &results {
                self.card(ui, None, m, None, &hw, env, action);
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn card(
        &mut self,
        ui: &mut egui::Ui,
        title: Option<(&str, bool)>,
        m: &Model,
        advised: Option<usize>,
        hw: &Hardware,
        env: &Env,
        action: &mut Option<Action>,
    ) {
        let main = title.is_some_and(|t| t.1);
        egui::Frame::new()
            .fill(if main { pal().card_warm } else { pal().card })
            .corner_radius(8.0)
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    if let Some((t, _)) = title {
                        ui.label(RichText::new(t).strong().color(pal().accent));
                        ui.label("·");
                    }
                    ui.label(RichText::new(&m.name).strong().color(theme::strong()));
                    for u in &m.uses {
                        let t = match u.as_str() {
                            "code" => tr("code"),
                            "chat" => tr("discussion"),
                            "vision" => tr("images"),
                            _ => continue,
                        };
                        ui.label(RichText::new(t).small().color(pal().info));
                    }
                    if m.tools == Some(false) {
                        ui.label(RichText::new(tr("sans outils")).small().color(pal().run))
                            .on_hover_text(tr("Ce modèle n'annonce pas savoir utiliser des outils : l'onglet Codage ne marchera sans doute pas."));
                    }
                });
                let text = i18n::pick(&m.fr, &m.en);
                if !text.is_empty() {
                    ui.label(text);
                }
                let mut info = Vec::new();
                if m.downloads > 0 {
                    info.push(m.repo.split('/').next().unwrap_or("").to_string());
                }
                if m.params > 0.0 && !m.variants.is_empty() {
                    info.push(tr("{n} milliards de paramètres").replace("{n}", &format!("{:.0}", m.params.max(1.0))));
                }
                if m.downloads > 0 {
                    info.push(tr("{n} téléchargements").replace("{n}", &short_number(m.downloads)));
                }
                if !m.license.is_empty() {
                    info.push(tr("licence {l}").replace("{l}", &m.license));
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(info.join("  ·  ")).color(pal().weak).small());
                    ui.hyperlink_to(RichText::new(tr("Voir la page")).small(), format!("https://huggingface.co/{}", m.repo));
                });
                if m.gated {
                    ui.label(
                        RichText::new(tr("Accès restreint : ce modèle demande un compte Hugging Face. Télécharge-le depuis sa page, puis choisis le fichier dans les réglages."))
                            .color(pal().run)
                            .small(),
                    );
                    return;
                }
                if m.variants.is_empty() {
                    self.details_row(ui, m);
                    return;
                }
                self.install_row(ui, m, advised, hw, env, action);
            });
        ui.add_space(6.0);
    }

    fn details_row(&self, ui: &mut egui::Ui, m: &Model) {
        let st = self.shared.lock().unwrap().details.get(&m.repo).cloned();
        match st {
            Some(None) => {
                ui.spinner();
            }
            Some(Some(Ok(()))) => {
                ui.label(RichText::new(tr("Aucun fichier utilisable dans ce dépôt.")).color(pal().weak).small());
            }
            other => {
                if let Some(Some(Err(e))) = other {
                    ui.label(RichText::new(e).color(pal().err).small());
                }
                if ui.button(tr("Voir les versions")).clicked() {
                    self.fetch_details(&m.repo, ui.ctx());
                }
            }
        }
    }

    fn install_row(
        &mut self,
        ui: &mut egui::Ui,
        m: &Model,
        advised: Option<usize>,
        hw: &Hardware,
        env: &Env,
        action: &mut Option<Action>,
    ) {
        // sans version conseillée : la plus petite, marquée trop grosse
        let best = advised.or_else(|| m.best(hw, env.kv_quant).map(|b| b.0)).unwrap_or(0);
        let mut i = self.picked.get(&m.repo).copied().filter(|i| *i < m.variants.len()).unwrap_or(best);
        ui.horizontal_wrapped(|ui| {
            let label = |k: usize| {
                let v = &m.variants[k];
                let star = if k == best { " ✔" } else { "" };
                format!("{}  ·  {}{star}", v.quant, fmt_size(v.size()))
            };
            let before = i;
            egui::ComboBox::from_id_salt(("catalog_variant", &m.repo)).width(220.0).selected_text(label(i)).show_ui(ui, |ui| {
                for k in 0..m.variants.len() {
                    let fit = m.load(&m.variants[k]).plan(hw, env.kv_quant).fit;
                    ui.selectable_value(&mut i, k, RichText::new(label(k)).color(fit_color(fit)));
                }
            });
            if i != before {
                self.picked.insert(m.repo.clone(), i);
            }
            let v = &m.variants[i];
            let plan = m.load(v).plan(hw, env.kv_quant);
            fit_label(ui, plan.fit).on_hover_text(
                tr("Environ {need} nécessaires, avec un contexte de {ctx} tokens.")
                    .replace("{need}", &fmt_size(plan.need))
                    .replace("{ctx}", &plan.ctx.to_string()),
            );
            let name = |f: &str| f.rsplit('/').next().unwrap_or(f).to_string();
            let path = engine::repo_dir(&m.repo).join(name(&v.files[0].0));
            let same = |p: &Path| p.file_name() == path.file_name();
            let here = env.local.iter().find(|l| l.0 == path).or_else(|| env.local.iter().find(|l| same(&l.0) && l.1 == v.size()));
            let busy = matches!(env.state, EngineState::Busy { .. } | EngineState::Starting);
            if here.is_some_and(|l| l.0 == env.current) {
                ui.label(RichText::new(tr("✔ utilisé en ce moment")).color(pal().ok));
            } else if let Some((p, _)) = here {
                if ui.add_enabled(!busy && !env.working, egui::Button::new(tr("Utiliser"))).clicked() {
                    *action = Some(Action::Use(p.clone(), plan.fit != Fit::Gpu || v.spill > 0));
                }
            } else {
                let text = if plan.fit == Fit::No { tr("Télécharger quand même") } else { tr("Installer") };
                let b = egui::Button::new(RichText::new(text).strong());
                if ui
                    .add_enabled(!busy && !env.working, b)
                    .on_disabled_hover_text(tr("Attends la fin de la tâche ou du téléchargement en cours."))
                    .clicked()
                {
                    let mut files = Vec::new();
                    if let Some(mm) = m.mmproj.as_ref().filter(|_| plan.vision) {
                        files.push(mm.clone());
                    }
                    files.extend(v.files.iter().cloned());
                    *action = Some(Action::Install(Install {
                        repo: m.repo.clone(),
                        main: v.files[0].0.clone(),
                        files,
                        ctx: plan.ctx,
                        auto_layers: plan.fit != Fit::Gpu || v.spill > 0,
                        vision: plan.vision,
                    }));
                }
            }
        });
    }

    fn installed_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, env: &Env, action: &mut Option<Action>) {
        self.measure(env.local, env.ctx_size, env.kv_quant, ctx);
        let total: u64 = env.local.iter().map(|l| l.1).sum();
        ui.horizontal(|ui| {
            ui.label(
                tr("{n} modèle(s), {size} sur le disque")
                    .replace("{n}", &env.local.len().to_string())
                    .replace("{size}", &fmt_size(total)),
            );
            if ui.small_button("↻").on_hover_text(tr("Rechercher à nouveau")).clicked() {
                *action = Some(Action::Refresh);
            }
        });
        let hw = self.shared.lock().unwrap().hw.clone();
        let busy = matches!(env.state, EngineState::Busy { .. } | EngineState::Starting);
        ScrollArea::vertical().id_salt("catalog_installed").auto_shrink([false, false]).show(ui, |ui| {
            for (p, size) in env.local {
                let current = p == env.current;
                egui::Frame::new().fill(pal().card).corner_radius(8.0).inner_margin(10.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let auto = ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(p.file_name().unwrap_or_default().to_string_lossy()).strong().color(theme::strong()));
                        ui.label(RichText::new(fmt_size(*size)).color(pal().weak));
                        let mut auto = false;
                        let need = self.shared.lock().unwrap().exact.get(&(p.clone(), env.ctx_size, env.kv_quant)).copied().flatten();
                        if let (Some(need), Some(hw)) = (need, &hw) {
                            let fit = hardware::exact_fit(hw, need);
                            auto = fit != Fit::Gpu;
                            fit_label(ui, fit).on_hover_text(
                                tr("Mesuré par llama.cpp : {need} avec un contexte de {ctx} tokens.")
                                    .replace("{need}", &fmt_size(need))
                                    .replace("{ctx}", &env.ctx_size.to_string()),
                            );
                        }
                        auto
                    })
                    .inner;
                    ui.label(RichText::new(p.display().to_string()).color(pal().weak).small());
                    ui.horizontal_wrapped(|ui| {
                        if current {
                            ui.label(RichText::new(tr("✔ utilisé en ce moment")).color(pal().ok));
                        } else if ui.add_enabled(!busy && !env.working, egui::Button::new(tr("Utiliser"))).clicked() {
                            *action = Some(Action::Use(p.clone(), auto));
                        }
                        if !engine::is_ours(p) {
                            ui.label(RichText::new(tr("géré par LM Studio")).color(pal().weak).small());
                        } else if !current {
                            if self.confirm_delete.as_ref() == Some(p) {
                                ui.label(RichText::new(tr("Supprimer définitivement ce modèle ?")).color(pal().err));
                                if ui.add_enabled(!busy, egui::Button::new(tr("Oui, supprimer"))).clicked() {
                                    *action = Some(Action::Delete(p.clone()));
                                    self.confirm_delete = None;
                                }
                                if ui.button(tr("Non")).clicked() {
                                    self.confirm_delete = None;
                                }
                            } else if ui.button(tr("Supprimer")).clicked() {
                                self.confirm_delete = Some(p.clone());
                            }
                        }
                    });
                });
                ui.add_space(6.0);
            }
        });
    }
}

/// Place libre, relue au plus toutes les 5 s.
fn disk_free_cached(ui: &egui::Ui) -> Option<u64> {
    let id = egui::Id::unique("catalog_disk_free");
    let now = ui.input(|i| i.time);
    let old: Option<(f64, Option<u64>)> = ui.data(|d| d.get_temp(id));
    if let Some((t, v)) = old.filter(|(t, _)| now - t < 5.0) {
        let _ = t;
        return v;
    }
    let v = hardware::disk_free(&engine::models_dir());
    ui.data_mut(|d| d.insert_temp(id, (now, v)));
    v
}

fn engine_state(ui: &mut egui::Ui, state: &EngineState, action: &mut Option<Action>) {
    match state {
        EngineState::Busy { what, done, total } => {
            ui.horizontal(|ui| {
                ui.label(RichText::new(what).color(pal().run));
                if ui.small_button(tr("Annuler")).clicked() {
                    *action = Some(Action::Cancel);
                }
            });
            if *total > 0 {
                let f = *done as f32 / *total as f32;
                ui.add(egui::ProgressBar::new(f).text(format!("{} / {}  ({:.0} %)", fmt_size(*done), fmt_size(*total), f * 100.0)));
            } else {
                ui.spinner();
            }
        }
        EngineState::Starting => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(tr("Chargement du modèle sur la carte graphique…")).color(pal().run));
            });
        }
        EngineState::Error(e) => {
            ui.add(egui::Label::new(RichText::new(format!("✖ {e}")).color(pal().err)).wrap());
        }
        _ => {}
    }
}

fn fit_color(f: Fit) -> egui::Color32 {
    match f {
        Fit::Gpu => pal().ok,
        Fit::Shared | Fit::Cpu => pal().run,
        Fit::No => pal().err,
    }
}

fn fit_label(ui: &mut egui::Ui, f: Fit) -> egui::Response {
    let t = match f {
        Fit::Gpu => tr("● tient dans la carte graphique"),
        Fit::Shared => tr("● partagé avec la mémoire vive, plus lent"),
        Fit::Cpu => tr("● sur le processeur, lent"),
        Fit::No => tr("● trop gros pour ce PC"),
    };
    ui.label(RichText::new(t).color(fit_color(f)))
}

/// Mémoire en Go « du commerce » (une carte de 20 Go affiche 20, pas 21,5).
fn gib(b: u64) -> String {
    format!("{:.0} {}", b as f64 / (1024.0 * 1024.0 * 1024.0), tr("Go"))
}

fn short_number(n: u64) -> String {
    match n {
        0..=9_999 => n.to_string(),
        10_000..=999_999 => format!("{} k", n / 1_000),
        _ => format!("{:.1} M", n as f64 / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::tests::machine;

    fn names(vram: u64, ram: u64) -> Vec<(Role, String, String, Fit)> {
        let list = parse_list(BUILT_IN).unwrap();
        advise(&machine(vram, ram), &list, true)
            .into_iter()
            .map(|a| {
                let (m, v) = (&list[a.model], &list[a.model].variants[a.variant]);
                (a.role, m.name.clone(), v.quant.clone(), m.load(v).plan(&machine(vram, ram), true).fit)
            })
            .collect()
    }

    #[test]
    fn built_in_list_is_valid() {
        let list = parse_list(BUILT_IN).unwrap();
        let raw: Value = serde_json::from_str(BUILT_IN).unwrap();
        assert_eq!(list.len(), raw["models"].as_array().unwrap().len(), "aucune entrée refusée");
        for m in &list {
            assert!(!m.fr.is_empty() && !m.en.is_empty() && m.params > 0.0 && m.active > 0.0, "{}", m.name);
            assert!(m.variants.iter().all(|v| v.bits() <= 8));
        }
    }

    #[test]
    fn advice_matches_the_machine() {
        for (vram, ram) in [(0, 8), (0, 16), (0, 32), (4, 16), (6, 16), (8, 16), (8, 32), (12, 32), (16, 32), (20, 32), (24, 64), (48, 128)] {
            println!("{vram} Go + {ram} Go : {:?}", names(vram, ram));
        }
        // carte de 20 Go : le modèle de référence, entièrement sur la carte
        let a = names(20, 32);
        assert_eq!((a[0].0, a[0].1.as_str(), a[0].3), (Role::Main, "Inkling 2 Mini", Fit::Gpu));
        assert_eq!(a.len(), 3);
        // carte de 8 Go : un petit modèle de code, pas un gros modèle réparti
        let a = names(8, 16);
        assert_eq!((a[0].1.as_str(), a[0].3), ("Ornith 1.5 9B", Fit::Gpu));
        // sans carte et avec peu de mémoire : un conseil quand même
        let a = names(0, 8);
        assert!(!a.is_empty() && a[0].3 == Fit::Cpu, "{a:?}");
        // jamais deux fois le même modèle
        for (v, r) in [(8, 16), (20, 32), (48, 128)] {
            let mut n: Vec<String> = names(v, r).into_iter().map(|x| x.1).collect();
            let len = n.len();
            n.sort();
            n.dedup();
            assert_eq!(n.len(), len);
        }
    }

    #[test]
    fn groups_repository_files() {
        let f = |p: &str, s: u64| (p.to_string(), s * 1_000_000);
        let (v, mm) = group_files(&[
            f("README.md", 1),
            f("imatrix_unsloth.gguf", 10),
            f("mmproj-BF16.gguf", 900),
            f("mmproj-F16.gguf", 900),
            f("MTP/mtp-X-Q4_0.gguf", 1400),
            f("dspark-X-Q8_0.gguf", 500),
            f("UD-Q4_K_M/X-9B-UD-Q4_K_M-00002-of-00002.gguf", 4000),
            f("UD-Q4_K_M/X-9B-UD-Q4_K_M-00001-of-00002.gguf", 6000),
            f("X-9B-Q6_K.gguf", 7000),
            f("X-9B-BF16.gguf", 18000),
            f("X-9B-Q8_0-00001-of-00003.gguf", 5000), // incomplet
        ]);
        assert_eq!(mm.unwrap().0, "mmproj-F16.gguf");
        let q: Vec<&str> = v.iter().map(|v| v.quant.as_str()).collect();
        assert_eq!(q, ["Q6_K", "UD-Q4_K_M", "BF16"]);
        assert!(v[1].files[0].0.contains("00001") && v[1].size() == 10_000_000_000);
        assert_eq!((v[0].bits(), v[1].bits(), v[2].bits()), (6, 4, 16));
    }

    #[test]
    fn reads_search_results() {
        let ok = serde_json::json!({"id": "a/b-GGUF", "gated": false, "downloads": 12, "pipeline_tag": "text-generation",
            "tags": ["gguf", "license:mit"], "gguf": {"total": 9e9, "architecture": "qwen35", "chat_template": "{% if tools %}"}});
        let m = parse_hit(&ok).unwrap();
        assert_eq!((m.license.as_str(), m.tools, m.gated, m.params), ("mit", Some(true), false, 9.0));
        assert!(parse_hit(&serde_json::json!({"id": "a/b", "gated": "manual"})).unwrap().gated);
        assert!(parse_hit(&serde_json::json!({"id": "a/b", "pipeline_tag": "text-to-image"})).is_none());
        assert!(parse_hit(&serde_json::json!({"id": "a/../b"})).is_none());
    }

    #[test]
    fn refuses_a_tampered_list() {
        let bad = r#"{"version":1,"models":[{"repo":"a/b","name":"x","variants":[{"quant":"Q4","files":[["../../x.exe",1]]}]}]}"#;
        assert!(parse_list(bad).is_none());
        assert!(parse_list("<html>").is_none());
    }

    /// cargo test -- --ignored live_search : vraie recherche sur Hugging Face
    #[test]
    #[ignore]
    fn live_search() {
        let r = search("qwen 9b", "downloads").unwrap();
        assert!(r.len() > 5);
        let (v, _) = details("unsloth/Qwen3.5-9B-GGUF").unwrap();
        println!("{:?}", v.iter().map(|v| (&v.quant, v.size())).collect::<Vec<_>>());
        assert!(v.iter().any(|v| v.quant == "Q4_K_M"));
        println!("{:?}", hardware::detect());
    }
}
