//! Panneau de droite : Modifications (Git), Fichiers, Terminal, Problèmes.

use crate::git::{self, Checkpoint, FileChange};
use crate::i18n::{pick, tr};
use crate::llm::{ChatMessage, Client};
use crate::store;
use crate::theme::p as pal;
use crate::tools;
use eframe::egui::{self, Color32, RichText, ScrollArea, TextEdit};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
pub enum WsTab {
    Changes,
    Files,
    Terminal,
    Problems,
}

/// Ce que le panneau demande à l'application principale.
pub enum WsAction {
    /// Ajouter « @chemin » dans la zone de saisie
    Mention(String),
    /// Envoyer ce message à Braise (ex. corriger des erreurs)
    Ask(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub file: String,
    pub line: usize,
    pub message: String,
    pub error: bool,
}

struct Snapshot {
    is_repo: bool,
    status: Vec<FileChange>,
    checkpoints: Vec<Checkpoint>,
}

pub struct Workspace {
    pub tab: WsTab,
    // --- Modifications
    snap: Option<Snapshot>,
    snap_rx: Option<Receiver<Snapshot>>,
    snap_at: Option<Instant>,
    snap_dir: PathBuf,
    selected: Option<FileChange>,
    diff: String,
    confirm_revert: Option<String>,
    confirm_restore: Option<Checkpoint>,
    commit_msg: String,
    commit_rx: Option<Receiver<Result<String, String>>>,
    msg: Option<Result<String, String>>,
    // --- Fichiers
    files: Vec<String>,
    files_at: Option<Instant>,
    filter: String,
    open: Option<(String, String)>,
    open_line: Option<usize>,
    // --- Terminal
    term_input: String,
    term_rx: Option<Receiver<()>>,
    // --- Problèmes
    problems: Vec<Problem>,
    problems_rx: Option<Receiver<String>>,
    problems_raw: String,
    problems_ran: bool,
}

impl Default for Workspace {
    fn default() -> Self {
        Self {
            tab: WsTab::Changes,
            snap: None,
            snap_rx: None,
            snap_at: None,
            snap_dir: PathBuf::new(),
            selected: None,
            diff: String::new(),
            confirm_revert: None,
            confirm_restore: None,
            commit_msg: String::new(),
            commit_rx: None,
            msg: None,
            files: Vec::new(),
            files_at: None,
            filter: String::new(),
            open: None,
            open_line: None,
            term_input: String::new(),
            term_rx: None,
            problems: Vec::new(),
            problems_rx: None,
            problems_raw: String::new(),
            problems_ran: false,
        }
    }
}

/// Ouvre un fichier ou un dossier avec l'application par défaut du système.
pub fn open_external(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .creation_flags(0x0800_0000)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

/// Repère les erreurs « fichier:ligne » dans la sortie d'un compilateur ou d'un linter.
pub fn parse_problems(out: &str, root: &Path) -> Vec<Problem> {
    let mut res: Vec<Problem> = Vec::new();
    let rust_head = regex::Regex::new(r"^(error|warning)(\[\w+\])?: (.+)$").unwrap();
    let rust_loc = regex::Regex::new(r"^\s*--> (.+?):(\d+):\d+").unwrap();
    // tsc / msbuild : chemin(ligne,col): error TS1234: message
    let paren = regex::Regex::new(r"^(.+?)\((\d+),\d+\): (error|warning)[^:]*: (.+)$").unwrap();
    // gcc, eslint compact, python, go : chemin:ligne:col: [error|warning:] message
    let colon = regex::Regex::new(r"^(.+?\.[A-Za-z0-9]+):(\d+):(?:\d+:)?\s*(?:(error|warning|Error|Warning)\b:?)?\s*(.+)$").unwrap();
    let mut pending: Option<(bool, String)> = None;
    let exists = |f: &str| {
        let p = Path::new(f);
        if p.is_absolute() { p.exists() } else { root.join(p).exists() }
    };
    let rel = |f: &str| {
        let p = Path::new(f);
        p.strip_prefix(root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_else(|_| f.replace('\\', "/"))
    };
    for line in out.lines() {
        let line = line.trim_end();
        if let Some(c) = rust_head.captures(line) {
            let msg = c[3].to_string();
            if msg.starts_with("could not compile") || msg.contains("generated") && msg.contains("warning") {
                pending = None;
            } else {
                pending = Some((&c[1] == "error", msg));
            }
            continue;
        }
        if let Some(c) = rust_loc.captures(line) {
            if let Some((error, message)) = pending.take() {
                res.push(Problem { file: rel(&c[1]), line: c[2].parse().unwrap_or(1), message, error });
            }
            continue;
        }
        if let Some(c) = paren.captures(line) {
            if exists(&c[1]) {
                res.push(Problem { file: rel(&c[1]), line: c[2].parse().unwrap_or(1), message: c[4].to_string(), error: &c[3] == "error" });
            }
            continue;
        }
        if let Some(c) = colon.captures(line) {
            if exists(&c[1]) {
                let error = !c.get(3).is_some_and(|m| m.as_str().eq_ignore_ascii_case("warning"));
                res.push(Problem { file: rel(&c[1]), line: c[2].parse().unwrap_or(1), message: c[4].trim().to_string(), error });
            }
        }
    }
    res.dedup();
    res.truncate(200);
    res
}

fn status_color(s: char) -> Color32 {
    match s {
        'A' => pal().ok,
        'D' => pal().err,
        _ => pal().run,
    }
}

fn diff_view(ui: &mut egui::Ui, diff: &str) {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    for line in diff.lines().take(4000) {
        let (color, bg) = if line.starts_with("+++") || line.starts_with("---") || line.starts_with("diff ") || line.starts_with("index ") {
            (pal().weak, Color32::TRANSPARENT)
        } else if line.starts_with('+') {
            (pal().ok, pal().ok.gamma_multiply(0.12))
        } else if line.starts_with('-') {
            (pal().err, pal().err.gamma_multiply(0.12))
        } else if line.starts_with("@@") {
            (pal().info, Color32::TRANSPARENT)
        } else {
            (pal().text, Color32::TRANSPARENT)
        };
        job.append(
            &format!("{line}\n"),
            0.0,
            egui::TextFormat { font_id: font.clone(), color, background: bg, ..Default::default() },
        );
    }
    ui.add(egui::Label::new(job).selectable(true).extend());
}

fn language_of(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "rs" => "rs",
        "py" => "py",
        "js" | "mjs" | "cjs" | "jsx" => "js",
        "ts" | "tsx" => "ts",
        "json" => "json",
        "toml" => "toml",
        "yml" | "yaml" => "yaml",
        "c" | "h" => "c",
        "cpp" | "hpp" | "cc" => "cpp",
        "sh" | "bash" => "sh",
        "sql" => "sql",
        _ => "txt",
    }
}

impl Workspace {
    /// Force le rafraîchissement de l'état Git (après une tâche, un commit…).
    pub fn refresh(&mut self) {
        self.snap_at = None;
        self.files_at = None;
    }

    fn poll_snapshot(&mut self, cwd: &Path, ctx: &egui::Context) {
        if let Some(rx) = &self.snap_rx {
            if let Ok(s) = rx.try_recv() {
                // le fichier sélectionné a peut-être changé
                if let Some(sel) = &self.selected {
                    match s.status.iter().find(|f| f.path == sel.path) {
                        Some(f) => self.diff = git::diff_file(cwd, f),
                        None => {
                            self.selected = None;
                            self.diff.clear();
                        }
                    }
                }
                self.snap = Some(s);
                self.snap_rx = None;
            }
        }
        let stale = self.snap_dir != cwd || self.snap_at.is_none_or(|t| t.elapsed() > Duration::from_secs(3));
        if stale && self.snap_rx.is_none() {
            if self.snap_dir != cwd {
                self.snap = None;
                self.selected = None;
                self.diff.clear();
                self.open = None;
                self.problems.clear();
                self.problems_ran = false;
            }
            self.snap_dir = cwd.to_path_buf();
            self.snap_at = Some(Instant::now());
            let (tx, rx) = channel();
            let dir = cwd.to_path_buf();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let is_repo = git::is_repo(&dir);
                let s = Snapshot {
                    is_repo,
                    status: if is_repo { git::status(&dir) } else { Vec::new() },
                    checkpoints: if is_repo { git::checkpoints(&dir) } else { Vec::new() },
                };
                let _ = tx.send(s);
                ctx.request_repaint();
            });
            self.snap_rx = Some(rx);
        }
    }

    /// Nombre de fichiers modifiés (pour le badge du bouton).
    pub fn change_count(&self) -> usize {
        self.snap.as_ref().map(|s| s.status.len()).unwrap_or(0)
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        cwd: &Path,
        running: bool,
        client: Option<Client>,
        verify_cmd: Option<String>,
    ) -> Option<WsAction> {
        let ctx = ui.ctx().clone();
        self.poll_snapshot(cwd, &ctx);
        let mut action = None;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let n = self.change_count();
            let tabs = [
                (WsTab::Changes, if n > 0 { format!("{} ({n})", tr("Modifications")) } else { tr("Modifications").into() }),
                (WsTab::Files, tr("Fichiers").into()),
                (WsTab::Terminal, tr("Terminal").into()),
                (
                    WsTab::Problems,
                    if self.problems.is_empty() {
                        tr("Problèmes").into()
                    } else {
                        format!("{} ({})", tr("Problèmes"), self.problems.len())
                    },
                ),
            ];
            for (t, label) in tabs {
                let sel = self.tab == t;
                let text = RichText::new(label).color(if sel { crate::theme::strong() } else { pal().weak });
                if ui
                    .add(egui::Button::new(text).fill(if sel { pal().accent_dim } else { Color32::TRANSPARENT }).corner_radius(6.0))
                    .clicked()
                {
                    self.tab = t;
                }
            }
        });
        ui.separator();
        match self.tab {
            WsTab::Changes => self.changes_tab(ui, cwd, running, client),
            WsTab::Files => action = self.files_tab(ui, cwd),
            WsTab::Terminal => self.terminal_tab(ui, cwd, running),
            WsTab::Problems => action = self.problems_tab(ui, cwd, running, verify_cmd),
        }
        action
    }

    // ------------------------------------------------------------------ Modifications

    fn changes_tab(&mut self, ui: &mut egui::Ui, cwd: &Path, running: bool, client: Option<Client>) {
        if !git::available() {
            ui.label(RichText::new(tr("Git n'est pas installé : installe-le (git-scm.com) pour suivre les modifications et créer des points de sauvegarde.")).color(pal().weak));
            return;
        }
        let Some(snap) = &self.snap else {
            ui.spinner();
            return;
        };
        if !snap.is_repo {
            ui.label(RichText::new(tr("Ce dossier n'est pas suivi par Git.")).color(pal().weak));
            ui.label(RichText::new(pick(
                "Avec Git, Braise prend un point de sauvegarde avant chaque tâche : tu peux revenir en arrière à tout moment, \
                 voir chaque modification et commiter.",
                "With Git, Braise takes a checkpoint before each task: you can roll back at any time, \
                 see every change and commit.",
            )).small().color(pal().weak));
            if ui.add_enabled(!running, egui::Button::new(tr("Initialiser Git dans ce dossier"))).clicked() {
                self.msg = Some(git::init(cwd).map(|_| tr("Dépôt Git créé.").into()));
                self.refresh();
            }
            self.message(ui);
            return;
        }
        let status = snap.status.clone();
        let checkpoints = snap.checkpoints.clone();

        // --- liste des fichiers modifiés
        if status.is_empty() {
            ui.label(RichText::new(tr("✔ Aucune modification depuis le dernier commit.")).color(pal().ok));
        }
        let mut select = None;
        let mut revert = None;
        ScrollArea::vertical().id_salt("ws_status").max_height(160.0).show(ui, |ui| {
            for f in &status {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(f.status.to_string()).monospace().strong().color(status_color(f.status)));
                    let sel = self.selected.as_ref().is_some_and(|s| s.path == f.path);
                    if ui.selectable_label(sel, RichText::new(&f.path).monospace().small()).clicked() {
                        select = Some(f.clone());
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.confirm_revert.as_deref() == Some(f.path.as_str()) {
                            if ui.small_button(RichText::new(tr("Confirmer")).color(pal().err)).clicked() {
                                revert = Some(f.clone());
                            }
                            if ui.small_button(tr("Non")).clicked() {
                                self.confirm_revert = None;
                            }
                        } else if ui
                            .add_enabled(!running, egui::Button::new("↶").small())
                            .on_hover_text(if f.untracked {
                                tr("Supprimer ce nouveau fichier")
                            } else {
                                tr("Annuler les changements de ce fichier (retour au dernier commit)")
                            })
                            .clicked()
                        {
                            self.confirm_revert = Some(f.path.clone());
                        }
                    });
                });
            }
        });
        if let Some(f) = select {
            self.diff = git::diff_file(cwd, &f);
            self.selected = Some(f);
        }
        if let Some(f) = revert {
            self.confirm_revert = None;
            self.msg = Some(git::revert_file(cwd, &f).map(|_| tr("{path} : changements annulés.").replace("{path}", &f.path)));
            if self.selected.as_ref().is_some_and(|s| s.path == f.path) {
                self.selected = None;
                self.diff.clear();
            }
            self.refresh();
        }

        // --- commit
        if !status.is_empty() {
            ui.add_space(4.0);
            if let Some(rx) = &self.commit_rx {
                if let Ok(r) = rx.try_recv() {
                    match r {
                        Ok(m) => self.commit_msg = m,
                        Err(e) => self.msg = Some(Err(e)),
                    }
                    self.commit_rx = None;
                }
            }
            ui.add(
                TextEdit::multiline(&mut self.commit_msg)
                    .hint_text(tr("Message du commit…"))
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal(|ui| {
                let busy = self.commit_rx.is_some();
                if ui
                    .add_enabled(!busy && !running && client.is_some(), egui::Button::new(tr("✨ Rédiger le message")))
                    .on_hover_text(tr("Le modèle lit les changements et propose un message de commit"))
                    .clicked()
                {
                    let (tx, rx) = channel();
                    let diff = git::diff_for_message(cwd);
                    let client = client.clone().unwrap();
                    let ctx = ui.ctx().clone();
                    std::thread::spawn(move || {
                        let msgs = [
                            ChatMessage::System(
                                "Tu écris des messages de commit Git : une première ligne courte (moins de 70 caractères, à l'impératif), \
                                 puis si utile une ligne vide et 1 à 4 puces qui expliquent le pourquoi. Réponds uniquement avec le message."
                                    .into(),
                            ),
                            ChatMessage::User(format!("Changements :\n{diff}")),
                        ];
                        let r = client.complete(&msgs, &AtomicBool::new(false)).map(|s| s.trim().trim_matches('`').trim().to_string());
                        let _ = tx.send(r);
                        ctx.request_repaint();
                    });
                    self.commit_rx = Some(rx);
                }
                if busy {
                    ui.spinner();
                }
                if ui
                    .add_enabled(!running && !self.commit_msg.trim().is_empty(), egui::Button::new(RichText::new(tr("✔ Commiter tout")).strong()))
                    .clicked()
                {
                    self.msg = Some(git::commit_all(cwd, self.commit_msg.trim()).map(|_| tr("Commit créé.").into()));
                    if matches!(self.msg, Some(Ok(_))) {
                        self.commit_msg.clear();
                        self.selected = None;
                        self.diff.clear();
                    }
                    self.refresh();
                }
            });
        }
        self.message(ui);

        // --- chronologie des points de sauvegarde
        ui.add_space(4.0);
        egui::CollapsingHeader::new(
            RichText::new(tr("🕘 Points de sauvegarde ({n})").replace("{n}", &checkpoints.len().to_string())).color(pal().accent),
        )
            .id_salt("ws_checkpoints")
            .default_open(false)
            .show(ui, |ui| {
                if checkpoints.is_empty() {
                    ui.label(RichText::new(tr("Braise en crée un avant chaque tâche de codage.")).small().color(pal().weak));
                }
                ScrollArea::vertical().id_salt("ws_cp").max_height(160.0).show(ui, |ui| {
                    for c in &checkpoints {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(store::ago(c.time)).small().color(pal().weak));
                            ui.label(RichText::new(&c.label).small()).on_hover_text(&c.sha);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add_enabled(!running, egui::Button::new(tr("Restaurer")).small())
                                    .on_hover_text(tr("Remet tout le dossier dans cet état (un point de sauvegarde de l'état actuel est pris avant)"))
                                    .clicked()
                                {
                                    self.confirm_restore = Some(c.clone());
                                }
                            });
                        });
                    }
                });
            });
        if let Some(c) = self.confirm_restore.clone() {
            egui::Frame::new().fill(pal().card_warm).corner_radius(6.0).inner_margin(8.0).show(ui, |ui| {
                ui.label(
                    tr("Remettre tout le dossier dans l'état « {label} » ({ago}) ?")
                        .replace("{label}", &c.label)
                        .replace("{ago}", &store::ago(c.time)),
                );
                ui.label(RichText::new(tr("Les fichiers créés depuis seront supprimés. L'état actuel est sauvegardé d'abord : tu pourras y revenir.")).small().color(pal().weak));
                ui.horizontal(|ui| {
                    if ui.button(RichText::new(tr("Restaurer")).color(pal().err)).clicked() {
                        self.msg = Some(git::restore(cwd, &c.sha).map(|n| tr("Dossier restauré ({n} fichier(s)).").replace("{n}", &n.to_string())));
                        self.confirm_restore = None;
                        self.selected = None;
                        self.diff.clear();
                        self.refresh();
                    }
                    if ui.button(tr("Annuler")).clicked() {
                        self.confirm_restore = None;
                    }
                });
            });
        }

        // --- diff du fichier sélectionné
        if let Some(sel) = &self.selected {
            ui.separator();
            ui.label(RichText::new(&sel.path).monospace().strong());
            ScrollArea::both().id_salt("ws_diff").auto_shrink([false, false]).show(ui, |ui| diff_view(ui, &self.diff));
        }
    }

    fn message(&mut self, ui: &mut egui::Ui) {
        match &self.msg {
            Some(Ok(m)) => {
                ui.label(RichText::new(m).color(pal().ok).small());
            }
            Some(Err(e)) => {
                ui.label(RichText::new(e).color(pal().err).small());
            }
            None => {}
        }
    }

    // ------------------------------------------------------------------ Fichiers

    fn files_tab(&mut self, ui: &mut egui::Ui, cwd: &Path) -> Option<WsAction> {
        if self.files_at.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
            self.files = tools::list_project_files(cwd, 5000);
            self.files_at = Some(Instant::now());
        }
        let mut action = None;
        ui.horizontal(|ui| {
            ui.add(TextEdit::singleline(&mut self.filter).hint_text(tr("🔍 Filtrer les fichiers…")).desired_width(f32::INFINITY));
        });
        let mut open = None;
        let height = if self.open.is_some() { ui.available_height() * 0.38 } else { ui.available_height() };
        ScrollArea::vertical().id_salt("ws_files").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            if self.files.is_empty() {
                ui.label(RichText::new(tr("Aucun fichier.")).color(pal().weak).small());
            }
            let q = self.filter.trim().to_lowercase();
            if !q.is_empty() {
                for f in self.files.iter().filter(|f| f.to_lowercase().contains(&q)).take(300) {
                    if ui.selectable_label(false, RichText::new(f).monospace().small()).clicked() {
                        open = Some(f.clone());
                    }
                }
            } else {
                // arborescence
                let mut tree: BTreeMap<String, Vec<String>> = BTreeMap::new();
                for f in &self.files {
                    let (dir, _) = f.rsplit_once('/').unwrap_or(("", f));
                    tree.entry(dir.to_string()).or_default().push(f.clone());
                }
                fn show_dir(ui: &mut egui::Ui, dir: &str, tree: &BTreeMap<String, Vec<String>>, open: &mut Option<String>) {
                    // sous-dossiers directs
                    let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
                    let mut subs: Vec<&str> = tree
                        .keys()
                        .filter_map(|k| k.strip_prefix(prefix.as_str()).filter(|_| k.as_str() != dir))
                        .filter(|rest| !rest.is_empty())
                        .map(|rest| rest.split('/').next().unwrap())
                        .collect();
                    subs.dedup();
                    for s in subs {
                        let full = format!("{prefix}{s}");
                        egui::CollapsingHeader::new(RichText::new(format!("📁 {s}")).small())
                            .id_salt(("dir", full.clone()))
                            .default_open(false)
                            .show(ui, |ui| show_dir(ui, &full, tree, open));
                    }
                    for f in tree.get(dir).into_iter().flatten() {
                        let name = f.rsplit('/').next().unwrap_or(f);
                        if ui.selectable_label(false, RichText::new(format!("📄 {name}")).small()).on_hover_text(f).clicked() {
                            *open = Some(f.clone());
                        }
                    }
                }
                show_dir(ui, "", &tree, &mut open);
            }
        });
        if let Some(f) = open {
            self.open_file(cwd, &f, None);
        }
        if let Some(path) = self.open.as_ref().map(|(p, _)| p.clone()) {
            ui.separator();
            let mut close = false;
            ui.horizontal(|ui| {
                ui.label(RichText::new(&path).monospace().strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("✖").on_hover_text(tr("Fermer")).clicked() {
                        close = true;
                    }
                    if ui.small_button(tr("Ouvrir")).on_hover_text(tr("Ouvrir avec l'éditeur du système")).clicked() {
                        open_external(&cwd.join(&path));
                    }
                    if ui.small_button(tr("@ Mentionner")).on_hover_text(tr("Joindre ce fichier au prochain message")).clicked() {
                        action = Some(WsAction::Mention(path.clone()));
                    }
                });
            });
            if close {
                self.open = None;
            }
            if let Some((path, text)) = &self.open {
                let theme = egui_extras::syntax_highlighting::CodeTheme::from_style(ui.style());
                let lang = language_of(path);
                let target = self.open_line.take();
                ScrollArea::both().id_salt(("ws_preview", path.clone())).auto_shrink([false, false]).show(ui, |ui| {
                    // numéros de ligne + code coloré
                    ui.horizontal_top(|ui| {
                        let n = text.lines().count().max(1);
                        let nums: String = (1..=n).map(|i| format!("{i}\n")).collect();
                        ui.label(RichText::new(nums).monospace().color(pal().weak));
                        let r = egui_extras::syntax_highlighting::code_view_ui(ui, &theme, text, lang);
                        if let Some(l) = target {
                            let y = r.rect.top() + (l.saturating_sub(1)) as f32 * r.rect.height() / n as f32;
                            ui.scroll_to_rect(egui::Rect::from_min_size(egui::pos2(r.rect.left(), y), egui::vec2(1.0, 40.0)), Some(egui::Align::Center));
                        }
                    });
                });
            }
        }
        action
    }

    fn open_file(&mut self, cwd: &Path, rel: &str, line: Option<usize>) {
        let p = cwd.join(rel);
        let text = match std::fs::metadata(&p) {
            Ok(m) if m.len() > 400_000 => tr("(fichier trop gros pour l'aperçu)").to_string(),
            _ => match std::fs::read(&p) {
                Ok(b) if b.iter().take(8000).any(|c| *c == 0) => tr("(fichier binaire)").to_string(),
                Ok(b) => String::from_utf8_lossy(&b).replace('\t', "    "),
                Err(e) => tr("(lecture impossible : {e})").replace("{e}", &e.to_string()),
            },
        };
        self.open = Some((rel.to_string(), text));
        self.open_line = line;
    }

    // ------------------------------------------------------------------ Terminal

    fn terminal_tab(&mut self, ui: &mut egui::Ui, cwd: &Path, running: bool) {
        if let Some(rx) = &self.term_rx {
            if rx.try_recv().is_ok() {
                self.term_rx = None;
            }
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Sortie des commandes lancées par Braise, en direct.")).small().color(pal().weak));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button(tr("Effacer")).clicked() {
                    tools::term_clear();
                }
            });
        });
        let h = ui.available_height() - 52.0;
        egui::Frame::new().fill(pal().bg_deep).corner_radius(6.0).inner_margin(6.0).show(ui, |ui| {
            ScrollArea::both()
                .id_salt("ws_term")
                .max_height(h.max(80.0))
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    let t = tools::term_text();
                    if t.is_empty() {
                        ui.label(RichText::new(tr("(rien pour l'instant)")).monospace().small().color(pal().weak));
                    } else {
                        ui.add(egui::Label::new(RichText::new(t).monospace().size(12.0)).selectable(true).extend());
                    }
                });
        });
        // Lancer sa propre commande dans le dossier du projet
        ui.horizontal(|ui| {
            ui.label(RichText::new(">").monospace().color(pal().accent));
            let busy = self.term_rx.is_some();
            let r = ui.add_enabled(
                !busy && !running,
                TextEdit::singleline(&mut self.term_input)
                    .hint_text(if cfg!(windows) { tr("commande PowerShell (Entrée)") } else { tr("commande (Entrée)") })
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY),
            );
            if busy {
                ui.spinner();
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.term_input.trim().is_empty() {
                let cmd = std::mem::take(&mut self.term_input);
                let dir = cwd.to_path_buf();
                let (tx, rx) = channel();
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let _ = tools::run_command(&serde_json::json!({"command": cmd, "timeout_secs": 600}), &dir, &AtomicBool::new(false));
                    let _ = tx.send(());
                    ctx.request_repaint();
                });
                self.term_rx = Some(rx);
                r.request_focus();
            }
        });
        if self.term_rx.is_some() || running {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }

    // ------------------------------------------------------------------ Problèmes

    /// Lance la vérification et remplit la liste des problèmes (aussi appelé après une tâche).
    pub fn run_check(&mut self, cwd: &Path, cmd: &str, ctx: &egui::Context) {
        if self.problems_rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let dir = cwd.to_path_buf();
        let cmd = cmd.to_string();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let out = tools::run_command(&serde_json::json!({"command": cmd, "timeout_secs": 600}), &dir, &AtomicBool::new(false))
                .unwrap_or_else(|e| e);
            let _ = tx.send(out);
            ctx.request_repaint();
        });
        self.problems_rx = Some(rx);
    }

    fn problems_tab(&mut self, ui: &mut egui::Ui, cwd: &Path, running: bool, verify_cmd: Option<String>) -> Option<WsAction> {
        if let Some(rx) = &self.problems_rx {
            if let Ok(out) = rx.try_recv() {
                self.problems = parse_problems(&out, cwd);
                self.problems_raw = out;
                self.problems_rx = None;
                self.problems_ran = true;
            }
        }
        let mut action = None;
        ui.horizontal(|ui| {
            match &verify_cmd {
                Some(cmd) => {
                    if ui
                        .add_enabled(self.problems_rx.is_none() && !running, egui::Button::new(tr("▶ Vérifier le projet")))
                        .on_hover_text(tr("Lance : {cmd}").replace("{cmd}", cmd))
                        .clicked()
                    {
                        self.run_check(cwd, cmd, ui.ctx());
                    }
                    ui.label(RichText::new(cmd).monospace().small().color(pal().weak));
                }
                None => {
                    ui.label(
                        RichText::new(tr("Aucune commande de vérification détectée (Moteur & réglages → Codage : qualité du code)."))
                            .small()
                            .color(pal().weak),
                    );
                }
            }
            if self.problems_rx.is_some() {
                ui.spinner();
            }
        });
        if self.problems_ran && self.problems.is_empty() {
            let ok = self.problems_raw.contains("Code de sortie : 0");
            ui.label(
                RichText::new(if ok { tr("✔ Aucun problème.") } else { tr("Aucune erreur localisée : voir la sortie complète.") })
                    .color(if ok { pal().ok } else { pal().run }),
            );
        }
        if !self.problems.is_empty() {
            let errors = self.problems.iter().filter(|p| p.error).count();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(
                        tr("{errors} erreur(s), {warnings} avertissement(s)")
                            .replace("{errors}", &errors.to_string())
                            .replace("{warnings}", &(self.problems.len() - errors).to_string()),
                    )
                    .strong(),
                );
                if errors > 0
                    && ui
                        .add_enabled(!running, egui::Button::new(tr("🔧 Demander à Braise de corriger")))
                        .clicked()
                {
                    let list: String = self
                        .problems
                        .iter()
                        .filter(|p| p.error)
                        .take(30)
                        .map(|p| format!("- {}:{} : {}\n", p.file, p.line, p.message))
                        .collect();
                    action = Some(WsAction::Ask(format!(
                        "{}\n{list}",
                        pick(
                            "La vérification du projet signale ces erreurs. Corrige-les, puis vérifie que tout compile :",
                            "The project check reports these errors. Fix them, then verify that everything builds:",
                        )
                    )));
                }
            });
        }
        let mut open = None;
        ScrollArea::vertical().id_salt("ws_problems").auto_shrink([false, false]).show(ui, |ui| {
            for p in &self.problems {
                let (icon, color) = if p.error { ("✖", pal().err) } else { ("⚠", pal().run) };
                ui.horizontal_top(|ui| {
                    ui.label(RichText::new(icon).color(color));
                    ui.vertical(|ui| {
                        if ui.link(RichText::new(format!("{}:{}", p.file, p.line)).monospace().small()).clicked() {
                            open = Some((p.file.clone(), p.line));
                        }
                        ui.add(egui::Label::new(RichText::new(&p.message).small()).wrap());
                    });
                });
            }
            if self.problems_ran && !self.problems_raw.is_empty() {
                egui::CollapsingHeader::new(RichText::new(tr("Sortie complète")).small().color(pal().weak))
                    .id_salt("ws_raw")
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(&self.problems_raw).monospace().size(11.5)).selectable(true));
                    });
            }
        });
        if let Some((f, line)) = open {
            self.open_file(cwd, &f, Some(line));
            self.tab = WsTab::Files;
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_compiler_errors() {
        let root = std::env::temp_dir().join(format!("braise_ws_{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main(){}").unwrap();
        std::fs::write(root.join("app.ts"), "x").unwrap();
        let out = "error[E0382]: borrow of moved value: `base`\n   --> src/main.rs:12:5\n\
                   warning: unused variable `x`\n  --> src/main.rs:3:9\n\
                   error: could not compile `braise`\n\
                   app.ts(4,10): error TS2304: Cannot find name 'foo'.\n\
                   nimporte quoi : sans fichier\n";
        let p = parse_problems(out, &root);
        assert_eq!(p.len(), 3, "{p:?}");
        assert_eq!(p[0], Problem { file: "src/main.rs".into(), line: 12, message: "borrow of moved value: `base`".into(), error: true });
        assert!(!p[1].error && p[1].line == 3);
        assert_eq!((p[2].file.as_str(), p[2].line, p[2].error), ("app.ts", 4, true));
        std::fs::remove_dir_all(&root).ok();
    }
}
