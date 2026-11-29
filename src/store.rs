//! Sauvegarde des conversations sur disque : %APPDATA%\Braise\conversations\<id>.json

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Braise")
        .join("conversations")
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn new_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}", nanos)
}

/// Métadonnées lues pour la liste (le reste du fichier est ignoré).
#[derive(Clone, Deserialize)]
pub struct Meta {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub updated: u64,
}

fn path(id: &str) -> PathBuf {
    // l'id est généré par nous (hexadécimal) ; on filtre quand même par sécurité
    let safe: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    dir().join(format!("{safe}.json"))
}

pub fn list() -> Vec<Meta> {
    let mut out: Vec<Meta> = fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| fs::read_to_string(e.path()).ok())
        .filter_map(|t| serde_json::from_str::<Meta>(&t).ok())
        .collect();
    out.sort_by(|a, b| b.updated.cmp(&a.updated));
    out
}

pub fn save<T: Serialize>(id: &str, conv: &T) -> Result<(), String> {
    fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let json = serde_json::to_string(conv).map_err(|e| e.to_string())?;
    // écriture atomique : fichier temporaire puis renommage
    let tmp = path(id).with_extension("json.tmp");
    fs::write(&tmp, json).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path(id)).map_err(|e| e.to_string())
}

pub fn load<T: DeserializeOwned>(id: &str) -> Result<T, String> {
    let t = fs::read_to_string(path(id)).map_err(|e| format!("Conversation illisible : {e}"))?;
    serde_json::from_str(&t).map_err(|e| format!("Conversation abîmée : {e}"))
}

pub fn delete(id: &str) -> Result<(), String> {
    fs::remove_file(path(id)).map_err(|e| e.to_string())
}

/// « à l'instant », « il y a 5 min », « hier », « il y a 3 j »…
pub fn ago(ts: u64) -> String {
    let d = now().saturating_sub(ts);
    match d {
        0..=59 => "à l'instant".into(),
        60..=3599 => format!("il y a {} min", d / 60),
        3600..=86_399 => format!("il y a {} h", d / 3600),
        86_400..=172_799 => "hier".into(),
        _ => format!("il y a {} j", d / 86_400),
    }
}

/// Titre automatique : début du premier message.
pub fn title_from(text: &str) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() > 48 {
        format!("{}…", one_line.chars().take(48).collect::<String>().trim_end())
    } else if one_line.is_empty() {
        "Nouvelle conversation".into()
    } else {
        one_line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_and_ago() {
        assert_eq!(title_from("  Bonjour\n  Braise  "), "Bonjour Braise");
        assert!(title_from(&"mot ".repeat(40)).ends_with('…'));
        assert_eq!(ago(now()), "à l'instant");
        assert_eq!(ago(now() - 7200), "il y a 2 h");
    }

    #[test]
    fn path_is_sanitized() {
        assert!(path("..\\..\\evil").file_name().unwrap().to_str().unwrap() == "evil.json");
    }
}
