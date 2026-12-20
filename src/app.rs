//! Interface graphique de Braise.

use crate::agent::{self, AgentEvent, AgentJob, Decision, Mode, PlanStep, StepStatus, TodoItem};
use crate::engine::{self, Engine, State as EngineState};
use crate::llm::{ChatMessage, Client};
use crate::settings::Settings;
use crate::voice::{self, Phase, VoiceEvent, VoiceRuntime};
use crate::update::{self, Release};
use crate::theme::{self, p as pal};
use crate::catalog::{self, Catalog};
use crate::trace;
use crate::{diag, docs, git, i18n, icon, llm, mcp, rag, rewind, secret, skills, store, tools, workspace};
use crate::i18n::tr;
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

fn help() -> &'static str {
    i18n::pick(HELP_FR, HELP_EN)
}

const HELP_EN: &str = "Commands:\n  /clear    new conversation\n  /compact  summarize the conversation to free the model's memory\n  /init     (Coding tab) create BRAISE.md, the project summary read at every conversation\n  /help     this help\n\n\
Shortcuts: Enter to send, Shift+Enter for a new line, Esc to stop.\n\
During a permission request: Enter to allow, Esc to deny.\n\
AGENTS.md (or CLAUDE.md) and BRAISE.md files in the working folder are added to the model's instructions.\nThe ↶ button on one of your messages goes back to that point.";

const HELP_FR: &str = "Commandes :\n  /clear    nouvelle conversation\n  /compact  résumer la conversation pour libérer la mémoire du modèle\n  /init     (onglet Codage) créer BRAISE.md, le résumé du projet lu à chaque conversation\n  /help     cette aide\n\n\
Raccourcis : Entrée pour envoyer, Maj+Entrée pour une nouvelle ligne, Échap pour arrêter.\n\
Pendant une demande d'autorisation : Entrée pour autoriser, Échap pour refuser.\n\
Les fichiers AGENTS.md (ou CLAUDE.md) et BRAISE.md du dossier de travail sont ajoutés aux instructions du modèle.\nLe bouton ↶ sur un de tes messages permet de revenir à ce moment.";

#[derive(Serialize, Deserialize)]
pub enum Entry {
    User(String),
    Assistant { text: String, reasoning: String },
    Tool { id: String, name: String, args: Value, output: Option<String>, is_error: bool },
    Error(String),
    Info(String),
    /// Fichiers modifiés pendant une réponse, avec bouton « Annuler »
    Changes { turn: u64, files: Vec<String>, undone: bool },
}

pub enum AttKind {
    Text(String),
    /// URL data:image/...;base64,...
    Image(String),
}

/// Pièce jointe en attente d'envoi.
pub struct Attachment {
    pub name: String,
    pub kind: AttKind,
    /// Pourcentage joint, quand le fichier est trop long pour la mémoire du modèle
    pub part: Option<u8>,
}

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp"];

/// Pastille de la barre d'outils : icône + texte sur un fond arrondi, toutes de la même hauteur.
/// `on` : Some(état) pour un interrupteur (actif = teinté de la couleur du thème), None pour un bouton.
/// `danger` : interrupteur risqué, teinté en orange d'alerte quand il est actif.
fn pill(ui: &mut egui::Ui, icon: &str, label: &str, on: Option<bool>, danger: bool, enabled: bool) -> egui::Response {
    let p = pal();
    let active = on == Some(true);
    let galley = ui.painter().layout_no_wrap(
        format!("{icon}  {label}"),
        FontId::proportional(13.5),
        Color32::PLACEHOLDER,
    );
    let size = egui::vec2(galley.size().x + 22.0, 26.0);
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hovered = enabled && resp.hovered();
    let tint = if danger { p.run } else { p.accent };
    let (fill, stroke, text) = if !enabled {
        (p.card, p.track, p.weak)
    } else if active {
        (
            tint.gamma_multiply(if hovered { 0.32 } else { 0.22 }),
            tint,
            if p.dark { theme::strong() } else { p.text },
        )
    } else {
        (if hovered { p.hover } else { p.card }, if hovered { p.weak } else { p.track }, p.text)
    };
    let painter = ui.painter();
    painter.rect(rect, 13.0, fill, Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
    let pos = rect.center() - galley.size() / 2.0;
    painter.galley(pos, galley, text);
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

/// Exporte une conversation (Markdown ou HTML) là où l'utilisateur le choisit.
fn export_conversation(id: &str, html: bool) {
    let res = if html { store::to_html(id) } else { store::to_markdown(id) };
    let Ok((title, content)) = res else { return };
    let safe: String = title
        .chars()
        .map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' })
        .collect::<String>()
        .trim()
        .chars()
        .take(60)
        .collect();
    let (ext, label) = if html { ("html", tr("Page web")) } else { ("md", "Markdown") };
    if let Some(path) = rfd::FileDialog::new()
        .set_file_name(format!("{}.{ext}", if safe.is_empty() { "conversation" } else { &safe }))
        .add_filter(label, &[ext])
        .save_file()
    {
        if std::fs::write(&path, content).is_ok() && html {
            workspace::open_external(&path);
        }
    }
}

/// Notification du système (Windows : centre de notifications ; Linux : libnotify).
fn notify(title: &str, body: &str) {
    let (title, body) = (title.to_string(), body.to_string());
    std::thread::spawn(move || {
        let _ = notify_rust::Notification::new().summary(&title).body(&body).appname("Braise").show();
    });
}

/// Dossiers des commandes personnalisées : celui du projet d'abord, puis le global.
fn command_dirs(cwd: &std::path::Path) -> Vec<PathBuf> {
    let mut v = vec![cwd.join(".braise").join("commandes")];
    if let Some(d) = dirs::config_dir() {
        v.push(d.join("Braise").join("commandes"));
    }
    v
}

/// Contenu de la commande personnalisée /nom, s'il existe.
fn custom_command(cwd: &std::path::Path, name: &str) -> Option<String> {
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    command_dirs(cwd)
        .into_iter()
        .find_map(|d| std::fs::read_to_string(d.join(format!("{name}.md"))).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Liste des commandes personnalisées (nom, première ligne).
fn custom_commands(cwd: &std::path::Path) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for d in command_dirs(cwd) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "md") {
                let name = p.file_stem().unwrap().to_string_lossy().to_string();
                if !out.iter().any(|(n, _)| *n == name) {
                    let first = std::fs::read_to_string(&p).unwrap_or_default();
                    let first: String = first.lines().find(|l| !l.trim().is_empty()).unwrap_or("").chars().take(70).collect();
                    out.push((name, first));
                }
            }
        }
    }
    out.sort();
    out
}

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

/// Coupe un texte trop long à une fin de ligne. Renvoie le pourcentage gardé s'il a été coupé.
fn cut_text(text: String, max: usize, path: &std::path::Path) -> (String, Option<u8>) {
    if text.len() <= max {
        return (text, None);
    }
    let mut i = max;
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    let i = text[..i].rfind('\n').filter(|k| *k > i / 2).unwrap_or(i);
    let pct = (i * 100 / text.len()).clamp(1, 99) as u8;
    let lines = text[..i].lines().count();
    let note = format!(
        "\n… [fichier coupé : seuls les premiers {pct} % sont ici (jusqu'à la ligne {lines}). Si la réponse peut être \
         plus loin, dis-le à l'utilisateur, ou lis la suite avec read_file si tu as cet outil : {}]",
        path.display()
    );
    (format!("{}{note}", &text[..i]), Some(pct))
}

/// Lit un fichier à joindre. `max` : nombre de caractères que la mémoire du modèle peut encore recevoir.
fn attachment_from_path(path: &std::path::Path, max: usize) -> Result<Attachment, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let size = std::fs::metadata(path).map(|m| m.len()).map_err(|e| format!("{name} : {e}"))?;
    if IMAGE_EXTS.contains(&ext.as_str()) {
        if size > 20_000_000 {
            return Err(tr("{name} : image trop grande (20 Mo max)").replace("{name}", &name));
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
        return Ok(Attachment { name, kind: AttKind::Image(format!("data:{mime};base64,{b64}")), part: None });
    }
    if docs::is_doc(path) {
        let text = docs::extract(path).map_err(|e| format!("{name} : {e}"))?;
        let (text, part) = cut_text(text, max, path);
        return Ok(Attachment { name, kind: AttKind::Text(text), part });
    }
    if size > 5_000_000 {
        return Err(tr("{name} : fichier trop gros pour être joint (5 Mo max). Utilise l'onglet Codage pour le lire.").replace("{name}", &name));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{name} : {e}"))?;
    if bytes.contains(&0) {
        return Err(tr("{name} : format non pris en charge (texte, image, PDF, Word, Excel, PowerPoint ou OpenDocument)").replace("{name}", &name));
    }
    let (text, part) = cut_text(String::from_utf8_lossy(&bytes).into_owned(), max, path);
    Ok(Attachment { name, kind: AttKind::Text(text), part })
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
        part: None,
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
    marks: Vec<Mark>,
}

/// Repère pris à l'envoi d'un message, pour pouvoir y revenir.
#[derive(Clone, Serialize, Deserialize)]
struct Mark {
    /// Place du message dans la conversation affichée
    entry: usize,
    /// Texte réellement envoyé, s'il diffère de ce qui est affiché (commandes)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent: Option<String>,
    /// Point de sauvegarde Git pris juste avant, et son dossier
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git: Option<(String, String)>,
    /// Plan tel qu'il était avant ce message
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plan: Option<PlanState>,
}

/// D'où remettre les fichiers dans leur état d'avant un message.
enum FilesFrom {
    Git(String),
    /// Copies gardées en mémoire, un identifiant par réponse
    Copies(Vec<u64>),
}

/// Retour à un message, en attente de confirmation.
struct Rewind {
    entry: usize,
    files: Option<FilesFrom>,
    restore: bool,
    copy: bool,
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
    #[serde(default)]
    marks: Vec<Mark>,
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
    /// Fichier protégé touché par la commande
    secret: Option<String>,
}

/// Ce que le catalogue a demandé, en attente du moteur.
enum PendingModel {
    Download(catalog::Install),
    Start,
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
    /// Documents en cours de lecture : (nom, résultat)
    att_jobs: Vec<(String, Receiver<Result<Attachment, String>>)>,
    /// Envoyer le message dès que les documents sont lus
    send_when_ready: bool,
    /// Retour à un message en attente de confirmation
    rewind: Option<Rewind>,
    /// Commandes et skills disponibles, relus de temps en temps : (date, dossier, commandes, skills)
    slash: Option<(std::time::Instant, PathBuf, Vec<(String, String)>, Vec<skills::Skill>)>,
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
    /// État « autonome » partagé avec la tâche en cours (modifiable pendant qu'elle tourne)
    autonomous_live: Option<Arc<AtomicBool>>,
    /// La tâche en cours est une phase de plan (mode Plan)
    planning_running: bool,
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
    /// Rapport du test « Tester mon installation »
    diag: Arc<std::sync::Mutex<diag::Report>>,
    /// Panneau de droite (Modifications, Fichiers, Terminal, Problèmes)
    ws: workspace::Workspace,
    catalog: Catalog,
    /// Journal de la dernière tâche et sa fenêtre
    trace: Vec<trace::Step>,
    show_trace: bool,
    /// Action du catalogue qui attend que le moteur soit libre ou installé
    pending_model: Option<PendingModel>,
    /// Réglages à appliquer quand ce téléchargement du catalogue sera fini
    install_profile: Option<catalog::Install>,
    /// Recherche dans les conversations
    search: String,
    search_hits: Vec<store::Hit>,
    search_for: String,
    /// Début de la tâche en cours (pour la notification de fin)
    task_started: Option<std::time::Instant>,
}

impl BraiseApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = &cc.egui_ctx;
        let initial = Settings::load();
        theme::apply(ctx, &initial.theme);
        crate::i18n::init(&initial.lang);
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
                    tr("Onglet Chat : discussion libre avec le modèle, sans accès à tes fichiers.").into(),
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
            att_jobs: Vec::new(),
            send_when_ready: false,
            rewind: None,
            slash: None,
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
            autonomous_live: None,
            planning_running: false,
            queue: Vec::new(),
            auto_execute_plan: false,
            last_engine_restart: None,
            awake: false,
            from_queue: false,
            questions: None,
            diag: Default::default(),
            ws: Default::default(),
            catalog: Catalog::new(),
            trace: Vec::new(),
            show_trace: false,
            pending_model: None,
            install_profile: None,
            search: String::new(),
            search_hits: Vec::new(),
            search_for: String::new(),
            task_started: None,
        };
        update::cleanup_old();
        rag::configure(&app.settings.rag_model, app.settings.rag_gpu);
        tools::set_trusted_mcp(app.settings.mcp_trusted.clone());
        secret::configure(app.settings.protect_secrets, &app.settings.secret_patterns);
        skills::set_disabled(app.settings.skills_disabled.clone());
        mcp::connect_all(app.cwd(), app.settings.mcp_enabled, Some(ctx.clone()));
        if app.settings.update_check {
            app.check_updates(false);
        }
        if app.settings.integrated {
            let model = PathBuf::from(&app.settings.model_path);
            if engine::server_exe().is_some() && model.is_file() {
                app.entries.push(Entry::Info(
                    tr("Bienvenue dans Braise. Chargement de {model} sur ta carte graphique…\nTape /help pour l'aide.")
                        .replace("{model}", &model.file_name().unwrap_or_default().to_string_lossy()),
                ));
                if app.settings.autostart {
                    app.start_engine(ctx);
                }
            } else {
                app.entries.push(Entry::Info(
                    i18n::pick(
                        "Bienvenue dans Braise ! Première utilisation : le catalogue te conseille un modèle adapté \
                         à ton PC. Un clic sur « Installer » suffit, le moteur sera installé avec. Tout reste sur ton PC.",
                        "Welcome to Braise! First run: the catalog recommends a model that suits \
                         your PC. Just click “Install”, the engine comes with it. Everything stays on your PC.",
                    )
                    .into(),
                ));
                if model.is_file() {
                    app.show_settings = true;
                } else {
                    app.catalog.open = true;
                }
                app.engine.fetch_remote_files(&app.settings.hf_repo, ctx);
            }
        } else {
            app.entries.push(Entry::Info(
                tr("Bienvenue dans Braise. Serveur externe : {url}.\nTape /help pour l'aide.")
                    .replace("{url}", &app.settings.base_url),
            ));
            app.test_connection();
        }
        if let Ok(id) = std::env::var("PV_OPEN") {
            app.catalog.open = false;
            app.show_settings = std::env::var("PV_SETTINGS").is_ok();
            app.open_conversation(&id);
            if let Some(e) = std::env::var("PV_REWIND").ok().and_then(|v| v.parse().ok()) {
                app.ask_rewind(e);
            }
            if let Ok(i) = std::env::var("PV_INPUT") {
                app.input = i;
            }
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
                    tr("Le moteur s'est arrêté pendant le travail : relance automatique (la tâche reprendra seule)…").into(),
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
            self.install_msg = Some(Ok(tr("Vérification…").into()));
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
            let max = self.attachment_room();
            if docs::is_doc(&p) {
                // un gros PDF prend plusieurs secondes : lecture en arrière-plan
                let (tx, rx) = std::sync::mpsc::channel();
                let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                std::thread::spawn(move || {
                    let _ = tx.send(attachment_from_path(&p, max));
                });
                self.att_jobs.push((name, rx));
                continue;
            }
            match attachment_from_path(&p, max) {
                Ok(a) => self.attachments.push(a),
                Err(e) => self.entries.push(Entry::Error(e)),
            }
        }
        self.focus_input = true;
    }

    /// Caractères que les pièces jointes peuvent encore occuper : environ la moitié de la mémoire du modèle.
    fn attachment_room(&self) -> usize {
        let used: usize = self
            .attachments
            .iter()
            .map(|a| if let AttKind::Text(t) = &a.kind { t.len() } else { 2_400 })
            .sum();
        (self.settings.ctx_size as usize * 3 / 2).saturating_sub(used).max(6_000)
    }

    /// Documents dont la lecture vient de finir.
    fn poll_attachments(&mut self, ctx: &egui::Context) {
        if self.att_jobs.is_empty() {
            return;
        }
        let mut failed = false;
        let room = self.attachment_room();
        for (name, rx) in std::mem::take(&mut self.att_jobs) {
            match rx.try_recv() {
                Ok(Ok(mut a)) => {
                    // plusieurs documents lus en même temps se partagent la place
                    if let (AttKind::Text(t), None) = (&mut a.kind, a.part) {
                        let (cut, part) = cut_text(std::mem::take(t), room, std::path::Path::new(&name));
                        *t = cut;
                        a.part = part;
                    }
                    self.attachments.push(a);
                }
                Ok(Err(e)) => {
                    failed = true;
                    self.entries.push(Entry::Error(e));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => self.att_jobs.push((name, rx)),
                Err(_) => failed = true,
            }
        }
        if failed {
            self.send_when_ready = false; // l'utilisateur décide quoi faire sans ce document
        }
        if self.att_jobs.is_empty() && std::mem::take(&mut self.send_when_ready) {
            self.send(ctx, false);
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(150));
    }

    // ----------------------------------------------------------------- retour à un message

    /// Texte envoyé au modèle pour un message affiché (sans ses pièces jointes).
    fn sent_text(&self, entry: usize) -> Option<String> {
        let Some(Entry::User(shown)) = self.entries.get(entry) else { return None };
        let mark = self.cur.marks.iter().find(|m| m.entry == entry);
        Some(mark.and_then(|m| m.sent.clone()).unwrap_or_else(|| rewind::split_shown(shown).0.to_string()))
    }

    fn ask_rewind(&mut self, entry: usize) {
        if self.running() {
            return;
        }
        let after = &self.entries[entry..];
        let acted = after.iter().any(|e| match e {
            Entry::Changes { undone, .. } => !undone,
            Entry::Tool { name, .. } => name == "run_command",
            _ => false,
        });
        let cwd = self.cwd();
        let git = self.cur.marks.iter().find(|m| m.entry == entry).and_then(|m| m.git.clone());
        let files = match git.filter(|(sha, dir)| acted && PathBuf::from(dir) == cwd && git::exists(&cwd, sha)) {
            Some((sha, _)) => Some(FilesFrom::Git(sha)),
            None => {
                let turns: Vec<u64> = after
                    .iter()
                    .filter_map(|e| match e {
                        Entry::Changes { turn, undone: false, .. } if !tools::changed_files(*turn).is_empty() => Some(*turn),
                        _ => None,
                    })
                    .collect();
                (!turns.is_empty()).then_some(FilesFrom::Copies(turns))
            }
        };
        self.rewind = Some(Rewind { entry, restore: files.is_some(), files, copy: false });
    }

    fn rewind_window(&mut self, ctx: &egui::Context) {
        let Some(r) = &mut self.rewind else { return };
        let Some(Entry::User(shown)) = self.entries.get(r.entry) else {
            self.rewind = None;
            return;
        };
        let mut open = true;
        let mut go = None;
        egui::Window::new(tr("Revenir à ce message"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let short: String = shown.chars().take(220).collect();
                let dots = if short.len() < shown.len() { "…" } else { "" };
                egui::Frame::new().fill(pal().user_bg).corner_radius(6.0).inner_margin(8.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(egui::Label::new(format!("{short}{dots}")).wrap());
                });
                ui.add_space(4.0);
                ui.checkbox(&mut r.copy, tr("Garder la conversation actuelle et continuer dans une copie"));
                match &r.files {
                    Some(FilesFrom::Git(_)) => {
                        ui.checkbox(&mut r.restore, tr("Remettre aussi le dossier du projet comme il était avant ce message"))
                            .on_hover_text(tr("Tout le dossier est concerné, y compris ce que tu as changé toi-même depuis. L'état actuel est d'abord sauvegardé : tu peux le retrouver dans 🗂 Projet → Modifications."));
                    }
                    Some(FilesFrom::Copies(_)) => {
                        ui.checkbox(&mut r.restore, tr("Remettre aussi les fichiers modifiés par Braise depuis ce message"))
                            .on_hover_text(tr("Les effets des commandes lancées ne sont pas annulés."));
                    }
                    None => {}
                }
                if !r.copy {
                    ui.label(
                        RichText::new(tr("La suite de la conversation sera effacée."))
                            .color(pal().weak)
                            .small(),
                    );
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new(tr("✏ Modifier le message")).strong()).clicked() {
                        go = Some(false);
                    }
                    if ui.button(tr("↻ Relancer tel quel")).clicked() {
                        go = Some(true);
                    }
                    if ui.button(tr("Annuler")).clicked() {
                        go = None;
                        r.entry = usize::MAX; // ferme la fenêtre
                    }
                });
            });
        if !open || r.entry == usize::MAX || ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.rewind = None;
        } else if let Some(resend) = go {
            if let Some(r) = self.rewind.take() {
                self.apply_rewind(ctx, r, resend);
            }
        }
    }

    fn apply_rewind(&mut self, ctx: &egui::Context, r: Rewind, resend: bool) {
        if self.running() {
            return;
        }
        let Some(sent) = self.sent_text(r.entry) else { return };
        let Some(Entry::User(shown)) = self.entries.get(r.entry) else { return };
        let shown = shown.clone();
        // 1. Les fichiers d'abord : en cas d'échec, la conversation reste telle quelle
        let mut note = String::new();
        if let (true, Some(from)) = (r.restore, &r.files) {
            let res = match from {
                FilesFrom::Git(sha) => git::restore(&self.cwd(), sha),
                FilesFrom::Copies(turns) => {
                    turns.iter().rev().try_fold(0, |n, t| tools::undo_turn(*t).map(|f| n + f.len()))
                }
            };
            self.ws.refresh();
            match res {
                Ok(n) => note = tr(" {n} fichier(s) remis comme avant.").replace("{n}", &n.to_string()),
                Err(e) => {
                    self.entries.push(Entry::Error(tr("Fichiers non restaurés : {e}").replace("{e}", &e)));
                    return;
                }
            }
        }
        // 2. La copie devient une nouvelle conversation, l'originale reste dans la liste
        if r.copy {
            self.save_current();
            self.cur.id = None;
            if r.entry > self.entries.iter().position(|e| matches!(e, Entry::User(_))).unwrap_or(0) {
                self.cur.title = tr("{title} (copie)").replace("{title}", &self.cur.title);
            } else {
                self.cur.title.clear();
            }
        }
        // 3. Historique du modèle coupé juste avant le message
        let later = (r.entry + 1..self.entries.len()).filter(|i| self.sent_text(*i).as_deref() == Some(&sent)).count();
        let (typed, names) = rewind::split_shown(&shown);
        let cwd = self.cwd();
        match rewind::locate(&self.history, &sent, later) {
            Some(i) => {
                self.attachments = rewind::attachments(&self.history[i], &names)
                    .into_iter()
                    // un fichier mentionné par @ sera relu dans son état actuel
                    .filter(|a| !(typed.contains(&format!("@{}", a.name)) && cwd.join(&a.name).is_file()))
                    .collect();
                self.history.truncate(i);
            }
            None => {
                self.history = rewind::rebuild(&self.entries[..r.entry]);
                self.attachments.clear();
                if !names.is_empty() {
                    note.push_str(tr(" Les pièces jointes sont à remettre : la mémoire du modèle ne les a plus."));
                }
            }
        }
        self.cur.plan = self.cur.marks.iter().find(|m| m.entry == r.entry).and_then(|m| m.plan.clone());
        self.entries.truncate(r.entry);
        self.cur.marks.retain(|m| m.entry < r.entry);
        self.cur.todos.clear();
        self.cur.ctx_used = None;
        self.trace.clear();
        self.queue.clear();
        self.entries.push(Entry::Info(format!("{}{note}", tr("Retour à ce message."))));
        self.save_current();
        // « /init : création… » est un libellé, pas ce qui a été tapé
        self.input = if typed.starts_with("/init ") { "/init".into() } else { typed.to_string() };
        self.focus_input = true;
        if resend {
            self.send(ctx, false);
        }
    }

    // ----------------------------------------------------------------- commandes et skills

    /// Commandes personnalisées et skills (relus toutes les 3 secondes).
    fn slash_list(&mut self) -> (&[(String, String)], &[skills::Skill]) {
        let cwd = self.cwd();
        let stale = self.slash.as_ref().is_none_or(|(t, d, _, _)| t.elapsed().as_secs() >= 3 || *d != cwd);
        if stale {
            self.slash = Some((std::time::Instant::now(), cwd.clone(), custom_commands(&cwd), skills::all(Some(&cwd))));
        }
        let (_, _, c, s) = self.slash.as_ref().unwrap();
        (c, s)
    }

    /// Suggestions pour « /… » : (nom, description).
    fn slash_suggestions(&mut self) -> Vec<(String, String)> {
        let Some(q) = self.input.strip_prefix('/').filter(|q| !q.contains(char::is_whitespace)) else { return Vec::new() };
        let q = q.to_lowercase();
        let chat = self.tab == Tab::Chat;
        let off = self.settings.skills_disabled.clone();
        let mut v: Vec<(String, String)> = vec![
            ("clear".into(), tr("Nouvelle conversation").into()),
            ("compact".into(), tr("Résumer la conversation").into()),
            ("help".into(), tr("Aide").into()),
        ];
        if !chat {
            v.push(("init".into(), tr("Créer BRAISE.md, le résumé du projet").into()));
        }
        let (cmds, list) = self.slash_list();
        v.extend(cmds.iter().cloned());
        v.extend(
            list.iter()
                .filter(|s| !(chat && s.project) && !off.contains(&s.name))
                .map(|s| (s.name.clone(), s.description.chars().take(300).collect())),
        );
        v.retain(|(n, _)| n.to_lowercase().starts_with(&q));
        v.truncate(12);
        v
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
                self.entries.push(Entry::Info(
                    tr("Modifications annulées : {n} fichier(s) remis dans leur état d'avant.")
                        .replace("{n}", &files.len().to_string()),
                ));
                self.history.push(ChatMessage::User(format!(
                    "[Note : l'utilisateur a annulé les modifications de fichiers de ta réponse précédente \
                     ({}). Ces fichiers sont revenus à leur état d'avant.]",
                    files.join(", ")
                )));
                self.history.push(ChatMessage::Assistant {
                    content: "D'accord, je prends note que ces modifications ont été annulées.".into(),
                    tool_calls: vec![],
                    reasoning: String::new(),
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

    /// Actions demandées dans le catalogue de modèles.
    fn catalog_window(&mut self, ctx: &egui::Context) {
        let state = self.engine.state();
        let env = catalog::Env {
            state: &state,
            current: std::path::Path::new(&self.settings.model_path),
            ctx_size: self.settings.ctx_size,
            kv_quant: self.settings.kv_quant,
            local: &self.local_models,
            working: self.rx.is_some() || self.pending_model.is_some(),
        };
        let Some(action) = self.catalog.window(ctx, &env) else { return };
        match action {
            catalog::Action::Install(i) => {
                self.engine.stop();
                self.engine.clear_error();
                self.pending_model = Some(PendingModel::Download(i));
            }
            catalog::Action::Use(p, auto) => {
                self.engine.stop();
                self.engine.clear_error();
                self.settings.integrated = true;
                self.settings.model_path = p.display().to_string();
                self.settings.mmproj_path.clear(); // la vision de l'ancien modèle ne va pas avec le nouveau
                self.settings.gpu_layers = if auto { -1 } else { 999 };
                self.settings.save();
                self.pending_model = Some(PendingModel::Start);
            }
            catalog::Action::Delete(p) => {
                if let Err(e) = engine::delete_model(&p) {
                    self.entries.push(Entry::Error(e));
                }
                self.local_models = engine::local_models();
            }
            catalog::Action::Refresh => self.local_models = engine::local_models(),
            catalog::Action::Cancel => {
                self.pending_model = None;
                self.engine.cancel();
            }
        }
        ctx.request_repaint();
    }

    /// Installe d'abord llama.cpp s'il manque, puis télécharge ou démarre le modèle choisi.
    fn run_pending_model(&mut self, ctx: &egui::Context) {
        if self.pending_model.is_none() || self.engine.is_busy() {
            return;
        }
        if matches!(self.engine.state(), EngineState::Error(_)) {
            self.pending_model = None; // l'installation du moteur a échoué : l'erreur est affichée
            return;
        }
        if engine::server_exe().is_none() {
            self.engine.install_llama(ctx);
            return;
        }
        match self.pending_model.take() {
            Some(PendingModel::Download(i)) => {
                self.engine.download_files(&i.repo, i.files.clone(), &i.main, ctx);
                self.install_profile = Some(i);
            }
            Some(PendingModel::Start) => self.start_engine(ctx),
            None => {}
        }
        // llama.cpp vient peut-être d'être installé : il connaît mieux les cartes graphiques
        self.catalog.detect(ctx);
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
                .with_guard(self.settings.loop_guard)
        } else {
            Client::new(&self.settings.base_url, &self.settings.model, &self.settings.api_key, temp)
                .with_guard(self.settings.loop_guard)
        }
    }

    fn limits(&self) -> agent::Limits {
        agent::Limits {
            auto_max_steps: self.settings.auto_max_steps.max(1),
            max_tool_calls: self.settings.max_tool_calls,
            loop_guard: self.settings.loop_guard,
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
            // nom relatif, plus parlant pour le modèle
            let rel = p.strip_prefix(&cwd).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            if self.attachments.iter().any(|a| a.name == name || a.name == rel) {
                continue;
            }
            if docs::is_doc(&p) {
                // dans l'onglet Codage, le modèle l'ouvre lui-même avec read_file
                if self.tab == Tab::Chat {
                    self.add_attachments(vec![p]);
                }
                continue;
            }
            match attachment_from_path(&p, self.attachment_room()) {
                Ok(mut a) => {
                    a.name = rel;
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
        let mut s = agent::system_prompt(cwd, web, &self.settings.custom_instructions);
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
            self.entries.push(Entry::Error(tr("Le moteur local n'est pas démarré.").into()));
            return;
        }
        let cwd = self.cwd();
        if !cwd.is_dir() {
            self.entries.push(Entry::Error(tr("Le dossier de travail n'existe pas.").into()));
            return;
        }
        let web = self.settings.web_access;
        let sys = self.code_system_prompt(&cwd, web);
        match self.history.first_mut() {
            Some(ChatMessage::System(s)) => *s = sys,
            _ => self.history.insert(0, ChatMessage::System(sys)),
        }
        let todo = plan.steps.iter().filter(|s| s.status != StepStatus::Done).count();
        self.entries.push(Entry::Info(
            tr("Exécution du plan : {todo} étape(s), chacune dans une session neuve (contexte vide). La vérification automatique tourne après chaque modification{verify}.")
                .replace("{todo}", &todo.to_string())
                .replace(
                    "{verify}",
                    &match self.verify_cmd() {
                        Some(c) => format!(" ({c})"),
                        None => tr(" (aucune commande de vérification pour ce projet)").into(),
                    },
                ),
        ));
        self.stop.store(false, Ordering::Relaxed);
        self.trace.clear();
        self.turn = store::now() * 1000 + (self.turn % 1000) + 1;
        self.checkpoint(&format!("plan : {}", plan.goal));
        self.task_started = Some(std::time::Instant::now());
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
            autonomous: {
                let f = Arc::new(AtomicBool::new(self.autonomous));
                self.autonomous_live = Some(f.clone());
                self.planning_running = false;
                f
            },
            ask_first: false,
            limits: self.limits(),
        };
        self.rx = Some(agent::spawn(job, ctx.clone()));
    }

    /// Le bouton Autonome vient de changer : on l'applique tout de suite à la tâche en cours.
    fn apply_autonomous_live(&mut self) {
        if !self.running() {
            return;
        }
        let on = self.autonomous;
        if let Some(f) = &self.autonomous_live {
            f.store(on, Ordering::Relaxed);
        }
        // Phase de plan en cours : le plan s'exécutera (ou non) tout seul à la fin
        if self.planning_running {
            self.auto_execute_plan = on;
        }
        // Une autorisation attendait une réponse : en mode autonome, on y répond selon les garde-fous
        if on && self.autonomous_live.is_some() {
            if let Some(p) = self.pending.take() {
                let refused = tools::risky(&p.name, &p.args, &self.cwd());
                if let Some(why) = &refused {
                    self.entries.push(Entry::Info(
                        tr("Action refusée automatiquement (mode autonome) : {why}").replace("{why}", why),
                    ));
                }
                let _ = p.reply.send(if refused.is_some() { Decision::Deny } else { Decision::Allow });
            }
        }
        self.entries.push(Entry::Info(
            if on {
                tr("Mode autonome pris en compte tout de suite pour la tâche en cours.")
            } else {
                tr("Mode autonome coupé : la tâche en cours redemandera ton accord pour les modifications.")
            }
            .into(),
        ));
    }

    /// Point de sauvegarde Git avant une tâche de codage (si le dossier est un dépôt Git).
    fn checkpoint(&mut self, label: &str) -> Option<String> {
        if !self.settings.git_checkpoints {
            return None;
        }
        let cwd = self.cwd();
        if !git::is_repo(&cwd) {
            return None;
        }
        let label: String = label.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(70).collect();
        let res = git::checkpoint(&cwd, &format!("avant « {label} »"));
        self.ws.refresh();
        match res {
            Ok(sha) => Some(sha),
            Err(e) => {
                self.entries.push(Entry::Info(tr("Point de sauvegarde Git impossible : {e}").replace("{e}", &e.to_string())));
                None
            }
        }
    }

    fn model_label(&self) -> String {
        if self.settings.integrated {
            PathBuf::from(&self.settings.model_path)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| tr("aucun modèle").into())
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
        self.entries.push(Entry::Info(tr("Nouvelle conversation.").into()));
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
            marks: self.cur.marks.clone(),
            history: self.history.clone(),
            entries: std::mem::take(&mut self.entries),
        };
        let res = store::save(&id, &saved);
        self.entries = saved.entries;
        if let Err(e) = res {
            self.entries.push(Entry::Error(tr("Sauvegarde impossible : {e}").replace("{e}", &e.to_string())));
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
            marks: saved.marks,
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
            self.entries.push(Entry::Error(tr("Suppression impossible : {e}").replace("{e}", &e.to_string())));
        }
        if self.cur.id.as_deref() == Some(id) && !self.running() {
            self.history.clear();
            self.entries.clear();
            self.cur = ConvState::default();
            self.entries.push(Entry::Info(tr("Conversation supprimée.").into()));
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
            self.entries.push(Entry::Info(
                tr("Le mode vocal a besoin de : {miss}. Installe-les dans « Moteur & réglages » → Mode vocal (≈ 300 Mo, une seule fois).")
                    .replace("{miss}", &miss.join(", ")),
            ));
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
                    self.entries.push(Entry::Error(tr("Mode vocal : {e}").replace("{e}", &e.to_string())));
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
                VoiceEvent::Error(e) => self.entries.push(Entry::Error(tr("Voix : {e}").replace("{e}", &e))),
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
        self.conn_status = Some(Ok(tr("Test de connexion…").into()));
    }

    fn send(&mut self, ctx: &egui::Context, voice: bool) {
        if !self.running() && !self.input.trim().starts_with('/') {
            self.attach_mentions();
        }
        let mut text = self.input.trim().to_string();
        if (text.is_empty() && self.attachments.is_empty() && self.att_jobs.is_empty()) || self.running() {
            return;
        }
        if !self.att_jobs.is_empty() && !voice && !text.starts_with('/') {
            self.send_when_ready = true; // un document est encore en lecture
            return;
        }
        let has_images = self.attachments.iter().any(|a| matches!(a.kind, AttKind::Image(_)));
        if has_images && self.settings.integrated && self.mmproj().is_none() {
            self.entries.push(Entry::Error(
                tr("Pour envoyer des images, active la vision : Moteur & réglages → 2. Modèle → Vision.").into(),
            ));
            return;
        }
        if text.is_empty() {
            text = tr("Regarde les pièces jointes.").into();
        }
        self.input.clear();
        let mut display: Option<String> = None;
        match text.as_str() {
            "/clear" => return self.new_conversation(),
            "/help" => {
                let mut help = help().to_string();
                let found = skills::active((self.tab == Tab::Code).then(|| self.cwd()).as_deref());
                let cmds = custom_commands(&self.cwd());
                if !cmds.is_empty() {
                    help.push_str(tr("\n\nTes commandes personnalisées :"));
                    for (name, first) in cmds {
                        help.push_str(&format!("\n  /{name}   {first}"));
                    }
                }
                if !found.is_empty() {
                    help.push_str(tr("\n\nTes skills :"));
                    for s in found {
                        let d: String = s.description.chars().take(90).collect();
                        help.push_str(&format!("\n  /{}   {d}", s.name));
                    }
                }
                return self.entries.push(Entry::Info(help));
            }
            "/compact" => return self.compact_conversation(ctx),
            "/init" => {
                if self.tab != Tab::Code {
                    self.entries.push(Entry::Error(tr("/init s'utilise dans l'onglet Codage.").into()));
                    return;
                }
                display = Some(tr("/init : création du résumé du projet (BRAISE.md)").into());
                text = INIT_PROMPT.into();
            }
            t if t.starts_with('/') => {
                // Commandes personnalisées : .braise/commandes/<nom>.md (projet) ou %APPDATA%\Braise\commandes
                let (name, args) = t[1..].split_once(char::is_whitespace).unwrap_or((&t[1..], ""));
                let skill_dir = (self.tab == Tab::Code).then(|| self.cwd());
                let body = custom_command(&self.cwd(), name).or_else(|| {
                    let s = skills::active(skill_dir.as_deref()).into_iter().find(|s| s.name.eq_ignore_ascii_case(name))?;
                    skills::read(&s, skill_dir.is_some()).ok()
                });
                match body {
                    Some(body) => {
                        display = Some(text.clone());
                        text = if body.contains("$ARGUMENTS") {
                            body.replace("$ARGUMENTS", args.trim())
                        } else if args.trim().is_empty() {
                            body
                        } else {
                            format!("{body}\n\n{}", args.trim())
                        };
                    }
                    None => {
                        self.entries.push(Entry::Error(
                            tr("Commande inconnue : /{name}. Tape /help pour la liste (tu peux créer les tiennes dans .braise/commandes/{name}.md).")
                                .replace("{name}", name),
                        ));
                        return;
                    }
                }
            }
            _ => {}
        }
        if self.settings.integrated && self.engine.base_url().is_none() {
            let msg = match self.engine.state() {
                EngineState::Starting => tr("Le modèle est encore en train de charger, patiente quelques secondes."),
                _ => tr("Le moteur local n'est pas démarré. Ouvre « Moteur local » pour le lancer."),
            };
            self.entries.push(Entry::Error(msg.into()));
            self.input = text;
            return;
        }
        let coding = self.tab == Tab::Code;
        let mut cwd = self.cwd();
        if coding && !cwd.is_dir() {
            self.entries.push(Entry::Error(
                tr("Le dossier de travail « {dir} » n'existe pas. Change-le dans les réglages.")
                    .replace("{dir}", &cwd.display().to_string()),
            ));
            return;
        }
        if !coding {
            cwd = std::env::temp_dir();
        }
        self.settings.save();
        // Prompt système recalculé à chaque envoi (date, accès web à jour)
        let web = self.settings.web_access;
        let sys = if coding { self.code_system_prompt(&cwd, web) } else { agent::chat_system_prompt(web, &self.settings.custom_instructions) };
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
        let sent = display.is_some().then(|| text.clone());
        let mut shown = display.unwrap_or_else(|| text.clone());
        for a in std::mem::take(&mut self.attachments) {
            match a.kind {
                AttKind::Text(content) => {
                    for_model.push_str(&rewind::file_block(&a.name, &content));
                    shown.push_str(&format!("\n{}{}", rewind::ATT_TEXT, a.name));
                }
                AttKind::Image(url) => {
                    images.push(url);
                    shown.push_str(&format!("\n{}{}", rewind::ATT_IMAGE, a.name));
                }
            }
        }
        self.history.push(if images.is_empty() {
            ChatMessage::User(for_model)
        } else {
            ChatMessage::UserMedia { text: for_model, images }
        });
        let mark = self.entries.len();
        self.entries.push(Entry::User(shown));
        self.cur.marks.push(Mark { entry: mark, sent, git: None, plan: self.cur.plan.clone() });
        self.save_current();
        self.stop.store(false, Ordering::Relaxed);
        self.trace.clear();
        self.turn = store::now() * 1000 + (self.turn % 1000) + 1; // identifiant unique du tour
        if coding {
            let sha = self.checkpoint(&text);
            let dir = cwd.display().to_string();
            if let Some(m) = self.cur.marks.last_mut() {
                m.git = sha.map(|s| (s, dir));
            }
        }
        self.task_started = Some(std::time::Instant::now());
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
            autonomous: {
                let f = Arc::new(AtomicBool::new(coding && !planning && self.autonomous));
                self.autonomous_live = (coding && !planning).then(|| f.clone());
                self.planning_running = coding && planning;
                f
            },
            ask_first: coding && self.autonomous && !self.from_queue,
            limits: self.limits(),
        };
        self.rx = Some(agent::spawn(job, ctx.clone()));
    }

    /// /compact : le modèle résume toute la conversation, qui est remplacée par ce résumé.
    fn compact_conversation(&mut self, ctx: &egui::Context) {
        if self.running() {
            return;
        }
        if self.history.iter().filter(|m| m.user_text().is_some()).count() == 0 {
            self.entries.push(Entry::Info(tr("Rien à résumer pour l'instant.").into()));
            return;
        }
        if self.settings.integrated && self.engine.base_url().is_none() {
            self.entries.push(Entry::Error(tr("Le moteur local n'est pas démarré.").into()));
            return;
        }
        self.entries.push(Entry::Info(tr("Résumé de la conversation en cours…").into()));
        self.stop.store(false, Ordering::Relaxed);
        self.trace.clear();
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
            autonomous: Arc::new(AtomicBool::new(false)),
            ask_first: false,
            limits: self.limits(),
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
            .fill(pal().card)
            .stroke(Stroke::new(1.0, pal().info))
            .corner_radius(8.0)
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(tr("❓ Avant de se lancer, Braise a besoin de quelques précisions"))
                        .strong()
                        .color(pal().info),
                );
                ui.label(
                    RichText::new(i18n::pick(
                        "Réponds une fois : ensuite il travaillera en continu jusqu'à la fin, sans plus rien demander. \
                         Laisse vide pour accepter sa proposition.",
                        "Answer once: it will then work continuously until the end, without asking anything else. \
                         Leave empty to accept its suggestion.",
                    ))
                    .color(pal().weak)
                    .small(),
                );
                ui.add_space(4.0);
                ScrollArea::vertical().id_salt("questions").max_height(300.0).show(ui, |ui| {
                    for (k, q) in questions.iter().enumerate() {
                        ui.label(RichText::new(format!("{}. {}", k + 1, q.question)).strong());
                        ui.add(
                            TextEdit::singleline(&mut answers[k])
                                .hint_text(tr("par défaut : {value}").replace("{value}", &q.default))
                                .desired_width(f32::INFINITY),
                        );
                        ui.add_space(4.0);
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .button(RichText::new(tr("▶ Répondre et lancer le travail")).strong())
                        .clicked()
                    {
                        submit = Some(answers.clone());
                    }
                    if ui.button(tr("Laisse-le décider")).on_hover_text(tr("Toutes ses propositions par défaut")).clicked() {
                        submit = Some(Vec::new());
                    }
                });
            });
        if let Some(a) = submit {
            if let Some((qs, _, reply)) = self.questions.take() {
                // garder une trace lisible dans la conversation
                let mut recap = String::from(tr("Cadrage :\n"));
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
        self.poll_attachments(ctx);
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
                self.entries.push(Entry::Info(tr("Brouillon installé : génération accélérée. Redémarrage du moteur…").into()));
            } else if is_vision {
                self.settings.mmproj_path = p.display().to_string();
                self.settings.vision = true;
                self.entries.push(Entry::Info(tr("Vision installée. Redémarrage du moteur…").into()));
            } else {
                self.settings.model_path = p.display().to_string();
                if let Some(i) = self.install_profile.take().filter(|i| p.ends_with(i.main.rsplit('/').next().unwrap_or(&i.main))) {
                    // réglages calculés par le catalogue pour cette machine
                    self.settings.integrated = true;
                    self.settings.mmproj_path.clear();
                    self.settings.vision = i.vision;
                    self.settings.ctx_size = i.ctx;
                    self.settings.gpu_layers = if i.auto_layers { -1 } else { 999 };
                }
                self.local_models = engine::local_models();
                self.entries.push(Entry::Info(tr("Modèle téléchargé. Démarrage du moteur…").into()));
            }
            self.settings.save();
            self.engine.stop();
            self.start_engine(ctx);
        }
        self.run_pending_model(ctx);
        // Résultat de la vérification des mises à jour
        if let Some(rx) = &self.update_rx {
            if let Ok(res) = rx.try_recv() {
                match res {
                    Ok(Some(rel)) => self.update_avail = Some(rel),
                    Ok(None) => {
                        if self.update_manual {
                            self.install_msg = Some(Ok(tr("Braise est à jour (v{v}).").replace("{v}", update::VERSION)));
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
                            tr("Connecté.").to_string()
                        } else {
                            tr("Connecté · {n} modèle(s) disponible(s)").replace("{n}", &m.len().to_string())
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
                        let dir = PathBuf::from(self.settings.working_dir.trim());
                        let secret = (name == "run_command").then(|| tools::touches_secret(&args, &dir)).flatten();
                        self.pending = Some(Pending { name, args, reply, secret })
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
                        self.entries.push(Entry::Info(
                            tr("▶ Étape {i}/{n} : {title}   (nouvelle session, contexte vide)")
                                .replace("{i}", &(index + 1).to_string())
                                .replace("{n}", &total.to_string())
                                .replace("{title}", &title),
                        ));
                    }
                    AgentEvent::StepDone { index, status, summary } => {
                        if let Some(s) = self.cur.plan.as_mut().and_then(|p| p.steps.get_mut(index)) {
                            s.status = status;
                            s.summary = summary.clone();
                        }
                        let line = tr("Étape {i} : {summary}")
                            .replace("{i}", &(index + 1).to_string())
                            .replace("{summary}", if summary.is_empty() { tr("terminée") } else { summary.as_str() });
                        self.entries.push(if status == StepStatus::Failed {
                            Entry::Error(format!("{line}\n{}", tr("(étape non terminée)")))
                        } else {
                            Entry::Info(line)
                        });
                    }
                    AgentEvent::Trace(s) => self.trace.push(s),
                    AgentEvent::ToolMeta { .. } => {}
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
                self.entries.push(Entry::Info(tr("Arrêté.").into()));
            }
            // Bilan chiffré des tâches à plusieurs étapes
            let t = trace::totals(&self.trace);
            if t.tools > 0 || t.loops > 0 {
                self.entries.push(Entry::Info(trace::summary(&t, self.trace.last().map_or(0, |s| s.at))));
            }
            let files = tools::changed_files(self.turn);
            let n_files = files.len();
            if !files.is_empty() {
                self.entries.push(Entry::Changes { turn: self.turn, files, undone: false });
            }
            self.save_current();
            self.ws.refresh();
            let stopped = self.stop.load(Ordering::Relaxed);
            // Notification système si la tâche a été longue et que la fenêtre n'est pas au premier plan
            let long = self.task_started.take().is_some_and(|t| t.elapsed().as_secs() >= 30);
            let more_coming = self.auto_execute_plan || !self.queue.is_empty();
            if self.settings.notify && long && !more_coming && !ctx.input(|i| i.focused) {
                let failed = matches!(self.entries.iter().rev().find(|e| !matches!(e, Entry::Changes { .. })), Some(Entry::Error(_)));
                let body = if stopped {
                    tr("Tâche arrêtée.").to_string()
                } else if failed {
                    tr("La tâche s'est arrêtée sur une erreur.").to_string()
                } else if n_files > 0 {
                    tr("Tâche terminée : {n} fichier(s) modifié(s).").replace("{n}", &n_files.to_string())
                } else {
                    tr("Réponse prête.").to_string()
                };
                notify("Braise", &body);
            }
            // Mode autonome + Plan : on enchaîne directement sur l'exécution du plan
            if std::mem::take(&mut self.auto_execute_plan) && !stopped {
                let ready = self
                    .cur
                    .plan
                    .as_ref()
                    .is_some_and(|p| !p.steps.is_empty() && p.steps.iter().all(|s| s.status == StepStatus::Todo));
                if ready {
                    self.entries.push(Entry::Info(tr("Mode autonome : exécution du plan sans attendre de validation.").into()));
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
                .on_hover_text(tr("Afficher / masquer les conversations"))
                .clicked()
            {
                self.show_sidebar = !self.show_sidebar;
            }
            ui.add(egui::Image::new((self.logo.id(), egui::vec2(24.0, 24.0))));
            ui.label(RichText::new("Braise").strong().size(19.0).color(pal().accent));
            ui.separator();
            let running = self.running();
            for (t, name) in [(Tab::Chat, tr("  Chat  ")), (Tab::Code, tr("  Codage  "))] {
                let selected = self.tab == t;
                let text = RichText::new(name).strong().color(if selected { theme::strong() } else { pal().weak });
                let btn = egui::Button::new(text)
                    .fill(if selected { pal().accent_dim } else { Color32::TRANSPARENT })
                    .corner_radius(6.0);
                let r = ui.add_enabled(selected || !running, btn);
                if r.clicked() {
                    self.switch_tab(t);
                }
                if running && !selected {
                    r.on_disabled_hover_text(tr("Attends la fin de la réponse"));
                }
            }
            ui.separator();
            if self.tab == Tab::Code {
                let dir = self.settings.working_dir.clone();
                ui.label(RichText::new(tr("Dossier")).color(pal().weak));
                let n = dir.chars().count();
                let short = if n > 26 {
                    format!("…{}", dir.chars().skip(n - 25).collect::<String>())
                } else {
                    dir.clone()
                };
                ui.label(RichText::new(short).monospace()).on_hover_text(&dir);
                if ui
                    .add_enabled(!running, egui::Button::new(tr("Changer…")).small())
                    .clicked()
                {
                    if let Some(p) = rfd::FileDialog::new().set_directory(&dir).pick_folder() {
                        self.settings.working_dir = p.display().to_string();
                        self.settings.save();
                        self.new_conversation();
                        // les connecteurs du projet dépendent du dossier
                        mcp::connect_all(self.cwd(), self.settings.mcp_enabled, Some(ui.ctx().clone()));
                    }
                }
            } else {
                ui.label(RichText::new(tr("Discussion libre, sans accès aux fichiers")).color(pal().weak));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(tr("Moteur & réglages")).clicked() {
                    self.show_settings = !self.show_settings;
                }
                if self.tab == Tab::Code {
                    let n = self.ws.change_count();
                    let label = if n > 0 { format!("{} ({n})", tr("🗂 Projet")) } else { tr("🗂 Projet").to_string() };
                    let on = self.settings.show_workspace;
                    if ui
                        .add(egui::Button::new(RichText::new(label).color(if on { theme::strong() } else { pal().text }))
                            .fill(if on { pal().accent_dim } else { pal().card }))
                        .on_hover_text(tr("Panneau du projet : modifications et points de sauvegarde Git, fichiers, terminal, problèmes"))
                        .clicked()
                    {
                        self.settings.show_workspace = !on;
                        self.settings.save();
                    }
                }
                // Choix rapide du thème de couleur
                let mut chosen = None;
                ui.menu_button("🎨", |ui| {
                    for t in theme::THEMES {
                        let current = theme::current_key() == t.key;
                        if ui.selectable_label(current, tr(t.label)).clicked() {
                            chosen = Some(t.key);
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text(tr("Thème de couleur"));
                if let Some(k) = chosen {
                    self.settings.theme = k.to_string();
                    self.settings.save();
                    theme::apply(ui.ctx(), k);
                }
                // « Nouvelle conversation » est dans la barre latérale ; ici seulement si elle est masquée
                if !self.show_sidebar
                    && ui
                        .add_enabled(!self.running(), egui::Button::new(tr("+ Nouvelle")))
                        .on_hover_text(tr("Nouvelle conversation"))
                        .clicked()
                {
                    self.new_conversation();
                }
                let (dot, tip) = if self.settings.integrated {
                    match self.engine.state() {
                        EngineState::Running { .. } => (pal().ok, tr("Moteur local prêt").to_string()),
                        EngineState::Starting => (pal().run, tr("Chargement du modèle…").to_string()),
                        EngineState::Busy { what, .. } => (pal().run, what),
                        EngineState::Error(e) => (pal().err, e),
                        EngineState::Idle => (pal().weak, tr("Moteur arrêté").to_string()),
                    }
                } else {
                    match &self.conn_status {
                        Some(Ok(s)) => (pal().ok, s.clone()),
                        Some(Err(e)) => (pal().err, e.clone()),
                        None => (pal().weak, String::new()),
                    }
                };
                if matches!(self.engine.state(), EngineState::Starting) && self.settings.integrated {
                    ui.spinner();
                }
                ui.label(RichText::new(self.model_label()).color(pal().weak)).on_hover_text(&tip);
                ui.label(RichText::new("●").color(dot)).on_hover_text(&tip);
            });
        });
    }

    /// Jauge « mémoire » : place occupée dans le contexte du modèle + vitesse.
    fn context_gauge(&mut self, ui: &mut egui::Ui) {
        if ui
            .add(egui::Button::new(RichText::new(tr("Diagnostic")).color(pal().weak).small()).small().frame(false))
            .on_hover_text(tr("Voir chaque étape de la dernière tâche : durée, outils, répétitions, raison de l'arrêt"))
            .clicked()
        {
            self.show_trace = !self.show_trace;
            if self.show_trace && self.trace.is_empty() {
                self.trace = trace::last();
            }
        }
        ui.label(RichText::new("·").color(pal().weak).small());
        let limit = self.settings.ctx_size.max(1) as u64;
        let (used, exact) = match self.cur.ctx_used {
            Some(u) => (u, true),
            None => (llm::estimate_tokens(&self.history), false),
        };
        let f = (used as f32 / limit as f32).clamp(0.0, 1.0);
        let color = if f < 0.6 { pal().ok } else if f < 0.8 { pal().run } else { pal().err };
        let k = |n: u64| if n >= 1000 { format!("{:.1}k", n as f64 / 1000.0) } else { n.to_string() };
        if let Some(tps) = self.cur.tps {
            ui.label(RichText::new(format!("{tps:.0} tok/s")).color(pal().weak).small())
                .on_hover_text(tr("Vitesse de génération de la dernière réponse"));
            ui.label(RichText::new("·").color(pal().weak).small());
        }
        let text = format!("{}{} / {}", if exact { "" } else { "≈" }, k(used), k(limit));
        ui.label(RichText::new(text).color(pal().weak).small());
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(70.0, 6.0), egui::Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 3.0, pal().track);
        let mut fill = rect;
        fill.set_width(rect.width() * f);
        p.rect_filled(fill, 3.0, color);
        resp.on_hover_text(
            tr("Mémoire du modèle utilisée par cette conversation : {pct} %.\nVers 70 %, Braise raccourcit les anciennes sorties d'outils, puis résume le début de la conversation.")
                .replace("{pct}", &format!("{:.0}", f * 100.0)),
        );
        ui.label(RichText::new(tr("Mémoire")).color(pal().weak).small());
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let running = self.running();
        let mut action: Option<SideAction> = None;
        ui.add_space(8.0);
        let w = ui.available_width();
        if ui
            .add_enabled(
                !running,
                egui::Button::new(RichText::new(tr("+  Nouvelle conversation")).strong())
                    .min_size(egui::vec2(w, 34.0))
                    .fill(pal().accent_dim),
            )
            .clicked()
        {
            action = Some(SideAction::New);
        }
        ui.add_space(6.0);
        ui.add(TextEdit::singleline(&mut self.search).hint_text(tr("🔍 Rechercher…")).desired_width(f32::INFINITY));
        ui.add_space(4.0);
        if !self.search.trim().is_empty() {
            if self.search_for != self.search {
                self.search_for = self.search.clone();
                self.search_hits = store::search(&self.search);
            }
            ui.label(
                RichText::new(tr("{n} résultat(s) dans tes conversations").replace("{n}", &self.search_hits.len().to_string()))
                    .color(pal().weak)
                    .small(),
            );
            let mut open = None;
            ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for h in &self.search_hits {
                    let tag = if h.meta.kind == "code" { tr("Codage") } else { tr("Chat") };
                    let r = ui.add(
                        egui::Button::new(RichText::new(&h.meta.title).strong())
                            .frame(false)
                            .wrap_mode(egui::TextWrapMode::Truncate),
                    );
                    ui.label(RichText::new(format!("{tag} · {}", store::ago(h.meta.updated))).small().color(pal().weak));
                    if !h.snippet.is_empty() {
                        ui.add(egui::Label::new(RichText::new(&h.snippet).small().italics().color(pal().weak)).wrap());
                    }
                    ui.add_space(4.0);
                    if r.clicked() && !running {
                        open = Some((h.meta.kind.clone(), h.meta.id.clone()));
                    }
                }
            });
            if let Some((kind, id)) = open {
                let tab = if kind == "code" { Tab::Code } else { Tab::Chat };
                if self.tab != tab {
                    self.switch_tab(tab);
                }
                self.open_conversation(&id);
                self.search.clear();
                self.search_for.clear();
            }
            return;
        }
        let kind = self.tab.kind();
        ui.label(
            RichText::new(if self.tab == Tab::Code { tr("Conversations · Codage") } else { tr("Conversations · Chat") })
                .color(pal().weak)
                .small(),
        );
        ui.add_space(2.0);
        let items: Vec<store::Meta> = self.conv_list.iter().filter(|m| m.kind == kind).cloned().collect();
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if items.is_empty() {
                ui.label(RichText::new(tr("Aucune conversation enregistrée.")).color(pal().weak).italics().small());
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
                    pal().selected
                } else if resp.hovered() {
                    pal().hover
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
                    if selected { theme::strong() } else { pal().text },
                );
                p.text(
                    rect.left_top() + egui::vec2(10.0, 25.0),
                    egui::Align2::LEFT_TOP,
                    store::ago(m.updated),
                    FontId::proportional(11.5),
                    pal().weak,
                );
                let resp = resp.on_hover_text(&m.title);
                if resp.clicked() && !selected && !running {
                    action = Some(SideAction::Open(m.id.clone()));
                }
                resp.context_menu(|ui| {
                    if ui.button(tr("Renommer")).clicked() {
                        self.renaming = Some((m.id.clone(), m.title.clone()));
                        ui.close();
                    }
                    if ui.button(tr("Exporter en Markdown…")).clicked() {
                        ui.close();
                        export_conversation(&m.id, false);
                    }
                    if ui
                        .button(tr("Exporter en page web (→ PDF)…"))
                        .on_hover_text(tr("Ouvre ensuite le fichier dans ton navigateur, puis Imprimer → Enregistrer en PDF"))
                        .clicked()
                    {
                        ui.close();
                        export_conversation(&m.id, true);
                    }
                    if ui.button(RichText::new(tr("Supprimer")).color(pal().err)).clicked() {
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
        egui::Window::new(tr("Supprimer la conversation ?"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(tr("« {title} » sera supprimée définitivement.").replace("{title}", &title));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new(tr("Supprimer")).color(pal().err)).clicked() {
                        decided = Some(true);
                    }
                    if ui.button(tr("Annuler")).clicked() {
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
            Phase::Loading => (pal().weak, 0.15 + 0.1 * (t * 3.0).sin(), tr("Préparation de la voix…")),
            Phase::Listening => (pal().accent, rt.mic_level() * 4.0, tr("Je t'écoute…")),
            Phase::Hearing => (Color32::from_rgb(255, 180, 90), rt.mic_level() * 4.0, tr("Je t'entends…")),
            Phase::Transcribing => (pal().run, 0.25 + 0.15 * (t * 5.0).sin(), tr("Je transcris…")),
            Phase::Thinking => (pal().run, 0.3 + 0.2 * (t * 4.0).sin(), tr("Je réfléchis…")),
            Phase::Speaking => (Color32::from_rgb(255, 210, 160), rt.out_level() * 2.5, tr("Je parle…")),
            Phase::Paused => (pal().weak, 0.0, tr("En pause")),
        };
        self.voice_level += (target.clamp(0.0, 1.0) - self.voice_level) * 0.25;
        let lvl = self.voice_level;

        let mut stop = false;
        let mut interrupt = false;
        let ptt = rt.is_ptt();
        let label = if ptt && phase == Phase::Listening { tr("Maintiens Espace pour parler") } else { label };
        let mut orb_down = false;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let (rect, orb) = ui.allocate_exact_size(egui::vec2(110.0, 110.0), egui::Sense::click_and_drag());
            orb_down = orb.is_pointer_button_down_on();
            let orb = if ptt { orb.on_hover_text(tr("Maintiens le clic (ou Espace) pendant que tu parles")) } else { orb };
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
                    ui.label(RichText::new(format!("« {} »", self.last_heard)).color(pal().weak).italics());
                } else {
                    ui.label(
                        RichText::new(if ptt {
                            tr("Maintiens Espace (ou le cercle) pendant que tu parles, relâche pour envoyer.")
                        } else {
                            tr("Parle normalement, je réponds quand tu fais une pause.")
                        })
                        .color(pal().weak),
                    );
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if matches!(phase, Phase::Thinking | Phase::Speaking | Phase::Transcribing)
                        && ui.button(tr("Interrompre")).clicked()
                    {
                        interrupt = true;
                    }
                    if ui
                        .button(RichText::new(tr("Terminer le mode vocal")).color(pal().err))
                        .clicked()
                    {
                        stop = true;
                    }
                    ui.label(
                        RichText::new(if self.tab == Tab::Code { tr("Onglet Codage") } else { tr("Onglet Chat") })
                            .color(pal().weak)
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
                .fill(pal().card)
                .stroke(Stroke::new(1.0, pal().plan))
                .corner_radius(8.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(
                                tr("🗺 Plan · {done}/{total} étapes")
                                    .replace("{done}", &done.to_string())
                                    .replace("{total}", &total.to_string()),
                            )
                            .strong()
                            .color(pal().plan),
                        );
                        if !plan.goal.is_empty() {
                            let g: String = plan.goal.chars().take(80).collect();
                            ui.label(RichText::new(g).color(pal().weak).small()).on_hover_text(&plan.goal);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("×").on_hover_text(tr("Fermer le plan")).clicked() {
                                close = true;
                            }
                            if done < total
                                && ui
                                    .add_enabled(
                                        !running,
                                        egui::Button::new(RichText::new(if done == 0 { tr("▶ Exécuter le plan") } else { tr("▶ Reprendre") }).strong())
                                            .fill(pal().accent_dim),
                                    )
                                    .on_hover_text(tr("Chaque étape est faite dans une session neuve (contexte vide), avec vérification automatique."))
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
                                ui.label(if s.status == StepStatus::Doing { txt.strong().color(pal().run) } else { txt });
                            });
                            let mut tip = s.details.clone();
                            if !s.summary.is_empty() {
                                tip.push_str(&tr("\n\nFait : {summary}").replace("{summary}", &s.summary));
                            }
                            r.response.on_hover_text(tip);
                        }
                    });
                });
            ui.add_space(4.0);
        } else if !self.cur.todos.is_empty() {
            let done = self.cur.todos.iter().filter(|t| t.status == "done").count();
            egui::Frame::new()
                .fill(pal().card)
                .corner_radius(8.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(
                            tr("Tâches · {done}/{total}")
                                .replace("{done}", &done.to_string())
                                .replace("{total}", &self.cur.todos.len().to_string()),
                        )
                        .strong()
                        .color(pal().ok),
                    );
                    ScrollArea::vertical().id_salt("todos").max_height(110.0).show(ui, |ui| {
                        for t in &self.cur.todos {
                            let (ic, col) = match t.status.as_str() {
                                "done" => ("✅", pal().weak),
                                "in_progress" => ("⏳", pal().run),
                                _ => ("⬜", pal().text),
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
                .fill(pal().card_warm)
                .stroke(Stroke::new(1.0, pal().accent))
                .corner_radius(8.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(format!("{}   {}", tr("Autoriser ?"), tools::summary(&p.name, &p.args)))
                            .strong()
                            .color(pal().accent),
                    );
                    ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        permission_preview(ui, &p.name, &p.args);
                    });
                    if let Some(f) = &p.secret {
                        ui.label(
                            RichText::new(
                                tr("⚠ Cette commande touche un fichier protégé ({file}) : le modèle pourrait en voir le contenu.")
                                    .replace("{file}", f),
                            )
                            .color(pal().err),
                        );
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button(RichText::new(tr("Autoriser  (Entrée)")).strong()).clicked() {
                            decision = Some(Decision::Allow);
                        }
                        if ui.button(tr("Toujours autoriser (cette session)")).clicked() {
                            decision = Some(Decision::AllowSession);
                        }
                        if ui.button(tr("Refuser  (Échap)")).clicked() {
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
                ui.label(RichText::new(tr("En attente :")).color(pal().weak).small());
                for (i, q) in self.queue.iter().enumerate() {
                    let short: String = q.chars().take(50).collect();
                    egui::Frame::new()
                        .fill(pal().card)
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("⏭ {short}")).small()).on_hover_text(q);
                                if ui.small_button("×").on_hover_text(tr("Retirer de la file")).clicked() {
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
        if !self.attachments.is_empty() || !self.att_jobs.is_empty() {
            let mut remove = None;
            ui.horizontal_wrapped(|ui| {
                for (name, _) in &self.att_jobs {
                    ui.spinner();
                    ui.label(RichText::new(tr("Lecture de {name}…").replace("{name}", name)).color(pal().weak).small());
                }
                for (i, a) in self.attachments.iter().enumerate() {
                    let icon = if matches!(a.kind, AttKind::Image(_)) { "🖼" } else { "📎" };
                    egui::Frame::new()
                        .fill(pal().user_bg)
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("{icon} {}", a.name)).small());
                                if let Some(pct) = a.part {
                                    ui.label(RichText::new(format!("{pct} %")).color(pal().run).small()).on_hover_text(
                                        tr("Trop long pour la mémoire du modèle : seul le début est joint. Un contexte plus grand (Moteur & réglages → 3. Lancement) en laisse passer plus."),
                                    );
                                }
                                if ui.small_button("×").on_hover_text(tr("Retirer")).clicked() {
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
                    ui.label(RichText::new(tr("@ joindre :")).color(pal().accent).small());
                    for f in &sugg {
                        if ui.small_button(f).on_hover_text(tr("Joindre ce fichier à ton message (Tab = le premier)")).clicked() {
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

        // Commandes et skills : « / » les propose
        let sugg = self.slash_suggestions();
        if !sugg.is_empty() {
            let mut pick = None;
            if has_focus && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab)) {
                pick = Some(sugg[0].0.clone());
            }
            ui.horizontal_wrapped(|ui| {
                for (name, what) in &sugg {
                    if ui.small_button(format!("/{name}")).on_hover_text(what).clicked() {
                        pick = Some(name.clone());
                    }
                }
            });
            if let Some(n) = pick {
                self.input = format!("/{n} ");
                if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), self.input_id) {
                    let end = egui::text::CCursor::new(self.input.chars().count());
                    st.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                    st.store(ui.ctx(), self.input_id);
                }
                self.focus_input = true;
            }
        }

        let mut send = enter;
        ui.horizontal(|ui| {
            let w = ui.available_width() - 100.0;
            let hint = if running {
                tr("Braise travaille… Tape la suite : elle sera envoyée dès qu'il aura fini (Entrée)")
            } else if self.plan_mode && self.tab == Tab::Code {
                tr("🗺 Décris la tâche : Braise va explorer et proposer un plan, sans rien modifier…")
            } else {
                tr("Demande quelque chose à Braise…  (Entrée : envoyer · Maj+Entrée : nouvelle ligne)")
            };
            // Hauteur limitée : un long texte collé défile au lieu de pousser les boutons hors de la fenêtre
            let max_h = (ui.ctx().content_rect().height() * 0.35).clamp(72.0, 280.0);
            let input = &mut self.input;
            let input_id = self.input_id;
            let resp = ui
                .vertical(|ui| {
                    ui.set_width(w);
                    ScrollArea::vertical()
                        .id_salt("input_scroll")
                        .max_height(max_h)
                        .auto_shrink([false, true])
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            ui.add(
                                TextEdit::multiline(input)
                                    .id(input_id)
                                    .hint_text(hint)
                                    .desired_rows(3)
                                    .desired_width(w - 12.0),
                            )
                        })
                        .inner
                })
                .inner;
            if self.focus_input {
                resp.request_focus();
                self.focus_input = false;
            }
            ui.vertical(|ui| {
                if running {
                    if ui
                        .add_sized([90.0, 34.0], egui::Button::new(RichText::new(tr("Arrêter")).color(pal().err)))
                        .clicked()
                    {
                        self.stop_agent();
                    }
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(tr("travaille")).color(pal().weak).small());
                    });
                } else {
                    if ui
                        .add_sized([90.0, 34.0], egui::Button::new(RichText::new(tr("Envoyer")).strong()).fill(pal().accent_dim))
                        .clicked()
                    {
                        send = true;
                    }
                    if ui
                        .add_sized([90.0, 30.0], egui::Button::new(tr("🎤 Vocal")))
                        .on_hover_text(tr("Mode vocal : parle, Braise te répond à voix haute"))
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
            ui.spacing_mut().item_spacing.x = 6.0;
            let sep = |ui: &mut egui::Ui| {
                ui.add(egui::Separator::default().vertical().spacing(12.0));
            };
            // Actions
            if pill(ui, "📎", tr("Joindre"), None, false, !running)
                .on_hover_text(tr("Joindre du texte, des images, des PDF, des documents Word, Excel ou PowerPoint.\nTu peux aussi les glisser dans la fenêtre, ou coller une capture avec Ctrl+V."))
                .clicked()
            {
                picked = rfd::FileDialog::new().pick_files();
            }
            if pill(ui, "🖼", tr("Coller"), None, false, !running)
                .on_hover_text(tr("Joindre l'image du presse-papiers (capture d'écran)"))
                .clicked()
            {
                paste_btn = true;
            }
            // Modes (onglet Codage)
            if self.tab == Tab::Code {
                sep(ui);
                if pill(ui, "🗺", tr("Plan"), Some(self.plan_mode), false, true).on_hover_text(i18n::pick(
                    "Mode Plan, pour les grosses tâches : Braise explore et propose un plan sans rien modifier.\n\
                     Tu le valides, puis chaque étape est exécutée dans une session neuve (contexte vide),\n\
                     avec vérification automatique de la compilation. La mémoire ne déborde plus.",
                    "Plan mode, for big tasks: Braise explores and proposes a plan without changing anything.\n\
                     You approve it, then each step runs in a fresh session (empty context),\n\
                     with automatic build verification. Memory no longer overflows.",
                )).clicked()
                {
                    self.plan_mode = !self.plan_mode;
                }
                let was = self.autonomous;
                if pill(ui, "🔁", tr("Autonome"), Some(self.autonomous), false, true).on_hover_text(i18n::pick(
                    "Mode autonome : Braise code sans s'arrêter jusqu'à ce que la tâche soit finie.\n\
                     • Pas de limite d'étapes, pas de demande de validation.\n\
                     • Garde-fous : écritures hors du dossier du projet et commandes dangereuses refusées d'office.\n\
                     • Reprise automatique si le serveur du modèle coupe (moteur relancé au besoin).\n\
                     • S'il reste des tâches dans sa liste, il continue ; avec 🗺 Plan, le plan s'exécute tout seul.\n\
                     • Le PC ne se met pas en veille pendant le travail.\n\
                     Annulation possible à la fin avec « Annuler ces modifications ».",
                    "Autonomous mode: Braise codes without stopping until the task is finished.\n\
                     • No step limit, no approval requests.\n\
                     • Safeguards: writes outside the project folder and dangerous commands are refused outright.\n\
                     • Automatic recovery if the model server drops (engine restarted if needed).\n\
                     • If tasks remain in its list, it keeps going; with 🗺 Plan, the plan runs on its own.\n\
                     • The PC does not go to sleep during work.\n\
                     You can undo everything at the end with “Undo these changes”.",
                )).clicked()
                {
                    self.autonomous = !self.autonomous;
                    self.apply_autonomous_live();
                }
                if self.autonomous && !was {
                    self.entries.push(Entry::Info(
                        i18n::pick(
                            "Mode autonome activé : Braise va travailler sans demander de validation. Les actions \
                             dangereuses ou hors du dossier du projet sont refusées automatiquement.",
                            "Autonomous mode on: Braise will work without asking for approval. Dangerous actions \
                             or actions outside the project folder are refused automatically.",
                        )
                        .into(),
                    ));
                }
            }
            // Options
            sep(ui);
            if pill(ui, "🌐", "Web", Some(self.settings.web_access), false, true)
                .on_hover_text(i18n::pick(
                    "Le modèle peut chercher sur internet (DuckDuckGo) et lire des pages.\n\
                     Le modèle reste local, mais tes recherches sortent sur le web.",
                    "The model can search the internet (DuckDuckGo) and read pages.\n\
                     The model stays local, but your searches go out to the web.",
                ))
                .clicked()
            {
                self.settings.web_access = !self.settings.web_access;
                self.settings.save();
            }
            let auto = self.auto_approve.load(Ordering::Relaxed);
            if pill(ui, "⚡", tr("Tout accepter"), Some(auto), true, true)
                .on_hover_text(if auto {
                    i18n::pick(
                        "ACTIVÉ : les modifications de fichiers et les commandes passent sans confirmation.\n\
                         (Les actions dangereuses restent refusées ; « Annuler ces modifications » reste possible.)",
                        "ON: file changes and commands go through without confirmation.\n\
                         (Dangerous actions are still refused; “Undo these changes” is still possible.)",
                    )
                } else {
                    i18n::pick(
                        "Accepter automatiquement les modifications de fichiers et les commandes,\n\
                         sans demander à chaque fois. (Tu peux toujours annuler les modifications de fichiers.)",
                        "Automatically accept file changes and commands,\n\
                         without asking each time. (You can always undo file changes.)",
                    )
                })
                .clicked()
            {
                self.auto_approve.store(!auto, Ordering::Relaxed);
                self.settings.auto_approve = !auto;
                self.settings.save();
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
                None => self.entries.push(Entry::Info(tr("Le presse-papiers ne contient pas d'image.").into())),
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
                    let mut act = None;
                    // « Relancer » sous la dernière réponse : revient au dernier message
                    let last_user = self.entries.iter().rposition(|e| matches!(e, Entry::User(_)));
                    let last_reply = self
                        .entries
                        .iter()
                        .rposition(|e| matches!(e, Entry::Assistant { text, .. } if !text.trim().is_empty()))
                        .filter(|r| last_user.is_some_and(|u| u < *r));
                    for (i, e) in self.entries.iter().enumerate() {
                        let back = if running {
                            None
                        } else if matches!(e, Entry::User(_)) {
                            Some(i)
                        } else {
                            last_user.filter(|_| last_reply == Some(i))
                        };
                        if let Some(a) = render_entry(ui, e, running && i + 1 == n, running, back) {
                            act = Some(a);
                        }
                        ui.add_space(6.0);
                    }
                    match act {
                        Some(EntryAction::Undo(t)) => self.undo(t),
                        Some(EntryAction::Rewind(i)) => self.ask_rewind(i),
                        Some(EntryAction::Speak(text)) if text.is_empty() => voice::stop_reading(),
                        Some(EntryAction::Speak(text)) => {
                            if let Err(e) = voice::speak_once(text, &self.settings.tts_voice, self.settings.tts_speed) {
                                self.entries.push(Entry::Error(e));
                            }
                        }
                        None => {}
                    }
                    if voice::is_speaking() {
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
                    }
                    if running && self.pending.is_none() {
                        let streaming = matches!(self.entries.last(), Some(Entry::Assistant { text, .. }) if !text.is_empty());
                        if !streaming {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new(tr("Braise réfléchit…")).color(pal().weak).italics());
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
        egui::Window::new(tr("Moteur & réglages"))
            .open(&mut open)
            .resizable(true)
            .default_width(600.0)
            .collapsible(false)
            .show(ctx, |ui| {
                ScrollArea::vertical().max_height(ctx.content_rect().height() - 120.0).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tr("Moteur")).strong());
                        ui.radio_value(&mut self.settings.integrated, true, tr("Intégré (Braise lance le modèle)"));
                        ui.radio_value(&mut self.settings.integrated, false, tr("Serveur externe (LM Studio, Ollama…)"));
                    });
                    ui.separator();
                    if self.settings.integrated {
                        self.engine_section(ui, ctx);
                    } else {
                        self.external_section(ui);
                    }
                    ui.separator();
                    self.diag_section(ui, ctx);
                    ui.separator();
                    self.voice_section(ui, ctx);
                    ui.separator();
                    self.coding_section(ui);
                    ui.separator();
                    self.mcp_section(ui, ctx);
                    ui.separator();
                    self.rag_section(ui, ctx);
                    ui.separator();
                    self.instructions_section(ui);
                    ui.separator();
                    self.skills_section(ui);
                    ui.separator();
                    self.secrets_section(ui);
                    ui.separator();
                    self.memory_section(ui);
                    ui.separator();
                    self.install_section(ui);
                    ui.separator();
                    egui::Grid::new("general_grid").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
                        ui.label(tr("Thème"));
                        let before_theme = self.settings.theme.clone();
                        egui::ComboBox::from_id_salt("theme")
                            .selected_text(tr(theme::label(&self.settings.theme)))
                            .show_ui(ui, |ui| {
                                for t in theme::THEMES {
                                    ui.selectable_value(&mut self.settings.theme, t.key.to_string(), tr(t.label));
                                }
                            });
                        if self.settings.theme != before_theme {
                            theme::apply(ctx, &self.settings.theme);
                        }
                        ui.end_row();
                        // Libellé dans les deux langues : on le retrouve même si l'interface est dans la mauvaise langue
                        ui.label("Langue de l'interface / Interface language");
                        let before_lang = self.settings.lang.clone();
                        let lang_label = |k: &str| match k {
                            "fr" => "Français",
                            "en" => "English",
                            _ => tr("Automatique (langue du système)"),
                        };
                        egui::ComboBox::from_id_salt("ui_lang")
                            .selected_text(lang_label(&self.settings.lang))
                            .show_ui(ui, |ui| {
                                for k in ["auto", "fr", "en"] {
                                    ui.selectable_value(&mut self.settings.lang, k.to_string(), lang_label(k));
                                }
                            });
                        if self.settings.lang != before_lang {
                            self.settings.save();
                            i18n::init(&self.settings.lang);
                        }
                        ui.end_row();
                        ui.label(tr("Température"));
                        ui.add(egui::Slider::new(&mut self.settings.temperature, 0.0..=1.5));
                        ui.end_row();
                        ui.label(tr("Étapes max par demande"));
                        ui.add(egui::DragValue::new(&mut self.settings.max_steps).range(1..=5_000));
                        ui.end_row();
                        ui.label(tr("Étapes max en mode autonome"));
                        ui.add(egui::DragValue::new(&mut self.settings.auto_max_steps).range(1..=20_000));
                        ui.end_row();
                        ui.label(tr("Appels d'outils max par demande"));
                        ui.add(egui::DragValue::new(&mut self.settings.max_tool_calls).range(0..=20_000))
                            .on_hover_text(tr("0 = sans limite"));
                        ui.end_row();
                        ui.label(tr("Boucles"));
                        ui.checkbox(&mut self.settings.loop_guard, tr("Détecter et interrompre les boucles"))
                            .on_hover_text(tr("Braise repère les appels refaits à l'identique et les réflexions sans fin, demande au modèle de changer d'approche, puis arrête la tâche avec un bilan. Les répétitions utiles ne sont pas touchées."));
                        ui.end_row();
                        ui.label(tr("Dossier de travail"));
                        ui.horizontal(|ui| {
                            ui.add(TextEdit::singleline(&mut self.settings.working_dir).desired_width(300.0));
                            if ui.small_button(tr("Parcourir…")).clicked() {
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
            if self.settings.working_dir != before.working_dir || self.settings.mcp_enabled != before.mcp_enabled {
                if self.settings.working_dir != before.working_dir {
                    self.history.clear();
                }
                mcp::connect_all(self.cwd(), self.settings.mcp_enabled, Some(ctx.clone()));
            }
            tools::set_trusted_mcp(self.settings.mcp_trusted.clone());
            secret::configure(self.settings.protect_secrets, &self.settings.secret_patterns);
            skills::set_disabled(self.settings.skills_disabled.clone());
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

    fn diag_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(RichText::new(tr("Tester mon installation")).strong().color(pal().accent));
        let report = self.diag.lock().unwrap().clone();
        ui.horizontal(|ui| {
            let base = if self.settings.integrated { self.engine.base_url() } else { Some(self.settings.base_url.clone()) };
            let can = base.is_some() && !report.running;
            if ui
                .add_enabled(can, egui::Button::new(tr("🩺 Lancer le test")))
                .on_hover_text(i18n::pick(
                    "Mesure la vitesse, vérifie que le modèle sait utiliser les outils (indispensable pour coder),\n\
                     contrôle le contexte réel et le chargement sur la carte graphique. Environ 30 secondes.",
                    "Measures speed, checks that the model can use tools (essential for coding),\n\
                     verifies the real context size and loading on the graphics card. About 30 seconds.",
                ))
                .clicked()
            {
                let log = self.settings.integrated.then(|| self.engine.log_text());
                diag::run(self.client(), base.clone().unwrap_or_default(), self.settings.ctx_size, log, self.diag.clone(), ctx.clone());
            }
            if base.is_none() {
                ui.label(RichText::new(tr("démarre d'abord le moteur")).color(pal().weak).small());
            }
            if report.running {
                ui.spinner();
            }
            if !report.step.is_empty() {
                ui.label(RichText::new(&report.step).color(pal().weak));
            }
        });
        for l in &report.lines {
            let (icon, color) = match l.level {
                diag::Level::Ok => ("✅", pal().ok),
                diag::Level::Warn => ("⚠", pal().run),
                diag::Level::Bad => ("❌", pal().err),
                diag::Level::Info => ("ℹ", pal().weak),
            };
            ui.horizontal_top(|ui| {
                ui.label(icon);
                ui.add(egui::Label::new(RichText::new(&l.text).color(color)).wrap());
            });
        }
    }

    fn mcp_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(RichText::new(tr("Connecteurs (MCP)")).strong().color(pal().accent));
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.settings.mcp_enabled, tr("Activer les connecteurs"))
                .on_hover_text(tr("Braise lance les serveurs MCP configurés et donne leurs outils au modèle."));
            if ui.small_button(tr("↻ Reconnecter")).clicked() {
                mcp::connect_all(self.cwd(), self.settings.mcp_enabled, Some(ctx.clone()));
            }
        });
        ui.label(
            RichText::new(i18n::pick(
                "MCP est le standard de connecteurs de Claude Code et Claude Desktop : GitHub, bases de données, \
                 navigateur, documentation… Chaque connecteur actif ajoute ses outils à la mémoire du modèle : \
                 n'active que ceux qui servent.",
                "MCP is the connector standard of Claude Code and Claude Desktop: GitHub, databases, \
                 browser, documentation… Each active connector adds its tools to the model's memory: \
                 only enable the ones you need.",
            ))
            .color(pal().weak)
            .small(),
        );
        let statuses = mcp::status();
        if statuses.is_empty() {
            ui.label(RichText::new(tr("Aucun connecteur configuré.")).color(pal().weak).italics());
        }
        let mut trust_changed = false;
        for s in &statuses {
            ui.horizontal(|ui| {
                let (txt, color) = match &s.state {
                    mcp::State::Connecting => (tr("⏳ connexion…").to_string(), pal().run),
                    mcp::State::Ready { tools } => (tr("✅ {n} outil(s)").replace("{n}", &tools.to_string()), pal().ok),
                    mcp::State::Error(_) => (tr("❌ erreur").to_string(), pal().err),
                    mcp::State::Disabled => (tr("désactivé").to_string(), pal().weak),
                };
                ui.label(RichText::new(&s.name).strong());
                if s.project {
                    ui.label(RichText::new(tr("projet")).color(pal().weak).small());
                }
                let r = ui.label(RichText::new(txt).color(color));
                match &s.state {
                    mcp::State::Error(e) => {
                        r.on_hover_text(e);
                    }
                    mcp::State::Ready { .. } => {
                        r.on_hover_text(s.tool_names.join("\n"));
                    }
                    _ => {}
                }
                if matches!(s.state, mcp::State::Ready { .. }) {
                    let mut trusted = self.settings.mcp_trusted.contains(&s.name);
                    if ui
                        .checkbox(&mut trusted, tr("sans demander"))
                        .on_hover_text(i18n::pick(
                            "Ses outils s'exécutent sans validation, y compris en mode Autonome.\n\
                             Sinon : validation à chaque appel, et refus automatique en mode Autonome.",
                            "Its tools run without approval, including in Autonomous mode.\n\
                             Otherwise: approval on every call, and automatic refusal in Autonomous mode.",
                        ))
                        .changed()
                    {
                        if trusted {
                            self.settings.mcp_trusted.push(s.name.clone());
                        } else {
                            self.settings.mcp_trusted.retain(|n| n != &s.name);
                        }
                        trust_changed = true;
                    }
                }
            });
            if let mcp::State::Error(e) = &s.state {
                ui.label(RichText::new(format!("   {e}")).color(pal().err).small());
            }
        }
        if trust_changed {
            tools::set_trusted_mcp(self.settings.mcp_trusted.clone());
        }
        ui.horizontal(|ui| {
            let open = |p: PathBuf| {
                if let Ok(p) = mcp::ensure_config_file(&p) {
                    let editor = if cfg!(windows) { "notepad.exe" } else { "xdg-open" };
                    let _ = std::process::Command::new(editor).arg(p).spawn();
                }
            };
            if ui
                .button(tr("Configuration globale"))
                .on_hover_text(mcp::global_config_path().display().to_string())
                .clicked()
            {
                open(mcp::global_config_path());
            }
            if ui
                .button(tr("Configuration du projet"))
                .on_hover_text(mcp::project_config_path(&self.cwd()).display().to_string())
                .clicked()
            {
                open(mcp::project_config_path(&self.cwd()));
            }
            ui.label(RichText::new(tr("puis « ↻ Reconnecter »")).color(pal().weak).small());
        });
        ui.label(RichText::new(tr("Ajout en un clic :")).color(pal().weak).small());
        let mut added = None;
        ui.horizontal_wrapped(|ui| {
            for (name, desc, cmd, args, needs) in mcp::PRESETS {
                let present = statuses.iter().any(|s| s.name == *name);
                if ui
                    .add_enabled(!present, egui::Button::new(format!("+ {name}")).small())
                    .on_hover_text(
                        tr("{desc}\nCommande : {cmd}\nNécessite : {needs}")
                            .replace("{desc}", tr(*desc))
                            .replace("{cmd}", &format!("{cmd} {}", args.join(" ")))
                            .replace("{needs}", needs),
                    )
                    .clicked()
                {
                    added = Some(mcp::add_to_global(name, cmd, args));
                }
            }
        });
        match added {
            Some(Ok(())) => {
                mcp::connect_all(self.cwd(), self.settings.mcp_enabled, Some(ctx.clone()));
            }
            Some(Err(e)) => self.entries.push(Entry::Error(tr("Ajout du connecteur impossible : {e}").replace("{e}", &e.to_string()))),
            None => {}
        }
    }

    fn coding_section(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(tr("Codage : qualité du code")).strong().color(pal().accent));
        ui.checkbox(
            &mut self.settings.git_checkpoints,
            tr("Point de sauvegarde Git avant chaque tâche (retour en arrière depuis 🗂 Projet → Modifications)"),
        )
        .on_hover_text(i18n::pick(
            "Seulement si le dossier est un dépôt Git. La sauvegarde ne touche ni à tes branches ni à ton index : \
             elle est rangée à part (refs/braise/checkpoints). Les 60 dernières sont gardées.",
            "Only if the folder is a Git repository. The checkpoint touches neither your branches nor your index: \
             it is stored separately (refs/braise/checkpoints). The last 60 are kept.",
        ));
        ui.checkbox(&mut self.settings.notify, tr("Notification Windows quand une tâche de plus de 30 s se termine (fenêtre en arrière-plan)"));
        ui.checkbox(
            &mut self.settings.verify_enabled,
            tr("Vérification automatique : après chaque modification, Braise compile / vérifie et fait corriger les erreurs"),
        );
        let dir = self.settings.working_dir.trim().to_string();
        let detected = tools::detect_verify_cmd(&self.cwd());
        egui::Grid::new("coding_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label(tr("Commande pour ce projet"));
            let mut cmd = self.settings.verify_cmds.get(&dir).cloned().unwrap_or_default();
            let hint = match &detected {
                Some(d) => format!("auto : {d}"),
                None => tr("aucune détectée (ex. : cargo test, npm test…)").into(),
            };
            if ui
                .add(TextEdit::singleline(&mut cmd).hint_text(hint).desired_width(340.0))
                .on_hover_text(tr("Dossier : {dir}\nLaisse vide pour la détection automatique.").replace("{dir}", &dir))
                .changed()
            {
                if cmd.trim().is_empty() {
                    self.settings.verify_cmds.remove(&dir);
                } else {
                    self.settings.verify_cmds.insert(dir.clone(), cmd);
                }
            }
            ui.end_row();
            ui.label(tr("Température (code)"));
            ui.add(egui::Slider::new(&mut self.settings.code_temperature, 0.0..=1.0))
                .on_hover_text(tr("Plus bas = code plus prévisible, moins d'inventions. 0,2 à 0,3 conseillé."));
            ui.end_row();
        });
        let fmt = tools::detect_format_cmd(&self.cwd());
        ui.checkbox(
            &mut self.settings.format_enabled,
            tr("Formatage automatique du code modifié{fmt}").replace(
                "{fmt}",
                &match &fmt {
                    Some(c) => format!(" ({})", c.replace(" {files}", "")),
                    None => tr(" (aucun formateur détecté pour ce projet)").into(),
                },
            ),
        );
        ui.checkbox(
            &mut self.settings.repo_map,
            tr("Carte du dépôt : donner au modèle la liste des fichiers et de leurs fonctions (≈ 2 000 tokens)"),
        )
        .on_hover_text(tr("Le modèle voit l'architecture d'un coup d'œil au lieu de lire des dizaines de fichiers."));
        ui.checkbox(
            &mut self.settings.review_enabled,
            tr("Relecture critique : en fin de tâche, une session neuve relit le diff et signale les vrais bugs"),
        );
        ui.label(
            RichText::new(tr("Astuce : pour une grosse tâche, active « 🗺 Plan » sous la zone de saisie. Chaque étape tourne alors dans une session neuve."))
                .color(pal().weak)
                .small(),
        );
    }

    fn rag_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(RichText::new(tr("Recherche par le sens dans le projet (onglet Codage)")).strong().color(pal().accent));
        ui.checkbox(
            &mut self.settings.rag_enabled,
            tr("Activer : Braise retrouve le code pertinent même sans connaître les noms exacts"),
        );
        let st = rag::status();
        egui::Grid::new("rag_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label(tr("Modèle"));
            let cur = tr(rag::model(&self.settings.rag_model).label);
            egui::ComboBox::from_id_salt("rag_model").width(380.0).selected_text(cur).show_ui(ui, |ui| {
                for m in rag::MODELS {
                    ui.selectable_value(&mut self.settings.rag_model, m.key.to_string(), tr(m.label));
                }
            });
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut self.settings.rag_gpu, tr("Utiliser la carte graphique (plus rapide, prend de la VRAM)"));
            ui.end_row();
        });
        ui.horizontal(|ui| {
            if !rag::installed(&self.settings.rag_model) {
                ui.label(RichText::new(tr("Modèle non installé")).color(pal().run));
                if ui.add_enabled(!st.busy, egui::Button::new(tr("Télécharger"))).clicked() {
                    rag::install_model(&self.settings.rag_model, ctx);
                }
            } else {
                ui.label(RichText::new(tr("✔ installé")).color(pal().ok));
                let dir = self.cwd();
                if ui
                    .add_enabled(!st.busy && dir.is_dir(), egui::Button::new(tr("Indexer le projet")))
                    .on_hover_text(
                        tr("Analyse {dir} (seuls les fichiers modifiés sont recalculés ensuite).\nSinon, l'index est mis à jour automatiquement à la première recherche.")
                            .replace("{dir}", &dir.display().to_string()),
                    )
                    .clicked()
                {
                    rag::index_in_background(dir, self.settings.rag_model.clone(), self.settings.rag_gpu, ctx);
                }
            }
        });
        if st.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(&st.what).color(pal().run));
                if ui.small_button(tr("Annuler")).clicked() {
                    rag::cancel();
                }
            });
            if st.total > 0 {
                let f = st.done as f32 / st.total as f32;
                let text = if st.total > 100_000 {
                    format!("{} / {}", engine::fmt_size(st.done as u64), engine::fmt_size(st.total as u64))
                } else {
                    tr("{done} / {total} morceaux").replace("{done}", &st.done.to_string()).replace("{total}", &st.total.to_string())
                };
                ui.add(egui::ProgressBar::new(f).text(text));
            }
        } else if let Some(e) = &st.error {
            ui.add(egui::Label::new(RichText::new(format!("✖ {e}")).color(pal().err)).wrap());
        } else if !st.summary.is_empty() {
            ui.label(RichText::new(&st.summary).color(pal().weak).small());
        }
    }

    fn instructions_section(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(tr("Instructions personnalisées")).strong().color(pal().accent));
        ui.label(
            RichText::new(tr("Consignes que Braise suit dans toutes les conversations, dans les deux onglets, dès ton prochain message. Pour un seul projet, utilise plutôt BRAISE.md (/init)."))
                .color(pal().weak),
        );
        ui.add(
            TextEdit::multiline(&mut self.settings.custom_instructions)
                .id_salt("custom_instructions")
                .hint_text(tr("Exemple :\n- Réponds en français, sans jargon.\n- Commente le code en français.\n- N'ajoute jamais de dépendance sans me demander."))
                .char_limit(agent::CUSTOM_MAX)
                .desired_rows(4)
                .desired_width(f32::INFINITY),
        );
        let n = self.settings.custom_instructions.chars().count();
        if n > 0 {
            ui.label(
                RichText::new(
                    tr("{n} / {max} caractères. Court, c'est mieux : ce texte occupe la mémoire du modèle à chaque message.")
                        .replace("{n}", &n.to_string())
                        .replace("{max}", &agent::CUSTOM_MAX.to_string()),
                )
                .color(pal().weak)
                .small(),
            );
        }
    }

    fn skills_section(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(tr("Skills et AGENTS.md")).strong().color(pal().accent));
        ui.label(
            RichText::new(tr("Un skill est un savoir-faire réutilisable : un dossier avec un fichier SKILL.md. Braise lit ceux du projet (.braise, .agents ou .claude/skills) et ceux de ton PC. Le modèle les utilise quand il en a besoin ; tu peux aussi taper /nom."))
                .color(pal().weak),
        );
        let cwd = self.cwd();
        let rules = skills::rule_files(&cwd);
        if !rules.is_empty() {
            let names: Vec<String> = rules.iter().map(|p| p.display().to_string()).collect();
            ui.label(RichText::new(tr("Consignes du projet lues : {files}").replace("{files}", &names.join(", "))).small());
        }
        let list = self.slash_list().1.to_vec();
        if list.is_empty() {
            ui.label(RichText::new(tr("Aucun skill trouvé.")).color(pal().weak).italics());
        }
        for s in &list {
            let mut on = !self.settings.skills_disabled.contains(&s.name);
            ui.horizontal(|ui| {
                let d: String = s.description.chars().take(70).collect();
                if ui.checkbox(&mut on, &s.name).on_hover_text(format!("{}\n\n{}", s.description, s.dir.display())).changed() {
                    self.settings.skills_disabled.retain(|n| *n != s.name);
                    if !on {
                        self.settings.skills_disabled.push(s.name.clone());
                    }
                }
                let place = if s.project { tr("projet") } else { tr("tous les projets") };
                ui.label(RichText::new(format!("{place} · {d}")).color(pal().weak).small());
            });
        }
        if ui.small_button(tr("Ouvrir le dossier des skills")).clicked() {
            if let Some(d) = skills::global_dir() {
                let _ = std::fs::create_dir_all(&d);
                workspace::open_external(&d);
            }
        }
    }

    fn secrets_section(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(tr("Fichiers protégés")).strong().color(pal().accent));
        ui.checkbox(
            &mut self.settings.protect_secrets,
            tr("Ne pas montrer au modèle les mots de passe et les clés (.env, *.pem, .ssh…)"),
        )
        .on_hover_text(tr("Ces fichiers ne sont ni lus, ni cherchés, ni indexés. En mode Autonome, les commandes qui les nomment sont refusées ; sinon, tu es prévenu avant d'autoriser. Les secrets des .env du projet sont masqués dans la sortie des commandes. Une commande que tu autorises peut quand même y accéder."));
        if self.settings.protect_secrets {
            ui.label(
                RichText::new(tr("Autres fichiers à protéger, un motif par ligne (« ! » devant pour autoriser). Pour un seul projet : fichier .braiseignore."))
                    .color(pal().weak)
                    .small(),
            );
            ui.add(
                TextEdit::multiline(&mut self.settings.secret_patterns)
                    .id_salt("secret_patterns")
                    .hint_text("clients/*.csv\n!.env.test")
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
        }
    }

    fn memory_section(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(tr("Mémoire personnelle")).strong().color(pal().accent));
        let mem = tools::memory();
        let n = mem.lines().filter(|l| l.trim_start().starts_with("- ")).count();
        ui.label(
            RichText::new(if n == 0 {
                tr("Vide. Dis par exemple « retiens que je code surtout en Rust » et Braise s'en souviendra dans toutes les conversations.").to_string()
            } else {
                tr("Braise se souvient de {n} chose(s) à ton sujet, dans toutes les conversations.").replace("{n}", &n.to_string())
            })
            .color(pal().weak),
        );
        ui.horizontal(|ui| {
            if ui.button(tr("Ouvrir / modifier")).on_hover_text(tools::memory_path().display().to_string()).clicked() {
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
        ui.label(RichText::new(tr("Installation et mises à jour")).strong().color(pal().accent));
        let installed = update::has_start_menu_link();
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.desktop_link, tr("Raccourci sur le Bureau"));
            let label = if installed { tr("Réinstaller / réparer les raccourcis") } else { tr("Installer Braise sur ce PC") };
            if ui
                .button(label)
                .on_hover_text(
                    tr("Copie Braise dans {dir} et l'ajoute au menu Démarrer.")
                        .replace("{dir}", &update::install_dir().display().to_string()),
                )
                .clicked()
            {
                self.install_msg = Some(match update::install_on_pc(self.desktop_link) {
                    Ok(p) => Ok(tr("Installé : {path}. Braise est dans le menu Démarrer.").replace("{path}", &p.display().to_string())),
                    Err(e) => Err(e),
                });
            }
        });
        if installed {
            ui.label(RichText::new(tr("✔ Braise est dans le menu Démarrer.")).color(pal().ok).small());
        }
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.settings.update_check, tr("Vérifier les mises à jour au démarrage"));
            if ui.add_enabled(self.update_rx.is_none(), egui::Button::new(tr("Vérifier maintenant")).small()).clicked() {
                self.check_updates(true);
            }
            ui.label(RichText::new(format!("Version {}", update::VERSION)).color(pal().weak).small());
        });
        match &self.install_msg {
            Some(Ok(m)) => {
                ui.label(RichText::new(m).color(pal().ok).small());
            }
            Some(Err(e)) => {
                ui.add(egui::Label::new(RichText::new(e).color(pal().err).small()).wrap());
            }
            None => {}
        }
    }

    fn voice_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(RichText::new(tr("Mode vocal")).strong().color(pal().accent));
        let miss = voice::missing(&self.settings.stt_model, &self.settings.tts_voice);
        if miss.is_empty() {
            ui.label(RichText::new(tr("Prêt : reconnaissance (whisper.cpp) et synthèse (Piper) installées.")).color(pal().ok));
        } else {
            ui.label(RichText::new(tr("À installer : {list}").replace("{list}", &miss.join(", "))).color(pal().run));
        }
        let pick = |ui: &mut egui::Ui, id: &str, value: &mut String, options: &[(&str, &'static str)]| {
            let current = options
                .iter()
                .find(|(k, _)| *k == value.as_str())
                .map(|(_, l)| tr(l).to_string())
                .unwrap_or(value.clone());
            egui::ComboBox::from_id_salt(id)
                .width(300.0)
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (k, l) in options {
                        ui.selectable_value(value, k.to_string(), tr(l));
                    }
                });
        };
        egui::Grid::new("voice_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label(tr("Reconnaissance"));
            pick(ui, "stt", &mut self.settings.stt_model, voice::STT_MODELS);
            ui.end_row();
            ui.label(tr("Langue parlée"));
            pick(ui, "lang", &mut self.settings.voice_lang, voice::LANGS);
            ui.end_row();
            ui.label(tr("Voix de Braise"));
            pick(ui, "tts", &mut self.settings.tts_voice, voice::VOICES);
            ui.end_row();
            ui.label(tr("Vitesse de la voix"));
            ui.add(egui::Slider::new(&mut self.settings.tts_speed, 0.7..=1.5));
            ui.end_row();
            ui.label(tr("Écoute"));
            ui.vertical(|ui| {
                ui.radio_value(&mut self.settings.voice_ptt, false, tr("Automatique (je détecte quand tu parles)"));
                ui.radio_value(&mut self.settings.voice_ptt, true, tr("Appuyer pour parler (maintenir Espace)"));
            });
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut self.settings.voice_barge_in, tr("J'ai un casque : je peux couper Braise en parlant"))
                .on_hover_text(tr("Sans casque, le micro entend Braise parler : laisse décoché."));
            ui.end_row();
        });
        match self.voice_inst.state() {
            voice::InstallState::Busy { what, done, total } => {
                ui.label(RichText::new(&what).color(pal().run));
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
                if ui.button(tr("Annuler")).clicked() {
                    self.voice_inst.cancel();
                }
            }
            voice::InstallState::Error(e) => {
                ui.add(egui::Label::new(RichText::new(format!("✖ {e}")).color(pal().err)).wrap());
            }
            voice::InstallState::Idle => {}
        }
        if !miss.is_empty()
            && ui
                .add_enabled(!self.voice_inst.is_busy(), egui::Button::new(tr("Installer le mode vocal")))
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
                ui.label(RichText::new(what).color(pal().run));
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
                if ui.button(tr("Annuler")).clicked() {
                    self.engine.cancel();
                }
            }
            EngineState::Starting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(tr("Chargement du modèle sur la carte graphique…")).color(pal().run));
                });
            }
            EngineState::Running { port } => {
                ui.label(RichText::new(tr("● Moteur prêt (port local {port})").replace("{port}", &port.to_string())).color(pal().ok));
            }
            EngineState::Error(e) => {
                ui.add(egui::Label::new(RichText::new(format!("✖ {e}")).color(pal().err)).wrap());
            }
            EngineState::Idle => {
                ui.label(RichText::new(tr("Moteur arrêté")).color(pal().weak));
            }
        }
        ui.add_space(6.0);

        // Étape 1 : llama.cpp
        ui.label(RichText::new(tr("1. Moteur llama.cpp (Vulkan : AMD, NVIDIA, Intel)")).strong().color(pal().accent));
        ui.horizontal(|ui| {
            match engine::installed_version() {
                Some(v) if engine::server_exe().is_some() => {
                    ui.label(RichText::new(tr("Installé ({v})").replace("{v}", &v)).color(pal().ok));
                    if ui.add_enabled(!busy, egui::Button::new(tr("Mettre à jour")).small()).clicked() {
                        self.engine.stop();
                        self.engine.install_llama(ctx);
                    }
                }
                _ => {
                    ui.label(RichText::new(tr("Non installé")).color(pal().err));
                    if ui.add_enabled(!busy, egui::Button::new(tr("Installer (≈ 50 Mo)"))).clicked() {
                        self.engine.install_llama(ctx);
                    }
                }
            }
        });
        ui.add_space(8.0);

        // Étape 2 : modèle
        ui.label(RichText::new(tr("2. Modèle")).strong().color(pal().accent));
        let current = PathBuf::from(&self.settings.model_path);
        if current.is_file() {
            ui.label(RichText::new(tr("Choisi : {path}").replace("{path}", &current.display().to_string())).color(pal().ok).small());
        } else {
            ui.label(RichText::new(tr("Aucun modèle choisi")).color(pal().err));
        }
        ui.horizontal(|ui| {
            ui.label(tr("Déjà sur ton PC :"));
            egui::ComboBox::from_id_salt("local_models")
                .width(330.0)
                .selected_text(
                    current.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or("—".into()),
                )
                .show_ui(ui, |ui| {
                    if self.local_models.is_empty() {
                        ui.label(tr("(aucun fichier .gguf trouvé)"));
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
            if ui.small_button("↻").on_hover_text(tr("Rechercher à nouveau")).clicked() {
                self.local_models = engine::local_models();
            }
            if ui.small_button(tr("Fichier…")).clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter(tr("Modèle GGUF"), &["gguf"]).pick_file() {
                    self.settings.model_path = p.display().to_string();
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button(RichText::new(tr("Catalogue de modèles")).strong()).clicked() {
                self.catalog.open = true;
            }
            ui.label(RichText::new(tr("conseils selon ton PC, recherche, modèles installés")).color(pal().weak).small());
        });
        egui::CollapsingHeader::new(tr("Télécharger un fichier précis")).id_salt("manual_download").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(tr("Dépôt"));
            ui.add(TextEdit::singleline(&mut self.settings.hf_repo).desired_width(260.0));
            if ui.small_button(tr("Lister les fichiers")).clicked() {
                self.engine.fetch_remote_files(&self.settings.hf_repo, ctx);
            }
        });
        let (files, err) = self.engine.remote_files();
        if let Some(e) = err {
            ui.label(RichText::new(e).color(pal().err).small());
        }
        ui.horizontal(|ui| {
            ui.label(tr("Fichier"));
            let size = files.iter().find(|f| f.name == self.settings.hf_file).map(|f| f.size);
            egui::ComboBox::from_id_salt("remote_files")
                .width(330.0)
                .selected_text(match size {
                    Some(s) => format!("{}  ·  {}", self.settings.hf_file, engine::fmt_size(s)),
                    None => self.settings.hf_file.clone(),
                })
                .show_ui(ui, |ui| {
                    if files.is_empty() {
                        ui.label(tr("(clique sur « Lister les fichiers »)"));
                    }
                    for f in &files {
                        ui.selectable_value(
                            &mut self.settings.hf_file,
                            f.name.clone(),
                            format!("{}  ·  {}", f.name, engine::fmt_size(f.size)),
                        );
                    }
                });
            if ui.add_enabled(!busy, egui::Button::new(tr("Télécharger"))).clicked() {
                self.engine.stop();
                self.engine.download_model(&self.settings.hf_repo, &self.settings.hf_file, ctx);
            }
        });
        ui.label(
            RichText::new(tr("Le téléchargement reprend où il s'est arrêté si tu l'interromps.")).color(pal().weak).small(),
        );
        });

        // Vision
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.settings.vision, tr("Vision (le modèle peut lire tes images)"));
            match self.mmproj() {
                Some(p) => {
                    ui.label(RichText::new(tr("✔ installée")).color(pal().ok)).on_hover_text(p.display().to_string());
                }
                None if self.settings.vision => {
                    if ui
                        .add_enabled(!busy, egui::Button::new(tr("Télécharger la vision (610 Mo)")).small())
                        .on_hover_text(tr("Fichier mmproj-F16.gguf du dépôt choisi ci-dessus"))
                        .clicked()
                    {
                        self.engine.stop();
                        self.engine.download_model(&self.settings.hf_repo, "mmproj-F16.gguf", ctx);
                    }
                    if ui.small_button(tr("Fichier…")).on_hover_text(tr("Choisir un fichier mmproj .gguf")).clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("mmproj GGUF", &["gguf"]).pick_file() {
                            self.settings.mmproj_path = p.display().to_string();
                        }
                    }
                }
                None => {}
            }
        });
        ui.label(
            RichText::new(tr("La vision occupe ≈ 0,6 Go de mémoire vidéo en plus. Redémarre le moteur après l'avoir activée."))
                .color(pal().weak)
                .small(),
        );
        ui.add_space(8.0);

        // Étape 3 : lancement
        ui.label(RichText::new(tr("3. Lancement")).strong().color(pal().accent));
        egui::Grid::new("engine_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label(tr("Contexte (tokens)"));
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut self.settings.ctx_size).range(2048..=262144).speed(512));
                for (label, n) in [("32k", 32768u32), ("48k", 49152), ("64k", 65536)] {
                    if ui
                        .selectable_label(self.settings.ctx_size == n, label)
                        .on_hover_text(tr("Plus de contexte = mémoire du modèle plus grande, mais plus de VRAM"))
                        .clicked()
                    {
                        self.settings.ctx_size = n;
                    }
                }
            });
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut self.settings.kv_quant, tr("Compresser le cache (≈ 2× plus de contexte pour la même VRAM)"))
                .on_hover_text(i18n::pick(
                    "Cache KV en 8 bits + flash attention. Perte de qualité négligeable.\n\
                     Avec 20 Go de VRAM, permet environ 64k tokens de contexte au lieu de 32k.\n\
                     Si le moteur refuse de démarrer, décoche cette option.",
                    "8-bit KV cache + flash attention. Negligible quality loss.\n\
                     With 20 GB of VRAM, allows about 64k tokens of context instead of 32k.\n\
                     If the engine refuses to start, uncheck this option.",
                ));
            ui.end_row();
            ui.label(tr("Accélération"));
            ui.horizontal(|ui| {
                let draft = engine::find_draft(&PathBuf::from(&self.settings.model_path));
                let label = |k: &str| match k {
                    "draft" => tr("Brouillon (dspark)"),
                    "ngram" => tr("Répétitions (ngram)"),
                    "off" => tr("Aucune"),
                    _ => tr("Automatique"),
                };
                egui::ComboBox::from_id_salt("spec_mode")
                    .selected_text(label(&self.settings.spec_mode))
                    .show_ui(ui, |ui| {
                        for k in ["auto", "draft", "ngram", "off"] {
                            ui.selectable_value(&mut self.settings.spec_mode, k.to_string(), label(k));
                        }
                    })
                    .response
                    .on_hover_text(i18n::pick(
                        "Décodage spéculatif : un brouillon propose plusieurs tokens, le modèle les valide d'un coup.\n\
                         • Brouillon : petit modèle dspark (0,5 Go), génération souvent 1,5 à 2,5× plus rapide.\n\
                         • Répétitions : sans modèle en plus, accélère surtout la réécriture de code.\n\
                         • Automatique : le brouillon s'il est installé, sinon les répétitions.\n\
                         Redémarre le moteur après un changement. S'il refuse de démarrer, choisis « Aucune ».",
                        "Speculative decoding: a draft proposes several tokens, the model validates them at once.\n\
                         • Draft: small dspark model (0.5 GB), generation often 1.5 to 2.5× faster.\n\
                         • Repetitions: no extra model, mostly speeds up code rewriting.\n\
                         • Automatic: the draft if installed, otherwise repetitions.\n\
                         Restart the engine after a change. If it refuses to start, choose “None”.",
                    ));
                match draft {
                    Some(_) => {
                        ui.label(RichText::new(tr("✅ brouillon installé")).color(pal().ok).small());
                    }
                    None => {
                        if ui
                            .add_enabled(!busy, egui::Button::new(tr("Télécharger le brouillon (0,5 Go)")).small())
                            .on_hover_text(tr("Fichier dspark-Inkling-2-Mini-Q8_0.gguf du dépôt unsloth, rangé à côté du modèle."))
                            .clicked()
                        {
                            self.engine.stop();
                            self.engine.download_model(&self.settings.hf_repo, "dspark-Inkling-2-Mini-Q8_0.gguf", ctx);
                        }
                    }
                }
            });
            ui.end_row();
            ui.label(tr("Couches sur le GPU"));
            ui.horizontal(|ui| {
                let mut auto = self.settings.gpu_layers < 0;
                if ui
                    .checkbox(&mut auto, tr("Automatique"))
                    .on_hover_text(tr("llama.cpp met ce qu'il peut sur la carte graphique et le reste en mémoire vive."))
                    .changed()
                {
                    self.settings.gpu_layers = if auto { -1 } else { 999 };
                }
                if !auto {
                    ui.add(egui::DragValue::new(&mut self.settings.gpu_layers).range(0..=999))
                        .on_hover_text(tr("999 = tout sur la carte graphique. Baisse si la VRAM manque."));
                }
            });
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut self.settings.autostart, tr("Démarrer le moteur à l'ouverture de Braise"));
            ui.end_row();
        });
        ui.horizontal(|ui| {
            let ready = engine::server_exe().is_some() && current.is_file();
            match state {
                EngineState::Running { .. } | EngineState::Starting => {
                    if ui.button(tr("Arrêter le moteur")).clicked() {
                        self.engine.stop();
                    }
                    if ui.button(tr("Redémarrer")).on_hover_text(tr("Applique les nouveaux réglages")).clicked() {
                        self.engine.stop();
                        self.start_engine(ctx);
                    }
                }
                _ => {
                    if ui
                        .add_enabled(ready && !busy, egui::Button::new(RichText::new(tr("Démarrer le moteur")).strong()))
                        .clicked()
                    {
                        self.settings.save();
                        self.start_engine(ctx);
                    }
                }
            }
        });
        egui::CollapsingHeader::new(tr("Journal du moteur"))
            .id_salt("engine_log_header")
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
                ui.label(tr("Serveur (API OpenAI)"));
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

                ui.label(tr("Modèle"));
                ui.horizontal(|ui| {
                    ui.add(TextEdit::singleline(&mut self.settings.model).desired_width(240.0));
                    if !self.models.is_empty() {
                        egui::ComboBox::from_id_salt("models")
                            .selected_text(tr("Choisir"))
                            .show_ui(ui, |ui| {
                                for m in &self.models {
                                    ui.selectable_value(&mut self.settings.model, m.clone(), m);
                                }
                            });
                    }
                });
                ui.end_row();

                ui.label(tr("Contexte du modèle (tokens)"));
                ui.add(egui::DragValue::new(&mut self.settings.ctx_size).range(2048..=1_048_576).speed(512))
                    .on_hover_text(tr("Doit correspondre à la longueur de contexte réglée dans LM Studio / Ollama.\nSert à la jauge « Mémoire » et à la compaction automatique."));
                ui.end_row();

                ui.label(tr("Clé API (optionnelle)"));
                ui.add(
                    TextEdit::singleline(&mut self.settings.api_key)
                        .password(true)
                        .desired_width(340.0),
                );
                ui.end_row();
            });
        ui.horizontal(|ui| {
            if ui.button(tr("Tester la connexion")).clicked() {
                self.test_connection();
            }
            match &self.conn_status {
                Some(Ok(s)) => ui.label(RichText::new(s).color(pal().ok)),
                Some(Err(e)) => ui.label(RichText::new(e).color(pal().err)),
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
                    mcp::shutdown();
                    self.voice = None;
                    update::restart(&exe);
                    std::process::exit(0);
                }
                Err(e) => self.install_msg = Some(Err(tr("Mise à jour impossible : {e}").replace("{e}", &e))),
            }
        }

        egui::Panel::top("top")
            .frame(egui::Frame::new().fill(pal().bg_deep).inner_margin(egui::Margin::symmetric(12, 8)))
            .show(ui, |ui| self.top_bar(ui));
        if let Some(rel) = self.update_avail.clone() {
            egui::Panel::top("update_banner")
                .frame(egui::Frame::new().fill(pal().card_warm).inner_margin(egui::Margin::symmetric(12, 6)))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(
                                tr("✨ Braise v{new} est disponible (tu as la v{cur}).")
                                    .replace("{new}", &rel.version)
                                    .replace("{cur}", update::VERSION),
                            )
                                .color(pal().accent)
                                .strong(),
                        );
                        if let Some(job) = &self.update_job {
                            let (d, t, _) = *job.lock().unwrap();
                            ui.spinner();
                            ui.label(format!(
                                "{} {}",
                                tr("Téléchargement…"),
                                if t > 0 { format!("{:.0} %", d as f64 / t as f64 * 100.0) } else { String::new() }
                            ));
                        } else {
                            if ui.button(RichText::new(tr("Mettre à jour et redémarrer")).strong()).clicked() {
                                self.start_update(&ctx);
                            }
                            if !rel.page.is_empty() {
                                ui.hyperlink_to(tr("Nouveautés"), &rel.page);
                            }
                            if ui.button(tr("Plus tard")).clicked() {
                                self.update_avail = None;
                            }
                        }
                    });
                    if let Some(Err(e)) = &self.install_msg {
                        ui.label(RichText::new(e).color(pal().err).small());
                    }
                    let _ = &rel.notes;
                });
        }
        if self.show_sidebar {
            egui::Panel::left("sidebar")
                .resizable(true)
                .default_size(240.0)
                .frame(egui::Frame::new().fill(pal().sidebar).inner_margin(egui::Margin::symmetric(8, 0)))
                .show(ui, |ui| self.sidebar(ui));
        }
        egui::Panel::bottom("bottom")
            .frame(egui::Frame::new().fill(pal().bg_deep).inner_margin(egui::Margin::symmetric(12, 4)))
            .show(ui, |ui| self.bottom_bar(ui));
        if self.tab == Tab::Code && self.settings.show_workspace {
            let cwd = self.cwd();
            let running = self.running();
            let ready = !self.settings.integrated || self.engine.base_url().is_some();
            let client = ready.then(|| self.client());
            let verify = self.verify_cmd();
            let mut action = None;
            egui::Panel::right("workspace")
                .resizable(true)
                .default_size(420.0)
                .frame(egui::Frame::new().fill(pal().sidebar).inner_margin(egui::Margin::symmetric(10, 0)))
                .show(ui, |ui| action = self.ws.show(ui, &cwd, running, client, verify));
            match action {
                Some(workspace::WsAction::Mention(path)) => {
                    if !self.input.is_empty() && !self.input.ends_with(' ') {
                        self.input.push(' ');
                    }
                    self.input.push_str(&format!("@{path} "));
                    self.focus_input = true;
                }
                Some(workspace::WsAction::Ask(text)) if !running => {
                    self.input = text;
                    self.send(&ctx, false);
                }
                _ => {}
            }
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(pal().bg).inner_margin(egui::Margin::symmetric(16, 0)))
            .show(ui, |ui| self.transcript(ui));

        if self.show_settings {
            self.settings_window(&ctx);
        }
        self.catalog_window(&ctx);
        let running = self.running();
        trace::window(&ctx, &mut self.show_trace, &self.trace, running);
        self.confirm_delete_window(&ctx);
        self.rewind_window(&ctx);
        if hovering {
            // indication visuelle pendant qu'on glisse des fichiers
            let rect = ctx.content_rect();
            let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
            p.rect_filled(rect, 0.0, Color32::from_black_alpha(150));
            p.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                tr("Dépose tes fichiers ou images ici"),
                FontId::proportional(24.0),
                pal().accent,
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
        mcp::shutdown();
    }
}

// ----------------------------------------------------------------- rendu

/// Action déclenchée depuis un élément de la conversation.
enum EntryAction {
    /// Annuler les modifications de ce tour
    Undo(u64),
    /// Revenir à ce message
    Rewind(usize),
    /// Lire ce texte à voix haute
    Speak(String),
}

/// Affiche un élément de la conversation.
/// `back` : message auquel revenir depuis cet élément.
fn render_entry(ui: &mut egui::Ui, e: &Entry, live: bool, running: bool, back: Option<usize>) -> Option<EntryAction> {
    let mut undo = None;
    match e {
        Entry::Changes { turn, files, undone } => {
            egui::Frame::new()
                .fill(pal().card)
                .stroke(Stroke::new(1.0, pal().ok))
                .corner_radius(6.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let title = tr("✏ {n} fichier(s) modifié(s)").replace("{n}", &files.len().to_string());
                        ui.label(RichText::new(title).color(if *undone { pal().weak } else { pal().ok }).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if *undone {
                                ui.label(RichText::new(tr("annulé")).color(pal().weak).italics());
                            } else if ui
                                .add_enabled(!running, egui::Button::new(tr("↶ Annuler ces modifications")))
                                .on_hover_text(tr("Remet ces fichiers exactement dans leur état d'avant cette réponse.\n(Les effets des commandes lancées ne sont pas annulés.)"))
                                .clicked()
                            {
                                undo = Some(EntryAction::Undo(*turn));
                            }
                        });
                    });
                    for f in files {
                        ui.label(RichText::new(f).monospace().small().color(pal().weak));
                    }
                });
        }
        Entry::User(t) => {
            egui::Frame::new()
                .fill(pal().user_bg)
                .corner_radius(8.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_top(|ui| {
                        ui.label(RichText::new(">").color(pal().accent).strong().monospace());
                        let w = ui.available_width() - 34.0;
                        ui.vertical(|ui| {
                            ui.set_width(w);
                            ui.add(egui::Label::new(t.as_str()).wrap());
                        });
                        if let Some(i) = back {
                            if ui
                                .add(egui::Button::new(RichText::new("↶").color(pal().weak)).frame(false))
                                .on_hover_text(tr("Revenir à ce message : le modifier, le relancer ou partir sur une copie"))
                                .clicked()
                            {
                                undo = Some(EntryAction::Rewind(i));
                            }
                        }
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
                egui::CollapsingHeader::new(RichText::new(tr("Réflexion")).color(pal().weak).italics())
                    .id_salt(reasoning.as_ptr() as usize)
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.label(RichText::new(reasoning.trim()).color(pal().weak).italics());
                    });
            }
            if !body.trim().is_empty() {
                ui.horizontal_top(|ui| {
                    ui.label(RichText::new("●").color(if live { pal().run } else { pal().accent }));
                    ui.vertical(|ui| {
                        markdown(ui, body.trim());
                        if !live {
                            ui.horizontal(|ui| {
                                let speaking = voice::is_speaking();
                                let (icon, tip) = if speaking { ("⏹", tr("Arrêter la lecture")) } else { ("🔊", tr("Lire à voix haute")) };
                                let small = |t: &str| egui::Button::new(RichText::new(t).small().color(pal().weak)).frame(false);
                                if ui.add(small(icon)).on_hover_text(tip).clicked() {
                                    undo = Some(EntryAction::Speak(if speaking { String::new() } else { body.trim().to_string() }));
                                }
                                if let Some(i) = back {
                                    if ui.add(small("↻")).on_hover_text(tr("Refaire cette réponse")).clicked() {
                                        undo = Some(EntryAction::Rewind(i));
                                    }
                                }
                            });
                        }
                    });
                });
            }
        }
        Entry::Tool { id, name, args, output, is_error } => {
            let color = match (output, is_error) {
                (None, _) => pal().run,
                (Some(_), true) => pal().err,
                (Some(_), false) => pal().ok,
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
                    let head = if n > 1 { format!("{first}  {}", tr("(+{n} lignes)").replace("{n}", &(n - 1).to_string())) } else { first };
                    egui::CollapsingHeader::new(
                        RichText::new(head).color(if *is_error { pal().err } else { pal().weak }).monospace().small(),
                    )
                    .id_salt(("tool", id.as_str()))
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.label(RichText::new("Arguments").color(pal().weak).small());
                        code_block(ui, &serde_json::to_string_pretty(args).unwrap_or_default());
                        ui.label(RichText::new(tr("Résultat")).color(pal().weak).small());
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
                ui.label(RichText::new("✖").color(pal().err));
                ui.add(egui::Label::new(RichText::new(t).color(pal().err)).wrap());
            });
        }
        Entry::Info(t) => {
            ui.add(egui::Label::new(RichText::new(t).color(pal().weak).italics()).wrap());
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
            egui::Frame::new().fill(pal().bg_deep).corner_radius(6.0).inner_margin(8.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                for l in s("old_string").lines() {
                    ui.label(RichText::new(format!("- {l}")).monospace().color(pal().err));
                }
                for l in s("new_string").lines() {
                    ui.label(RichText::new(format!("+ {l}")).monospace().color(pal().ok));
                }
            });
        }
        "write_file" => {
            let c = s("content");
            let n = c.lines().count();
            let mut preview: String = c.lines().take(80).collect::<Vec<_>>().join("\n");
            if n > 80 {
                preview.push_str(&tr("\n… ({n} lignes au total)").replace("{n}", &n.to_string()));
            }
            code_block(ui, &preview);
        }
        "run_command" => code_block(ui, &s("command")),
        _ => code_block(ui, &serde_json::to_string_pretty(args).unwrap_or_default()),
    }
}

fn code_block(ui: &mut egui::Ui, code: &str) {
    egui::Frame::new()
        .fill(pal().bg_deep)
        .corner_radius(6.0)
        .inner_margin(8.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(code.trim_end()).monospace()).wrap());
        })
        .response
        .context_menu(|ui| {
            if ui.button(tr("Copier")).clicked() {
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
            ui.label(RichText::new(h).strong().size(16.5).color(theme::strong()));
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
    let normal = TextFormat { font_id: FontId::proportional(14.5), color: pal().text, ..Default::default() };
    let bold = TextFormat { color: theme::strong(), ..normal.clone() };
    let code = TextFormat {
        font_id: FontId::monospace(13.5),
        color: pal().code,
        background: pal().bg_deep,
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
            marks: Vec::new(),
            history: vec![
                ChatMessage::System("sys".into()),
                ChatMessage::User("salut".into()),
                ChatMessage::Assistant {
                    content: String::new(),
                    tool_calls: vec![llm::ToolCall { id: "c1".into(), name: "read_file".into(), arguments: "{\"path\":\"a\"}".into() }],
                    reasoning: String::new(),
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
