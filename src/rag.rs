//! Recherche sémantique locale dans le projet (RAG) :
//! un petit modèle d'embeddings tourne dans un second llama-server ; les morceaux de code
//! sont indexés (vecteurs) et on cherche par similarité de sens.

use crate::engine::{data_dir, download, server_exe};
use crate::i18n::tr;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

pub struct EmbedModel {
    pub key: &'static str,
    pub label: &'static str,
    repo: &'static str,
    file: &'static str,
    query_prefix: &'static str,
    doc_prefix: &'static str,
}

pub const MODELS: &[EmbedModel] = &[
    EmbedModel {
        key: "nomic",
        label: "Nomic Embed v1.5 · 139 Mo · rapide (conseillé)",
        repo: "nomic-ai/nomic-embed-text-v1.5-GGUF",
        file: "nomic-embed-text-v1.5.Q8_0.gguf",
        query_prefix: "search_query: ",
        doc_prefix: "search_document: ",
    },
    EmbedModel {
        key: "qwen3",
        label: "Qwen3 Embedding 0.6B · 610 Mo · multilingue, plus précis, plus lent",
        repo: "Qwen/Qwen3-Embedding-0.6B-GGUF",
        file: "Qwen3-Embedding-0.6B-Q8_0.gguf",
        query_prefix: "Instruct: Given a search query about a codebase, retrieve the most relevant code snippets\nQuery: ",
        doc_prefix: "",
    },
];

pub fn model(key: &str) -> &'static EmbedModel {
    MODELS.iter().find(|m| m.key == key).unwrap_or(&MODELS[0])
}

fn model_path(m: &EmbedModel) -> PathBuf {
    data_dir().join("models").join("embeddings").join(m.file)
}

pub fn installed(key: &str) -> bool {
    model_path(model(key)).is_file()
}

const EXTS: &[&str] = &[
    "rs", "py", "js", "mjs", "cjs", "ts", "tsx", "jsx", "java", "kt", "kts", "c", "h", "cc", "cpp", "hpp", "cs",
    "go", "rb", "php", "swift", "m", "mm", "scala", "lua", "sh", "bash", "ps1", "psm1", "bat", "cmd", "sql",
    "html", "htm", "css", "scss", "sass", "less", "vue", "svelte", "md", "txt", "rst", "toml", "yaml", "yml",
    "json", "xml", "ini", "cfg", "conf", "gradle", "cmake", "dart", "r", "jl", "zig", "ex", "exs", "hs", "ml",
    "fs", "vb", "gd", "glsl", "hlsl", "wgsl", "proto", "graphql", "tf", "nix", "astro",
];
const SKIP_NAMES: &[&str] = &["cargo.lock", "package-lock.json", "yarn.lock", "pnpm-lock.yaml", "poetry.lock", "composer.lock"];
const MAX_FILE: u64 = 400_000;
const CHUNK_LINES: usize = 40;
const CHUNK_STEP: usize = 32;
const CHUNK_CHARS: usize = 1800;
const BATCH: usize = 16;

// ------------------------------------------------------------------ état partagé

#[derive(Clone, Default)]
pub struct Status {
    pub busy: bool,
    pub what: String,
    pub done: usize,
    pub total: usize,
    pub error: Option<String>,
    /// Dernier résumé : « 312 morceaux, 48 fichiers »
    pub summary: String,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);
static SERVER: Mutex<Option<(Child, u16, String)>> = Mutex::new(None);
static CANCEL: AtomicBool = AtomicBool::new(false);

pub fn status() -> Status {
    STATUS.lock().unwrap().clone().unwrap_or_default()
}

fn set_status(f: impl FnOnce(&mut Status)) {
    let mut s = STATUS.lock().unwrap();
    f(s.get_or_insert_with(Status::default));
}

pub fn cancel() {
    CANCEL.store(true, Ordering::Relaxed);
}

/// Arrête le serveur d'embeddings (à la fermeture de Braise).
pub fn shutdown() {
    if let Some((mut c, _, _)) = SERVER.lock().unwrap().take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let _ = cmd;
}

/// Démarre (si besoin) le serveur d'embeddings et renvoie son port.
fn ensure_server(key: &str, gpu: bool) -> Result<u16, String> {
    let m = model(key);
    let mut guard = SERVER.lock().unwrap();
    if let Some((child, port, k)) = guard.as_mut() {
        if k == key && child.try_wait().ok().flatten().is_none() {
            return Ok(*port);
        }
        let _ = child.kill();
        *guard = None;
    }
    let exe = server_exe().ok_or(tr("llama.cpp n'est pas installé (Moteur & réglages → Installer)"))?;
    let path = model_path(m);
    if !path.is_file() {
        return Err(tr("Le modèle de recherche sémantique n'est pas installé (Moteur & réglages).").into());
    }
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&exe);
    crate::engine::lib_env(&mut cmd, &exe);
    cmd.arg("-m")
        .arg(&path)
        .args(["--embedding", "--host", "127.0.0.1", "--port", &port.to_string()])
        .args(["-c", "8192", "-np", "4", "-b", "2048", "-ub", "2048"])
        .args(["-ngl", if gpu { "999" } else { "0" }])
        .current_dir(exe.parent().unwrap())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    no_window(&mut cmd);
    let child = cmd.spawn().map_err(|e| tr("Lancement du serveur d'embeddings impossible : {e}").replace("{e}", &e.to_string()))?;
    *guard = Some((child, port, key.to_string()));
    drop(guard);

    let client = reqwest::blocking::Client::builder().timeout(Duration::from_secs(3)).build().unwrap();
    let t0 = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(300));
        if let Ok(r) = client.get(format!("http://127.0.0.1:{port}/health")).send() {
            if r.status().is_success() {
                return Ok(port);
            }
        }
        let dead = SERVER
            .lock()
            .unwrap()
            .as_mut()
            .map(|(c, _, _)| c.try_wait().ok().flatten().is_some())
            .unwrap_or(true);
        if dead {
            *SERVER.lock().unwrap() = None;
            return Err(tr("Le serveur d'embeddings s'est arrêté au démarrage.").into());
        }
        if t0.elapsed() > Duration::from_secs(120) {
            return Err(tr("Le serveur d'embeddings met trop de temps à démarrer.").into());
        }
    }
}

fn embed(port: u16, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
    let client = reqwest::blocking::Client::builder().timeout(Duration::from_secs(300)).build().unwrap();
    let resp = client
        .post(format!("http://127.0.0.1:{port}/v1/embeddings"))
        .json(&json!({"input": texts, "model": "embed"}))
        .send()
        .map_err(|e| format!("Embeddings : {e}"))?;
    if !resp.status().is_success() {
        let st = resp.status();
        return Err(format!("Embeddings : erreur {st} {}", resp.text().unwrap_or_default()));
    }
    let v: Value = resp.json().map_err(|e| e.to_string())?;
    let mut out: Vec<(usize, Vec<f32>)> = v["data"]
        .as_array()
        .ok_or("Réponse d'embeddings invalide")?
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let idx = d["index"].as_u64().map(|x| x as usize).unwrap_or(i);
            let mut e: Vec<f32> = d["embedding"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_f64()).map(|x| x as f32).collect())
                .unwrap_or_default();
            normalize(&mut e);
            (idx, e)
        })
        .collect();
    out.sort_by_key(|(i, _)| *i);
    if out.len() != texts.len() {
        return Err("Nombre d'embeddings inattendu".into());
    }
    Ok(out.into_iter().map(|(_, e)| e).collect())
}

fn normalize(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

// ------------------------------------------------------------------ index

#[derive(Serialize, Deserialize, Clone)]
struct ChunkMeta {
    path: String,
    start: u32,
    end: u32,
}

#[derive(Serialize, Deserialize, Default)]
struct IndexMeta {
    model: String,
    dim: usize,
    files: HashMap<String, (u64, u64)>, // chemin relatif → (mtime, taille)
    chunks: Vec<ChunkMeta>,
}

struct Index {
    meta: IndexMeta,
    vectors: Vec<f32>,
}

fn index_dir(root: &Path, key: &str) -> PathBuf {
    let canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let s = canon.to_string_lossy().to_lowercase();
    // FNV-1a : nom de dossier stable par projet
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    data_dir().join("index").join(format!("{h:016x}-{key}"))
}

fn load_index(root: &Path, key: &str) -> Option<Index> {
    let d = index_dir(root, key);
    let meta: IndexMeta = serde_json::from_str(&fs::read_to_string(d.join("index.json")).ok()?).ok()?;
    let bytes = fs::read(d.join("vectors.bin")).ok()?;
    let vectors: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    if meta.dim == 0 || vectors.len() != meta.dim * meta.chunks.len() {
        return None;
    }
    Some(Index { meta, vectors })
}

fn save_index(root: &Path, key: &str, idx: &Index) -> Result<(), String> {
    let d = index_dir(root, key);
    fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let mut bytes = Vec::with_capacity(idx.vectors.len() * 4);
    for v in &idx.vectors {
        bytes.extend(v.to_le_bytes());
    }
    fs::write(d.join("vectors.bin"), bytes).map_err(|e| e.to_string())?;
    fs::write(d.join("index.json"), serde_json::to_string(&idx.meta).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())
}

fn indexable(p: &Path) -> bool {
    let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    if SKIP_NAMES.contains(&name.as_str()) || name.ends_with(".min.js") || name.ends_with(".min.css") {
        return false;
    }
    p.extension()
        .map(|e| EXTS.contains(&e.to_string_lossy().to_lowercase().as_str()))
        .unwrap_or(false)
}

fn project_files(root: &Path) -> Vec<(String, PathBuf, u64, u64)> {
    let mut out = Vec::new();
    let shield = crate::secret::Shield::new(root);
    for e in ignore::WalkBuilder::new(root).build().flatten() {
        if !e.file_type().is_some_and(|t| t.is_file()) || !indexable(e.path()) || shield.blocks_name(e.path()) {
            continue;
        }
        let Ok(md) = e.metadata() else { continue };
        if md.len() == 0 || md.len() > MAX_FILE {
            continue;
        }
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let rel = e.path().strip_prefix(root).unwrap_or(e.path()).to_string_lossy().replace('\\', "/");
        out.push((rel, e.path().to_path_buf(), mtime, md.len()));
    }
    out
}

/// Découpe un fichier en morceaux de lignes qui se chevauchent.
fn chunk_file(text: &str) -> Vec<(u32, u32, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let end = (i + CHUNK_LINES).min(lines.len());
        let mut body = lines[i..end].join("\n");
        if body.len() > CHUNK_CHARS {
            let mut cut = CHUNK_CHARS;
            while !body.is_char_boundary(cut) {
                cut -= 1;
            }
            body.truncate(cut);
        }
        if !body.trim().is_empty() {
            out.push((i as u32 + 1, end as u32, body));
        }
        if end == lines.len() {
            break;
        }
        i += CHUNK_STEP;
    }
    out
}

/// Met l'index à jour (seuls les fichiers modifiés sont recalculés).
pub fn update_index(root: &Path, key: &str, gpu: bool) -> Result<String, String> {
    CANCEL.store(false, Ordering::Relaxed);
    let m = model(key);
    set_status(|s| {
        s.busy = true;
        s.error = None;
        s.what = tr("Démarrage du modèle de recherche").into();
        s.done = 0;
        s.total = 0;
    });
    let res = (|| {
        let port = ensure_server(key, gpu)?;
        let old = load_index(root, key);
        let files = project_files(root);

        let mut meta = IndexMeta { model: key.into(), ..Default::default() };
        let mut vectors: Vec<f32> = Vec::new();
        let mut todo: Vec<(String, u32, u32, String)> = Vec::new(); // (chemin, début, fin, texte)

        // Réutiliser les vecteurs des fichiers inchangés
        let mut reused = 0;
        if let Some(old) = &old {
            meta.dim = old.meta.dim;
            for (rel, _, mtime, size) in &files {
                if old.meta.files.get(rel) == Some(&(*mtime, *size)) {
                    for (ci, c) in old.meta.chunks.iter().enumerate() {
                        if &c.path == rel {
                            meta.chunks.push(c.clone());
                            vectors.extend_from_slice(&old.vectors[ci * old.meta.dim..(ci + 1) * old.meta.dim]);
                            reused += 1;
                        }
                    }
                    meta.files.insert(rel.clone(), (*mtime, *size));
                }
            }
        }
        for (rel, path, mtime, size) in &files {
            if meta.files.contains_key(rel) {
                continue;
            }
            let Ok(bytes) = fs::read(path) else { continue };
            if bytes.contains(&0) {
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            for (s, e, body) in chunk_file(&text) {
                todo.push((rel.clone(), s, e, body));
            }
            meta.files.insert(rel.clone(), (*mtime, *size));
        }

        let total = todo.len();
        set_status(|s| {
            s.what = tr("Indexation de {n} fichier(s)").replace("{n}", &files.len().to_string());
            s.total = total;
        });
        for batch in todo.chunks(BATCH) {
            if CANCEL.load(Ordering::Relaxed) {
                return Err(tr("Indexation annulée.").to_string());
            }
            let texts: Vec<String> =
                batch.iter().map(|(p, _, _, b)| format!("{}File: {p}\n{b}", m.doc_prefix)).collect();
            let embs = embed(port, &texts)?;
            for ((p, s, e, _), v) in batch.iter().zip(embs) {
                if meta.dim == 0 {
                    meta.dim = v.len();
                }
                if v.len() != meta.dim {
                    return Err("Dimension d'embedding incohérente (index à reconstruire).".into());
                }
                meta.chunks.push(ChunkMeta { path: p.clone(), start: *s, end: *e });
                vectors.extend(v);
            }
            set_status(|s| s.done += batch.len());
        }
        let n_files = meta.files.len();
        let n_chunks = meta.chunks.len();
        save_index(root, key, &Index { meta, vectors })?;
        Ok(tr("{chunks} morceaux dans {files} fichiers ({new} nouveaux, {reused} réutilisés)")
            .replace("{chunks}", &n_chunks.to_string())
            .replace("{files}", &n_files.to_string())
            .replace("{new}", &total.to_string())
            .replace("{reused}", &reused.to_string()))
    })();
    set_status(|s| {
        s.busy = false;
        match &res {
            Ok(m) => s.summary = m.clone(),
            Err(e) => s.error = Some(e.clone()),
        }
    });
    res
}

/// Paramètres courants (modèle, GPU), réglés par l'interface.
static CONFIG: Mutex<(String, bool)> = Mutex::new((String::new(), false));

pub fn configure(key: &str, gpu: bool) {
    *CONFIG.lock().unwrap() = (key.to_string(), gpu);
}

/// Outil semantic_search : met l'index à jour puis cherche.
pub fn search(root: &Path, query: &str, k: usize) -> Result<String, String> {
    let (key, gpu) = CONFIG.lock().unwrap().clone();
    let key = if key.is_empty() { MODELS[0].key.to_string() } else { key };
    if status().busy {
        return Err("Indexation en cours, réessaie dans un moment (ou utilise search).".into());
    }
    update_index(root, &key, gpu)?;
    let idx = load_index(root, &key).ok_or("Index introuvable")?;
    if idx.meta.chunks.is_empty() {
        return Ok("Aucun fichier de code indexable dans ce dossier.".into());
    }
    let port = ensure_server(&key, gpu)?;
    let q = embed(port, &[format!("{}{query}", model(&key).query_prefix)])?.remove(0);
    let mut scored: Vec<(f32, usize)> = (0..idx.meta.chunks.len())
        .map(|i| (dot(&q, &idx.vectors[i * idx.meta.dim..(i + 1) * idx.meta.dim]), i))
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    let mut out = format!("Résultats sémantiques pour « {query} » :\n\n");
    let mut shown: Vec<(String, u32, u32)> = Vec::new();
    let shield = crate::secret::Shield::new(root);
    for (score, i) in scored {
        if shown.len() >= k {
            break;
        }
        let c = &idx.meta.chunks[i];
        if shield.blocks_name(&root.join(&c.path)) {
            continue; // indexé avant d'être protégé
        }
        // éviter deux morceaux qui se chevauchent dans le même fichier
        if shown.iter().any(|(p, s, e)| *p == c.path && c.start <= *e && c.end >= *s) {
            continue;
        }
        let text = fs::read_to_string(root.join(&c.path)).unwrap_or_default();
        let snippet: String = text
            .lines()
            .enumerate()
            .skip(c.start as usize - 1)
            .take(((c.end - c.start + 1) as usize).min(20))
            .map(|(n, l)| format!("{:>5}\t{l}\n", n + 1))
            .collect();
        out.push_str(&format!("## {} (lignes {}-{}, pertinence {:.2})\n{snippet}\n", c.path, c.start, c.end, score));
        shown.push((c.path.clone(), c.start, c.end));
    }
    out.push_str("Utilise read_file pour voir un fichier en entier.");
    Ok(out)
}

/// Télécharge le modèle d'embeddings choisi (progression dans status()).
pub fn install_model(key: &str, ctx: &eframe::egui::Context) {
    if status().busy {
        return;
    }
    let m = model(key);
    let ctx = ctx.clone();
    CANCEL.store(false, Ordering::Relaxed);
    set_status(|s| {
        s.busy = true;
        s.error = None;
        s.what = tr("Téléchargement du modèle de recherche sémantique").into();
        s.done = 0;
        s.total = 0;
    });
    std::thread::spawn(move || {
        let url = format!("https://huggingface.co/{}/resolve/main/{}?download=true", m.repo, m.file);
        let dest = model_path(m);
        let res = (|| {
            fs::create_dir_all(dest.parent().unwrap()).map_err(|e| e.to_string())?;
            download(&url, &dest, &CANCEL, &mut |d, t| {
                set_status(|s| {
                    s.done = d as usize;
                    s.total = t as usize;
                });
                ctx.request_repaint();
            })
        })();
        set_status(|s| {
            s.busy = false;
            s.done = 0;
            s.total = 0;
            if let Err(e) = res {
                s.error = Some(e);
            } else {
                s.summary = tr("Modèle installé. Clique sur « Indexer le projet ».").into();
            }
        });
        ctx.request_repaint();
    });
}

/// Lance l'indexation en arrière-plan (bouton de l'interface).
pub fn index_in_background(root: PathBuf, key: String, gpu: bool, ctx: &eframe::egui::Context) {
    if status().busy {
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = update_index(&root, &key, gpu);
        ctx.request_repaint();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_overlap_and_cover_file() {
        let text: String = (1..=100).map(|i| format!("ligne {i}\n")).collect();
        let c = chunk_file(&text);
        assert_eq!(c[0].0, 1);
        assert_eq!(c[0].1, 40);
        assert_eq!(c[1].0, 33); // chevauchement de 8 lignes
        assert_eq!(c.last().unwrap().1, 100);
    }

    #[test]
    fn indexable_filters() {
        assert!(indexable(Path::new("src/main.rs")));
        assert!(indexable(Path::new("App.TSX")));
        assert!(!indexable(Path::new("Cargo.lock")));
        assert!(!indexable(Path::new("image.png")));
        assert!(!indexable(Path::new("dist/app.min.js")));
    }

    #[test]
    fn cosine_ranking() {
        let mut a = vec![1.0, 0.0];
        let mut b = vec![0.7, 0.7];
        normalize(&mut a);
        normalize(&mut b);
        assert!(dot(&a, &a) > dot(&a, &b));
    }
}
