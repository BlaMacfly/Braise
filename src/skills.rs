//! Standards partagés avec les autres agents de code :
//! - AGENTS.md : consignes d'un projet (CLAUDE.md est lu à défaut) ;
//! - skills : savoir-faire réutilisables, un dossier avec un fichier SKILL.md (nom, description, marche à suivre).
//!   Le modèle ne voit que le nom et la description ; il charge la marche à suivre quand il en a besoin.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Taille maximale d'un fichier de consignes dans le prompt (≈ 4 000 tokens).
const RULES_MAX: usize = 12_000;
/// Taille maximale d'une marche à suivre.
const SKILL_MAX: usize = 24_000;
/// Nombre de skills annoncés au modèle (chacun coûte environ 60 tokens à chaque message).
const LISTED_MAX: usize = 40;

/// Début d'un texte, coupé proprement. Renvoie true si la fin manque.
fn head(t: &str, max: usize) -> (&str, bool) {
    if t.len() <= max {
        return (t, false);
    }
    let mut i = max;
    while !t.is_char_boundary(i) {
        i -= 1;
    }
    (&t[..i], true)
}

// ------------------------------------------------------------------ AGENTS.md

/// Dossiers dont les consignes s'appliquent : de la racine du dépôt Git jusqu'au dossier de travail.
fn rule_dirs(cwd: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    for d in cwd.ancestors() {
        v.push(d.to_path_buf());
        if d.join(".git").exists() {
            v.reverse();
            return v;
        }
    }
    vec![cwd.to_path_buf()] // pas de dépôt : seulement le dossier de travail
}

/// Fichiers de consignes du projet, du plus général au plus précis.
pub fn rule_files(cwd: &Path) -> Vec<PathBuf> {
    rule_dirs(cwd)
        .iter()
        .filter_map(|d| ["AGENTS.md", "CLAUDE.md"].iter().map(|n| d.join(n)).find(|p| p.is_file()))
        .collect()
}

/// Partie du prompt système : consignes du projet, et celles des sous-dossiers signalées.
pub fn project_rules(cwd: &Path) -> String {
    let mut s = String::new();
    for p in rule_files(cwd) {
        let Ok(t) = std::fs::read_to_string(&p) else { continue };
        let (t, cut) = head(t.trim(), RULES_MAX);
        if t.is_empty() {
            continue;
        }
        s.push_str(&format!("\n\n# Project instructions ({})\n{t}", p.display()));
        if cut {
            s.push_str("\n… (file truncated: read the rest with read_file if you need it)");
        }
    }
    let nested: Vec<String> = ignore::WalkBuilder::new(cwd)
        .max_depth(Some(4))
        .build()
        .flatten()
        .filter(|e| e.depth() > 1 && e.file_name() == "AGENTS.md")
        .map(|e| e.path().strip_prefix(cwd).unwrap_or(e.path()).to_string_lossy().replace('\\', "/"))
        .take(10)
        .collect();
    if !nested.is_empty() {
        s.push_str(&format!(
            "\n\nThese subfolders have their own instructions. Before changing files in one of them, read: {}.",
            nested.join(", ")
        ));
    }
    s
}

// ------------------------------------------------------------------ skills

#[derive(Clone, Debug, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub dir: PathBuf,
    /// Seulement à la demande de l'utilisateur (/nom), jamais proposé au modèle
    pub manual: bool,
    /// Trouvé dans le projet (sinon : pour tous les projets)
    pub project: bool,
}

static DISABLED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Skills désactivés dans les réglages.
pub fn set_disabled(names: Vec<String>) {
    *DISABLED.lock().unwrap() = names;
}

pub fn global_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("Braise").join("skills"))
}

/// Tous les skills trouvés. `cwd` : dossier du projet (aucun dans l'onglet Chat).
/// Le projet passe avant le dossier personnel ; à nom égal, le premier trouvé gagne.
pub fn all(cwd: Option<&Path>) -> Vec<Skill> {
    let mut dirs: Vec<(PathBuf, bool)> = Vec::new();
    for sub in [".braise", ".agents", ".claude"] {
        dirs.extend(cwd.map(|c| (c.join(sub).join("skills"), true)));
    }
    dirs.extend(global_dir().map(|d| (d, false)));
    if let Some(h) = dirs::home_dir() {
        dirs.push((h.join(".agents").join("skills"), false));
        dirs.push((h.join(".claude").join("skills"), false));
    }
    find(&dirs)
}

fn find(dirs: &[(PathBuf, bool)]) -> Vec<Skill> {
    let mut out: Vec<Skill> = Vec::new();
    for (d, project) in dirs {
        let mut found: Vec<Skill> = std::fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| load(&e.path(), *project))
            .collect();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        for s in found {
            if !out.iter().any(|o| o.name == s.name) {
                out.push(s);
            }
        }
    }
    out
}

/// Skills utilisables (sans ceux désactivés dans les réglages).
pub fn active(cwd: Option<&Path>) -> Vec<Skill> {
    let off = DISABLED.lock().unwrap().clone();
    all(cwd).into_iter().filter(|s| !off.contains(&s.name)).collect()
}

fn load(dir: &Path, project: bool) -> Option<Skill> {
    let text = std::fs::read_to_string(dir.join("SKILL.md")).ok()?;
    let (front, body) = split_front(&text);
    let name: String = field(front, "name")
        .unwrap_or_else(|| dir.file_name().unwrap_or_default().to_string_lossy().into_owned())
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let description = field(front, "description").unwrap_or_else(|| {
        // sans description : première ligne de texte
        body.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or("").to_string()
    });
    if name.is_empty() {
        return None;
    }
    Some(Skill {
        name,
        description,
        dir: dir.to_path_buf(),
        manual: field(front, "disable-model-invocation").is_some_and(|v| v == "true"),
        project,
    })
}

/// Sépare l'en-tête YAML (entre deux lignes ---) du texte.
fn split_front(t: &str) -> (&str, &str) {
    let t = t.trim_start_matches('\u{feff}');
    let Some(rest) = t.strip_prefix("---") else { return ("", t) };
    match rest.find("\n---") {
        Some(i) => {
            let body = &rest[i + 4..];
            (&rest[..i], body.split_once('\n').map_or("", |(_, b)| b))
        }
        None => ("", t),
    }
}

/// Valeur d'un champ simple de l'en-tête : sur une ligne, entre guillemets, ou sur plusieurs lignes en retrait.
fn field(front: &str, key: &str) -> Option<String> {
    let mut lines = front.lines();
    while let Some(l) = lines.next() {
        let Some(v) = l.strip_prefix(key).and_then(|r| r.strip_prefix(':')) else { continue };
        let v = v.trim();
        let mut parts: Vec<&str> = if matches!(v, "" | ">" | "|" | ">-" | "|-" | ">+" | "|+") { vec![] } else { vec![v] };
        parts.extend(
            lines
                .by_ref()
                .take_while(|l| l.trim().is_empty() || l.starts_with([' ', '\t']))
                .map(str::trim)
                .filter(|l| !l.is_empty()),
        );
        let v = parts.join(" ");
        let q = v.strip_prefix('"').and_then(|x| x.strip_suffix('"')).map(|x| x.replace("\\\"", "\""));
        let q = q.or_else(|| v.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')).map(|x| x.replace("''", "'")));
        return Some(q.unwrap_or(v)).filter(|v| !v.is_empty());
    }
    None
}

/// Liste pour le prompt système (vide s'il n'y en a pas).
pub fn prompt(cwd: Option<&Path>) -> String {
    let list: Vec<Skill> = active(cwd).into_iter().filter(|s| !s.manual).take(LISTED_MAX).collect();
    if list.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "\n\n# Skills\nReady-made instructions for specific kinds of work. When the request matches one, call the \
         `skill` tool with its name first, then follow what it returns. Ignore them otherwise.\n",
    );
    for k in list {
        let d: String = k.description.chars().take(300).collect();
        s.push_str(&format!("- {}: {d}\n", k.name));
    }
    s
}

/// Marche à suivre d'un skill, avec son dossier et les fichiers qui l'accompagnent.
pub fn read(s: &Skill, with_files: bool) -> Result<String, String> {
    let text = std::fs::read_to_string(s.dir.join("SKILL.md")).map_err(|e| format!("Skill illisible : {e}"))?;
    let (_, body) = split_front(&text);
    let (body, cut) = head(body.trim(), SKILL_MAX);
    let mut out = format!("# Skill : {}\n", s.name);
    if with_files {
        let mut files: Vec<String> = ignore::WalkBuilder::new(&s.dir)
            .max_depth(Some(3))
            .build()
            .flatten()
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()) && e.file_name() != "SKILL.md")
            .map(|e| e.path().strip_prefix(&s.dir).unwrap_or(e.path()).to_string_lossy().replace('\\', "/"))
            .take(40)
            .collect();
        files.sort();
        out.push_str(&format!("Dossier du skill (les chemins relatifs ci-dessous en partent) : {}\n", s.dir.display()));
        if !files.is_empty() {
            out.push_str(&format!("Autres fichiers, à lire seulement si besoin : {}\n", files.join(", ")));
        }
    }
    out.push_str(&format!("\n{body}"));
    if cut {
        out.push_str("\n… (suite dans SKILL.md)");
    }
    Ok(out)
}

/// Outil `skill` appelé par le modèle.
pub fn call(name: &str, cwd: Option<&Path>) -> Result<String, String> {
    let list = active(cwd);
    let name = name.trim().trim_start_matches('/');
    match list.iter().find(|s| s.name.eq_ignore_ascii_case(name) && !s.manual) {
        Some(s) => read(s, cwd.is_some()),
        None => {
            let names: Vec<&str> = list.iter().filter(|s| !s.manual).map(|s| s.name.as_str()).collect();
            Err(format!("Skill inconnu : {name}. Disponibles : {}", names.join(", ")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("braise_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn agents_md_from_repo_root_to_folder() {
        let d = tmp("agents");
        let sub = d.join("app");
        std::fs::create_dir_all(sub.join("web")).unwrap();
        std::fs::create_dir_all(d.join(".git")).unwrap();
        std::fs::write(d.join("AGENTS.md"), "REGLE_RACINE").unwrap();
        std::fs::write(d.join("CLAUDE.md"), "IGNORE_CAR_AGENTS").unwrap();
        std::fs::write(sub.join("CLAUDE.md"), "REGLE_APP").unwrap();
        std::fs::write(sub.join("web/AGENTS.md"), "REGLE_WEB").unwrap();
        let p = project_rules(&sub);
        assert!(p.find("REGLE_RACINE").unwrap() < p.find("REGLE_APP").unwrap(), "du général au précis : {p}");
        assert!(!p.contains("IGNORE_CAR_AGENTS") && !p.contains("REGLE_WEB") && p.contains("web/AGENTS.md"));
        // sans dépôt Git, on ne remonte pas
        std::fs::remove_dir_all(d.join(".git")).unwrap();
        assert!(!project_rules(&sub).contains("REGLE_RACINE"));
        std::fs::write(sub.join("CLAUDE.md"), "é".repeat(20_000)).unwrap();
        assert!(project_rules(&sub).contains("truncated"));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn skills_are_parsed_listed_and_read() {
        let d = tmp("skills");
        let add = |folder: &str, text: &str| {
            std::fs::create_dir_all(d.join(folder)).unwrap();
            std::fs::write(d.join(folder).join("SKILL.md"), text).unwrap();
        };
        add("a", "---\nname: revue\ndescription: \"Relire : le code\"\n---\n\n# Revue\nEtape 1\n");
        add("b", "---\r\nname: notes\r\ndescription: >\r\n  Écrire des\r\n  notes\r\ndisable-model-invocation: true\r\n---\r\nCorps\r\n");
        add("sans entete", "# Titre\nJuste du texte");
        std::fs::create_dir_all(d.join("vide")).unwrap();
        std::fs::write(d.join("a/modele.txt"), "x").unwrap();
        let l = find(&[(d.clone(), true)]);
        assert_eq!(l.len(), 3, "{l:?}");
        let get = |n: &str| l.iter().find(|s| s.name == n).unwrap();
        assert_eq!(get("revue").description, "Relire : le code");
        assert_eq!(get("notes").description, "Écrire des notes");
        assert!(get("notes").manual && !get("revue").manual);
        assert_eq!(get("sans-entete").description, "Juste du texte");
        let t = read(get("revue"), true).unwrap();
        assert!(t.contains("Etape 1") && t.contains("modele.txt") && !t.contains("description:"), "{t}");
        assert!(read(get("notes"), false).unwrap().trim_end().ends_with("Corps"));
        std::fs::remove_dir_all(&d).ok();
    }
}
