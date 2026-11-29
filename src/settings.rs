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
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: "inkling-2-mini".into(),
            api_key: String::new(),
            temperature: 0.6,
            max_steps: 60,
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
