use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub temperature: f32,
    pub max_steps: u32,
    /// Itérations par tâche en mode autonome
    pub auto_max_steps: u32,
    /// Appels d'outils par tâche (0 = sans limite)
    pub max_tool_calls: u32,
    /// Détecter les boucles (appels répétés, réflexion sans fin)
    pub loop_guard: bool,
    pub working_dir: String,
    pub auto_approve: bool,
    /// true = Braise lance lui-même llama.cpp ; false = serveur externe (LM Studio, Ollama…)
    pub integrated: bool,
    pub model_path: String,
    pub hf_repo: String,
    pub hf_file: String,
    pub ctx_size: u32,
    pub gpu_layers: i32,
    pub autostart: bool,
    pub stt_model: String,
    pub tts_voice: String,
    pub voice_lang: String,
    pub tts_speed: f32,
    /// Autorise le modèle à chercher sur le web et lire des pages
    pub web_access: bool,
    /// Vision : charger le fichier mmproj pour que le modèle lise les images
    pub vision: bool,
    pub mmproj_path: String,
    /// Voix : appuyer pour parler (Espace) au lieu de la détection automatique
    pub voice_ptt: bool,
    /// Voix : avec un casque, parler coupe la réponse de Braise
    pub voice_barge_in: bool,
    /// Recherche sémantique dans le projet (onglet Codage)
    pub rag_enabled: bool,
    pub rag_model: String,
    pub rag_gpu: bool,
    /// Vérifier les mises à jour au démarrage
    pub update_check: bool,
    /// Cache KV compressé (q8_0 + flash attention) : ~2x plus de contexte pour la même VRAM
    pub kv_quant: bool,
    /// Vérification automatique (compilation / tests) après chaque modification de code
    pub verify_enabled: bool,
    /// Commande de vérification par dossier de projet (vide = détection automatique)
    pub verify_cmds: std::collections::HashMap<String, String>,
    /// Température dans l'onglet Codage (plus basse = moins d'inventions)
    pub code_temperature: f32,
    /// Décodage spéculatif : auto | draft | ngram | off
    pub spec_mode: String,
    /// Formatage automatique du code modifié (cargo fmt, prettier, black…)
    pub format_enabled: bool,
    /// Carte du dépôt (fichiers et fonctions) ajoutée aux instructions de l'onglet Codage
    pub repo_map: bool,
    /// Relecture critique des modifications en fin de tâche
    pub review_enabled: bool,
    /// Connecteurs MCP activés
    pub mcp_enabled: bool,
    /// Connecteurs MCP autorisés à agir sans validation
    pub mcp_trusted: Vec<String>,
    /// Thème de couleur de l'interface (clé de theme::THEMES)
    pub theme: String,
    /// Point de sauvegarde Git automatique avant chaque tâche de codage
    pub git_checkpoints: bool,
    /// Notification système quand une longue tâche se termine
    pub notify: bool,
    /// Langue de l'interface : auto, fr, en
    pub lang: String,
    /// Panneau de droite (Modifications / Fichiers / Terminal / Problèmes) affiché
    pub show_workspace: bool,
    /// Consignes de l'utilisateur, ajoutées aux instructions du modèle dans les deux onglets
    pub custom_instructions: String,
    /// Ne pas montrer au modèle le contenu des fichiers sensibles (.env, clés…)
    pub protect_secrets: bool,
    /// Motifs ajoutés par l'utilisateur, un par ligne (« ! » pour autoriser)
    pub secret_patterns: String,
    /// Skills désactivés
    pub skills_disabled: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: "inkling-2-mini".into(),
            api_key: String::new(),
            temperature: 0.6,
            max_steps: 150,
            auto_max_steps: 2_000,
            max_tool_calls: 1_000,
            loop_guard: true,
            working_dir: std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            auto_approve: false,
            integrated: true,
            model_path: String::new(),
            hf_repo: "unsloth/Inkling-2-Mini-GGUF".into(),
            hf_file: "Inkling-2-Mini-UD-Q4_K_M.gguf".into(),
            ctx_size: 32768,
            gpu_layers: 999,
            autostart: true,
            stt_model: "small-q5_1".into(),
            tts_voice: "fr_FR-siwis-medium".into(),
            voice_lang: "fr".into(),
            tts_speed: 1.0,
            web_access: true,
            vision: true,
            mmproj_path: String::new(),
            voice_ptt: false,
            voice_barge_in: false,
            rag_enabled: true,
            rag_model: "nomic".into(),
            rag_gpu: false,
            update_check: true,
            kv_quant: true,
            verify_enabled: true,
            verify_cmds: Default::default(),
            code_temperature: 0.3,
            spec_mode: "auto".into(),
            format_enabled: true,
            repo_map: true,
            review_enabled: true,
            mcp_enabled: true,
            mcp_trusted: Vec::new(),
            theme: "braise".into(),
            git_checkpoints: true,
            notify: true,
            lang: "auto".into(),
            show_workspace: false,
            custom_instructions: String::new(),
            protect_secrets: true,
            secret_patterns: String::new(),
            skills_disabled: Vec::new(),
        }
    }
}

fn path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("Braise").join("settings.json"))
}

impl Settings {
    pub fn load() -> Self {
        path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Some(p) = path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(t) = serde_json::to_string_pretty(self) {
                let _ = std::fs::write(p, t);
            }
        }
    }
}
