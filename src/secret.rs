//! Fichiers sensibles (.env, clés, mots de passe) : le modèle ne peut pas lire leur contenu.
//!
//! Le modèle tourne sur le PC, mais il peut chercher sur le web, lire des pages piégées et appeler des
//! connecteurs : un secret qu'il n'a jamais vu ne peut pas fuir. Ce n'est pas une prison pour autant :
//! une commande que tu autorises garde les droits de ton compte. D'où un second filet, `mask`, qui
//! retire les secrets connus du projet de la sortie des commandes.

use globset::{GlobBuilder, GlobMatcher};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Motifs par défaut. Sans « / » : un nom de fichier ou de dossier. Avec « / » : une fin de chemin.
/// « ! » annule un motif précédent.
const DEFAULTS: &[&str] = &[
    ".env", ".env.*", "*.env", "!.env.example", "!.env.sample", "!.env.template", "!.env.dist", "!example.env",
    "*.pem", "*.key", "*.pfx", "*.p12", "*.ppk", "*.kdbx", "*.keystore", "*.jks", "id_rsa", "id_dsa", "id_ecdsa",
    "id_ed25519", ".netrc", "_netrc", ".pypirc", ".npmrc", ".git-credentials", ".htpasswd", "*.tfvars", "*.tfstate",
    "secrets.json", "secrets.yml", "secrets.yaml", "secrets.toml", "credentials.json", "service-account*.json",
    ".ssh", ".gnupg", ".aws/credentials", ".kube/config", ".docker/config.json", "braise/settings.json", "braise/mcp.json",
    "!.ssh/*.pub",
];

/// Fichier de règles d'un projet : il peut ajouter des protections, jamais en retirer.
pub const IGNORE_FILE: &str = ".braiseignore";

struct Rule {
    deny: bool,
    glob: GlobMatcher,
    /// Motif avec « / » : comparé à la fin du chemin, sinon à chaque nom
    path: bool,
}

fn rules<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<Rule> {
    lines
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let (deny, p) = match l.strip_prefix('!') {
                Some(p) => (false, p),
                None => (true, l),
            };
            let p = p.replace('\\', "/");
            let p = p.trim_matches('/').to_string();
            let path = p.contains('/');
            let full = if path && !p.starts_with("**/") { format!("**/{p}") } else { p };
            let glob = GlobBuilder::new(&full).case_insensitive(true).literal_separator(true).build().ok()?;
            Some(Rule { deny, glob: glob.compile_matcher(), path })
        })
        .collect()
}

/// Le chemin est-il protégé par ces règles ? La dernière qui correspond l'emporte.
fn denied(rules: &[Rule], path: &Path) -> bool {
    // chaque niveau du chemin : protéger un dossier protège ce qu'il contient
    let mut names: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            // « .env::$DATA » et « .env. » désignent le même fichier que « .env » sous Windows
            Component::Normal(n) => {
                let n = n.to_string_lossy();
                Some(n.split(':').next().unwrap_or("").trim_end_matches(['.', ' ']).to_string())
            }
            _ => None,
        })
        .collect();
    if names.is_empty() {
        names.push(String::new());
    }
    let mut full = String::new();
    let mut levels = Vec::new();
    for n in &names {
        full.push('/');
        full.push_str(n);
        levels.push((n.as_str(), full.clone()));
    }
    let mut out = false;
    for r in rules {
        if levels.iter().any(|(n, p)| if r.path { r.glob.is_match(&p[1..]) } else { r.glob.is_match(n) }) {
            out = r.deny;
        }
    }
    out
}

static RULES: Mutex<Option<Arc<Vec<Rule>>>> = Mutex::new(None);

/// Active la protection avec les motifs ajoutés par l'utilisateur, ou la coupe.
pub fn configure(enabled: bool, extra: &str) {
    *RULES.lock().unwrap() = enabled.then(|| Arc::new(rules(DEFAULTS.iter().copied().chain(extra.lines()))));
}

/// Protection du projet en cours : réglages + .braiseignore.
pub struct Shield {
    base: Option<Arc<Vec<Rule>>>,
    project: Vec<Rule>,
    root: PathBuf,
}

impl Shield {
    pub fn new(root: &Path) -> Self {
        let base = RULES.lock().unwrap().clone();
        let project = match &base {
            Some(_) => std::fs::read_to_string(root.join(IGNORE_FILE))
                .map(|t| rules(t.lines().filter(|l| !l.trim_start().starts_with('!'))))
                .unwrap_or_default(),
            None => Vec::new(),
        };
        Self { base, project, root: root.to_path_buf() }
    }

    fn hit(&self, p: &Path) -> bool {
        let Some(base) = &self.base else { return false };
        if denied(base, p) {
            return true;
        }
        // les règles du projet ne regardent que l'intérieur du projet
        let inside = p.strip_prefix(&self.root).ok();
        inside.is_some_and(|r| denied(&self.project, r))
    }

    /// Contenu interdit au modèle ?
    pub fn blocks(&self, path: &Path) -> bool {
        if self.base.is_none() {
            return false;
        }
        // chemin réel aussi : un lien ou un nom court Windows ne contourne pas la règle
        self.hit(path)
            || std::fs::canonicalize(path).is_ok_and(|p| {
                let s = p.to_string_lossy();
                self.hit(Path::new(s.strip_prefix(r"\\?\").unwrap_or(&s)))
            })
    }

    /// Comme `blocks`, sans accès au disque (pour parcourir un projet entier).
    pub fn blocks_name(&self, path: &Path) -> bool {
        self.hit(path)
    }

    /// Fichier protégé existant nommé dans une commande.
    pub fn in_command(&self, command: &str) -> Option<String> {
        self.base.as_ref()?;
        command
            .split(|c: char| c.is_whitespace() || "\"'`;|&()<>=,{}@".contains(c))
            .filter(|t| !t.is_empty() && !t.contains(['*', '?']))
            .find(|t| {
                let p = expand(t, &self.root);
                // « .ssh » ou « .env » cités dans un message de commit ne comptent que s'ils existent
                self.blocks(&p) && p.exists()
            })
            .map(String::from)
    }

    /// Remplace dans une sortie les secrets rangés dans les .env du projet.
    pub fn mask(&self, text: String) -> String {
        if self.base.is_none() {
            return text;
        }
        let mut out = text;
        for v in self.values() {
            if out.contains(&v) {
                out = out.replace(&v, "••••••");
            }
        }
        out
    }

    /// Valeurs secrètes des fichiers .env à la racine du projet et un niveau dessous.
    fn values(&self) -> Vec<String> {
        let mut dirs = vec![self.root.clone()];
        dirs.extend(
            std::fs::read_dir(&self.root)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .filter(|e| !matches!(e.file_name().to_string_lossy().as_ref(), "node_modules" | "target" | ".git"))
                .map(|e| e.path())
                .take(60),
        );
        let mut out = Vec::new();
        for d in dirs {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().to_lowercase();
                let env = name.starts_with(".env") || name.ends_with(".env");
                if env && e.metadata().is_ok_and(|m| m.is_file() && m.len() < 200_000) && self.hit(&e.path()) {
                    out.extend(secrets(&std::fs::read_to_string(e.path()).unwrap_or_default()));
                }
            }
        }
        // les plus longs d'abord : un secret peut en contenir un autre
        out.sort_by_key(|v| std::cmp::Reverse(v.len()));
        out.dedup();
        out
    }
}

/// Valeurs d'un fichier .env dont le nom annonce un secret (« PORT=3000 » n'en est pas un).
fn secrets(env: &str) -> Vec<String> {
    const WORDS: &[&str] = &[
        "KEY", "TOKEN", "SECRET", "PASS", "PWD", "CRED", "AUTH", "PRIVATE", "DSN", "DATABASE_URL", "REDIS_URL",
        "MONGO", "CONNECTION", "WEBHOOK", "SALT",
    ];
    env.lines()
        .filter_map(|l| l.trim().trim_start_matches("export ").split_once('='))
        .filter(|(k, _)| {
            let k = k.to_uppercase();
            WORDS.iter().any(|w| k.contains(w))
        })
        .map(|(_, v)| {
            let v = v.trim();
            match v.chars().next() {
                Some(q @ ('"' | '\'')) => v[1..].split(q).next().unwrap_or("").to_string(),
                _ => v.split(" #").next().unwrap_or("").trim().to_string(),
            }
        })
        .filter(|v| v.chars().count() >= 8)
        .collect()
}

/// Chemin cité dans une commande : ~ et les variables du dossier personnel sont développés.
fn expand(t: &str, root: &Path) -> PathBuf {
    let l = t.to_lowercase();
    for p in ["$env:userprofile", "%userprofile%", "${home}", "$home", "~"] {
        if let (true, Some(home)) = (l.starts_with(p), dirs::home_dir()) {
            return home.join(t[p.len()..].trim_start_matches(['/', '\\']));
        }
    }
    root.join(t)
}

pub fn refusal(path: &str) -> String {
    format!(
        "« {path} » est protégé : il peut contenir des mots de passe ou des clés, et l'utilisateur a choisi de ne \
         pas les montrer au modèle. N'essaie pas de le lire autrement. Si tu as besoin de connaître les noms des \
         variables, regarde un fichier d'exemple (.env.example) ou le code, ou demande à l'utilisateur."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shield(root: &Path, extra: &str) -> Shield {
        Shield {
            base: Some(Arc::new(rules(DEFAULTS.iter().copied().chain(extra.lines())))),
            project: std::fs::read_to_string(root.join(IGNORE_FILE))
                .map(|t| rules(t.lines().filter(|l| !l.trim_start().starts_with('!'))))
                .unwrap_or_default(),
            root: root.to_path_buf(),
        }
    }

    #[test]
    fn default_patterns() {
        let s = shield(Path::new("/projet"), "");
        for p in [
            "/projet/.env", "/projet/.ENV", "/projet/api/.env.local", "/projet/prod.env", "/projet/cle.pem",
            "/home/x/.ssh/config", "/home/x/.ssh/id_rsa", "/home/x/.aws/credentials", "/projet/.env::$DATA", "/projet/.env.",
            "/home/x/.config/Braise/settings.json",
        ] {
            assert!(s.blocks(Path::new(p)), "{p} devrait être protégé");
        }
        for p in [
            "/projet/.env.example", "/projet/src/main.rs", "/projet/src/environment.ts", "/projet/keyboard.rs",
            "/projet/settings.json", "/home/x/.ssh/id_rsa.pub", "/projet/README.md",
        ] {
            assert!(!s.blocks(Path::new(p)), "{p} ne devrait pas être protégé");
        }
        // l'utilisateur peut ajouter et retirer
        let s = shield(Path::new("/projet"), "clients/*.csv\nprive\n!.env.test");
        assert!(s.blocks(Path::new("/projet/data/clients/a.csv")) && s.blocks(Path::new("/projet/prive/x/y.txt")));
        assert!(!s.blocks(Path::new("/projet/.env.test")) && s.blocks(Path::new("/projet/.env")));
    }

    #[test]
    fn project_rules_commands_and_masking() {
        let dir = std::env::temp_dir().join(format!("braise_secret_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("api")).unwrap();
        std::fs::write(dir.join(".env"), "PORT=3000\nexport API_KEY=\"sk-abcdef123456\" # clé\nDB_PASSWORD=motdepasse1\n").unwrap();
        std::fs::write(dir.join("api/.env.local"), "TOKEN=jeton-de-l-api\n").unwrap();
        std::fs::write(dir.join(IGNORE_FILE), "# privé\nnotes.txt\n!.env\n").unwrap();
        let s = shield(&dir, "");
        assert!(s.blocks(&dir.join("notes.txt")));
        assert!(s.blocks(&dir.join(".env")), "un projet ne peut pas lever la protection");
        assert_eq!(s.in_command("Get-Content .\\.env | Select -First 3").is_some(), cfg!(windows));
        assert!(s.in_command("cat './.env'").is_some());
        assert!(s.in_command("node --env-file=.env app.js").is_some());
        assert!(s.in_command("cp .env.example .env.prod").is_none(), "le fichier n'existe pas encore");
        assert!(s.in_command("cargo test").is_none());
        let m = s.mask("port 3000, clé sk-abcdef123456, mdp motdepasse1, jeton-de-l-api".into());
        assert_eq!(m, "port 3000, clé ••••••, mdp ••••••, ••••••");
        std::fs::remove_dir_all(&dir).ok();
    }
}
