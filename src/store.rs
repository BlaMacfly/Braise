//! Sauvegarde des conversations sur disque : %APPDATA%\Braise\conversations\<id>.json

use crate::i18n::tr;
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
    let t = fs::read_to_string(path(id)).map_err(|e| tr("Conversation illisible : {e}").replace("{e}", &e.to_string()))?;
    serde_json::from_str(&t).map_err(|e| tr("Conversation abîmée : {e}").replace("{e}", &e.to_string()))
}

pub fn delete(id: &str) -> Result<(), String> {
    fs::remove_file(path(id)).map_err(|e| e.to_string())
}

/// « à l'instant », « il y a 5 min », « hier », « il y a 3 j »…
pub fn ago(ts: u64) -> String {
    let d = now().saturating_sub(ts);
    match d {
        0..=59 => tr("à l'instant").into(),
        60..=3599 => tr("il y a {n} min").replace("{n}", &(d / 60).to_string()),
        3600..=86_399 => tr("il y a {n} h").replace("{n}", &(d / 3600).to_string()),
        86_400..=172_799 => tr("hier").into(),
        _ => tr("il y a {n} j").replace("{n}", &(d / 86_400).to_string()),
    }
}

/// Titre automatique : début du premier message.
pub fn title_from(text: &str) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() > 48 {
        format!("{}…", one_line.chars().take(48).collect::<String>().trim_end())
    } else if one_line.is_empty() {
        tr("Nouvelle conversation").into()
    } else {
        one_line
    }
}

// ------------------------------------------------------------------ recherche et export

/// Résultat de recherche : la conversation et un extrait autour du texte trouvé.
pub struct Hit {
    pub meta: Meta,
    pub snippet: String,
}

/// Textes lisibles d'une conversation sauvegardée (messages, réponses, infos).
fn texts(v: &serde_json::Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for e in v["entries"].as_array().into_iter().flatten() {
        if let Some(t) = e["User"].as_str() {
            out.push(("Toi".into(), t.to_string()));
        } else if let Some(t) = e["Assistant"]["text"].as_str() {
            out.push(("Braise".into(), t.to_string()));
        } else if let Some(t) = e["Info"].as_str() {
            out.push(("info".into(), t.to_string()));
        } else if let Some(t) = e["Error"].as_str() {
            out.push(("erreur".into(), t.to_string()));
        } else if let Some(name) = e["Tool"]["name"].as_str() {
            out.push(("outil".into(), name.to_string()));
        }
    }
    out
}

/// Cherche un texte dans toutes les conversations (titre et contenu, sans tenir compte de la casse).
pub fn search(query: &str) -> Vec<Hit> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for e in fs::read_dir(dir()).into_iter().flatten().flatten() {
        let Ok(text) = fs::read_to_string(e.path()) else { continue };
        let Ok(meta) = serde_json::from_str::<Meta>(&text) else { continue };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        let snippet = if meta.title.to_lowercase().contains(&q) {
            Some(String::new())
        } else {
            texts(&v).into_iter().find_map(|(_, t)| {
                let lower = t.to_lowercase();
                let pos = lower.find(&q)?;
                // extrait d'environ 90 caractères autour du mot trouvé
                let start = lower[..pos].char_indices().rev().nth(40).map(|(i, _)| i).unwrap_or(0);
                let s: String = t[start.min(t.len())..].chars().take(90).collect();
                Some(format!("…{}…", s.split_whitespace().collect::<Vec<_>>().join(" ")))
            })
        };
        if let Some(snippet) = snippet {
            hits.push(Hit { meta, snippet });
        }
    }
    hits.sort_by(|a, b| b.meta.updated.cmp(&a.meta.updated));
    hits
}

/// Conversation au format Markdown.
pub fn to_markdown(id: &str) -> Result<(String, String), String> {
    let v: serde_json::Value = load(id)?;
    let title = v["title"].as_str().unwrap_or("Conversation").to_string();
    let mut md = format!("# {title}\n\n");
    for (who, t) in texts(&v) {
        match who.as_str() {
            "Toi" => md.push_str(&format!("## 🧑 {}\n\n{t}\n\n", tr("Toi"))),
            "Braise" => md.push_str(&format!("## 🔥 Braise\n\n{t}\n\n")),
            "outil" => md.push_str(&format!("> 🔧 {} `{t}`\n\n", tr("outil :"))),
            _ => md.push_str(&format!("> {t}\n\n")),
        }
    }
    Ok((title, md))
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Conversation en HTML autonome (à ouvrir dans le navigateur, puis Imprimer → PDF).
pub fn to_html(id: &str) -> Result<(String, String), String> {
    let (title, md) = to_markdown(id)?;
    let mut body = String::new();
    let mut in_code = false;
    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            body.push_str(if in_code { "</pre>\n" } else { "<pre>" });
            in_code = !in_code;
            continue;
        }
        if in_code {
            body.push_str(&esc(line));
            body.push('\n');
        } else if let Some(h) = line.strip_prefix("## ") {
            body.push_str(&format!("<h2>{}</h2>\n", esc(h)));
        } else if let Some(h) = line.strip_prefix("# ") {
            body.push_str(&format!("<h1>{}</h1>\n", esc(h)));
        } else if let Some(q) = line.strip_prefix("> ") {
            body.push_str(&format!("<p class=\"note\">{}</p>\n", esc(q)));
        } else if !line.trim().is_empty() {
            body.push_str(&format!("<p>{}</p>\n", esc(line)));
        }
    }
    if in_code {
        body.push_str("</pre>\n");
    }
    let html = format!(
        "<!DOCTYPE html><html lang=\"fr\"><head><meta charset=\"utf-8\"><title>{}</title><style>\
         body{{font-family:system-ui,sans-serif;max-width:820px;margin:2em auto;padding:0 1em;line-height:1.5;color:#222}}\
         h1{{color:#d4600f}}h2{{border-bottom:1px solid #ddd;padding-bottom:.2em;margin-top:1.6em}}\
         pre{{background:#f4f4f6;padding:.8em;border-radius:6px;overflow-x:auto;font-size:.9em}}\
         .note{{color:#777;font-style:italic}}</style></head><body>\n{}</body></html>",
        esc(&title),
        body
    );
    Ok((title, html))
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
