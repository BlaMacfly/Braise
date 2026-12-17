//! Moteur intégré : Braise télécharge llama.cpp (build Vulkan, marche sur AMD/NVIDIA/Intel)
//! et un modèle GGUF, puis lance `llama-server` en arrière-plan. Plus besoin de LM Studio.

use crate::i18n::tr;
use serde_json::Value;
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const UA: &str = "braise-local-assistant";
pub const MODEL_ALIAS: &str = "inkling-2-mini";

#[derive(Clone, PartialEq)]
pub enum State {
    Idle,
    Busy { what: String, done: u64, total: u64 },
    Starting,
    Running { port: u16 },
    Error(String),
}

#[derive(Clone)]
pub struct RemoteFile {
    pub name: String,
    pub size: u64,
}

struct Shared {
    state: State,
    log: VecDeque<String>,
    remote_files: Vec<RemoteFile>,
    remote_error: Option<String>,
    last_download: Option<PathBuf>,
}

pub struct Engine {
    shared: Arc<Mutex<Shared>>,
    child: Arc<Mutex<Option<Child>>>,
    cancel: Arc<AtomicBool>,
    /// Port du dernier lancement : réutilisé pour qu'une tâche en cours se reconnecte après une relance
    last_port: Mutex<Option<u16>>,
}

pub fn data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Braise")
}

pub fn models_dir() -> PathBuf {
    data_dir().join("models")
}

fn llama_dir() -> PathBuf {
    data_dir().join("llama.cpp")
}

fn exe_name() -> &'static str {
    if cfg!(windows) { "llama-server.exe" } else { "llama-server" }
}

/// Chemin de llama-server s'il est installé.
pub fn server_exe() -> Option<PathBuf> {
    find_file(&llama_dir(), exe_name())
}

/// Autre outil livré avec llama.cpp (sans l'extension).
pub fn tool_exe(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    find_file(&llama_dir(), &file)
}

pub fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for e in fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(f) = find_file(&p, name) {
                return Some(f);
            }
        } else if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return Some(p);
        }
    }
    None
}

pub fn installed_version() -> Option<String> {
    fs::read_to_string(llama_dir().join("version.txt"))
        .ok()
        .map(|s| s.trim().to_string())
}

/// Modèles GGUF déjà présents sur le PC (dossier Braise + LM Studio).
pub fn local_models() -> Vec<(PathBuf, u64)> {
    let mut roots = vec![models_dir()];
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join(".lmstudio").join("models"));
        roots.push(home.join(".cache").join("lm-studio").join("models"));
    }
    let mut out = Vec::new();
    for r in roots {
        collect_gguf(&r, &mut out, 0);
    }
    out.sort();
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

fn collect_gguf(dir: &Path, out: &mut Vec<(PathBuf, u64)>, depth: u32) {
    if depth > 5 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_gguf(&p, out, depth + 1);
        } else {
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            let is_part = name.contains("-of-") && !name.contains("-00001-of-");
            if name.ends_with(".gguf") && !name.starts_with("mmproj") && !name.contains("imatrix") && !is_part {
                let size = if name.contains("-00001-of-") {
                    model_parts(&p).iter().filter_map(|q| fs::metadata(q).ok()).map(|m| m.len()).sum()
                } else {
                    e.metadata().map(|m| m.len()).unwrap_or(0)
                };
                // Ignore les petits fichiers auxiliaires (draft models, etc.)
                if size > 1_000_000_000 {
                    out.push((p, size));
                }
            }
        }
    }
}

pub fn http() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .user_agent(UA)
        .connect_timeout(Duration::from_secs(20))
        .timeout(Option::<Duration>::None)
        .build()
        .expect("client HTTP")
}

impl Engine {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Mutex::new(Shared {
                state: State::Idle,
                log: VecDeque::new(),
                remote_files: Vec::new(),
                remote_error: None,
                last_download: None,
            })),
            child: Arc::new(Mutex::new(None)),
            cancel: Arc::new(AtomicBool::new(false)),
            last_port: Mutex::new(None),
        }
    }

    pub fn state(&self) -> State {
        self.shared.lock().unwrap().state.clone()
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.state(), State::Busy { .. } | State::Starting)
    }

    pub fn base_url(&self) -> Option<String> {
        match self.state() {
            State::Running { port } => Some(format!("http://127.0.0.1:{port}/v1")),
            _ => None,
        }
    }

    pub fn log_text(&self) -> String {
        self.shared.lock().unwrap().log.iter().cloned().collect::<Vec<_>>().join("\n")
    }

    pub fn remote_files(&self) -> (Vec<RemoteFile>, Option<String>) {
        let s = self.shared.lock().unwrap();
        (s.remote_files.clone(), s.remote_error.clone())
    }

    /// Chemin du dernier modèle téléchargé (à récupérer une fois par l'interface).
    pub fn take_downloaded(&self) -> Option<PathBuf> {
        self.shared.lock().unwrap().last_download.take()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn set(shared: &Arc<Mutex<Shared>>, st: State, ctx: &eframe::egui::Context) {
        shared.lock().unwrap().state = st;
        ctx.request_repaint();
    }

    fn log(shared: &Arc<Mutex<Shared>>, line: String) {
        let mut s = shared.lock().unwrap();
        s.log.push_back(line);
        while s.log.len() > 400 {
            s.log.pop_front();
        }
    }

    /// Récupère la liste des fichiers GGUF d'un dépôt Hugging Face.
    pub fn fetch_remote_files(&self, repo: &str, ctx: &eframe::egui::Context) {
        let shared = self.shared.clone();
        let repo = repo.trim().to_string();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let url = format!("https://huggingface.co/api/models/{repo}/tree/main?recursive=true");
            let res: Result<Vec<RemoteFile>, String> = (|| {
                let resp = http().get(&url).send().map_err(|e| tr("Hugging Face injoignable : {e}").replace("{e}", &e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(tr("Dépôt « {repo} » introuvable ({status})")
                        .replace("{repo}", &repo)
                        .replace("{status}", &resp.status().to_string()));
                }
                let v: Value = resp.json().map_err(|e| e.to_string())?;
                let mut files: Vec<RemoteFile> = v
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|f| {
                        let name = f["path"].as_str()?.to_string();
                        let lower = name.to_lowercase();
                        let size = f["size"].as_u64().unwrap_or(0);
                        let ok = lower.ends_with(".gguf")
                            && !lower.contains("mmproj")
                            && !lower.contains("imatrix")
                            && size > 1_000_000_000;
                        ok.then_some(RemoteFile { name, size })
                    })
                    .collect();
                files.sort_by_key(|f| f.size);
                Ok(files)
            })();
            let mut s = shared.lock().unwrap();
            match res {
                Ok(f) => {
                    s.remote_files = f;
                    s.remote_error = None;
                }
                Err(e) => s.remote_error = Some(e),
            }
            ctx.request_repaint();
        });
    }

    /// Télécharge et installe la dernière version Windows Vulkan de llama.cpp.
    pub fn install_llama(&self, ctx: &eframe::egui::Context) {
        if self.is_busy() {
            return;
        }
        self.cancel.store(false, Ordering::Relaxed);
        let shared = self.shared.clone();
        let cancel = self.cancel.clone();
        let ctx = ctx.clone();
        Self::set(&shared, busy(tr("Recherche de la dernière version de llama.cpp"), 0, 0), &ctx);
        std::thread::spawn(move || {
            let res = (|| -> Result<String, String> {
                let suffix = if cfg!(windows) { "bin-win-vulkan-x64.zip" } else { "bin-ubuntu-vulkan-x64.tar.gz" };
                let releases: Value = http()
                    .get("https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=15")
                    .send()
                    .and_then(|r| r.error_for_status())
                    .map_err(|e| tr("GitHub injoignable : {e}").replace("{e}", &e.to_string()))?
                    .json()
                    .map_err(|e| e.to_string())?;
                let (tag, url, size) = releases
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find_map(|r| {
                        let a = r["assets"].as_array()?.iter().find(|a| {
                            a["name"].as_str().is_some_and(|n| n.ends_with(suffix))
                        })?;
                        Some((
                            r["tag_name"].as_str()?.to_string(),
                            a["browser_download_url"].as_str()?.to_string(),
                            a["size"].as_u64().unwrap_or(0),
                        ))
                    })
                    .ok_or(tr("Aucune version Vulkan de llama.cpp trouvée sur GitHub"))?;

                let tmp = data_dir().join("download");
                fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
                let ext = if url.ends_with(".tar.gz") { "tar.gz" } else { "zip" };
                let zip_path = tmp.join(format!("llama-{tag}.{ext}"));
                let what = tr("Téléchargement de llama.cpp {tag}").replace("{tag}", &tag);
                download(&url, &zip_path, &cancel, &mut |d, t| {
                    Self::set(&shared, busy(&what, d, t.max(size)), &ctx)
                })?;

                Self::set(&shared, busy(tr("Décompression de llama.cpp"), 0, 0), &ctx);
                let dir = llama_dir();
                extract_zip(&zip_path, &dir)?;
                fs::write(dir.join("version.txt"), &tag).map_err(|e| e.to_string())?;
                let _ = fs::remove_file(&zip_path);
                if server_exe().is_none() {
                    return Err(tr("llama-server introuvable dans l'archive téléchargée").into());
                }
                Ok(tag)
            })();
            match res {
                Ok(tag) => {
                    Self::log(&shared, format!("llama.cpp {tag} installé dans {}", llama_dir().display()));
                    Self::set(&shared, State::Idle, &ctx);
                }
                Err(e) => Self::set(&shared, State::Error(e), &ctx),
            }
        });
    }

    /// Télécharge un fichier GGUF depuis Hugging Face (reprise possible si interrompu).
    pub fn download_model(&self, repo: &str, file: &str, ctx: &eframe::egui::Context) {
        if self.is_busy() {
            return;
        }
        self.cancel.store(false, Ordering::Relaxed);
        let shared = self.shared.clone();
        let cancel = self.cancel.clone();
        let ctx = ctx.clone();
        let repo = repo.trim().to_string();
        let file = file.to_string();
        std::thread::spawn(move || {
            let res = (|| -> Result<PathBuf, String> {
                let dir = models_dir().join(repo.replace('/', "__"));
                let dest = dir.join(Path::new(&file).file_name().unwrap_or_default());
                fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let url = format!("https://huggingface.co/{repo}/resolve/main/{file}?download=true");
                let what = tr("Téléchargement de {name}").replace("{name}", &dest.file_name().unwrap_or_default().to_string_lossy());
                download(&url, &dest, &cancel, &mut |d, t| Self::set(&shared, busy(&what, d, t), &ctx))?;
                Ok(dest)
            })();
            match res {
                Ok(p) => {
                    Self::log(&shared, format!("Modèle téléchargé : {}", p.display()));
                    shared.lock().unwrap().last_download = Some(p);
                    Self::set(&shared, State::Idle, &ctx);
                }
                Err(e) => Self::set(&shared, State::Error(e), &ctx),
            }
        });
    }

    /// Télécharge les fichiers d'un modèle du catalogue (vision, puis le modèle en une ou plusieurs parties).
    /// `main` est le fichier à charger ensuite. Les fichiers déjà complets ne sont pas repris.
    pub fn download_files(&self, repo: &str, files: Vec<(String, u64)>, main: &str, ctx: &eframe::egui::Context) {
        if self.is_busy() {
            return;
        }
        self.cancel.store(false, Ordering::Relaxed);
        let shared = self.shared.clone();
        let cancel = self.cancel.clone();
        let ctx = ctx.clone();
        let repo = repo.trim().to_string();
        let dir = repo_dir(&repo);
        let main = dir.join(Path::new(main).file_name().unwrap_or_default());
        let all: u64 = files.iter().map(|f| f.1).sum();
        Self::set(&shared, busy(tr("Préparation du téléchargement"), 0, all), &ctx);
        std::thread::spawn(move || {
            let res = fetch_all("https://huggingface.co", &repo, &dir, &files, &cancel, &mut |what, d| {
                Self::set(&shared, busy(what, d, all), &ctx)
            });
            match res {
                Ok(()) => {
                    Self::log(&shared, format!("Modèle téléchargé : {}", main.display()));
                    shared.lock().unwrap().last_download = Some(main);
                    Self::set(&shared, State::Idle, &ctx);
                }
                Err(e) => Self::set(&shared, State::Error(e), &ctx),
            }
        });
    }

    /// Lance llama-server avec le modèle choisi.
    pub fn start(
        &self,
        model: &Path,
        mmproj: Option<&Path>,
        ctx_size: u32,
        gpu_layers: i32,
        kv_quant: bool,
        spec: Spec,
        ctx: &eframe::egui::Context,
    ) {
        if self.is_busy() {
            return;
        }
        self.stop();
        let Some(exe) = server_exe() else {
            return Self::set(&self.shared, State::Error(tr("llama.cpp n'est pas installé").into()), ctx);
        };
        if !model.is_file() {
            return Self::set(
                &self.shared,
                State::Error(tr("Modèle introuvable : {path}").replace("{path}", &model.display().to_string())),
                ctx,
            );
        }
        // même port qu'avant si possible (les tâches en cours retrouvent le serveur)
        let port = self
            .last_port
            .lock()
            .unwrap()
            .filter(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok())
            .unwrap_or_else(free_port);
        *self.last_port.lock().unwrap() = Some(port);
        let mut cmd = Command::new(&exe);
        lib_env(&mut cmd, &exe);
        cmd.args(["-m"]).arg(model);
        if let Some(mm) = mmproj.filter(|p| p.is_file()) {
            cmd.arg("--mmproj").arg(mm); // vision : le modèle peut lire des images
        }
        cmd
            .args(["--jinja", "--host", "127.0.0.1", "--alias", MODEL_ALIAS])
            .args(["-c", &ctx_size.to_string()])
            .args(["--port", &port.to_string()])
            // Un seul slot : tout le contexte pour la conversation (sinon il est divisé entre slots parallèles)
            .args(["-np", "1"]);
        if gpu_layers >= 0 {
            cmd.args(["-ngl", &gpu_layers.to_string()]);
        } else {
            // Automatique : llama.cpp place ce qu'il peut sur la carte et le reste en mémoire vive
            let margin = if mmproj.is_some() { "2048" } else { "1024" };
            cmd.args(["--fit", "on", "--fit-target", margin]);
        }
        if kv_quant {
            // Cache KV en 8 bits : ~2x moins de mémoire vidéo par token de contexte
            // (le cache V quantifié exige la flash attention)
            cmd.args(["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]);
        }
        // Décodage spéculatif : un brouillon propose plusieurs tokens, le modèle les valide d'un coup
        match &spec {
            Spec::Off => {}
            Spec::Ngram => {
                cmd.args(["--spec-type", "ngram-mod"]);
            }
            Spec::Draft(path) => {
                cmd.args(["--spec-type", "draft-dspark", "-ngld", "999", "-md"]).arg(path);
                if kv_quant {
                    cmd.args(["-ctkd", "q8_0", "-ctvd", "q8_0"]);
                }
            }
        }
        cmd
            .current_dir(exe.parent().unwrap())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // pas de fenêtre console
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                return Self::set(
                    &self.shared,
                    State::Error(tr("Lancement de llama-server impossible : {e}").replace("{e}", &e.to_string())),
                    ctx,
                );
            }
        };
        Self::log(&self.shared, format!("--- Démarrage : {} (port {port}, contexte {ctx_size})", model.display()));
        for stream in [
            child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
            child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let shared = self.shared.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    Self::log(&shared, line);
                }
            });
        }
        *self.child.lock().unwrap() = Some(child);
        Self::set(&self.shared, State::Starting, ctx);

        // Attente que le serveur soit prêt (chargement du modèle en VRAM).
        let shared = self.shared.clone();
        let child = self.child.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let client = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(3))
                .build()
                .unwrap();
            let start = Instant::now();
            loop {
                std::thread::sleep(Duration::from_millis(500));
                if shared.lock().unwrap().state != State::Starting {
                    return; // arrêté entre-temps
                }
                let exited = match child.lock().unwrap().as_mut() {
                    Some(c) => c.try_wait().ok().flatten().map(|s| s.to_string()),
                    None => return,
                };
                if let Some(code) = exited {
                    let tail: Vec<String> = shared.lock().unwrap().log.iter().rev().take(6).rev().cloned().collect();
                    Self::set(
                        &shared,
                        State::Error(format!("{}\n{}", tr("llama-server s'est arrêté ({code}).").replace("{code}", &code), tail.join("\n"))),
                        &ctx,
                    );
                    return;
                }
                if let Ok(r) = client.get(format!("http://127.0.0.1:{port}/health")).send() {
                    if r.status().is_success() {
                        Self::log(&shared, format!("--- Prêt en {} s", start.elapsed().as_secs()));
                        Self::set(&shared, State::Running { port }, &ctx);
                        return;
                    }
                }
                if start.elapsed() > Duration::from_secs(600) {
                    Self::set(&shared, State::Error(tr("Le modèle met trop de temps à charger").into()), &ctx);
                    return;
                }
            }
        });
    }

    /// Vérifie que le serveur tourne toujours ; sinon passe l'état en erreur. Renvoie false s'il est mort.
    pub fn check_alive(&self) -> bool {
        let dead = match self.child.lock().unwrap().as_mut() {
            Some(c) => c.try_wait().ok().flatten().is_some(),
            None => false,
        };
        if dead && matches!(self.state(), State::Running { .. }) {
            self.child.lock().unwrap().take();
            Self::log(&self.shared, "--- Le moteur s'est arrêté de façon inattendue".into());
            self.shared.lock().unwrap().state = State::Error(tr("Le moteur s'est arrêté de façon inattendue.").into());
            return false;
        }
        !dead
    }

    pub fn stop(&self) {
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
            Self::log(&self.shared, "--- Moteur arrêté".into());
        }
        let mut s = self.shared.lock().unwrap();
        if matches!(s.state, State::Running { .. } | State::Starting) {
            s.state = State::Idle;
        }
    }

    pub fn clear_error(&self) {
        let mut s = self.shared.lock().unwrap();
        if matches!(s.state, State::Error(_)) {
            s.state = State::Idle;
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Dossier où Braise range les fichiers d'un dépôt.
pub fn repo_dir(repo: &str) -> PathBuf {
    models_dir().join(repo.trim().replace('/', "__"))
}

/// Octets déjà présents pour ce fichier (complet ou interrompu).
fn on_disk(dir: &Path, file: &str) -> u64 {
    let dest = dir.join(Path::new(file).file_name().unwrap_or_default());
    let part = PathBuf::from(format!("{}.part", dest.display()));
    fs::metadata(&dest).or_else(|_| fs::metadata(&part)).map(|m| m.len()).unwrap_or(0)
}

/// Le modèle est-il dans le dossier de Braise ? Ceux de LM Studio ne sont jamais supprimés d'ici.
pub fn is_ours(model: &Path) -> bool {
    matches!((model.canonicalize(), models_dir().canonicalize()), (Ok(m), Ok(d)) if m.starts_with(&d))
}

/// Toutes les parties d'un modèle découpé (« -00001-of-00003 »), ou le fichier seul.
pub fn model_parts(model: &Path) -> Vec<PathBuf> {
    let name = model.file_name().unwrap_or_default().to_string_lossy().into_owned();
    if let (Some(i), Some(dir)) = (name.find("-00001-of-"), model.parent()) {
        let (stem, tail) = (&name[..i], &name[i + "-00001".len()..]);
        if let Some(n) = tail.strip_prefix("-of-").and_then(|t| t.get(..5)).and_then(|t| t.parse::<u32>().ok()) {
            return (1..=n).map(|k| dir.join(format!("{stem}-{k:05}{tail}"))).filter(|p| p.is_file()).collect();
        }
    }
    vec![model.to_path_buf()]
}

/// Supprime un modèle téléchargé par Braise, et ses fichiers annexes s'il était le dernier du dossier.
pub fn delete_model(model: &Path) -> Result<(), String> {
    if !is_ours(model) {
        return Err(tr("Ce modèle n'a pas été téléchargé par Braise.").into());
    }
    for p in model_parts(model) {
        fs::remove_file(&p).map_err(|e| tr("Suppression impossible : {e}").replace("{e}", &e.to_string()))?;
    }
    let Some(dir) = model.parent().filter(|d| **d != models_dir()) else { return Ok(()) };
    let mut left = Vec::new();
    collect_gguf(dir, &mut left, 0);
    if left.is_empty() {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().to_lowercase();
            if n.starts_with("mmproj") || n.starts_with("dspark") {
                let _ = fs::remove_file(e.path());
            }
        }
        let _ = fs::remove_dir(dir); // seulement s'il est vide
    }
    Ok(())
}

fn busy(what: &str, done: u64, total: u64) -> State {
    State::Busy { what: what.to_string(), done, total }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(8091)
}

/// Téléchargement avec progression et reprise (fichier .part).
pub fn download(
    url: &str,
    dest: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    let part = PathBuf::from(format!("{}.part", dest.display()));
    let existing = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let mut req = http().get(url);
    if existing > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={existing}-"));
    }
    let mut resp = req.send().map_err(|e| tr("Téléchargement impossible : {e}").replace("{e}", &e.to_string()))?;
    let status = resp.status();
    let append = status.as_u16() == 206;
    if !status.is_success() {
        return Err(tr("Téléchargement refusé ({status}) : {url}").replace("{status}", &status.to_string()).replace("{url}", url));
    }
    let mut done = if append { existing } else { 0 };
    let total = done + resp.content_length().unwrap_or(0);
    let mut f = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(&part)
        .map_err(|e| tr("Écriture impossible : {e}").replace("{e}", &e.to_string()))?;
    let mut buf = vec![0u8; 1 << 20];
    let mut last = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(tr("Téléchargement annulé (il reprendra où il s'est arrêté).").into());
        }
        let n = resp.read(&mut buf).map_err(|e| tr("Connexion coupée : {e} (relance pour reprendre)").replace("{e}", &e.to_string()))?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n]).map_err(|e| tr("Écriture impossible : {e}").replace("{e}", &e.to_string()))?;
        done += n as u64;
        if last.elapsed() > Duration::from_millis(150) {
            progress(done, total);
            last = Instant::now();
        }
    }
    drop(f);
    if total > 0 && done < total {
        return Err(tr("Téléchargement incomplet, relance pour reprendre.").into());
    }
    fs::rename(&part, dest).map_err(|e| tr("Renommage impossible : {e}").replace("{e}", &e.to_string()))?;
    Ok(())
}

pub fn fmt_size(b: u64) -> String {
    let gb = b as f64 / 1e9;
    if gb >= 1.0 { format!("{gb:.1} {}", tr("Go")) } else { format!("{:.0} {}", b as f64 / 1e6, tr("Mo")) }
}

/// Décompresse une archive .zip (Windows) ou .tar.gz (Linux) dans `dir` (vidé avant).
pub fn extract_zip(zip_path: &Path, dir: &Path) -> Result<(), String> {
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let f = fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let name = zip_path.to_string_lossy().to_lowercase();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(f));
        archive.set_preserve_permissions(true); // garder les binaires exécutables
        return archive.unpack(dir).map_err(|e| tr("Décompression impossible : {e}").replace("{e}", &e.to_string()));
    }
    let mut archive = zip::ZipArchive::new(f).map_err(|e| tr("Archive invalide : {e}").replace("{e}", &e.to_string()))?;
    archive.extract(dir).map_err(|e| tr("Décompression impossible : {e}").replace("{e}", &e.to_string()))
}

/// Sous Linux, les bibliothèques (.so) livrées avec un binaire sont rangées à côté de lui.
pub fn lib_env(cmd: &mut Command, exe: &Path) {
    #[cfg(not(windows))]
    if let Some(dir) = exe.parent() {
        let mut paths = vec![dir.to_path_buf()];
        if let Some(lib) = dir.parent().map(|p| p.join("lib")).filter(|p| p.is_dir()) {
            paths.push(lib);
        }
        if let Ok(old) = std::env::var("LD_LIBRARY_PATH") {
            paths.extend(std::env::split_paths(&old));
        }
        if let Ok(joined) = std::env::join_paths(paths) {
            cmd.env("LD_LIBRARY_PATH", joined);
        }
    }
    let _ = (cmd, exe);
}
/// Fichier de vision (mmproj) rangé à côté du modèle, s'il existe.
pub fn find_mmproj(model: &Path) -> Option<PathBuf> {
    let dir = model.parent()?;
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            n.starts_with("mmproj") && n.ends_with(".gguf")
        })
        .collect();
    // préférence : F16 (bon compromis), puis le reste
    found.sort_by_key(|p| !p.to_string_lossy().to_lowercase().contains("f16"));
    found.into_iter().next()
}
/// Décodage spéculatif.
#[derive(Clone, Debug, PartialEq)]
pub enum Spec {
    Off,
    /// Sans modèle supplémentaire : réutilise les suites de tokens déjà vues (efficace pour le code)
    Ngram,
    /// Petit modèle brouillon (ex. dspark-Inkling-2-Mini-Q8_0.gguf)
    Draft(PathBuf),
}

/// Modèle brouillon rangé à côté du modèle principal, s'il existe.
pub fn find_draft(model: &Path) -> Option<PathBuf> {
    let dir = model.parent()?;
    fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| {
        let n = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        n.ends_with(".gguf") && (n.starts_with("dspark") || n.contains("dflash") || n.contains("-draft"))
    })
}

/// Télécharge les fichiers d'un dépôt dans `dir`, en sautant ceux qui sont déjà complets.
/// `progress` reçoit (étape en cours, octets présents au total).
fn fetch_all(
    host: &str,
    repo: &str,
    dir: &Path,
    files: &[(String, u64)],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&str, u64),
) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let all: u64 = files.iter().map(|f| f.1).sum();
    let have: u64 = files.iter().map(|f| on_disk(dir, &f.0)).sum();
    let need = all.saturating_sub(have) + 1_000_000_000;
    if let Some(free) = crate::hardware::disk_free(dir).filter(|f| *f < need) {
        return Err(tr("Pas assez de place sur le disque : il faut {need}, il reste {free}.")
            .replace("{need}", &fmt_size(need))
            .replace("{free}", &fmt_size(free)));
    }
    let mut before = 0;
    for (file, size) in files {
        let dest = dir.join(Path::new(file).file_name().unwrap_or_default());
        if fs::metadata(&dest).map(|m| m.len()).ok() != Some(*size) {
            let url = format!("{host}/{repo}/resolve/main/{file}?download=true");
            let name = dest.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let what = tr("Téléchargement de {name}").replace("{name}", &name);
            download(&url, &dest, cancel, &mut |d, _| progress(&what, before + d))?;
        }
        before += size;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    /// Installation depuis le catalogue : vision déjà là, première partie à reprendre, seconde à télécharger.
    #[test]
    fn installs_a_split_model_and_resumes() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = format!("http://{}", l.local_addr().unwrap());
        let body = |path: &str| if path.contains("00001") { vec![1u8; 5_000] } else { vec![2u8; 3_000] };
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..2 {
                let (mut s, _) = l.accept().unwrap();
                let (mut path, mut from) = (String::new(), 0usize);
                for line in BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok) {
                    if line.is_empty() {
                        break;
                    }
                    if let Some(p) = line.strip_prefix("GET ") {
                        path = p.split(' ').next().unwrap().to_string();
                    }
                    if let Some(r) = line.to_lowercase().strip_prefix("range: bytes=") {
                        from = r.trim_end_matches('-').parse().unwrap();
                    }
                }
                let data = &body(&path)[from..];
                let status = if from > 0 { "206 Partial Content" } else { "200 OK" };
                write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len()).unwrap();
                s.write_all(data).unwrap();
                seen.push((path, from));
            }
            seen
        });
        let dir = std::env::temp_dir().join(format!("braise_install_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("mmproj-F16.gguf"), [0u8; 100]).unwrap();
        fs::write(dir.join("M-Q4-00001-of-00002.gguf.part"), [1u8; 2_000]).unwrap();
        let files = vec![
            ("mmproj-F16.gguf".to_string(), 100),
            ("Q4/M-Q4-00001-of-00002.gguf".to_string(), 5_000),
            ("Q4/M-Q4-00002-of-00002.gguf".to_string(), 3_000),
        ];
        fetch_all(&host, "auteur/M-GGUF", &dir, &files, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
        let seen = server.join().unwrap();
        assert_eq!(seen[0], ("/auteur/M-GGUF/resolve/main/Q4/M-Q4-00001-of-00002.gguf?download=true".to_string(), 2_000));
        assert_eq!(seen[1].1, 0);
        assert_eq!(fs::read(dir.join("M-Q4-00001-of-00002.gguf")).unwrap(), vec![1u8; 5_000]);
        assert_eq!(fs::read(dir.join("M-Q4-00002-of-00002.gguf")).unwrap().len(), 3_000);
        // tout est là : aucune connexion
        fetch_all("http://127.0.0.1:1", "auteur/M-GGUF", &dir, &files, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
        let parts = model_parts(&dir.join("M-Q4-00001-of-00002.gguf"));
        assert_eq!(parts.len(), 2, "{parts:?}");
        // suppression : jamais en dehors du dossier de Braise
        assert!(delete_model(&dir.join("M-Q4-00001-of-00002.gguf")).is_err());
        assert!(dir.join("M-Q4-00001-of-00002.gguf").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
