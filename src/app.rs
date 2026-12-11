//! Interface graphique de Braise.

use crate::agent::{self, AgentEvent, AgentJob, Decision, Mode, PlanStep, StepStatus, TodoItem};
use crate::engine::{self, Engine, State as EngineState};
use crate::llm::{ChatMessage, Client};
use crate::settings::Settings;
use crate::voice::{self, Phase, VoiceEvent, VoiceRuntime};
use crate::update::{self, Release};
use crate::{icon, llm, rag, store, tools};
use serde::{Deserialize, Serialize};
use eframe::egui::{
    self, Color32, FontId, Key, Modifiers, RichText, ScrollArea, Stroke, TextEdit, TextFormat,
    text::LayoutJob,
};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};

const ACCENT: Color32 = Color32::from_rgb(255, 140, 50);
const BG: Color32 = Color32::from_rgb(22, 23, 28);
const BG_DEEP: Color32 = Color32::from_rgb(15, 16, 20);
const USER_BG: Color32 = Color32::from_rgb(36, 38, 46);
const TEXT: Color32 = Color32::from_rgb(222, 224, 230);
const WEAK: Color32 = Color32::from_rgb(140, 144, 156);
const OK: Color32 = Color32::from_rgb(90, 200, 120);
const ERR: Color32 = Color32::from_rgb(240, 90, 90);
const RUN: Color32 = Color32::from_rgb(240, 190, 70);

const INIT_PROMPT: &str = "Analyse ce projet pour créer (ou mettre à jour) le fichier BRAISE.md à sa racine. \
Ce fichier est lu au début de chaque conversation pour que tu n'aies pas à réexplorer le projet : il doit être \
concis (60 à 120 lignes) et factuel.\n\
Étapes :\n\
1. Liste la racine et les dossiers principaux ; lis le README et les fichiers de configuration (Cargo.toml, \
package.json, pyproject.toml, *.csproj, Makefile…).\n\
2. Repère les points d'entrée et les modules importants, en ne lisant que le début des fichiers utiles.\n\
3. Écris BRAISE.md avec write_file, en français, avec ces sections : Présentation (2-3 phrases), Structure \
(arborescence commentée des dossiers et fichiers clés), Commandes (installer, compiler, lancer, tester), \
Conventions (langage, style, règles à respecter), Points d'attention.\n\
Si BRAISE.md existe déjà, lis-le et complète-le au lieu de tout réécrire. N'invente rien : n'écris que ce que tu as vérifié. \
Termine par un résumé d'une ligne.";

const HELP: &str = "Commandes :\n  /clear    nouvelle conversation\n  /compact  résumer la conversation pour libérer la mémoire du modèle\n  /init     (onglet Codage) créer BRAISE.md, le résumé du projet lu à chaque conversation\n  /help     cette aide\n\n\
Raccourcis : Entrée pour envoyer, Maj+Entrée pour une nouvelle ligne, Échap pour arrêter.\n\
Pendant une demande d'autorisation : Entrée pour autoriser, Échap pour refuser.\n\
Un fichier BRAISE.md à la racine du dossier de travail est ajouté aux instructions du modèle.";

#[derive(Serialize, Deserialize)]
enum Entry {
    User(String),
    Assistant { text: String, reasoning: String },
    Tool { id: String, name: String, args: Value, output: Option<String>, is_error: bool },
    Error(String),
    Info(String),
    /// Fichiers modifiés pendant une réponse, avec bouton « Annuler »
    Changes { turn: u64, files: Vec<String>, undone: bool },
}

enum AttKind {
    Text(String),
    /// URL data:image/...;base64,...
    Image(String),
}

/// Pièce jointe en attente d'envoi.
struct Attachment {
    name: String,
    kind: AttKind,
}

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp"];

/// Empêche (ou ré-autorise) la mise en veille de Windows pendant que Braise travaille.
fn keep_awake(on: bool) {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetThreadExecutionState(flags: u32) -> u32;
        }
        const ES_CONTINUOUS: u32 = 0x8000_0000;
        const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
        // SAFETY: simple appel système sans pointeur ; ne fait que changer l'état de veille du thread.
        unsafe {
            SetThreadExecutionState(if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS });
        }
    }
    let _ = on;
}

fn attachment_from_path(path: &std::path::Path) -> Result<Attachment, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let size = std::fs::metadata(path).map(|m| m.len()).map_err(|e| format!("{name} : {e}"))?;
    if IMAGE_EXTS.contains(&ext.as_str()) {
        if size > 20_000_000 {
            return Err(format!("{name} : image trop grande (20 Mo max)"));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("{name} : {e}"))?;
        let mime = match ext.as_str() {
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "bmp" => "image/bmp",
            _ => "image/png",
        };
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        return Ok(Attachment { name, kind: AttKind::Image(format!("data:{mime};base64,{b64}")) });
    }
    if size > 300_000 {
        return Err(format!("{name} : fichier trop gros pour être joint (300 Ko max). Utilise l'onglet Codage pour le lire."));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{name} : {e}"))?;
    if bytes.contains(&0) {
        return Err(format!("{name} : fichier binaire non pris en charge (texte ou image seulement)"));
    }
    Ok(Attachment { name, kind: AttKind::Text(String::from_utf8_lossy(&bytes).into_owned()) })
}

/// Image du presse-papiers (capture d'écran) → pièce jointe PNG.
fn attachment_from_clipboard() -> Option<Attachment> {
    let mut cb = arboard::Clipboard::new().ok()?;
    let img = cb.get_image().ok()?;
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, img.width as u32, img.height as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().ok()?;
        w.write_image_data(&img.bytes).ok()?;
    }
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
    Some(Attachment {
        name: format!("capture-{}x{}.png", img.width, img.height),
        kind: AttKind::Image(format!("data:image/png;base64,{b64}")),
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Chat,
    Code,
}

impl Tab {
    fn kind(self) -> &'static str {
        match self {
            Tab::Chat => "chat",
            Tab::Code => "code",
        }
    }
}

/// Identité et statistiques de la conversation affichée.
#[derive(Default, Clone)]
struct ConvState {
    id: Option<String>,
    title: String,
    created: u64,
    ctx_used: Option<u64>,
    tps: Option<f64>,
    plan: Option<PlanState>,
    todos: Vec<TodoItem>,
}

/// Plan proposé par le modèle (mode Plan) et son avancement.
#[derive(Default, Clone, Serialize, Deserialize)]
struct PlanState {
    goal: String,
    steps: Vec<PlanStep>,
}

/// Format du fichier de sauvegarde d'une conversation.
#[derive(Serialize, Deserialize)]
struct SavedConv {
    id: String,
    title: String,
    kind: String,
    created: u64,
    updated: u64,
    #[serde(default)]
    working_dir: String,
    #[serde(default)]
    ctx_used: Option<u64>,
    #[serde(default)]
    plan: Option<PlanState>,
    history: Vec<ChatMessage>,
    entries: Vec<Entry>,
}

/// Conversation de l'onglet inactif (l'onglet actif vit directement dans BraiseApp).
struct Conv {
    history: Vec<ChatMessage>,
    entries: Vec<Entry>,
    input: String,
    state: ConvState,
}

enum SideAction {
    New,
    Open(String),
    Rename(String, String),
}

struct Pending {
    name: String,
    args: Value,
    reply: Sender<Decision>,
}

pub struct BraiseApp {
    settings: Settings,
    history: Vec<ChatMessage>,
    entries: Vec<Entry>,
    input: String,
    rx: Option<Receiver<AgentEvent>>,
    stop: Arc<AtomicBool>,
    auto_approve: Arc<AtomicBool>,
    pending: Option<Pending>,
    show_settings: bool,
    logo: egui::TextureHandle,
    input_id: egui::Id,
    focus_input: bool,
    models: Vec<String>,
    conn_status: Option<Result<String, String>>,
    conn_rx: Option<Receiver<Result<Vec<String>, String>>>,
    engine: Engine,
    local_models: Vec<(PathBuf, u64)>,
    tab: Tab,
    other: Conv,
    voice: Option<VoiceRuntime>,
    voice_on: bool,
    voice_inst: voice::Installer,
    speech: voice::SpeechBuffer,
    voice_turn: bool,
    voice_level: f32,
    last_heard: String,
    cur: ConvState,
    conv_list: Vec<store::Meta>,
    show_sidebar: bool,
    renaming: Option<(String, String)>,
    confirm_delete: Option<String>,
    attachments: Vec<Attachment>,
    turn: u64,
    queued_voice: Option<String>,
    update_rx: Option<Receiver<Result<Option<Release>, String>>>,
    update_avail: Option<Release>,
    update_manual: bool,
    /// Progression d'une mise à jour : (fait, total, résultat)
    update_job: Option<Arc<std::sync::Mutex<(u64, u64, Option<Result<PathBuf, String>>)>>>,
    install_msg: Option<Result<String, String>>,
    desktop_link: bool,
    /// Mode Plan : la prochaine demande produit un plan au lieu d'agir
    plan_mode: bool,
    /// Fichiers du projet pour l'autocomplétion @fichier : (dossier, date, liste)
    file_index: (String, Option<std::time::Instant>, Vec<String>),
    /// Mode autonome (onglet Codage) : travaille sans s'arrêter
    autonomous: bool,
    /// Messages tapés pendant que Braise travaille, envoyés ensuite
    queue: Vec<String>,
    /// Mode autonome + Plan : exécuter le plan dès qu'il est prêt
    auto_execute_plan: bool,
    last_engine_restart: Option<std::time::Instant>,
    /// Veille de Windows empêchée pendant le travail
    awake: bool,
    /// Message envoyé depuis la file d'attente (pas de nouveau cadrage)
    from_queue: bool,
    /// Questions de cadrage en attente de réponses : (questions, réponses saisies, canal)
    questions: Option<(Vec<agent::Question>, Vec<String>, Sender<Vec<String>>)>,
}

impl BraiseApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = &cc.egui_ctx;
        ctx.set_theme(egui::Theme::Dark);
        let mut v = egui::Visuals::dark();
        v.panel_fill = BG;
        v.window_fill = Color32::from_rgb(28, 30, 36);
        v.extreme_bg_color = BG_DEEP;
        v.selection.bg_fill = Color32::from_rgb(150, 75, 20);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.hyperlink_color = ACCENT;
        v.override_text_color = Some(TEXT);
        ctx.set_visuals(v);
        ctx.global_style_mut(|s| {
            s.spacing.item_spacing = egui::vec2(8.0, 6.0);
            s.spacing.button_padding = egui::vec2(10.0, 4.0);
            for (style, font) in s.text_styles.iter_mut() {
                if *style == egui::TextStyle::Body
                    || *style == egui::TextStyle::Button
                    || *style == egui::TextStyle::Monospace
                {
                    font.size = 14.5;
                }
            }
        });

        let logo = ctx.load_texture(
            "logo",
            egui::ColorImage::from_rgba_unmultiplied([64, 64], &icon::render(64)),
            egui::TextureOptions::LINEAR,
        );
        let settings = Settings::load();
        let auto = Arc::new(AtomicBool::new(settings.auto_approve));
        let mut app = Self {
            settings,
            history: Vec::new(),
            entries: Vec::new(),
            input: String::new(),
            rx: None,
            stop: Arc::new(AtomicBool::new(false)),
            auto_approve: auto,
            pending: None,
            show_settings: false,
            logo,
            input_id: egui::Id::unique("braise_input"),
            focus_input: true,
            models: Vec::new(),
            conn_status: None,
            conn_rx: None,
            engine: Engine::new(),
            local_models: engine::local_models(),
            tab: Tab::Code,
            other: Conv {
                history: Vec::new(),
                entries: vec![Entry::Info(
                    "Onglet Chat : discussion libre avec le modèle, sans accès à tes fichiers.".into(),
                )],
                input: String::new(),
                state: ConvState::default(),
            },
            voice: None,
            voice_on: false,
            voice_inst: voice::Installer::new(),
            speech: voice::SpeechBuffer::default(),
            voice_turn: false,
            voice_level: 0.0,
            last_heard: String::new(),
            cur: ConvState::default(),
            conv_list: store::list(),
            show_sidebar: true,
            renaming: None,
            confirm_delete: None,
            attachments: Vec::new(),
            turn: 0,
            queued_voice: None,
            update_rx: None,
            update_avail: None,
            update_manual: false,
            update_job: None,
            install_msg: None,
            desktop_link: true,
            plan_mode: false,
            file_index: (String::new(), None, Vec::new()),
            autonomous: false,
            queue: Vec::new(),
            auto_execute_plan: false,
            last_engine_restart: None,
            awake: false,
            from_queue: false,
            questions: None,
        };
        update::cleanup_old();
        rag::configure(&app.settings.rag_model, app.settings.rag_gpu);
        if app.settings.update_check {
            app.check_updates(false);
        }
        if app.settings.integrated {
            let model = PathBuf::from(&app.settings.model_path);
            if engine::server_exe().is_some() && model.is_file() {
                app.entries.push(Entry::Info(format!(
                    "Bienvenue dans Braise. Chargement de {} sur ta carte graphique…\nTape /help pour l'aide.",
                    model.file_name().unwrap_or_default().to_string_lossy()
                )));
                if app.settings.autostart {
                    app.start_engine(ctx);
                }
            } else {
                app.entries.push(Entry::Info(
                    "Bienvenue dans Braise ! Première utilisation : la fenêtre « Moteur local » va installer \
                     llama.cpp et le modèle. Tout reste sur ton PC."
                        .into(),
                ));
                app.show_settings = true;
                app.engine.fetch_remote_files(&app.settings.hf_repo, ctx);
            }
        } else {
            app.entries.push(Entry::Info(format!(
                "Bienvenue dans Braise. Serveur externe : {}.\nTape /help pour l'aide.",
                app.settings.base_url
            )));
            app.test_connection();
        }
        app
    }

    /// Surveillance pendant le travail : relance le moteur s'il s'est arrêté, empêche la veille.
    fn watchdog(&mut self, ctx: &egui::Context) {
        let working = self.running() || !self.queue.is_empty();
        if self.settings.integrated {
            let alive = self.engine.check_alive();
            let model_ok = PathBuf::from(&self.settings.model_path).is_file();
            let down = !alive || matches!(self.engine.state(), EngineState::Error(_) | EngineState::Idle);
            let recent = self
                .last_engine_restart
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(45));
            if working && down && model_ok && !self.engine.is_busy() && !recent {
                self.last_engine_restart = Some(std::time::Instant::now());
                self.entries.push(Entry::Info(
                    "Le moteur s'est arrêté pendant le travail : relance automatique (la tâche reprendra seule)…".into(),
                ));
                self.start_engine(ctx);
            }
        }
        if working != self.awake {
            keep_awake(working);
            self.awake = working;
        }
    }

    fn rag_busy_or_update(&self) -> bool {
        rag::status().busy || self.update_job.is_some() || self.update_rx.is_some()
    }

    fn check_updates(&mut self, manual: bool) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(update::check());
        });
        self.update_rx = Some(rx);
        self.update_manual = manual;
        if manual {
            self.install_msg = Some(Ok("Vérification…".into()));
        }
    }

    fn start_update(&mut self, ctx: &egui::Context) {
        let Some(rel) = self.update_avail.clone() else { return };
        let job = Arc::new(std::sync::Mutex::new((0u64, 0u64, None)));
        self.update_job = Some(job.clone());
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            let res = update::install(&rel, &cancel, &mut |d, t| {
                let mut j = job.lock().unwrap();
                j.0 = d;
                j.1 = t;
                ctx.request_repaint();
            });
            job.lock().unwrap().2 = Some(res);
            ctx.request_repaint();
        });
    }

    /// Ajoute des fichiers (glissés, choisis ou collés) aux pièces jointes.
    fn add_attachments(&mut self, paths: Vec<PathBuf>) {
        for p in paths {
            match attachment_from_path(&p) {
                Ok(a) => self.attachments.push(a),
                Err(e) => self.entries.push(Entry::Error(e)),
            }
        }
        self.focus_input = true;
    }

    fn undo(&mut self, turn: u64) {
        match tools::undo_turn(turn) {
            Ok(files) => {
                for e in self.entries.iter_mut() {
                    if let Entry::Changes { turn: t, undone, .. } = e {
                        if *t == turn {
                            *undone = true;
                        }
                    }
                }
                self.entries.push(Entry::Info(format!(
                    "Modifications annulées : {} fichier(s) remis dans leur état d'avant.",
                    files.len()
                )));
                self.history.push(ChatMessage::User(format!(
                    "[Note : l'utilisateur a annulé les modifications de fichiers de ta réponse précédente \
                     ({}). Ces fichiers sont revenus à leur état d'avant.]",
                    files.join(", ")
                )));
                self.history.push(ChatMessage::Assistant {
                    content: "D'accord, je prends note que ces modifications ont été annulées.".into(),
                    tool_calls: vec![],
                });
            }
            Err(e) => self.entries.push(Entry::Error(e)),
        }
        self.save_current();
    }

    /// Fichier de vision à charger avec le modèle (si la vision est activée).
    fn mmproj(&self) -> Option<PathBuf> {
        if !self.settings.vision {
            return None;
        }
        let p = PathBuf::from(&self.settings.mmproj_path);
        if p.is_file() {
            return Some(p);
        }
        engine::find_mmproj(&PathBuf::from(&self.settings.model_path))
    }

    /// Décodage spéculatif choisi (auto = brouillon s'il est présent, sinon ngram).
    fn spec(&self) -> engine::Spec {
        let draft = engine::find_draft(&PathBuf::from(&self.settings.model_path));
        match self.settings.spec_mode.as_str() {
            "off" => engine::Spec::Off,
            "ngram" => engine::Spec::Ngram,
            "draft" => draft.map(engine::Spec::Draft).unwrap_or(engine::Spec::Off),
            _ => draft.map(engine::Spec::Draft).unwrap_or(engine::Spec::Ngram),
        }
    }

    fn start_engine(&mut self, ctx: &egui::Context) {
        self.engine.clear_error();
        let mmproj = self.mmproj();
        let spec = self.spec();
        self.engine.start(
            &PathBuf::from(&self.settings.model_path),
            mmproj.as_deref(),
            self.settings.ctx_size,
            self.settings.gpu_layers,
            self.settings.kv_quant,
            spec,
            ctx,
        );
    }

    fn running(&self) -> bool {
        self.rx.is_some()
    }

    fn cwd(&self) -> PathBuf {
        PathBuf::from(self.settings.working_dir.trim())
    }

    fn client(&self) -> Client {
        // Température plus basse pour le code : moins d'inventions
        let temp = if self.tab == Tab::Code { self.settings.code_temperature } else { self.settings.temperature };
        if self.settings.integrated {
            Client::new(&self.engine.base_url().unwrap_or_default(), engine::MODEL_ALIAS, "", temp)
        } else {
            Client::new(&self.settings.base_url, &self.settings.model, &self.settings.api_key, temp)
        }
    }

    /// Liste des fichiers du projet (rafraîchie toutes les 30 s ou au changement de dossier).
    fn project_files(&mut self) -> &[String] {
        let dir = self.settings.working_dir.trim().to_string();
        let stale = self.file_index.0 != dir
            || self.file_index.1.is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(30));
        if stale {
            let cwd = self.cwd();
            let files = if cwd.is_dir() { tools::list_project_files(&cwd, 5_000) } else { Vec::new() };
            self.file_index = (dir, Some(std::time::Instant::now()), files);
        }
        &self.file_index.2
    }

    /// Mention en cours de saisie à la fin du texte (« @src/ma »), sans le @.
    fn current_mention(&self) -> Option<String> {
        if self.input.ends_with(char::is_whitespace) {
            return None;
        }
        let last = self.input.rsplit(char::is_whitespace).next()?;
        last.strip_prefix('@').map(String::from)
    }

    /// Les mentions @chemin qui désignent un fichier du projet deviennent des pièces jointes.
    fn attach_mentions(&mut self) {
        let cwd = self.cwd();
        let paths: Vec<PathBuf> = self
            .input
            .split_whitespace()
            .filter_map(|w| w.strip_prefix('@'))
            .map(|p| p.trim_end_matches([',', '.', ';', ':', ')', '!', '?']))
            .filter(|p| !p.is_empty())
            .map(|p| cwd.join(p))
            .filter(|p| p.is_file())
            .collect();
        for p in paths {
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if self.attachments.iter().any(|a| a.name == name) {
                continue;
            }
            match attachment_from_path(&p) {
                Ok(mut a) => {
                    // nom relatif, plus parlant pour le modèle
                    a.name = p.strip_prefix(&cwd).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                    self.attachments.push(a);
                }
                Err(e) => self.entries.push(Entry::Error(e)),
            }
        }
    }

    /// Commande de formatage du projet (détection automatique).
    fn format_cmd(&self) -> Option<String> {
        if !self.settings.format_enabled {
            return None;
        }
        tools::detect_format_cmd(&self.cwd())
    }

    /// Instructions de l'onglet Codage, avec la carte du dépôt si elle est activée.
    fn code_system_prompt(&self, cwd: &std::path::Path, web: bool) -> String {
        let mut s = agent::system_prompt(cwd, web);
        if self.settings.repo_map {
            let map = tools::repo_map(cwd, 6_000);
            if !map.trim().is_empty() {
                s.push_str(
                    "\n\n# Repository map (auto-generated: code files and their declarations)\n\
                     Use it to know where to look; always read a file before editing it.\n",
                );
                s.push_str(&map);
            }
        }
        s
    }

    /// Commande de vérification du projet (réglage du dossier, sinon détection automatique).
    fn verify_cmd(&self) -> Option<String> {
        if !self.settings.verify_enabled {
            return None;
        }
        let dir = self.settings.working_dir.trim().to_string();
        self.settings
            .verify_cmds
            .get(&dir)
            .filter(|c| !c.trim().is_empty())
            .cloned()
            .or_else(|| tools::detect_verify_cmd(&self.cwd()))
    }

    /// Lance l'exécution du plan validé : une sous-session au contexte neuf par étape.
    fn execute_plan(&mut self, ctx: &egui::Context) {
        if self.running() {
            return;
        }
        let Some(plan) = self.cur.plan.clone().filter(|p| !p.steps.is_empty()) else { return };
        if self.settings.integrated && self.engine.base_url().is_none() {
            self.entries.push(Entry::Error("Le moteur local n'est pas démarré.".into()));
            return;
        }
        let cwd = self.cwd();
        if !cwd.is_dir() {
            self.entries.push(Entry::Error("Le dossier de travail n'existe pas.".into()));
            return;
        }
        let web = self.settings.web_access;
        let sys = self.code_system_prompt(&cwd, web);
        match self.history.first_mut() {
            Some(ChatMessage::System(s)) => *s = sys,
            _ => self.history.insert(0, ChatMessage::System(sys)),
        }
        let todo = plan.steps.iter().filter(|s| s.status != StepStatus::Done).count();
        self.entries.push(Entry::Info(format!(
            "Exécution du plan : {todo} étape(s), chacune dans une session neuve (contexte vide). \
             La vérification automatique tourne après chaque modification{}.",
            match self.verify_cmd() {
                Some(c) => format!(" ({c})"),
                None => " (aucune commande de vérification pour ce projet)".into(),
            }
        )));
        self.stop.store(false, Ordering::Relaxed);
        self.turn = store::now() * 1000 + (self.turn % 1000) + 1;
        let job = AgentJob {
            client: self.client(),
            history: self.history.clone(),
            cwd,
            max_steps: self.settings.max_steps.max(1),
            stop: self.stop.clone(),
            auto_approve: self.auto_approve.clone(),
            tools: true,
            web,
            ctx_tokens: self.settings.ctx_size as u64,
            turn: self.turn,
            rag: self.settings.rag_enabled && rag::installed(&self.settings.rag_model),
            compact_only: false,
            mode: Mode::Execute { goal: plan.goal.clone(), steps: plan.steps.clone() },
            verify: self.verify_cmd(),
            format: self.format_cmd(),
            review: self.settings.review_enabled,
            autonomous: self.autonomous,
            ask_first: false,
        };
        self.rx = Some(agent::spawn(job, ctx.clone()));
    }

    fn model_label(&self) -> String {
        if self.settings.integrated {
            PathBuf::from(&self.settings.model_path)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "aucun modèle".into())
        } else {
            self.settings.model.clone()
        }
    }

    fn new_conversation(&mut self) {
        if self.running() {
            return;
        }
        self.save_current();
        self.history.clear();
        self.entries.clear();
        self.cur = ConvState::default();
        self.entries.push(Entry::Info("Nouvelle conversation.".into()));
        self.focus_input = true;
    }

    // ----------------------------------------------------------------- sauvegarde

    /// Enregistre la conversation affichée (dès qu'elle contient un message).
    fn save_current(&mut self) {
        let Some(first) = self.history.iter().find_map(|m| m.user_text().map(String::from)) else {
            return;
        };
        let now = store::now();
        if self.cur.id.is_none() {
            self.cur.id = Some(store::new_id());
            self.cur.created = now;
        }
        if self.cur.title.is_empty() {
            let first = first.strip_prefix(agent::VOICE_HINT).unwrap_or(&first);
            self.cur.title = store::title_from(first);
        }
        let id = self.cur.id.clone().unwrap();
        let saved = SavedConv {
            id: id.clone(),
            title: self.cur.title.clone(),
            kind: self.tab.kind().into(),
            created: self.cur.created,
            updated: now,
            working_dir: if self.tab == Tab::Code { self.settings.working_dir.clone() } else { String::new() },
            ctx_used: self.cur.ctx_used,
            plan: self.cur.plan.clone(),
            history: self.history.clone(),
            entries: std::mem::take(&mut self.entries),
        };
        let res = store::save(&id, &saved);
        self.entries = saved.entries;
        if let Err(e) = res {
            self.entries.push(Entry::Error(format!("Sauvegarde impossible : {e}")));
        }
        self.conv_list = store::list();
    }

    fn open_conversation(&mut self, id: &str) {
        if self.running() || self.cur.id.as_deref() == Some(id) {
            return;
        }
        let saved: SavedConv = match store::load(id) {
            Ok(s) => s,
            Err(e) => {
                self.entries.push(Entry::Error(e));
                return;
            }
        };
        self.save_current();
        let tab = if saved.kind == "code" { Tab::Code } else { Tab::Chat };
        self.switch_tab(tab);
        if tab == Tab::Code && !saved.working_dir.is_empty() && PathBuf::from(&saved.working_dir).is_dir() {
            self.settings.working_dir = saved.working_dir.clone();
            self.settings.save();
        }
        self.history = saved.history;
        self.entries = saved.entries;
        self.cur = ConvState {
            id: Some(saved.id),
            title: saved.title,
            created: saved.created,
            ctx_used: saved.ctx_used,
            tps: None,
            plan: saved.plan,
            todos: Vec::new(),
        };
        self.focus_input = true;
    }

    fn rename_conversation(&mut self, id: &str, title: &str) {
        let title = title.trim();
        if title.is_empty() {
            return;
        }
        if self.cur.id.as_deref() == Some(id) {
            self.cur.title = title.to_string();
        }
        if let Ok(mut saved) = store::load::<SavedConv>(id) {
            saved.title = title.to_string();
            let _ = store::save(id, &saved);
        }
        self.conv_list = store::list();
    }

    fn delete_conversation(&mut self, id: &str) {
        if let Err(e) = store::delete(id) {
            self.entries.push(Entry::Error(format!("Suppression impossible : {e}")));
        }
        if self.cur.id.as_deref() == Some(id) && !self.running() {
            self.history.clear();
            self.entries.clear();
            self.cur = ConvState::default();
            self.entries.push(Entry::Info("Conversation supprimée.".into()));
        }
        if self.other.state.id.as_deref() == Some(id) {
            self.other.history.clear();
            self.other.entries.clear();
            self.other.state = ConvState::default();
        }
        self.conv_list = store::list();
    }

    // ----------------------------------------------------------------- voix

    fn start_voice(&mut self, ctx: &egui::Context) {
        let s = &self.settings;
        let miss = voice::missing(&s.stt_model, &s.tts_voice);
        if !miss.is_empty() {
            self.entries.push(Entry::Info(format!(
                "Le mode vocal a besoin de : {}. Installe-les dans « Moteur & réglages » → Mode vocal (≈ 300 Mo, une seule fois).",
                miss.join(", ")
            )));
            self.show_settings = true;
            return;
        }
        if self.voice.is_none() {
            match VoiceRuntime::start(
                &s.stt_model,
                &s.tts_voice,
                &s.voice_lang,
                s.tts_speed,
                s.voice_ptt,
                s.voice_barge_in,
                ctx,
            ) {
                Ok(rt) => self.voice = Some(rt),
                Err(e) => {
                    self.entries.push(Entry::Error(format!("Mode vocal : {e}")));
                    return;
                }
            }
        } else if let Some(rt) = &self.voice {
            rt.listen();
        }
        self.voice_on = true;
        self.voice_turn = false;
        self.last_heard.clear();
    }

    fn stop_voice(&mut self) {
        if let Some(rt) = &self.voice {
            rt.pause();
        }
        self.voice_on = false;
        self.voice_turn = false;
        self.speech = voice::SpeechBuffer::default();
    }

    /// Coupe la parole de Braise et reprend l'écoute.
    fn interrupt_voice(&mut self) {
        if self.running() {
            self.stop_agent();
        }
        self.voice_turn = false;
        self.speech = voice::SpeechBuffer::default();
        if let Some(rt) = &self.voice {
            rt.stop_speaking();
            rt.listen();
        }
    }

    fn voice_tick(&mut self, ctx: &egui::Context) {
        let events: Vec<VoiceEvent> = match &self.voice {
            Some(rt) => rt.events.try_iter().collect(),
            None => return,
        };
        for ev in events {
            match ev {
                VoiceEvent::BargeIn => {
                    // L'utilisateur parle par-dessus Braise : on coupe tout de suite
                    if let Some(rt) = &self.voice {
                        rt.stop_speaking();
                    }
                    self.speech = voice::SpeechBuffer::default();
                    self.voice_turn = false;
                    if self.running() && self.pending.is_none() {
                        self.stop_agent();
                    }
                }
                VoiceEvent::Heard(text) if self.voice_on && self.running() && self.pending.is_none() => {
                    // réponse coupée par la parole : on enverra dès que l'agent est arrêté
                    self.stop_agent();
                    self.queued_voice = Some(text);
                }
                VoiceEvent::Heard(text) => {
                    if !self.voice_on || self.running() || self.pending.is_some() {
                        if let Some(rt) = &self.voice {
                            if self.voice_on {
                                rt.listen();
                            }
                        }
                        continue;
                    }
                    self.last_heard = text.clone();
                    self.input = text;
                    self.speech = voice::SpeechBuffer::default();
                    self.send(ctx, true);
                    if self.running() {
                        self.voice_turn = true;
                    } else if let Some(rt) = &self.voice {
                        rt.listen();
                    }
                }
                VoiceEvent::Error(e) => self.entries.push(Entry::Error(format!("Voix : {e}"))),
            }
        }
        // Phrase dite pendant une réponse : l'envoyer une fois l'agent arrêté
        if !self.running() {
            if let Some(text) = self.queued_voice.take() {
                if self.voice_on {
                    self.last_heard = text.clone();
                    self.input = text;
                    self.speech = voice::SpeechBuffer::default();
                    self.send(ctx, true);
                    self.voice_turn = self.running();
                }
            }
        }
        // Fin de la réponse parlée → on réécoute
        if self.voice_on && !self.running() && !self.voice_turn {
            if let Some(rt) = &self.voice {
                if matches!(rt.phase(), Phase::Thinking | Phase::Speaking) && rt.is_silent() {
                    rt.listen();
                }
            }
        }
    }

    fn switch_tab(&mut self, t: Tab) {
        if t == self.tab || self.running() {
            return;
        }
        std::mem::swap(&mut self.history, &mut self.other.history);
        std::mem::swap(&mut self.entries, &mut self.other.entries);
        std::mem::swap(&mut self.input, &mut self.other.input);
        std::mem::swap(&mut self.cur, &mut self.other.state);
        self.tab = t;
        self.focus_input = true;
    }

    fn test_connection(&mut self) {
        let client = self.client();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(client.list_models());
        });
        self.conn_rx = Some(rx);
        self.conn_status = Some(Ok("Test de connexion…".into()));
    }

    fn send(&mut self, ctx: &egui::Context, voice: bool) {
        if !self.running() && !self.input.trim().starts_with('/') {
            self.attach_mentions();
        }
        let mut text = self.input.trim().to_string();
        if (text.is_empty() && self.attachments.is_empty()) || self.running() {
            return;
        }
        let has_images = self.attachments.iter().any(|a| matches!(a.kind, AttKind::Image(_)));
        if has_images && self.settings.integrated && self.mmproj().is_none() {
            self.entries.push(Entry::Error(
                "Pour envoyer des images, active la vision : Moteur & réglages → 2. Modèle → Vision.".into(),
            ));
            return;
        }
        if text.is_empty() {
            text = "Regarde les pièces jointes.".into();
        }
        self.input.clear();
        let mut display: Option<String> = None;
        match text.as_str() {
            "/clear" => return self.new_conversation(),
            "/help" => return self.entries.push(Entry::Info(HELP.into())),
            "/compact" => return self.compact_conversation(ctx),
            "/init" => {
                if self.tab != Tab::Code {
                    self.entries.push(Entry::Error("/init s'utilise dans l'onglet Codage.".into()));
                    return;
                }
                display = Some("/init : création du résumé du projet (BRAISE.md)".into());
                text = INIT_PROMPT.into();
            }
            _ => {}
        }
        if self.settings.integrated && self.engine.base_url().is_none() {
            let msg = match self.engine.state() {
                EngineState::Starting => "Le modèle est encore en train de charger, patiente quelques secondes.",
                _ => "Le moteur local n'est pas démarré. Ouvre « Moteur local » pour le lancer.",
            };
            self.entries.push(Entry::Error(msg.into()));
            self.input = text;
            return;
        }
        let coding = self.tab == Tab::Code;
        let mut cwd = self.cwd();
        if coding && !cwd.is_dir() {
            self.entries.push(Entry::Error(format!(
                "Le dossier de travail « {} » n'existe pas. Change-le dans les réglages.",
                cwd.display()
            )));
            return;
        }
        if !coding {
            cwd = std::env::temp_dir();
        }
        self.settings.save();
        // Prompt système recalculé à chaque envoi (date, accès web à jour)
        let web = self.settings.web_access;
        let sys = if coding { self.code_system_prompt(&cwd, web) } else { agent::chat_system_prompt(web) };
        match self.history.first_mut() {
            Some(ChatMessage::System(s)) => {
                // garder le résumé d'une éventuelle compaction
                let summary = s.find(agent::SUMMARY_MARKER).map(|i| s[i..].to_string()).unwrap_or_default();
                *s = format!("{sys}{summary}");
            }
            _ => self.history.insert(0, ChatMessage::System(sys)),
        }
        let mut for_model = if voice { format!("{}{text}", agent::VOICE_HINT) } else { text.clone() };
        // Pièces jointes : textes intégrés au message, images envoyées au modèle (vision)
        let mut images = Vec::new();
        let mut shown = display.unwrap_or_else(|| text.clone());
        for a in std::mem::take(&mut self.attachments) {
            match a.kind {
                AttKind::Text(content) => {
                    for_model.push_str(&format!("\n\n<fichier nom=\"{}\">\n{content}\n</fichier>", a.name));
                    shown.push_str(&format!("\n📎 {}", a.name));
                }
                AttKind::Image(url) => {
                    images.push(url);
                    shown.push_str(&format!("\n🖼 {}", a.name));
                }
            }
        }
        self.history.push(if images.is_empty() {
            ChatMessage::User(for_model)
        } else {
            ChatMessage::UserMedia { text: for_model, images }
        });
        self.entries.push(Entry::User(shown));
        self.save_current();
        self.stop.store(false, Ordering::Relaxed);
        self.turn = store::now() * 1000 + (self.turn % 1000) + 1; // identifiant unique du tour
        let rag = coding && self.settings.rag_enabled && rag::installed(&self.settings.rag_model);
        // Mode Plan : on garde l'objectif d'un plan pas encore commencé, sinon on en démarre un nouveau
        let planning = coding && self.plan_mode;
        self.auto_execute_plan = planning && self.autonomous;
        if planning {
            let keep = self
                .cur
                .plan
                .as_ref()
                .is_some_and(|p| !p.goal.is_empty() && p.steps.iter().all(|s| s.status == StepStatus::Todo));
            if !keep {
                self.cur.plan = Some(PlanState { goal: text.clone(), steps: Vec::new() });
            }
        }
        let job = AgentJob {
            client: self.client(),
            history: self.history.clone(),
            cwd,
            max_steps: self.settings.max_steps.max(1),
            stop: self.stop.clone(),
            auto_approve: self.auto_approve.clone(),
            tools: coding,
            web,
            ctx_tokens: self.settings.ctx_size as u64,
            turn: self.turn,
            rag,
            compact_only: false,
            mode: if planning { Mode::Plan } else { Mode::Normal },
            verify: if coding { self.verify_cmd() } else { None },
            format: if coding { self.format_cmd() } else { None },
            review: coding && !planning && self.settings.review_enabled,
            autonomous: coding && !planning && self.autonomous,
            ask_first: coding && self.autonomous && !self.from_queue,
        };
        self.rx = Some(agent::spawn(job, ctx.clone()));
    }

    /// /compact : le modèle résume toute la conversation, qui est remplacée par ce résumé.
    fn compact_conversation(&mut self, ctx: &egui::Context) {
        if self.running() {
            return;
        }
        if self.history.iter().filter(|m| m.user_text().is_some()).count() == 0 {
            self.entries.push(Entry::Info("Rien à résumer pour l'instant.".into()));
            return;
        }
        if self.settings.integrated && self.engine.base_url().is_none() {
            self.entries.push(Entry::Error("Le moteur local n'est pas démarré.".into()));
            return;
        }
        self.entries.push(Entry::Info("Résumé de la conversation en cours…".into()));
        self.stop.store(false, Ordering::Relaxed);
        self.turn = store::now() * 1000 + (self.turn % 1000) + 1;
        let job = AgentJob {
            client: self.client(),
            history: self.history.clone(),
            cwd: self.cwd(),
            max_steps: 1,
            stop: self.stop.clone(),
            auto_approve: self.auto_approve.clone(),
            tools: false,
            web: false,
            ctx_tokens: self.settings.ctx_size as u64,
            turn: self.turn,
            rag: false,
            compact_only: true,
            mode: Mode::Normal,
            verify: None,
            format: None,
            review: false,
            autonomous: false,
            ask_first: false,
        };
        self.rx = Some(agent::spawn(job, ctx.clone()));
    }

    fn stop_agent(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(p) = self.pending.take() {
            let _ = p.reply.send(Decision::Deny);
        }
        if let Some((_, _, reply)) = self.questions.take() {
            let _ = reply.send(Vec::new());
        }
    }

    /// Carte des questions de cadrage : on répond une fois, puis Braise travaille en continu.
    /// Renvoie true si la carte est affichée (elle remplace alors la zone de saisie).
    fn questions_card(&mut self, ui: &mut egui::Ui) -> bool {
        let Some((questions, answers, _)) = self.questions.as_mut() else { return false };
        let mut submit = None;
        egui::Frame::new()
            .fill(Color32::from_rgb(26, 32, 40))
            .stroke(Stroke::new(1.0, Color32::from_rgb(90, 150, 220)))
            .corner_radius(8.0)
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("❓ Avant de se lancer, Braise a besoin de quelques précisions")
                        .strong()
                        .color(Color32::from_rgb(140, 190, 255)),
                );
                ui.label(
                    RichText::new(
                        "Réponds une fois : ensuite il travaillera en continu jusqu'à la fin, sans plus rien demander. \
                         Laisse vide pour accepter sa proposition.",
                    )
                    .color(WEAK)
                    .small(),
                );
                ui.add_space(4.0);
                ScrollArea::vertical().id_salt("questions").max_height(300.0).show(ui, |ui| {
                    for (k, q) in questions.iter().enumerate() {
                        ui.label(RichText::new(format!("{}. {}", k + 1, q.question)).strong());
                        ui.add(
                            TextEdit::singleline(&mut answers[k])
                                .hint_text(format!("par défaut : {}", q.default))
                                .desired_width(f32::INFINITY),
                        );
                        ui.add_space(4.0);
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .button(RichText::new("▶ Répondre et lancer le travail").strong())
                        .clicked()
                    {
                        submit = Some(answers.clone());
                    }
                    if ui.button("Laisse-le décider").on_hover_text("Toutes ses propositions par défaut").clicked() {
                        submit = Some(Vec::new());
                    }
                });
            });
        if let Some(a) = submit {
            if let Some((qs, _, reply)) = self.questions.take() {
                // garder une trace lisible dans la conversation
                let mut recap = String::from("Cadrage :\n");
                for (k, q) in qs.iter().enumerate() {
                    let ans = a.get(k).map(|s| s.trim()).filter(|s| !s.is_empty()).unwrap_or(&q.default);
                    recap.push_str(&format!("• {} → {ans}\n", q.question));
                }
                self.entries.push(Entry::Info(recap.trim_end().to_string()));
                let _ = reply.send(a);
            }
        }
        true
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(p) = self.engine.take_downloaded() {
            let is_vision = p
                .file_name()
                .is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("mmproj"));
            let is_draft = p
                .file_name()
                .is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("dspark"));
            if is_draft {
                // rangé à côté du modèle principal pour être trouvé automatiquement
                let model = PathBuf::from(&self.settings.model_path);
                if let (Some(dir), Some(name)) = (model.parent(), p.file_name()) {
                    let dest = dir.join(name);
                    if dest != p && std::fs::rename(&p, &dest).is_err() {
                        let _ = std::fs::copy(&p, &dest);
                    }
                }
                self.entries.push(Entry::Info("Brouillon installé : génération accélérée. Redémarrage du moteur…".into()));
            } else if is_vision {
                self.settings.mmproj_path = p.display().to_string();
                self.settings.vision = true;
                self.entries.push(Entry::Info("Vision installée. Redémarrage du moteur…".into()));
            } else {
                self.settings.model_path = p.display().to_string();
                self.local_models = engine::local_models();
                self.entries.push(Entry::Info("Modèle téléchargé. Démarrage du moteur…".into()));
            }
            self.settings.save();
            self.engine.stop();
            self.start_engine(ctx);
        }
        // Résultat de la vérification des mises à jour
        if let Some(rx) = &self.update_rx {
            if let Ok(res) = rx.try_recv() {
                match res {
                    Ok(Some(rel)) => self.update_avail = Some(rel),
                    Ok(None) => {
                        if self.update_manual {
                            self.install_msg = Some(Ok(format!("Braise est à jour (v{}).", update::VERSION)));
                        }
                    }
                    Err(e) => {
                        if self.update_manual {
                            self.install_msg = Some(Err(e));
                        }
                    }
                }
                self.update_rx = None;
            }
        }
        if let Some(rx) = &self.conn_rx {
            if let Ok(res) = rx.try_recv() {
                self.conn_status = Some(match res {
                    Ok(m) => {
                        let s = if m.is_empty() {
                            "Connecté.".to_string()
                        } else {
                            format!("Connecté · {} modèle(s) disponible(s)", m.len())
                        };
                        self.models = m;
                        Ok(s)
                    }
                    Err(e) => Err(e),
                });
                self.conn_rx = None;
            }
        }

        let mut finished = false;
        if let Some(rx) = &self.rx {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    AgentEvent::AssistantStart => self.entries.push(Entry::Assistant {
                        text: String::new(),
                        reasoning: String::new(),
                    }),
                    AgentEvent::TextDelta(t) => {
                        if self.voice_turn {
                            if let Some(rt) = &self.voice {
                                for s in self.speech.feed(&t) {
                                    rt.say(&s);
                                }
                            }
                        }
                        if let Some(Entry::Assistant { text, .. }) = self.entries.last_mut() {
                            text.push_str(&t);
                        }
                    }
                    AgentEvent::ReasoningDelta(t) => {
                        if let Some(Entry::Assistant { reasoning, .. }) = self.entries.last_mut() {
                            reasoning.push_str(&t);
                        }
                    }
                    AgentEvent::ToolStart { id, name, args } => self.entries.push(Entry::Tool {
                        id,
                        name,
                        args,
                        output: None,
                        is_error: false,
                    }),
                    AgentEvent::ToolResult { id: rid, output: out, is_error: err } => {
                        for e in self.entries.iter_mut().rev() {
                            if let Entry::Tool { id, output, is_error, .. } = e {
                                if *id == rid {
                                    *output = Some(out);
                                    *is_error = err;
                                    break;
                                }
                            }
                        }
                    }
                    AgentEvent::Permission { name, args, reply } => {
                        self.pending = Some(Pending { name, args, reply })
                    }
                    AgentEvent::Error(e) => {
                        if self.voice_turn {
                            if let Some(rt) = &self.voice {
                                rt.say("Désolé, une erreur est survenue. Regarde l'écran.");
                            }
                        }
                        self.entries.push(Entry::Error(e));
                    }
                    AgentEvent::Usage { context_tokens, tokens_per_sec } => {
                        self.cur.ctx_used = Some(context_tokens);
                        if tokens_per_sec.is_some() {
                            self.cur.tps = tokens_per_sec;
                        }
                    }
                    AgentEvent::Compacted(msg) => {
                        self.cur.ctx_used = None;
                        self.entries.push(Entry::Info(msg));
                    }
                    AgentEvent::Notice(msg) => self.entries.push(Entry::Info(msg)),
                    AgentEvent::Questions { questions, reply } => {
                        let n = questions.len();
                        self.questions = Some((questions, vec![String::new(); n], reply));
                    }
                    AgentEvent::Todos(items) => self.cur.todos = items,
                    AgentEvent::PlanReady(steps) => match &mut self.cur.plan {
                        Some(p) => p.steps = steps,
                        None => self.cur.plan = Some(PlanState { goal: String::new(), steps }),
                    },
                    AgentEvent::StepStart { index, total, title } => {
                        self.cur.todos.clear(); // chaque étape a sa propre liste
                        self.cur.ctx_used = None;
                        if let Some(s) = self.cur.plan.as_mut().and_then(|p| p.steps.get_mut(index)) {
                            s.status = StepStatus::Doing;
                        }
                        self.entries.push(Entry::Info(format!(
                            "▶ Étape {}/{} : {title}   (nouvelle session, contexte vide)",
                            index + 1,
                            total
                        )));
                    }
                    AgentEvent::StepDone { index, status, summary } => {
                        if let Some(s) = self.cur.plan.as_mut().and_then(|p| p.steps.get_mut(index)) {
                            s.status = status;
                            s.summary = summary.clone();
                        }
                        let line = format!("Étape {} : {}", index + 1, if summary.is_empty() { "terminée".into() } else { summary });
                        self.entries.push(if status == StepStatus::Failed {
                            Entry::Error(format!("{line}\n(étape non terminée)"))
                        } else {
                            Entry::Info(line)
                        });
                    }
                    AgentEvent::Finished { history } => {
                        self.history = history;
                        finished = true;
                    }
                }
            }
        }
        if finished {
            if self.voice_turn {
                if let Some(rt) = &self.voice {
                    for s in self.speech.flush() {
                        rt.say(&s);
                    }
                    rt.set_phase(Phase::Speaking);
                }
                self.voice_turn = false;
            }
            self.rx = None;
            self.pending = None;
            self.questions = None;
            self.focus_input = true;
            if self.stop.load(Ordering::Relaxed) {
                self.entries.push(Entry::Info("Arrêté.".into()));
            }
            let files = tools::changed_files(self.turn);
            if !files.is_empty() {
                self.entries.push(Entry::Changes { turn: self.turn, files, undone: false });
            }
            self.save_current();
            let stopped = self.stop.load(Ordering::Relaxed);
            // Mode autonome + Plan : on enchaîne directement sur l'exécution du plan
            if std::mem::take(&mut self.auto_execute_plan) && !stopped {
                let ready = self
                    .cur
                    .plan
                    .as_ref()
                    .is_some_and(|p| !p.steps.is_empty() && p.steps.iter().all(|s| s.status == StepStatus::Todo));
                if ready {
                    self.entries.push(Entry::Info("Mode autonome : exécution du plan sans attendre de validation.".into()));
                    self.execute_plan(ctx);
                }
            }
            // Messages tapés pendant le travail : envoyés l'un après l'autre
            if !self.running() && !stopped && !self.queue.is_empty() {
                let next = self.queue.remove(0);
                self.input = next;
                self.from_queue = true;
                self.send(ctx, false);
                self.from_queue = false;
            }
        }
        // Garder la case à cocher synchronisée (« Toujours autoriser » la change)
        self.settings.auto_approve = self.auto_approve.load(Ordering::Relaxed);
    }

    // ----------------------------------------------------------------- UI

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui
                .add(egui::Button::new(RichText::new("💬").size(16.0)).frame(false))
                .on_hover_text("Afficher / masquer les conversations")
                .clicked()
            {
                self.show_sidebar = !self.show_sidebar;
            }
            ui.add(egui::Image::new((self.logo.id(), egui::vec2(24.0, 24.0))));
            ui.label(RichText::new("Braise").strong().size(19.0).color(ACCENT));
            ui.separator();
            let running = self.running();
            for (t, name) in [(Tab::Chat, "  Chat  "), (Tab::Code, "  Codage  ")] {
                let selected = self.tab == t;
                let text = RichText::new(name).strong().color(if selected { Color32::WHITE } else { WEAK });
                let btn = egui::Button::new(text)
                    .fill(if selected { Color32::from_rgb(120, 58, 18) } else { Color32::TRANSPARENT })
                    .corner_radius(6.0);
                let r = ui.add_enabled(selected || !running, btn);
                if r.clicked() {
                    self.switch_tab(t);
                }
                if running && !selected {
                    r.on_disabled_hover_text("Attends la fin de la réponse");
                }
            }
            ui.separator();
            if self.tab == Tab::Code {
                let dir = self.settings.working_dir.clone();
                ui.label(RichText::new("Dossier").color(WEAK));
                let n = dir.chars().count();
                let short = if n > 26 {
                    format!("…{}", dir.chars().skip(n - 25).collect::<String>())
                } else {
                    dir.clone()
                };
                ui.label(RichText::new(short).monospace()).on_hover_text(&dir);
                if ui
                    .add_enabled(!running, egui::Button::new("Changer…").small())
                    .clicked()
                {
                    if let Some(p) = rfd::FileDialog::new().set_directory(&dir).pick_folder() {
                        self.settings.working_dir = p.display().to_string();
                        self.settings.save();
                        self.new_conversation();
                    }
                }
            } else {
                ui.label(RichText::new("Discussion libre, sans accès aux fichiers").color(WEAK));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Moteur & réglages").clicked() {
                    self.show_settings = !self.show_settings;
                }
                // « Nouvelle conversation » est dans la barre latérale ; ici seulement si elle est masquée
                if !self.show_sidebar
                    && ui
                        .add_enabled(!self.running(), egui::Button::new("+ Nouvelle"))
                        .on_hover_text("Nouvelle conversation")
                        .clicked()
                {
                    self.new_conversation();
                }
                let (dot, tip) = if self.settings.integrated {
                    match self.engine.state() {
                        EngineState::Running { .. } => (OK, "Moteur local prêt".to_string()),
                        EngineState::Starting => (RUN, "Chargement du modèle…".to_string()),
                        EngineState::Busy { what, .. } => (RUN, what),
                        EngineState::Error(e) => (ERR, e),
                        EngineState::Idle => (WEAK, "Moteur arrêté".to_string()),
                    }
                } else {
                    match &self.conn_status {
                        Some(Ok(s)) => (OK, s.clone()),
                        Some(Err(e)) => (ERR, e.clone()),
                        None => (WEAK, String::new()),
                    }
                };
                if matches!(self.engine.state(), EngineState::Starting) && self.settings.integrated {
                    ui.spinner();
                }
                ui.label(RichText::new(self.model_label()).color(WEAK)).on_hover_text(&tip);
                ui.label(RichText::new("●").color(dot)).on_hover_text(&tip);
            });
        });
    }

    /// Jauge « mémoire » : place occupée dans le contexte du modèle + vitesse.
    fn context_gauge(&self, ui: &mut egui::Ui) {
        let limit = self.settings.ctx_size.max(1) as u64;
        let (used, exact) = match self.cur.ctx_used {
            Some(u) => (u, true),
            None => (llm::estimate_tokens(&self.history), false),
        };
        let f = (used as f32 / limit as f32).clamp(0.0, 1.0);
        let color = if f < 0.6 { OK } else if f < 0.8 { RUN } else { ERR };
        let k = |n: u64| if n >= 1000 { format!("{:.1}k", n as f64 / 1000.0) } else { n.to_string() };
        if let Some(tps) = self.cur.tps {
            ui.label(RichText::new(format!("{tps:.0} tok/s")).color(WEAK).small())
                .on_hover_text("Vitesse de génération de la dernière réponse");
            ui.label(RichText::new("·").color(WEAK).small());
        }
        let text = format!("{}{} / {}", if exact { "" } else { "≈" }, k(used), k(limit));
        ui.label(RichText::new(text).color(WEAK).small());
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(70.0, 6.0), egui::Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 3.0, Color32::from_rgb(45, 47, 56));
        let mut fill = rect;
        fill.set_width(rect.width() * f);
        p.rect_filled(fill, 3.0, color);
        resp.on_hover_text(format!(
            "Mémoire du modèle utilisée par cette conversation : {:.0} %.\n\
             Vers 70 %, Braise raccourcit les anciennes sorties d'outils, puis résume le début de la conversation.",
            f * 100.0
        ));
        ui.label(RichText::new("Mémoire").color(WEAK).small());
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let running = self.running();
        let mut action: Option<SideAction> = None;
        ui.add_space(8.0);
        let w = ui.available_width();
        if ui
            .add_enabled(
                !running,
                egui::Button::new(RichText::new("+  Nouvelle conversation").strong())
                    .min_size(egui::vec2(w, 34.0))
                    .fill(Color32::from_rgb(120, 58, 18)),
            )
            .clicked()
        {
            action = Some(SideAction::New);
        }
        ui.add_space(8.0);
        let kind = self.tab.kind();
        ui.label(
            RichText::new(if self.tab == Tab::Code { "Conversations · Codage" } else { "Conversations · Chat" })
                .color(WEAK)
                .small(),
        );
        ui.add_space(2.0);
        let items: Vec<store::Meta> = self.conv_list.iter().filter(|m| m.kind == kind).cloned().collect();
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if items.is_empty() {
                ui.label(RichText::new("Aucune conversation enregistrée.").color(WEAK).italics().small());
            }
            for m in items {
                let selected = self.cur.id.as_deref() == Some(m.id.as_str());
                // Renommage en cours
                if let Some((rid, buf)) = &mut self.renaming {
                    if *rid == m.id {
                        let r = ui.add(TextEdit::singleline(buf).desired_width(f32::INFINITY));
                        r.request_focus();
                        let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
                        if enter || (r.lost_focus() && !esc) {
                            action = Some(SideAction::Rename(m.id.clone(), buf.clone()));
                        }
                        if esc {
                            self.renaming = None;
                        }
                        continue;
                    }
                }
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.0), egui::Sense::click());
                let bg = if selected {
                    Color32::from_rgb(64, 40, 24)
                } else if resp.hovered() {
                    Color32::from_rgb(34, 36, 44)
                } else {
                    Color32::TRANSPARENT
                };
                let p = ui.painter_at(rect.shrink(1.0));
                p.rect_filled(rect, 6.0, bg);
                p.text(
                    rect.left_top() + egui::vec2(10.0, 6.0),
                    egui::Align2::LEFT_TOP,
                    &m.title,
                    FontId::proportional(14.0),
                    if selected { Color32::WHITE } else { TEXT },
                );
                p.text(
                    rect.left_top() + egui::vec2(10.0, 25.0),
                    egui::Align2::LEFT_TOP,
                    store::ago(m.updated),
                    FontId::proportional(11.5),
                    WEAK,
                );
                let resp = resp.on_hover_text(&m.title);
                if resp.clicked() && !selected && !running {
                    action = Some(SideAction::Open(m.id.clone()));
                }
                resp.context_menu(|ui| {
                    if ui.button("Renommer").clicked() {
                        self.renaming = Some((m.id.clone(), m.title.clone()));
                        ui.close();
                    }
                    if ui.button(RichText::new("Supprimer").color(ERR)).clicked() {
                        self.confirm_delete = Some(m.id.clone());
                        ui.close();
                    }
                });
            }
        });

        match action {
            Some(SideAction::New) => self.new_conversation(),
            Some(SideAction::Open(id)) => self.open_conversation(&id),
            Some(SideAction::Rename(id, t)) => {
                self.renaming = None;
                self.rename_conversation(&id, &t);
            }
            None => {}
        }
    }

    fn confirm_delete_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.confirm_delete.clone() else { return };
        let title = self
            .conv_list
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.title.clone())
            .unwrap_or_default();
        let mut decided = None;
        egui::Window::new("Supprimer la conversation ?")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(format!("« {title} » sera supprimée définitivement."));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Supprimer").color(ERR)).clicked() {
                        decided = Some(true);
                    }
                    if ui.button("Annuler").clicked() {
                        decided = Some(false);
                    }
                });
            });
        match decided {
            Some(true) => {
                self.confirm_delete = None;
                if self.cur.id.as_deref() == Some(id.as_str()) && self.running() {
                    return; // pas pendant une réponse en cours
                }
                self.delete_conversation(&id);
            }
            Some(false) => self.confirm_delete = None,
            None => {}
        }
    }

    fn voice_bar(&mut self, ui: &mut egui::Ui) {
        let Some(rt) = &self.voice else {
            self.voice_on = false;
            return;
        };
        let phase = rt.phase();
        let t = ui.input(|i| i.time) as f32;
        let (color, target, label) = match phase {
            Phase::Loading => (WEAK, 0.15 + 0.1 * (t * 3.0).sin(), "Préparation de la voix…"),
            Phase::Listening => (ACCENT, rt.mic_level() * 4.0, "Je t'écoute…"),
            Phase::Hearing => (Color32::from_rgb(255, 180, 90), rt.mic_level() * 4.0, "Je t'entends…"),
            Phase::Transcribing => (RUN, 0.25 + 0.15 * (t * 5.0).sin(), "Je transcris…"),
            Phase::Thinking => (RUN, 0.3 + 0.2 * (t * 4.0).sin(), "Je réfléchis…"),
            Phase::Speaking => (Color32::from_rgb(255, 210, 160), rt.out_level() * 2.5, "Je parle…"),
            Phase::Paused => (WEAK, 0.0, "En pause"),
        };
        self.voice_level += (target.clamp(0.0, 1.0) - self.voice_level) * 0.25;
        let lvl = self.voice_level;

        let mut stop = false;
        let mut interrupt = false;
        let ptt = rt.is_ptt();
        let label = if ptt && phase == Phase::Listening { "Maintiens Espace pour parler" } else { label };
        let mut orb_down = false;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let (rect, orb) = ui.allocate_exact_size(egui::vec2(110.0, 110.0), egui::Sense::click_and_drag());
            orb_down = orb.is_pointer_button_down_on();
            let orb = if ptt { orb.on_hover_text("Maintiens le clic (ou Espace) pendant que tu parles") } else { orb };
            let _ = orb;
            let c = rect.center();
            let r = 26.0 + lvl * 24.0;
            let p = ui.painter();
            for k in (1..=4).rev() {
                p.circle_filled(c, r + k as f32 * 5.0 * (0.6 + lvl), color.gamma_multiply(0.07 * (5 - k) as f32));
            }
            p.circle_filled(c, r, color);
            p.circle_filled(c - egui::vec2(r * 0.3, r * 0.3), r * 0.35, Color32::from_white_alpha(40));

            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.add_space(14.0);
                ui.label(RichText::new(label).size(20.0).strong().color(color));
                if !self.last_heard.is_empty() {
                    ui.label(RichText::new(format!("« {} »", self.last_heard)).color(WEAK).italics());
                } else {
                    ui.label(
                        RichText::new(if ptt {
                            "Maintiens Espace (ou le cercle) pendant que tu parles, relâche pour envoyer."
                        } else {
                            "Parle normalement, je réponds quand tu fais une pause."
                        })
                        .color(WEAK),
                    );
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if matches!(phase, Phase::Thinking | Phase::Speaking | Phase::Transcribing)
                        && ui.button("Interrompre").clicked()
                    {
                        interrupt = true;
                    }
                    if ui
                        .button(RichText::new("Terminer le mode vocal").color(ERR))
                        .clicked()
                    {
                        stop = true;
                    }
                    ui.label(
                        RichText::new(if self.tab == Tab::Code { "Onglet Codage" } else { "Onglet Chat" })
                            .color(WEAK)
                            .small(),
                    );
                });
            });
        });
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            stop = true;
        }
        if ptt {
            let space = ui.input(|i| i.key_down(Key::Space));
            if let Some(rt) = &self.voice {
                rt.ptt_press(space || orb_down);
            }
        }
        if interrupt {
            self.interrupt_voice();
        }
        if stop {
            self.stop_voice();
            if self.running() {
                self.stop_agent();
            }
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }

    /// Carte du plan (étapes et avancement) ou, à défaut, liste de tâches du modèle.
    fn plan_card(&mut self, ui: &mut egui::Ui, running: bool) {
        let icon = |st: StepStatus| match st {
            StepStatus::Todo => "⬜",
            StepStatus::Doing => "⏳",
            StepStatus::Done => "✅",
            StepStatus::Failed => "❌",
        };
        let mut execute = false;
        let mut close = false;
        if let Some(plan) = self.cur.plan.as_ref().filter(|p| !p.steps.is_empty()) {
            let done = plan.steps.iter().filter(|s| s.status == StepStatus::Done).count();
            let total = plan.steps.len();
            egui::Frame::new()
                .fill(Color32::from_rgb(30, 28, 36))
                .stroke(Stroke::new(1.0, Color32::from_rgb(80, 64, 110)))
                .corner_radius(8.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("🗺 Plan · {done}/{total} étapes")).strong().color(Color32::from_rgb(190, 170, 255)));
                        if !plan.goal.is_empty() {
                            let g: String = plan.goal.chars().take(80).collect();
                            ui.label(RichText::new(g).color(WEAK).small()).on_hover_text(&plan.goal);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("×").on_hover_text("Fermer le plan").clicked() {
                                close = true;
                            }
                            if done < total
                                && ui
                                    .add_enabled(
                                        !running,
                                        egui::Button::new(RichText::new(if done == 0 { "▶ Exécuter le plan" } else { "▶ Reprendre" }).strong())
                                            .fill(Color32::from_rgb(80, 60, 130)),
                                    )
                                    .on_hover_text("Chaque étape est faite dans une session neuve (contexte vide), avec vérification automatique.")
                                    .clicked()
                            {
                                execute = true;
                            }
                        });
                    });
                    ScrollArea::vertical().id_salt("plan_steps").max_height(150.0).show(ui, |ui| {
                        for (i, s) in plan.steps.iter().enumerate() {
                            let r = ui.horizontal(|ui| {
                                ui.label(icon(s.status));
                                let txt = RichText::new(format!("{}. {}", i + 1, s.title));
                                ui.label(if s.status == StepStatus::Doing { txt.strong().color(RUN) } else { txt });
                            });
                            let mut tip = s.details.clone();
                            if !s.summary.is_empty() {
                                tip.push_str(&format!("\n\nFait : {}", s.summary));
                            }
                            r.response.on_hover_text(tip);
                        }
                    });
                });
            ui.add_space(4.0);
        } else if !self.cur.todos.is_empty() {
            let done = self.cur.todos.iter().filter(|t| t.status == "done").count();
            egui::Frame::new()
                .fill(Color32::from_rgb(26, 30, 30))
                .corner_radius(8.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(format!("Tâches · {done}/{}", self.cur.todos.len())).strong().color(OK));
                    ScrollArea::vertical().id_salt("todos").max_height(110.0).show(ui, |ui| {
                        for t in &self.cur.todos {
                            let (ic, col) = match t.status.as_str() {
                                "done" => ("✅", WEAK),
                                "in_progress" => ("⏳", RUN),
                                _ => ("⬜", TEXT),
                            };
                            ui.horizontal(|ui| {
                                ui.label(ic);
                                ui.label(RichText::new(&t.text).color(col));
                            });
                        }
                    });
                });
            ui.add_space(4.0);
        }
        if execute {
            let ctx = ui.ctx().clone();
            self.plan_mode = false;
            self.execute_plan(&ctx);
        }
        if close && !running {
            self.cur.plan = None;
            self.save_current();
        }
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        if self.questions_card(ui) {
            ui.add_space(6.0);
            return;
        }
        if let Some(p) = &self.pending {
            let mut decision = None;
            egui::Frame::new()
                .fill(Color32::from_rgb(40, 32, 26))
                .stroke(Stroke::new(1.0, ACCENT))
                .corner_radius(8.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(format!("Autoriser ?   {}", tools::summary(&p.name, &p.args)))
                            .strong()
                            .color(ACCENT),
                    );
                    ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        permission_preview(ui, &p.name, &p.args);
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button(RichText::new("Autoriser  (Entrée)").strong()).clicked() {
                            decision = Some(Decision::Allow);
                        }
                        if ui.button("Toujours autoriser (cette session)").clicked() {
                            decision = Some(Decision::AllowSession);
                        }
                        if ui.button("Refuser  (Échap)").clicked() {
                            decision = Some(Decision::Deny);
                        }
                    });
                });
            if decision.is_none() {
                ui.input(|i| {
                    if i.key_pressed(Key::Enter) {
                        decision = Some(Decision::Allow);
                    } else if i.key_pressed(Key::Escape) {
                        decision = Some(Decision::Deny);
                    }
                });
            }
            if let Some(d) = decision {
                if let Some(p) = self.pending.take() {
                    let _ = p.reply.send(d);
                }
            }
            ui.add_space(6.0);
            return;
        }

        if self.voice_on {
            self.voice_bar(ui);
            return;
        }

        let running = self.running();
        let mut want_voice = false;
        let has_focus = ui.ctx().memory(|m| m.has_focus(self.input_id));
        let enter = has_focus && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        if running && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.stop_agent();
        }

        // Coller une capture d'écran (Ctrl+V) : l'image du presse-papiers devient une pièce jointe
        let pasted = has_focus
            && ui.input(|i| {
                i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)))
                    || (i.modifiers.command && i.key_pressed(Key::V))
            });
        if pasted {
            if let Some(a) = attachment_from_clipboard() {
                self.attachments.push(a);
            }
        }

        // Plan (mode Plan) ou liste de tâches du modèle
        self.plan_card(ui, running);

        // Messages en file d'attente (tapés pendant que Braise travaille)
        if !self.queue.is_empty() {
            let mut remove = None;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("En attente :").color(WEAK).small());
                for (i, q) in self.queue.iter().enumerate() {
                    let short: String = q.chars().take(50).collect();
                    egui::Frame::new()
                        .fill(Color32::from_rgb(30, 34, 44))
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("⏭ {short}")).small()).on_hover_text(q);
                                if ui.small_button("×").on_hover_text("Retirer de la file").clicked() {
                                    remove = Some(i);
                                }
                            });
                        });
                }
            });
            if let Some(i) = remove {
                self.queue.remove(i);
            }
        }

        // Pièces jointes en attente
        if !self.attachments.is_empty() {
            let mut remove = None;
            ui.horizontal_wrapped(|ui| {
                for (i, a) in self.attachments.iter().enumerate() {
                    let icon = if matches!(a.kind, AttKind::Image(_)) { "🖼" } else { "📎" };
                    egui::Frame::new()
                        .fill(USER_BG)
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("{icon} {}", a.name)).small());
                                if ui.small_button("×").on_hover_text("Retirer").clicked() {
                                    remove = Some(i);
                                }
                            });
                        });
                }
            });
            if let Some(i) = remove {
                self.attachments.remove(i);
            }
            ui.add_space(2.0);
        }

        // Autocomplétion des mentions @fichier
        let mut pick_mention: Option<String> = None;
        if let Some(q) = self.current_mention() {
            let sugg = tools::suggest_files(self.project_files(), &q, 8);
            if !sugg.is_empty() {
                if has_focus && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab)) {
                    pick_mention = Some(sugg[0].clone());
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("@ joindre :").color(ACCENT).small());
                    for f in &sugg {
                        if ui.small_button(f).on_hover_text("Joindre ce fichier à ton message (Tab = le premier)").clicked() {
                            pick_mention = Some(f.clone());
                        }
                    }
                });
            }
        }
        if let Some(f) = pick_mention {
            if let Some(pos) = self.input.rfind('@') {
                self.input.truncate(pos);
                self.input.push_str(&format!("@{f} "));
            }
            // curseur à la fin du texte
            if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), self.input_id) {
                let end = egui::text::CCursor::new(self.input.chars().count());
                st.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                st.store(ui.ctx(), self.input_id);
            }
            self.focus_input = true;
        }

        let mut send = enter;
        ui.horizontal(|ui| {
            let w = ui.available_width() - 100.0;
            let resp = ui.add_sized(
                [w, 72.0],
                TextEdit::multiline(&mut self.input)
                    .id(self.input_id)
                    .hint_text(if running {
                        "Braise travaille… Tape la suite : elle sera envoyée dès qu'il aura fini (Entrée)"
                    } else if self.plan_mode && self.tab == Tab::Code {
                        "🗺 Décris la tâche : Braise va explorer et proposer un plan, sans rien modifier…"
                    } else {
                        "Demande quelque chose à Braise…  (Entrée : envoyer · Maj+Entrée : nouvelle ligne)"
                    })
                    .desired_rows(3),
            );
            if self.focus_input {
                resp.request_focus();
                self.focus_input = false;
            }
            ui.vertical(|ui| {
                if running {
                    if ui
                        .add_sized([90.0, 34.0], egui::Button::new(RichText::new("Arrêter").color(ERR)))
                        .clicked()
                    {
                        self.stop_agent();
                    }
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("travaille").color(WEAK).small());
                    });
                } else {
                    if ui
                        .add_sized([90.0, 34.0], egui::Button::new(RichText::new("Envoyer").strong()).fill(Color32::from_rgb(150, 70, 20)))
                        .clicked()
                    {
                        send = true;
                    }
                    if ui
                        .add_sized([90.0, 30.0], egui::Button::new("🎤 Vocal"))
                        .on_hover_text("Mode vocal : parle, Braise te répond à voix haute")
                        .clicked()
                    {
                        want_voice = true;
                    }
                }
            });
        });
        if want_voice {
            let ctx = ui.ctx().clone();
            self.start_voice(&ctx);
        }
        let mut picked: Option<Vec<PathBuf>> = None;
        let mut paste_btn = false;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!running, egui::Button::new("📎 Joindre").small())
                .on_hover_text("Joindre des fichiers texte ou des images.\nTu peux aussi les glisser dans la fenêtre, ou coller une capture avec Ctrl+V.")
                .clicked()
            {
                picked = rfd::FileDialog::new().pick_files();
            }
            if ui
                .add_enabled(!running, egui::Button::new("🖼 Coller").small())
                .on_hover_text("Joindre l'image du presse-papiers (capture d'écran)")
                .clicked()
            {
                paste_btn = true;
            }
            if self.tab == Tab::Code {
                ui.toggle_value(&mut self.plan_mode, "🗺 Plan").on_hover_text(
                    "Mode Plan, pour les grosses tâches : Braise explore et propose un plan sans rien modifier.\n\
                     Tu le valides, puis chaque étape est exécutée dans une session neuve (contexte vide),\n\
                     avec vérification automatique de la compilation. La mémoire ne déborde plus.",
                );
                let was = self.autonomous;
                ui.toggle_value(&mut self.autonomous, "🔁 Autonome").on_hover_text(
                    "Mode autonome : Braise code sans s'arrêter jusqu'à ce que la tâche soit finie.\n\
                     • Pas de limite d'étapes, pas de demande de validation.\n\
                     • Garde-fous : écritures hors du dossier du projet et commandes dangereuses refusées d'office.\n\
                     • Reprise automatique si le serveur du modèle coupe (moteur relancé au besoin).\n\
                     • S'il reste des tâches dans sa liste, il continue ; avec 🗺 Plan, le plan s'exécute tout seul.\n\
                     • Le PC ne se met pas en veille pendant le travail.\n\
                     Annulation possible à la fin avec « Annuler ces modifications ».",
                );
                if self.autonomous && !was {
                    self.entries.push(Entry::Info(
                        "Mode autonome activé : Braise va travailler sans demander de validation. Les actions \
                         dangereuses ou hors du dossier du projet sont refusées automatiquement."
                            .into(),
                    ));
                }
            }
            ui.separator();
            if ui
                .checkbox(&mut self.settings.web_access, "🌐 Web")
                .on_hover_text(
                    "Le modèle peut chercher sur internet (DuckDuckGo) et lire des pages.\n\
                     Le modèle reste local, mais tes recherches sortent sur le web.",
                )
                .changed()
            {
                self.settings.save();
            }
            ui.separator();
            let mut auto = self.auto_approve.load(Ordering::Relaxed);
            if ui
                .checkbox(&mut auto, "Tout accepter")
                .on_hover_text(
                    "Accepter automatiquement les modifications de fichiers et les commandes,\n\
                     sans demander à chaque fois. (Tu peux toujours annuler les modifications de fichiers.)",
                )
                .changed()
            {
                self.auto_approve.store(auto, Ordering::Relaxed);
                self.settings.auto_approve = auto;
                self.settings.save();
            }
            if auto {
                ui.label(RichText::new("⚠ sans confirmation").color(RUN).small());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.context_gauge(ui);
            });
        });
        if let Some(files) = picked {
            self.add_attachments(files);
        }
        if paste_btn {
            match attachment_from_clipboard() {
                Some(a) => self.attachments.push(a),
                None => self.entries.push(Entry::Info("Le presse-papiers ne contient pas d'image.".into())),
            }
        }
        ui.add_space(4.0);
        if send {
            if running {
                // Braise travaille : le message attend son tour
                let t = self.input.trim().to_string();
                if !t.is_empty() {
                    self.queue.push(t);
                    self.input.clear();
                }
            } else {
                let ctx = ui.ctx().clone();
                self.send(&ctx, false);
            }
        }
    }

    fn transcript(&mut self, ui: &mut egui::Ui) {
        let running = self.running();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.add_space(8.0);
                let max_w = ui.available_width().min(980.0);
                ui.vertical(|ui| {
                    ui.set_max_width(max_w);
                    let n = self.entries.len();
                    let mut undo = None;
                    for (i, e) in self.entries.iter().enumerate() {
                        if let Some(t) = render_entry(ui, e, running && i + 1 == n, running) {
                            undo = Some(t);
                        }
                        ui.add_space(6.0);
                    }
                    if let Some(t) = undo {
                        self.undo(t);
                    }
                    if running && self.pending.is_none() {
                        let streaming = matches!(self.entries.last(), Some(Entry::Assistant { text, .. }) if !text.is_empty());
                        if !streaming {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new("Braise réfléchit…").color(WEAK).italics());
                            });
                        }
                    }
                });
                ui.add_space(12.0);
            });
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        let before = self.settings.clone();
        egui::Window::new("Moteur & réglages")
            .open(&mut open)
            .resizable(true)
            .default_width(600.0)
            .collapsible(false)
            .show(ctx, |ui| {
                ScrollArea::vertical().max_height(ctx.content_rect().height() - 120.0).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Moteur").strong());
                        ui.radio_value(&mut self.settings.integrated, true, "Intégré (Braise lance le modèle)");
                        ui.radio_value(&mut self.settings.integrated, false, "Serveur externe (LM Studio, Ollama…)");
                    });
                    ui.separator();
                    if self.settings.integrated {
                        self.engine_section(ui, ctx);
                    } else {
                        self.external_section(ui);
                    }
                    ui.separator();
                    self.voice_section(ui, ctx);
                    ui.separator();
                    self.coding_section(ui);
                    ui.separator();
                    self.rag_section(ui, ctx);
                    ui.separator();
                    self.memory_section(ui);
                    ui.separator();
                    self.install_section(ui);
                    ui.separator();
                    egui::Grid::new("general_grid").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
                        ui.label("Température");
                        ui.add(egui::Slider::new(&mut self.settings.temperature, 0.0..=1.5));
                        ui.end_row();
                        ui.label("Étapes max par demande");
                        ui.add(egui::DragValue::new(&mut self.settings.max_steps).range(1..=500));
                        ui.end_row();
                        ui.label("Dossier de travail");
                        ui.horizontal(|ui| {
                            ui.add(TextEdit::singleline(&mut self.settings.working_dir).desired_width(300.0));
                            if ui.small_button("Parcourir…").clicked() {
                                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                    self.settings.working_dir = p.display().to_string();
                                }
                            }
                        });
                        ui.end_row();
                    });
                });
            });
        if self.settings != before {
            if self.settings.working_dir != before.working_dir {
                self.history.clear();
            }
            let s = &self.settings;
            if let Some(rt) = &self.voice {
                rt.set_modes(s.voice_ptt, s.voice_barge_in);
            }
            if s.rag_model != before.rag_model || s.rag_gpu != before.rag_gpu {
                rag::configure(&s.rag_model, s.rag_gpu);
            }
            if s.stt_model != before.stt_model
                || s.tts_voice != before.tts_voice
                || s.voice_lang != before.voice_lang
                || s.tts_speed != before.tts_speed
            {
                // La voix sera relancée avec les nouveaux réglages
                self.voice = None;
                self.voice_on = false;
            }
            if self.settings.integrated != before.integrated && !self.settings.integrated {
                self.engine.stop();
                self.test_connection();
            }
            self.settings.save();
        }
        self.show_settings = open;
    }

    fn coding_section(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Codage : qualité du code").strong().color(ACCENT));
        ui.checkbox(
            &mut self.settings.verify_enabled,
            "Vérification automatique : après chaque modification, Braise compile / vérifie et fait corriger les erreurs",
        );
        let dir = self.settings.working_dir.trim().to_string();
        let detected = tools::detect_verify_cmd(&self.cwd());
        egui::Grid::new("coding_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Commande pour ce projet");
            let mut cmd = self.settings.verify_cmds.get(&dir).cloned().unwrap_or_default();
            let hint = match &detected {
                Some(d) => format!("auto : {d}"),
                None => "aucune détectée (ex. : cargo test, npm test…)".into(),
            };
            if ui
                .add(TextEdit::singleline(&mut cmd).hint_text(hint).desired_width(340.0))
                .on_hover_text(format!("Dossier : {dir}\nLaisse vide pour la détection automatique."))
                .changed()
            {
                if cmd.trim().is_empty() {
                    self.settings.verify_cmds.remove(&dir);
                } else {
                    self.settings.verify_cmds.insert(dir.clone(), cmd);
                }
            }
            ui.end_row();
            ui.label("Température (code)");
            ui.add(egui::Slider::new(&mut self.settings.code_temperature, 0.0..=1.0))
                .on_hover_text("Plus bas = code plus prévisible, moins d'inventions. 0,2 à 0,3 conseillé.");
            ui.end_row();
        });
        let fmt = tools::detect_format_cmd(&self.cwd());
        ui.checkbox(
            &mut self.settings.format_enabled,
            format!(
                "Formatage automatique du code modifié{}",
                match &fmt {
                    Some(c) => format!(" ({})", c.replace(" {files}", "")),
                    None => " (aucun formateur détecté pour ce projet)".into(),
                }
            ),
        );
        ui.checkbox(
            &mut self.settings.repo_map,
            "Carte du dépôt : donner au modèle la liste des fichiers et de leurs fonctions (≈ 2 000 tokens)",
        )
        .on_hover_text("Le modèle voit l'architecture d'un coup d'œil au lieu de lire des dizaines de fichiers.");
        ui.checkbox(
            &mut self.settings.review_enabled,
            "Relecture critique : en fin de tâche, une session neuve relit le diff et signale les vrais bugs",
        );
        ui.label(
            RichText::new("Astuce : pour une grosse tâche, active « 🗺 Plan » sous la zone de saisie. Chaque étape tourne alors dans une session neuve.")
                .color(WEAK)
                .small(),
        );
    }

    fn rag_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(RichText::new("Recherche par le sens dans le projet (onglet Codage)").strong().color(ACCENT));
        ui.checkbox(
            &mut self.settings.rag_enabled,
            "Activer : Braise retrouve le code pertinent même sans connaître les noms exacts",
        );
        let st = rag::status();
        egui::Grid::new("rag_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Modèle");
            let cur = rag::model(&self.settings.rag_model).label;
            egui::ComboBox::from_id_salt("rag_model").width(380.0).selected_text(cur).show_ui(ui, |ui| {
                for m in rag::MODELS {
                    ui.selectable_value(&mut self.settings.rag_model, m.key.to_string(), m.label);
                }
            });
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut self.settings.rag_gpu, "Utiliser la carte graphique (plus rapide, prend de la VRAM)");
            ui.end_row();
        });
        ui.horizontal(|ui| {
            if !rag::installed(&self.settings.rag_model) {
                ui.label(RichText::new("Modèle non installé").color(RUN));
                if ui.add_enabled(!st.busy, egui::Button::new("Télécharger")).clicked() {
                    rag::install_model(&self.settings.rag_model, ctx);
                }
            } else {
                ui.label(RichText::new("✔ installé").color(OK));
                let dir = self.cwd();
                if ui
                    .add_enabled(!st.busy && dir.is_dir(), egui::Button::new("Indexer le projet"))
                    .on_hover_text(format!(
                        "Analyse {} (seuls les fichiers modifiés sont recalculés ensuite).\n\
                         Sinon, l'index est mis à jour automatiquement à la première recherche.",
                        dir.display()
                    ))
                    .clicked()
                {
                    rag::index_in_background(dir, self.settings.rag_model.clone(), self.settings.rag_gpu, ctx);
                }
            }
        });
        if st.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(&st.what).color(RUN));
                if ui.small_button("Annuler").clicked() {
                    rag::cancel();
                }
            });
            if st.total > 0 {
                let f = st.done as f32 / st.total as f32;
                let text = if st.total > 100_000 {
                    format!("{} / {}", engine::fmt_size(st.done as u64), engine::fmt_size(st.total as u64))
                } else {
                    format!("{} / {} morceaux", st.done, st.total)
                };
                ui.add(egui::ProgressBar::new(f).text(text));
            }
        } else if let Some(e) = &st.error {
            ui.add(egui::Label::new(RichText::new(format!("✖ {e}")).color(ERR)).wrap());
        } else if !st.summary.is_empty() {
            ui.label(RichText::new(&st.summary).color(WEAK).small());
        }
    }

    fn memory_section(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Mémoire personnelle").strong().color(ACCENT));
        let mem = tools::memory();
        let n = mem.lines().filter(|l| l.trim_start().starts_with("- ")).count();
        ui.label(
            RichText::new(if n == 0 {
                "Vide. Dis par exemple « retiens que je code surtout en Rust » et Braise s'en souviendra dans toutes les conversations.".to_string()
            } else {
                format!("Braise se souvient de {n} chose(s) à ton sujet, dans toutes les conversations.")
            })
            .color(WEAK),
        );
        ui.horizontal(|ui| {
            if ui.button("Ouvrir / modifier").on_hover_text(tools::memory_path().display().to_string()).clicked() {
                let p = tools::memory_path();
                if !p.is_file() {
                    if let Some(d) = p.parent() {
                        let _ = std::fs::create_dir_all(d);
                    }
                    let _ = std::fs::write(&p, "# Ce que Braise sait de toi\n\n");
                }
                let editor = if cfg!(windows) { "notepad.exe" } else { "xdg-open" };
                let _ = std::process::Command::new(editor).arg(&p).spawn();
            }
        });
    }

    fn install_section(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Installation et mises à jour").strong().color(ACCENT));
        let installed = update::has_start_menu_link();
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.desktop_link, "Raccourci sur le Bureau");
            let label = if installed { "Réinstaller / réparer les raccourcis" } else { "Installer Braise sur ce PC" };
            if ui
                .button(label)
                .on_hover_text(format!(
                    "Copie Braise dans {} et l'ajoute au menu Démarrer.",
                    update::install_dir().display()
                ))
                .clicked()
            {
                self.install_msg = Some(match update::install_on_pc(self.desktop_link) {
                    Ok(p) => Ok(format!("Installé : {}. Braise est dans le menu Démarrer.", p.display())),
                    Err(e) => Err(e),
                });
            }
        });
        if installed {
            ui.label(RichText::new("✔ Braise est dans le menu Démarrer.").color(OK).small());
        }
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.settings.update_check, "Vérifier les mises à jour au démarrage");
            if ui.add_enabled(self.update_rx.is_none(), egui::Button::new("Vérifier maintenant").small()).clicked() {
                self.check_updates(true);
            }
            ui.label(RichText::new(format!("Version {}", update::VERSION)).color(WEAK).small());
        });
        match &self.install_msg {
            Some(Ok(m)) => {
                ui.label(RichText::new(m).color(OK).small());
            }
            Some(Err(e)) => {
                ui.add(egui::Label::new(RichText::new(e).color(ERR).small()).wrap());
            }
            None => {}
        }
    }

    fn voice_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(RichText::new("Mode vocal").strong().color(ACCENT));
        let miss = voice::missing(&self.settings.stt_model, &self.settings.tts_voice);
        if miss.is_empty() {
            ui.label(RichText::new("Prêt : reconnaissance (whisper.cpp) et synthèse (Piper) installées.").color(OK));
        } else {
            ui.label(RichText::new(format!("À installer : {}", miss.join(", "))).color(RUN));
        }
        let pick = |ui: &mut egui::Ui, id: &str, value: &mut String, options: &[(&str, &str)]| {
            let current = options
                .iter()
                .find(|(k, _)| *k == value.as_str())
                .map(|(_, l)| l.to_string())
                .unwrap_or(value.clone());
            egui::ComboBox::from_id_salt(id)
                .width(300.0)
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (k, l) in options {
                        ui.selectable_value(value, k.to_string(), *l);
                    }
                });
        };
        egui::Grid::new("voice_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Reconnaissance");
            pick(ui, "stt", &mut self.settings.stt_model, voice::STT_MODELS);
            ui.end_row();
            ui.label("Langue parlée");
            pick(ui, "lang", &mut self.settings.voice_lang, voice::LANGS);
            ui.end_row();
            ui.label("Voix de Braise");
            pick(ui, "tts", &mut self.settings.tts_voice, voice::VOICES);
            ui.end_row();
            ui.label("Vitesse de la voix");
            ui.add(egui::Slider::new(&mut self.settings.tts_speed, 0.7..=1.5));
            ui.end_row();
            ui.label("Écoute");
            ui.vertical(|ui| {
                ui.radio_value(&mut self.settings.voice_ptt, false, "Automatique (je détecte quand tu parles)");
                ui.radio_value(&mut self.settings.voice_ptt, true, "Appuyer pour parler (maintenir Espace)");
            });
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut self.settings.voice_barge_in, "J'ai un casque : je peux couper Braise en parlant")
                .on_hover_text("Sans casque, le micro entend Braise parler : laisse décoché.");
            ui.end_row();
        });
        match self.voice_inst.state() {
            voice::InstallState::Busy { what, done, total } => {
                ui.label(RichText::new(&what).color(RUN));
                if total > 0 {
                    let f = done as f32 / total as f32;
                    ui.add(egui::ProgressBar::new(f).text(format!(
                        "{} / {}  ({:.0} %)",
                        engine::fmt_size(done),
                        engine::fmt_size(total),
                        f * 100.0
                    )));
                } else {
                    ui.spinner();
                }
                if ui.button("Annuler").clicked() {
                    self.voice_inst.cancel();
                }
            }
            voice::InstallState::Error(e) => {
                ui.add(egui::Label::new(RichText::new(format!("✖ {e}")).color(ERR)).wrap());
            }
            voice::InstallState::Idle => {}
        }
        if !miss.is_empty()
            && ui
                .add_enabled(!self.voice_inst.is_busy(), egui::Button::new("Installer le mode vocal"))
                .clicked()
        {
            self.voice = None;
            self.voice_inst.install(&self.settings.stt_model, &self.settings.tts_voice, ctx);
        }
    }

    fn engine_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let state = self.engine.state();
        let busy = self.engine.is_busy();

        // État courant / progression
        match &state {
            EngineState::Busy { what, done, total } => {
                ui.label(RichText::new(what).color(RUN));
                if *total > 0 {
                    let f = *done as f32 / *total as f32;
                    ui.add(egui::ProgressBar::new(f).show_percentage().text(format!(
                        "{} / {}  ({:.0} %)",
                        engine::fmt_size(*done),
                        engine::fmt_size(*total),
                        f * 100.0
                    )));
                } else {
                    ui.spinner();
                }
                if ui.button("Annuler").clicked() {
                    self.engine.cancel();
                }
            }
            EngineState::Starting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Chargement du modèle sur la carte graphique…").color(RUN));
                });
            }
            EngineState::Running { port } => {
                ui.label(RichText::new(format!("● Moteur prêt (port local {port})")).color(OK));
            }
            EngineState::Error(e) => {
                ui.add(egui::Label::new(RichText::new(format!("✖ {e}")).color(ERR)).wrap());
            }
            EngineState::Idle => {
                ui.label(RichText::new("Moteur arrêté").color(WEAK));
            }
        }
        ui.add_space(6.0);

        // Étape 1 : llama.cpp
        ui.label(RichText::new("1. Moteur llama.cpp (Vulkan : AMD, NVIDIA, Intel)").strong().color(ACCENT));
        ui.horizontal(|ui| {
            match engine::installed_version() {
                Some(v) if engine::server_exe().is_some() => {
                    ui.label(RichText::new(format!("Installé ({v})")).color(OK));
                    if ui.add_enabled(!busy, egui::Button::new("Mettre à jour").small()).clicked() {
                        self.engine.stop();
                        self.engine.install_llama(ctx);
                    }
                }
                _ => {
                    ui.label(RichText::new("Non installé").color(ERR));
                    if ui.add_enabled(!busy, egui::Button::new("Installer (≈ 50 Mo)")).clicked() {
                        self.engine.install_llama(ctx);
                    }
                }
            }
        });
        ui.add_space(8.0);

        // Étape 2 : modèle
        ui.label(RichText::new("2. Modèle").strong().color(ACCENT));
        let current = PathBuf::from(&self.settings.model_path);
        if current.is_file() {
            ui.label(RichText::new(format!("Choisi : {}", current.display())).color(OK).small());
        } else {
            ui.label(RichText::new("Aucun modèle choisi").color(ERR));
        }
        ui.horizontal(|ui| {
            ui.label("Déjà sur ton PC :");
            egui::ComboBox::from_id_salt("local_models")
                .width(330.0)
                .selected_text(
                    current.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or("—".into()),
                )
                .show_ui(ui, |ui| {
                    if self.local_models.is_empty() {
                        ui.label("(aucun fichier .gguf trouvé)");
                    }
                    for (p, size) in &self.local_models {
                        let label = format!(
                            "{}  ·  {}",
                            p.file_name().unwrap_or_default().to_string_lossy(),
                            engine::fmt_size(*size)
                        );
                        ui.selectable_value(&mut self.settings.model_path, p.display().to_string(), label)
                            .on_hover_text(p.display().to_string());
                    }
                });
            if ui.small_button("↻").on_hover_text("Rechercher à nouveau").clicked() {
                self.local_models = engine::local_models();
            }
            if ui.small_button("Fichier…").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("Modèle GGUF", &["gguf"]).pick_file() {
                    self.settings.model_path = p.display().to_string();
                }
            }
        });
        ui.add_space(4.0);
        ui.label(RichText::new("ou télécharger depuis Hugging Face :").color(WEAK));
        ui.horizontal(|ui| {
            ui.label("Dépôt");
            ui.add(TextEdit::singleline(&mut self.settings.hf_repo).desired_width(260.0));
            if ui.small_button("Lister les fichiers").clicked() {
                self.engine.fetch_remote_files(&self.settings.hf_repo, ctx);
            }
        });
        let (files, err) = self.engine.remote_files();
        if let Some(e) = err {
            ui.label(RichText::new(e).color(ERR).small());
        }
        ui.horizontal(|ui| {
            ui.label("Fichier");
            let size = files.iter().find(|f| f.name == self.settings.hf_file).map(|f| f.size);
            egui::ComboBox::from_id_salt("remote_files")
                .width(330.0)
                .selected_text(match size {
                    Some(s) => format!("{}  ·  {}", self.settings.hf_file, engine::fmt_size(s)),
                    None => self.settings.hf_file.clone(),
                })
                .show_ui(ui, |ui| {
                    if files.is_empty() {
                        ui.label("(clique sur « Lister les fichiers »)");
                    }
                    for f in &files {
                        ui.selectable_value(
                            &mut self.settings.hf_file,
                            f.name.clone(),
                            format!("{}  ·  {}", f.name, engine::fmt_size(f.size)),
                        );
                    }
                });
            if ui.add_enabled(!busy, egui::Button::new("Télécharger")).clicked() {
                self.engine.stop();
                self.engine.download_model(&self.settings.hf_repo, &self.settings.hf_file, ctx);
            }
        });
        ui.label(
            RichText::new(
                "Pour une carte 20 Go (RX 7900 XT) : UD-Q4_K_M (16,6 Go) tient entièrement en VRAM. \
                 Le téléchargement reprend où il s'est arrêté si tu l'interromps.",
            )
            .color(WEAK)
            .small(),
        );

        // Vision
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.settings.vision, "Vision (le modèle peut lire tes images)");
            match self.mmproj() {
                Some(p) => {
                    ui.label(RichText::new("✔ installée").color(OK)).on_hover_text(p.display().to_string());
                }
                None if self.settings.vision => {
                    if ui
                        .add_enabled(!busy, egui::Button::new("Télécharger la vision (610 Mo)").small())
                        .on_hover_text("Fichier mmproj-F16.gguf du dépôt choisi ci-dessus")
                        .clicked()
                    {
                        self.engine.stop();
                        self.engine.download_model(&self.settings.hf_repo, "mmproj-F16.gguf", ctx);
                    }
                    if ui.small_button("Fichier…").on_hover_text("Choisir un fichier mmproj .gguf").clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("mmproj GGUF", &["gguf"]).pick_file() {
                            self.settings.mmproj_path = p.display().to_string();
                        }
                    }
                }
                None => {}
            }
        });
        ui.label(
            RichText::new("La vision occupe ≈ 0,6 Go de mémoire vidéo en plus. Redémarre le moteur après l'avoir activée.")
                .color(WEAK)
                .small(),
        );
        ui.add_space(8.0);

        // Étape 3 : lancement
        ui.label(RichText::new("3. Lancement").strong().color(ACCENT));
        egui::Grid::new("engine_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Contexte (tokens)");
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut self.settings.ctx_size).range(2048..=262144).speed(512));
                for (label, n) in [("32k", 32768u32), ("48k", 49152), ("64k", 65536)] {
                    if ui
                        .selectable_label(self.settings.ctx_size == n, label)
                        .on_hover_text("Plus de contexte = mémoire du modèle plus grande, mais plus de VRAM")
                        .clicked()
                    {
                        self.settings.ctx_size = n;
                    }
                }
            });
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut self.settings.kv_quant, "Compresser le cache (≈ 2× plus de contexte pour la même VRAM)")
                .on_hover_text(
                    "Cache KV en 8 bits + flash attention. Perte de qualité négligeable.\n\
                     Avec 20 Go de VRAM, permet environ 64k tokens de contexte au lieu de 32k.\n\
                     Si le moteur refuse de démarrer, décoche cette option.",
                );
            ui.end_row();
            ui.label("Accélération");
            ui.horizontal(|ui| {
                let draft = engine::find_draft(&PathBuf::from(&self.settings.model_path));
                let label = |k: &str| match k {
                    "draft" => "Brouillon (dspark)",
                    "ngram" => "Répétitions (ngram)",
                    "off" => "Aucune",
                    _ => "Automatique",
                };
                egui::ComboBox::from_id_salt("spec_mode")
                    .selected_text(label(&self.settings.spec_mode))
                    .show_ui(ui, |ui| {
                        for k in ["auto", "draft", "ngram", "off"] {
                            ui.selectable_value(&mut self.settings.spec_mode, k.to_string(), label(k));
                        }
                    })
                    .response
                    .on_hover_text(
                        "Décodage spéculatif : un brouillon propose plusieurs tokens, le modèle les valide d'un coup.\n\
                         • Brouillon : petit modèle dspark (0,5 Go), génération souvent 1,5 à 2,5× plus rapide.\n\
                         • Répétitions : sans modèle en plus, accélère surtout la réécriture de code.\n\
                         • Automatique : le brouillon s'il est installé, sinon les répétitions.\n\
                         Redémarre le moteur après un changement. S'il refuse de démarrer, choisis « Aucune ».",
                    );
                match draft {
                    Some(_) => {
                        ui.label(RichText::new("✅ brouillon installé").color(OK).small());
                    }
                    None => {
                        if ui
                            .add_enabled(!busy, egui::Button::new("Télécharger le brouillon (0,5 Go)").small())
                            .on_hover_text("Fichier dspark-Inkling-2-Mini-Q8_0.gguf du dépôt unsloth, rangé à côté du modèle.")
                            .clicked()
                        {
                            self.engine.stop();
                            self.engine.download_model(&self.settings.hf_repo, "dspark-Inkling-2-Mini-Q8_0.gguf", ctx);
                        }
                    }
                }
            });
            ui.end_row();
            ui.label("Couches sur le GPU");
            ui.add(egui::DragValue::new(&mut self.settings.gpu_layers).range(0..=999))
                .on_hover_text("999 = tout sur la carte graphique. Baisse si la VRAM manque.");
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut self.settings.autostart, "Démarrer le moteur à l'ouverture de Braise");
            ui.end_row();
        });
        ui.horizontal(|ui| {
            let ready = engine::server_exe().is_some() && current.is_file();
            match state {
                EngineState::Running { .. } | EngineState::Starting => {
                    if ui.button("Arrêter le moteur").clicked() {
                        self.engine.stop();
                    }
                    if ui.button("Redémarrer").on_hover_text("Applique les nouveaux réglages").clicked() {
                        self.engine.stop();
                        self.start_engine(ctx);
                    }
                }
                _ => {
                    if ui
                        .add_enabled(ready && !busy, egui::Button::new(RichText::new("Démarrer le moteur").strong()))
                        .clicked()
                    {
                        self.settings.save();
                        self.start_engine(ctx);
                    }
                }
            }
        });
        egui::CollapsingHeader::new("Journal du moteur")
            .default_open(false)
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("engine_log")
                    .max_height(200.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| code_block(ui, &self.engine.log_text()));
            });
    }

    fn external_section(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("settings_grid")
            .num_columns(2)
            .spacing([12.0, 10.0])
            .show(ui, |ui| {
                ui.label("Serveur (API OpenAI)");
                ui.add(TextEdit::singleline(&mut self.settings.base_url).desired_width(340.0));
                ui.end_row();

                ui.label("");
                ui.horizontal(|ui| {
                    for (name, url) in [
                        ("llama.cpp", "http://127.0.0.1:8080/v1"),
                        ("LM Studio", "http://127.0.0.1:1234/v1"),
                        ("Ollama", "http://127.0.0.1:11434/v1"),
                    ] {
                        if ui.small_button(name).clicked() {
                            self.settings.base_url = url.into();
                        }
                    }
                });
                ui.end_row();

                ui.label("Modèle");
                ui.horizontal(|ui| {
                    ui.add(TextEdit::singleline(&mut self.settings.model).desired_width(240.0));
                    if !self.models.is_empty() {
                        egui::ComboBox::from_id_salt("models")
                            .selected_text("Choisir")
                            .show_ui(ui, |ui| {
                                for m in &self.models {
                                    ui.selectable_value(&mut self.settings.model, m.clone(), m);
                                }
                            });
                    }
                });
                ui.end_row();

                ui.label("Contexte du modèle (tokens)");
                ui.add(egui::DragValue::new(&mut self.settings.ctx_size).range(2048..=1_048_576).speed(512))
                    .on_hover_text("Doit correspondre à la longueur de contexte réglée dans LM Studio / Ollama.\nSert à la jauge « Mémoire » et à la compaction automatique.");
                ui.end_row();

                ui.label("Clé API (optionnelle)");
                ui.add(
                    TextEdit::singleline(&mut self.settings.api_key)
                        .password(true)
                        .desired_width(340.0),
                );
                ui.end_row();
            });
        ui.horizontal(|ui| {
            if ui.button("Tester la connexion").clicked() {
                self.test_connection();
            }
            match &self.conn_status {
                Some(Ok(s)) => ui.label(RichText::new(s).color(OK)),
                Some(Err(e)) => ui.label(RichText::new(e).color(ERR)),
                None => ui.label(""),
            };
        });
    }
}

impl eframe::App for BraiseApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        self.voice_tick(&ctx);
        self.watchdog(&ctx);

        // Fichiers glissés dans la fenêtre → pièces jointes
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if !dropped.is_empty() && !self.running() {
            self.add_attachments(dropped);
        }
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());

        // Mise à jour terminée → relancer Braise
        let update_done = self.update_job.as_ref().and_then(|j| j.lock().unwrap().2.clone());
        if let Some(res) = update_done {
            self.update_job = None;
            match res {
                Ok(exe) => {
                    self.save_current();
                    self.engine.stop();
                    rag::shutdown();
                    self.voice = None;
                    update::restart(&exe);
                    std::process::exit(0);
                }
                Err(e) => self.install_msg = Some(Err(format!("Mise à jour impossible : {e}"))),
            }
        }

        egui::Panel::top("top")
            .frame(egui::Frame::new().fill(BG_DEEP).inner_margin(egui::Margin::symmetric(12, 8)))
            .show(ui, |ui| self.top_bar(ui));
        if let Some(rel) = self.update_avail.clone() {
            egui::Panel::top("update_banner")
                .frame(egui::Frame::new().fill(Color32::from_rgb(52, 36, 20)).inner_margin(egui::Margin::symmetric(12, 6)))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("✨ Braise v{} est disponible (tu as la v{}).", rel.version, update::VERSION))
                                .color(ACCENT)
                                .strong(),
                        );
                        if let Some(job) = &self.update_job {
                            let (d, t, _) = *job.lock().unwrap();
                            ui.spinner();
                            ui.label(format!(
                                "Téléchargement… {}",
                                if t > 0 { format!("{:.0} %", d as f64 / t as f64 * 100.0) } else { String::new() }
                            ));
                        } else {
                            if ui.button(RichText::new("Mettre à jour et redémarrer").strong()).clicked() {
                                self.start_update(&ctx);
                            }
                            if !rel.page.is_empty() {
                                ui.hyperlink_to("Nouveautés", &rel.page);
                            }
                            if ui.button("Plus tard").clicked() {
                                self.update_avail = None;
                            }
                        }
                    });
                    if let Some(Err(e)) = &self.install_msg {
                        ui.label(RichText::new(e).color(ERR).small());
                    }
                    let _ = &rel.notes;
                });
        }
        if self.show_sidebar {
            egui::Panel::left("sidebar")
                .resizable(true)
                .default_size(240.0)
                .frame(egui::Frame::new().fill(Color32::from_rgb(19, 20, 24)).inner_margin(egui::Margin::symmetric(8, 0)))
                .show(ui, |ui| self.sidebar(ui));
        }
        egui::Panel::bottom("bottom")
            .frame(egui::Frame::new().fill(BG_DEEP).inner_margin(egui::Margin::symmetric(12, 4)))
            .show(ui, |ui| self.bottom_bar(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(16, 0)))
            .show(ui, |ui| self.transcript(ui));

        if self.show_settings {
            self.settings_window(&ctx);
        }
        self.confirm_delete_window(&ctx);
        if hovering {
            // indication visuelle pendant qu'on glisse des fichiers
            let rect = ctx.content_rect();
            let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
            p.rect_filled(rect, 0.0, Color32::from_black_alpha(150));
            p.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Dépose tes fichiers ou images ici",
                FontId::proportional(24.0),
                ACCENT,
            );
        }
        if self.rag_busy_or_update() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if self.running() || self.conn_rx.is_some() || self.engine.is_busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn on_exit(&mut self) {
        self.save_current();
        self.engine.stop();
        rag::shutdown();
    }
}

// ----------------------------------------------------------------- rendu

/// Affiche un élément de la conversation. Renvoie un tour à annuler si on clique sur « Annuler ».
fn render_entry(ui: &mut egui::Ui, e: &Entry, live: bool, running: bool) -> Option<u64> {
    let mut undo = None;
    match e {
        Entry::Changes { turn, files, undone } => {
            egui::Frame::new()
                .fill(Color32::from_rgb(28, 32, 30))
                .stroke(Stroke::new(1.0, Color32::from_rgb(50, 70, 55)))
                .corner_radius(6.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let title = format!("✏ {} fichier(s) modifié(s)", files.len());
                        ui.label(RichText::new(title).color(if *undone { WEAK } else { OK }).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if *undone {
                                ui.label(RichText::new("annulé").color(WEAK).italics());
                            } else if ui
                                .add_enabled(!running, egui::Button::new("↶ Annuler ces modifications"))
                                .on_hover_text("Remet ces fichiers exactement dans leur état d'avant cette réponse.\n(Les effets des commandes lancées ne sont pas annulés.)")
                                .clicked()
                            {
                                undo = Some(*turn);
                            }
                        });
                    });
                    for f in files {
                        ui.label(RichText::new(f).monospace().small().color(WEAK));
                    }
                });
        }
        Entry::User(t) => {
            egui::Frame::new()
                .fill(USER_BG)
                .corner_radius(8.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_top(|ui| {
                        ui.label(RichText::new(">").color(ACCENT).strong().monospace());
                        ui.add(egui::Label::new(t.as_str()).wrap());
                    });
                });
        }
        Entry::Assistant { text, reasoning } => {
            let (think, body) = split_think(text);
            let reasoning = if reasoning.is_empty() { think.unwrap_or("") } else { reasoning.as_str() };
            if text.is_empty() && reasoning.is_empty() {
                return None;
            }
            if !reasoning.trim().is_empty() {
                egui::CollapsingHeader::new(RichText::new("Réflexion").color(WEAK).italics())
                    .id_salt(reasoning.as_ptr() as usize)
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.label(RichText::new(reasoning.trim()).color(WEAK).italics());
                    });
            }
            if !body.trim().is_empty() {
                ui.horizontal_top(|ui| {
                    ui.label(RichText::new("●").color(if live { RUN } else { ACCENT }));
                    ui.vertical(|ui| markdown(ui, body.trim()));
                });
            }
        }
        Entry::Tool { id, name, args, output, is_error } => {
            let color = match (output, is_error) {
                (None, _) => RUN,
                (Some(_), true) => ERR,
                (Some(_), false) => OK,
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new("●").color(color));
                ui.label(RichText::new(tools::summary(name, args)).monospace().strong());
                if output.is_none() {
                    ui.spinner();
                }
            });
            ui.indent(id.as_str(), |ui| {
                if let Some(out) = output {
                    let first = out.lines().next().unwrap_or("").to_string();
                    let n = out.lines().count();
                    let head = if n > 1 { format!("{first}  (+{} lignes)", n - 1) } else { first };
                    egui::CollapsingHeader::new(
                        RichText::new(head).color(if *is_error { ERR } else { WEAK }).monospace().small(),
                    )
                    .id_salt(("tool", id.as_str()))
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.label(RichText::new("Arguments").color(WEAK).small());
                        code_block(ui, &serde_json::to_string_pretty(args).unwrap_or_default());
                        ui.label(RichText::new("Résultat").color(WEAK).small());
                        ScrollArea::vertical()
                            .id_salt(("tool_out", id.as_str()))
                            .max_height(320.0)
                            .show(ui, |ui| code_block(ui, out));
                    });
                }
            });
        }
        Entry::Error(t) => {
            ui.horizontal_top(|ui| {
                ui.label(RichText::new("✖").color(ERR));
                ui.add(egui::Label::new(RichText::new(t).color(ERR)).wrap());
            });
        }
        Entry::Info(t) => {
            ui.add(egui::Label::new(RichText::new(t).color(WEAK).italics()).wrap());
        }
    }
    undo
}

/// Sépare un éventuel bloc <think>…</think> émis dans le texte.
fn split_think(text: &str) -> (Option<&str>, &str) {
    let t = text.trim_start();
    if let Some(rest) = t.strip_prefix("<think>") {
        match rest.find("</think>") {
            Some(end) => (Some(&rest[..end]), &rest[end + 8..]),
            None => (Some(rest), ""),
        }
    } else {
        (None, text)
    }
}

fn permission_preview(ui: &mut egui::Ui, name: &str, args: &Value) {
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    match name {
        "edit_file" => {
            egui::Frame::new().fill(BG_DEEP).corner_radius(6.0).inner_margin(8.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                for l in s("old_string").lines() {
                    ui.label(RichText::new(format!("- {l}")).monospace().color(Color32::from_rgb(240, 120, 120)));
                }
                for l in s("new_string").lines() {
                    ui.label(RichText::new(format!("+ {l}")).monospace().color(Color32::from_rgb(120, 220, 140)));
                }
            });
        }
        "write_file" => {
            let c = s("content");
            let n = c.lines().count();
            let mut preview: String = c.lines().take(80).collect::<Vec<_>>().join("\n");
            if n > 80 {
                preview.push_str(&format!("\n… ({n} lignes au total)"));
            }
            code_block(ui, &preview);
        }
        "run_command" => code_block(ui, &s("command")),
        _ => code_block(ui, &serde_json::to_string_pretty(args).unwrap_or_default()),
    }
}

fn code_block(ui: &mut egui::Ui, code: &str) {
    egui::Frame::new()
        .fill(BG_DEEP)
        .corner_radius(6.0)
        .inner_margin(8.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(code.trim_end()).monospace()).wrap());
        })
        .response
        .context_menu(|ui| {
            if ui.button("Copier").clicked() {
                ui.ctx().copy_text(code.to_string());
                ui.close();
            }
        });
}

/// Mini rendu Markdown : titres, blocs de code, **gras**, `code`.
fn markdown(ui: &mut egui::Ui, text: &str) {
    let mut para = String::new();
    let mut code = String::new();
    let mut in_code = false;
    let flush = |ui: &mut egui::Ui, para: &mut String| {
        if !para.trim().is_empty() {
            ui.add(egui::Label::new(inline(para.trim_end())).wrap());
        }
        para.clear();
    };
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if in_code {
                code_block(ui, &code);
                code.clear();
                in_code = false;
            } else {
                flush(ui, &mut para);
                in_code = true;
            }
            continue;
        }
        if in_code {
            code.push_str(line);
            code.push('\n');
            continue;
        }
        let tl = line.trim_start();
        if tl.starts_with('#') {
            let h = tl.trim_start_matches('#').trim();
            flush(ui, &mut para);
            ui.label(RichText::new(h).strong().size(16.5).color(Color32::WHITE));
            continue;
        }
        para.push_str(line);
        para.push('\n');
    }
    if in_code {
        code_block(ui, &code);
    }
    flush(ui, &mut para);
}

fn inline(text: &str) -> LayoutJob {
    let mut job = LayoutJob::default();
    let normal = TextFormat { font_id: FontId::proportional(14.5), color: TEXT, ..Default::default() };
    let bold = TextFormat { color: Color32::WHITE, ..normal.clone() };
    let code = TextFormat {
        font_id: FontId::monospace(13.5),
        color: Color32::from_rgb(255, 190, 130),
        background: BG_DEEP,
        ..Default::default()
    };
    let (mut is_bold, mut is_code) = (false, false);
    let mut buf = String::new();
    let mut rest = text;
    let push = |job: &mut LayoutJob, buf: &mut String, b: bool, c: bool| {
        if !buf.is_empty() {
            let f = if c { code.clone() } else if b { bold.clone() } else { normal.clone() };
            job.append(buf, 0.0, f);
            buf.clear();
        }
    };
    while let Some(ch) = rest.chars().next() {
        if !is_code && rest.starts_with("**") {
            push(&mut job, &mut buf, is_bold, is_code);
            is_bold = !is_bold;
            rest = &rest[2..];
        } else if ch == '`' {
            push(&mut job, &mut buf, is_bold, is_code);
            is_code = !is_code;
            rest = &rest[1..];
        } else {
            buf.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    push(&mut job, &mut buf, is_bold, is_code);
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_conversation_roundtrip() {
        let saved = SavedConv {
            id: "abc".into(),
            title: "Ma conv".into(),
            kind: "code".into(),
            created: 1,
            updated: 2,
            working_dir: "C:\\proj".into(),
            ctx_used: Some(1234),
            plan: None,
            history: vec![
                ChatMessage::System("sys".into()),
                ChatMessage::User("salut".into()),
                ChatMessage::Assistant {
                    content: String::new(),
                    tool_calls: vec![llm::ToolCall { id: "c1".into(), name: "read_file".into(), arguments: "{\"path\":\"a\"}".into() }],
                },
                ChatMessage::Tool { call_id: "c1".into(), content: "contenu".into() },
            ],
            entries: vec![
                Entry::User("salut".into()),
                Entry::Tool { id: "c1".into(), name: "read_file".into(), args: serde_json::json!({"path": "a"}), output: Some("contenu".into()), is_error: false },
            ],
        };
        let json = serde_json::to_string(&saved).unwrap();
        let back: SavedConv = serde_json::from_str(&json).unwrap();
        assert_eq!(back.history.len(), 4);
        assert!(matches!(&back.history[2], ChatMessage::Assistant { tool_calls, .. } if tool_calls[0].name == "read_file"));
        assert!(matches!(&back.entries[1], Entry::Tool { output: Some(o), .. } if o == "contenu"));
        let meta: store::Meta = serde_json::from_str(&json).unwrap();
        assert_eq!((meta.id.as_str(), meta.title.as_str(), meta.kind.as_str(), meta.updated), ("abc", "Ma conv", "code", 2));
    }
}
