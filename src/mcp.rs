//! Connecteurs MCP (Model Context Protocol) : Braise lance des serveurs MCP locaux (stdio),
//! découvre leurs outils et les met à disposition du modèle.
//!
//! Configuration (même format que Claude Code / Claude Desktop) :
//!   global : %APPDATA%\Braise\mcp.json      projet : <dossier>\.braise\mcp.json
//!   { "mcpServers": { "nom": { "command": "npx", "args": ["-y", "paquet"], "env": { "CLE": "valeur" } } } }

use crate::i18n::tr;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PROTOCOL_VERSION: &str = "2025-06-18";

#[derive(Clone, Debug, PartialEq)]
pub struct ServerConfig {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub disabled: bool,
    /// Défini dans le fichier du projet (sinon : global)
    pub project: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Connecting,
    Ready { tools: usize },
    Error(String),
    Disabled,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub name: String,
    pub state: State,
    pub project: bool,
    pub tool_names: Vec<String>,
}

struct ToolInfo {
    server: String,
    tool: String,
    description: String,
    schema: Value,
}

struct Conn {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    rx: Receiver<Value>,
    next_id: u64,
}

#[derive(Default)]
struct Manager {
    conns: HashMap<String, Arc<Mutex<Conn>>>,
    /// nom complet (mcp__serveur__outil) → infos
    tools: HashMap<String, ToolInfo>,
    status: Vec<Status>,
    /// identifiant de la dernière connexion (les anciennes connexions en cours sont ignorées)
    generation: u64,
}

static MANAGER: Mutex<Option<Manager>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Manager) -> R) -> R {
    let mut g = MANAGER.lock().unwrap();
    f(g.get_or_insert_with(Manager::default))
}

// ------------------------------------------------------------------ configuration

pub fn global_config_path() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("Braise").join("mcp.json")
}

pub fn project_config_path(cwd: &Path) -> PathBuf {
    cwd.join(".braise").join("mcp.json")
}

fn parse_config(text: &str, project: bool) -> Result<Vec<ServerConfig>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| tr("JSON invalide : {e}").replace("{e}", &e.to_string()))?;
    let servers = v.get("mcpServers").and_then(|s| s.as_object()).cloned().unwrap_or_default();
    let mut out = Vec::new();
    for (name, s) in servers {
        let Some(command) = s["command"].as_str() else {
            continue; // serveurs distants (url) : pas encore pris en charge
        };
        out.push(ServerConfig {
            name: name.clone(),
            command: command.to_string(),
            args: s["args"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default(),
            env: s["env"]
                .as_object()
                .map(|o| o.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect())
                .unwrap_or_default(),
            disabled: s["disabled"].as_bool().unwrap_or(false),
            project,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Connecteurs configurés (global + projet ; le projet remplace un connecteur global du même nom).
pub fn load_configs(cwd: &Path) -> (Vec<ServerConfig>, Vec<String>) {
    let mut errors = Vec::new();
    let mut map: HashMap<String, ServerConfig> = HashMap::new();
    for (path, project) in [(global_config_path(), false), (project_config_path(cwd), true)] {
        if let Ok(text) = std::fs::read_to_string(&path) {
            match parse_config(&text, project) {
                Ok(list) => {
                    for s in list {
                        map.insert(s.name.clone(), s);
                    }
                }
                Err(e) => errors.push(format!("{} : {e}", path.display())),
            }
        }
    }
    let mut v: Vec<ServerConfig> = map.into_values().collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    (v, errors)
}

/// Ajoute (ou remplace) un connecteur dans le fichier global.
pub fn add_to_global(name: &str, command: &str, args: &[&str]) -> Result<(), String> {
    let path = global_config_path();
    let mut v: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({"mcpServers": {}}));
    if !v["mcpServers"].is_object() {
        v["mcpServers"] = json!({});
    }
    v["mcpServers"][name] = json!({"command": command, "args": args});
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(&v).unwrap()).map_err(|e| e.to_string())
}

/// Crée le fichier de configuration avec un exemple s'il n'existe pas, et renvoie son chemin.
pub fn ensure_config_file(path: &Path) -> Result<PathBuf, String> {
    if !path.is_file() {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let example = json!({
            "mcpServers": {
                "exemple-desactive": {
                    "command": "npx",
                    "args": ["-y", "@modelcontextprotocol/server-memory"],
                    "disabled": true
                }
            }
        });
        std::fs::write(path, serde_json::to_string_pretty(&example).unwrap()).map_err(|e| e.to_string())?;
    }
    Ok(path.to_path_buf())
}

// ------------------------------------------------------------------ connexion

fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

/// Nom de l'outil vu par le modèle : mcp__serveur__outil (64 caractères max).
pub fn full_name(server: &str, tool: &str) -> String {
    let n = format!("mcp__{}__{}", sanitize(server), sanitize(tool));
    n.chars().take(64).collect()
}

pub fn is_mcp(name: &str) -> bool {
    name.starts_with("mcp__")
}

/// Serveur d'un outil MCP (pour l'affichage et la confiance).
pub fn server_of(name: &str) -> Option<String> {
    with(|m| m.tools.get(name).map(|t| t.server.clone()))
}

pub fn tool_label(name: &str) -> String {
    with(|m| m.tools.get(name).map(|t| format!("🔌 {} · {}", t.server, t.tool))).unwrap_or_else(|| name.to_string())
}

fn spawn(cfg: &ServerConfig, cwd: &Path) -> Result<Child, String> {
    let mut cmd = if cfg!(windows) && !cfg.command.to_lowercase().ends_with(".exe") {
        // npx, uvx… sont souvent des scripts .cmd : on passe par cmd /C
        let mut c = Command::new("cmd");
        c.arg("/C").arg(&cfg.command).args(&cfg.args);
        c
    } else {
        let mut c = Command::new(&cfg.command);
        c.args(&cfg.args);
        c
    };
    cmd.envs(&cfg.env)
        .current_dir(if cwd.is_dir() { cwd.to_path_buf() } else { std::env::temp_dir() })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.spawn()
        .map_err(|e| tr("lancement impossible ({cmd}) : {e}").replace("{cmd}", &cfg.command).replace("{e}", &e.to_string()))
}

fn send(stdin: &Arc<Mutex<ChildStdin>>, msg: &Value) -> Result<(), String> {
    let mut s = stdin.lock().unwrap();
    writeln!(s, "{msg}").and_then(|_| s.flush()).map_err(|e| tr("connecteur fermé : {e}").replace("{e}", &e.to_string()))
}

impl Conn {
    fn start(cfg: &ServerConfig, cwd: &Path) -> Result<Self, String> {
        let mut child = spawn(cfg, cwd)?;
        let stdin = Arc::new(Mutex::new(child.stdin.take().ok_or("stdin indisponible")?));
        let stdout = child.stdout.take().ok_or("stdout indisponible")?;
        let (tx, rx) = mpsc::channel();
        let reply_stdin = stdin.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
                // Requête du serveur vers nous (ping…) : on répond pour ne pas le bloquer
                if v.get("method").is_some() && v.get("id").is_some() {
                    let reply = if v["method"] == "ping" {
                        json!({"jsonrpc": "2.0", "id": v["id"], "result": {}})
                    } else {
                        json!({"jsonrpc": "2.0", "id": v["id"], "error": {"code": -32601, "message": "non pris en charge"}})
                    };
                    let _ = send(&reply_stdin, &reply);
                    continue;
                }
                if v.get("id").is_some() && tx.send(v).is_err() {
                    break;
                }
            }
        });
        let mut conn = Conn { child, stdin, rx, next_id: 1 };
        conn.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "braise", "version": crate::update::VERSION}
            }),
            Duration::from_secs(60),
        )?;
        send(&conn.stdin, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
        Ok(conn)
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        send(&self.stdin, &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let v = self.rx.recv_timeout(left).map_err(|_| {
                if self.child.try_wait().ok().flatten().is_some() {
                    tr("le connecteur s'est arrêté").to_string()
                } else {
                    tr("pas de réponse du connecteur ({n} s)").replace("{n}", &timeout.as_secs().to_string())
                }
            })?;
            if v["id"].as_u64() != Some(id) {
                continue; // réponse à une ancienne requête expirée
            }
            if let Some(e) = v.get("error") {
                return Err(e["message"].as_str().unwrap_or(tr("erreur du connecteur")).to_string());
            }
            return Ok(v["result"].clone());
        }
    }

    fn list_tools(&mut self) -> Result<Vec<Value>, String> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..20 {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let r = self.request("tools/list", params, Duration::from_secs(30))?;
            tools.extend(r["tools"].as_array().cloned().unwrap_or_default());
            cursor = r["nextCursor"].as_str().map(String::from);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// (Re)connecte tous les connecteurs configurés, en arrière-plan.
pub fn connect_all(cwd: PathBuf, enabled: bool, ctx: Option<eframe::egui::Context>) {
    let (configs, errors) = load_configs(&cwd);
    let generation = with(|m| {
        m.generation += 1;
        m.conns.clear(); // arrête les anciens processus
        m.tools.clear();
        m.status = configs
            .iter()
            .map(|c| Status {
                name: c.name.clone(),
                state: if !enabled || c.disabled { State::Disabled } else { State::Connecting },
                project: c.project,
                tool_names: Vec::new(),
            })
            .collect();
        for e in &errors {
            m.status.push(Status {
                name: "configuration".into(),
                state: State::Error(e.clone()),
                project: false,
                tool_names: Vec::new(),
            });
        }
        m.generation
    });
    if !enabled {
        return;
    }
    for cfg in configs.into_iter().filter(|c| !c.disabled) {
        let cwd = cwd.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = Conn::start(&cfg, &cwd).and_then(|mut c| c.list_tools().map(|t| (c, t)));
            with(|m| {
                if m.generation != generation {
                    return; // une reconnexion plus récente a eu lieu
                }
                let st = m.status.iter_mut().find(|s| s.name == cfg.name);
                match result {
                    Ok((conn, tools)) => {
                        let mut names = Vec::new();
                        for t in &tools {
                            let Some(tool) = t["name"].as_str() else { continue };
                            let mut schema = t.get("inputSchema").cloned().unwrap_or_else(|| json!({"type": "object"}));
                            if !schema.is_object() {
                                schema = json!({"type": "object"});
                            }
                            if schema.get("type").is_none() {
                                schema["type"] = json!("object");
                            }
                            let full = full_name(&cfg.name, tool);
                            names.push(tool.to_string());
                            m.tools.insert(
                                full,
                                ToolInfo {
                                    server: cfg.name.clone(),
                                    tool: tool.to_string(),
                                    description: t["description"].as_str().unwrap_or("").to_string(),
                                    schema,
                                },
                            );
                        }
                        m.conns.insert(cfg.name.clone(), Arc::new(Mutex::new(conn)));
                        if let Some(s) = st {
                            s.state = State::Ready { tools: names.len() };
                            s.tool_names = names;
                        }
                    }
                    Err(e) => {
                        if let Some(s) = st {
                            s.state = State::Error(e);
                        }
                    }
                }
            });
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }
}

pub fn status() -> Vec<Status> {
    with(|m| m.status.clone())
}

pub fn shutdown() {
    with(|m| {
        m.generation += 1;
        m.conns.clear();
        m.tools.clear();
    });
}

/// Définitions des outils MCP au format attendu par le modèle.
pub fn tool_definitions() -> Vec<Value> {
    with(|m| {
        let mut v: Vec<(&String, &ToolInfo)> = m.tools.iter().collect();
        v.sort_by(|a, b| a.0.cmp(b.0));
        v.into_iter()
            .map(|(full, t)| {
                let desc: String = format!("[Connecteur {}] {}", t.server, t.description).chars().take(600).collect();
                json!({"type": "function", "function": {"name": full, "description": desc, "parameters": t.schema}})
            })
            .collect()
    })
}

/// Appelle un outil MCP et renvoie son résultat en texte.
pub fn call(name: &str, args: &Value) -> Result<String, String> {
    let (conn, tool) = with(|m| {
        let t = m.tools.get(name)?;
        Some((m.conns.get(&t.server)?.clone(), t.tool.clone()))
    })
    .ok_or_else(|| format!("Connecteur indisponible pour l'outil {name}"))?;
    let mut c = conn.lock().unwrap();
    let args = if args.is_object() { args.clone() } else { json!({}) };
    let r = c.request("tools/call", json!({"name": tool, "arguments": args}), Duration::from_secs(300))?;
    let mut out = Vec::new();
    for item in r["content"].as_array().into_iter().flatten() {
        match item["type"].as_str() {
            Some("text") => out.push(item["text"].as_str().unwrap_or("").to_string()),
            Some("image") => out.push("[image renvoyée par le connecteur]".into()),
            Some("resource") => out.push(
                item["resource"]["text"]
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(|| format!("[ressource {}]", item["resource"]["uri"].as_str().unwrap_or(""))),
            ),
            Some("resource_link") => out.push(format!("[lien : {}]", item["uri"].as_str().unwrap_or(""))),
            _ => {}
        }
    }
    if out.is_empty() {
        if let Some(sc) = r.get("structuredContent") {
            out.push(sc.to_string());
        }
    }
    let text = out.join("\n");
    if r["isError"].as_bool().unwrap_or(false) {
        Err(if text.is_empty() { "le connecteur a signalé une erreur".into() } else { text })
    } else {
        Ok(if text.is_empty() { "(aucun contenu)".into() } else { text })
    }
}

/// Connecteurs proposés en un clic : (nom, description, commande, arguments, prérequis).
pub const PRESETS: &[(&str, &str, &str, &[&str], &str)] = &[
    ("memoire", "Mémoire en graphe (entités, relations)", "npx", &["-y", "@modelcontextprotocol/server-memory"], "Node.js"),
    ("context7", "Documentation à jour des bibliothèques", "npx", &["-y", "@upstash/context7-mcp"], "Node.js"),
    ("playwright", "Pilotage d'un navigateur web", "npx", &["-y", "@playwright/mcp@latest"], "Node.js"),
    ("fetch", "Lecture de pages web", "uvx", &["mcp-server-fetch"], "uv (Python)"),
    ("git", "Git avancé (historique, diff, branches)", "uvx", &["mcp-server-git"], "uv (Python)"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_claude_style_config() {
        let cfg = r#"{"mcpServers": {
            "fs": {"command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "C:/x"]},
            "gh": {"command": "uvx", "args": ["x"], "env": {"TOKEN": "abc"}, "disabled": true},
            "remote": {"type": "http", "url": "https://exemple.com/mcp"}
        }}"#;
        let v = parse_config(cfg, false).unwrap();
        assert_eq!(v.len(), 2, "les serveurs distants sont ignorés pour l'instant");
        assert_eq!(v[0].name, "fs");
        assert_eq!(v[0].args.len(), 3);
        assert!(v[1].disabled && v[1].env["TOKEN"] == "abc");
    }

    #[test]
    fn tool_names_are_valid_for_the_model() {
        assert_eq!(full_name("mon serveur", "lire.fichier"), "mcp__mon_serveur__lire_fichier");
        assert!(full_name(&"x".repeat(80), "outil").len() <= 64);
        assert!(is_mcp("mcp__a__b") && !is_mcp("read_file"));
    }

    /// Vrai serveur MCP minimal (script PowerShell) : lancement, initialisation, liste et appel d'outil.
    #[test]
    #[cfg(windows)]
    fn end_to_end_with_a_real_stdio_server() {
        let dir = std::env::temp_dir().join(format!("braise_mcp_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("serveur.ps1");
        std::fs::write(
            &script,
            r#"
while ($null -ne ($line = [Console]::In.ReadLine())) {
  $m = $line | ConvertFrom-Json
  if ($null -eq $m.id) { continue }
  if ($m.method -eq 'initialize') {
    $r = '{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"test","version":"1"}}'
  } elseif ($m.method -eq 'tools/list') {
    $r = '{"tools":[{"name":"saluer","description":"Dit bonjour","inputSchema":{"type":"object","properties":{"nom":{"type":"string"}},"required":["nom"]}}]}'
  } elseif ($m.method -eq 'tools/call') {
    $r = '{"content":[{"type":"text","text":"Bonjour ' + $m.params.arguments.nom + ' !"}]}'
  } else { $r = '{}' }
  [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":' + $m.id + ',"result":' + $r + '}')
  [Console]::Out.Flush()
}
"#,
        )
        .unwrap();
        let cfg = format!(
            r#"{{"mcpServers": {{"test": {{"command": "powershell.exe", "args": ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", {}]}}}}}}"#,
            serde_json::to_string(&script.display().to_string()).unwrap()
        );
        std::fs::create_dir_all(dir.join(".braise")).unwrap();
        std::fs::write(project_config_path(&dir), cfg).unwrap();

        connect_all(dir.clone(), true, None);
        let t0 = std::time::Instant::now();
        while !status().iter().any(|s| s.name == "test" && !matches!(s.state, State::Connecting)) {
            assert!(t0.elapsed() < Duration::from_secs(60), "connexion trop longue");
            std::thread::sleep(Duration::from_millis(100));
        }
        let st = status().into_iter().find(|s| s.name == "test").unwrap();
        assert_eq!(st.state, State::Ready { tools: 1 }, "{:?}", st.state);
        let defs = tool_definitions();
        assert_eq!(defs[0]["function"]["name"], "mcp__test__saluer");
        assert_eq!(defs[0]["function"]["parameters"]["required"][0], "nom");
        let out = call("mcp__test__saluer", &json!({"nom": "Braise"})).unwrap();
        assert_eq!(out, "Bonjour Braise !");
        assert_eq!(tool_label("mcp__test__saluer"), "🔌 test · saluer");
        shutdown();
        std::fs::remove_dir_all(&dir).ok();
    }
}
