//! Intégration Git : points de sauvegarde automatiques (sans toucher à tes branches ni à ton index),
//! retour en arrière, état des fichiers, diff, commit.
//!
//! Les points de sauvegarde sont des commits « invisibles » rangés sous refs/braise/checkpoints/ :
//! ils capturent tout le dossier (fichiers non suivis compris, .gitignore respecté).

use crate::i18n::tr;
use std::path::Path;
use std::process::Command;

fn git_cmd(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir);
    // identité neutre pour les commits internes de Braise (si l'utilisateur n'en a pas)
    c.env("GIT_AUTHOR_NAME", "Braise")
        .env("GIT_AUTHOR_EMAIL", "braise@localhost")
        .env("GIT_COMMITTER_NAME", "Braise")
        .env("GIT_COMMITTER_EMAIL", "braise@localhost");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

fn run(mut c: Command) -> Result<String, String> {
    let out = c.output().map_err(|e| tr("git introuvable : {e}").replace("{e}", &e.to_string()))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut c = git_cmd(dir);
    c.args(args);
    run(c)
}

pub fn available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let mut c = Command::new("git");
        c.arg("--version");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        c.output().map(|o| o.status.success()).unwrap_or(false)
    })
}

pub fn is_repo(dir: &Path) -> bool {
    available() && git(dir, &["rev-parse", "--is-inside-work-tree"]).map(|s| s.trim() == "true").unwrap_or(false)
}

pub fn init(dir: &Path) -> Result<(), String> {
    git(dir, &["init"]).map(|_| ())
}

fn has_head(dir: &Path) -> bool {
    git(dir, &["rev-parse", "--verify", "-q", "HEAD"]).is_ok()
}

// ------------------------------------------------------------------ points de sauvegarde

#[derive(Clone, Debug)]
pub struct Checkpoint {
    pub sha: String,
    pub label: String,
    /// secondes depuis 1970
    pub time: u64,
}

/// Capture l'état complet du dossier dans un commit interne. Ne modifie ni l'index, ni les branches,
/// ni les fichiers. Renvoie l'identifiant du point de sauvegarde.
pub fn checkpoint(dir: &Path, label: &str) -> Result<String, String> {
    let idx = std::env::temp_dir().join(format!("braise-index-{}-{}", std::process::id(), crate::store::new_id()));
    let with_index = |args: &[&str]| {
        let mut c = git_cmd(dir);
        c.env("GIT_INDEX_FILE", &idx).args(args);
        run(c)
    };
    let head = has_head(dir);
    if head {
        with_index(&["read-tree", "HEAD"])?;
    } else {
        with_index(&["read-tree", "--empty"])?;
    }
    with_index(&["add", "-A"])?;
    let tree = with_index(&["write-tree"])?.trim().to_string();
    let _ = std::fs::remove_file(&idx);
    let msg = format!("braise: {label}");
    let sha = if head {
        git(dir, &["commit-tree", &tree, "-p", "HEAD", "-m", &msg])?
    } else {
        git(dir, &["commit-tree", &tree, "-m", &msg])?
    };
    let sha = sha.trim().to_string();
    let now = crate::store::now();
    git(dir, &["update-ref", &format!("refs/braise/checkpoints/{now}-{}", &sha[..8.min(sha.len())]), &sha])?;
    prune(dir, 60);
    Ok(sha)
}

/// Garde seulement les `keep` derniers points de sauvegarde.
fn prune(dir: &Path, keep: usize) {
    for c in checkpoints(dir).into_iter().skip(keep) {
        if let Ok(refs) = git(dir, &["for-each-ref", "--format=%(refname)", "--points-at", &c.sha, "refs/braise/checkpoints"]) {
            for r in refs.lines() {
                let _ = git(dir, &["update-ref", "-d", r.trim()]);
            }
        }
    }
}

/// Points de sauvegarde, du plus récent au plus ancien.
pub fn checkpoints(dir: &Path) -> Vec<Checkpoint> {
    let out = git(
        dir,
        &["for-each-ref", "--sort=-refname", "--format=%(objectname)%09%(refname:short)%09%(contents:subject)", "refs/braise/checkpoints"],
    )
    .unwrap_or_default();
    out.lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, '\t');
            let sha = it.next()?.to_string();
            let name = it.next()?;
            let subject = it.next().unwrap_or("");
            let time = name.rsplit('/').next()?.split('-').next()?.parse().ok()?;
            Some(Checkpoint { sha, label: subject.trim_start_matches("braise: ").to_string(), time })
        })
        .collect()
}

/// Ce point de sauvegarde est-il encore là ?
pub fn exists(dir: &Path, sha: &str) -> bool {
    available() && git(dir, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_ok()
}

/// Remet le dossier exactement dans l'état d'un point de sauvegarde (fichiers créés depuis supprimés).
/// Un point de sauvegarde « avant restauration » est pris d'abord. Renvoie le nombre de fichiers touchés.
pub fn restore(dir: &Path, sha: &str) -> Result<usize, String> {
    let current = checkpoint(dir, "avant restauration")?;
    let diff = git(dir, &["diff", "--name-status", "--no-renames", sha, &current])?;
    let mut to_restore = Vec::new();
    let mut n = 0;
    for line in diff.lines() {
        let mut it = line.splitn(2, '\t');
        let (Some(st), Some(path)) = (it.next(), it.next()) else { continue };
        if st.starts_with('A') {
            // créé après le point de sauvegarde : on le supprime
            let _ = std::fs::remove_file(dir.join(path));
            n += 1;
        } else {
            to_restore.push(path.to_string());
        }
    }
    for chunk in to_restore.chunks(100) {
        let mut args = vec!["restore", "--worktree", "--source", sha, "--"];
        args.extend(chunk.iter().map(|s| s.as_str()));
        git(dir, &args)?;
        n += chunk.len();
    }
    Ok(n)
}

// ------------------------------------------------------------------ état, diff, commit

#[derive(Clone, Debug, PartialEq)]
pub struct FileChange {
    pub path: String,
    /// 'M' modifié, 'A' ajouté / non suivi, 'D' supprimé, 'R' renommé
    pub status: char,
    pub untracked: bool,
}

pub fn status(dir: &Path) -> Vec<FileChange> {
    let out = git(dir, &["status", "--porcelain=v1", "-uall"]).unwrap_or_default();
    out.lines()
        .filter(|l| l.len() > 3)
        .map(|l| {
            let xy = &l[..2];
            let mut path = l[3..].trim().trim_matches('"').to_string();
            if let Some(i) = path.find(" -> ") {
                path = path[i + 4..].to_string();
            }
            let untracked = xy == "??";
            let status = if untracked {
                'A'
            } else {
                xy.chars().find(|c| *c != ' ').unwrap_or('M')
            };
            FileChange { path, status, untracked }
        })
        .collect()
}

/// Diff d'un fichier par rapport au dernier commit (tout en ajouts s'il n'est pas suivi).
pub fn diff_file(dir: &Path, f: &FileChange) -> String {
    if f.untracked || !has_head(dir) {
        let text = std::fs::read_to_string(dir.join(&f.path)).unwrap_or_default();
        let mut out = format!("+++ {} (nouveau fichier)\n", f.path);
        for l in text.lines().take(3000) {
            out.push('+');
            out.push_str(l);
            out.push('\n');
        }
        return out;
    }
    git(dir, &["diff", "HEAD", "--", &f.path]).unwrap_or_default()
}

/// Annule les changements d'un fichier (retour au dernier commit ; supprimé s'il est nouveau).
pub fn revert_file(dir: &Path, f: &FileChange) -> Result<(), String> {
    if f.untracked {
        return std::fs::remove_file(dir.join(&f.path)).map_err(|e| e.to_string());
    }
    git(dir, &["restore", "--source=HEAD", "--staged", "--worktree", "--", &f.path]).map(|_| ())
}

/// Résumé des changements pour rédiger un message de commit.
pub fn diff_for_message(dir: &Path) -> String {
    let mut s = String::new();
    if has_head(dir) {
        s.push_str(&git(dir, &["diff", "HEAD", "--stat"]).unwrap_or_default());
        s.push('\n');
        // le contenu des fichiers protégés n'est pas montré au modèle
        let shield = crate::secret::Shield::new(dir);
        let hidden: Vec<String> = status(dir)
            .iter()
            .filter(|f| shield.blocks_name(&dir.join(&f.path)))
            .map(|f| format!(":(top,exclude,literal){}", f.path))
            .collect();
        let mut args = vec!["diff", "HEAD", "--", ":/"];
        args.extend(hidden.iter().map(String::as_str));
        s.push_str(&git(dir, &args).unwrap_or_default());
    }
    for f in status(dir).iter().filter(|f| f.untracked) {
        s.push_str(&format!("\nNouveau fichier : {}", f.path));
    }
    s.chars().take(12_000).collect()
}

/// Ajoute tout et commite avec ce message (identité Git de l'utilisateur si elle existe).
pub fn commit_all(dir: &Path, message: &str) -> Result<String, String> {
    git(dir, &["add", "-A"])?;
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).args(["commit", "-m", message]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let r = run(c);
    match r {
        Err(e) if e.contains("Please tell me who you are") || e.contains("user.email") => {
            // pas d'identité Git configurée : on commite au nom de Braise
            git(dir, &["commit", "-m", message])
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_and_restore_roundtrip() {
        if !available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("braise_git_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        init(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "v1").unwrap();
        commit_all(&dir, "premier").unwrap();
        // l'utilisateur a une modification en cours : elle doit être capturée telle quelle
        std::fs::write(dir.join("a.txt"), "v2").unwrap();
        let cp = checkpoint(&dir, "avant la tâche").unwrap();
        // la tâche modifie, crée et supprime
        std::fs::write(dir.join("a.txt"), "v3").unwrap();
        std::fs::write(dir.join("nouveau.txt"), "x").unwrap();
        let st = status(&dir);
        assert!(st.iter().any(|f| f.path == "nouveau.txt" && f.untracked));
        assert!(diff_file(&dir, &st.iter().find(|f| f.path == "a.txt").unwrap().clone()).contains("+v3"));
        let n = restore(&dir, &cp).unwrap();
        assert!(n >= 2);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "v2", "retour à l'état capturé");
        assert!(!dir.join("nouveau.txt").exists(), "fichier créé après : supprimé");
        let cps = checkpoints(&dir);
        assert!(cps.len() >= 2 && cps.iter().any(|c| c.label == "avant la tâche"));
        // l'index et la branche de l'utilisateur n'ont pas bougé
        assert_eq!(git(&dir, &["log", "--format=%s"]).unwrap().trim(), "premier");
        std::fs::remove_dir_all(&dir).ok();
    }
}
