//! Mises à jour (releases GitHub) et installation sur le PC (raccourcis menu Démarrer / Bureau).

use crate::engine::{data_dir, download, extract_zip, find_file, http};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

pub const REPO: &str = "BlaMacfly/Braise";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone)]
pub struct Release {
    pub version: String,
    pub zip_url: String,
    pub page: String,
    pub notes: String,
}

fn parse_version(v: &str) -> (u32, u32, u32) {
    let mut it = v.trim().trim_start_matches(['v', 'V']).split(['.', '-']).map(|x| x.parse::<u32>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    parse_version(candidate) > parse_version(current)
}

/// Interroge GitHub : renvoie la release si elle est plus récente que la version actuelle.
pub fn check() -> Result<Option<Release>, String> {
    let v: Value = http()
        .get(format!("https://api.github.com/repos/{REPO}/releases/latest"))
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Vérification des mises à jour impossible : {e}"))?
        .json()
        .map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().unwrap_or("").to_string();
    if !is_newer(&tag, VERSION) {
        return Ok(None);
    }
    let zip_url = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|a| {
            let n = a["name"].as_str()?;
            n.ends_with("-windows-x64.zip").then(|| a["browser_download_url"].as_str().map(String::from))?
        })
        .ok_or("La nouvelle version n'a pas de fichier Windows")?;
    Ok(Some(Release {
        version: tag.trim_start_matches('v').to_string(),
        zip_url,
        page: v["html_url"].as_str().unwrap_or("").to_string(),
        notes: v["body"].as_str().unwrap_or("").to_string(),
    }))
}

/// Ancienne version laissée par une mise à jour précédente.
fn old_exe(current: &Path) -> PathBuf {
    current.with_extension("old.exe")
}

/// À appeler au démarrage : supprime l'exe remplacé lors de la dernière mise à jour.
pub fn cleanup_old() {
    if let Ok(cur) = std::env::current_exe() {
        let _ = fs::remove_file(old_exe(&cur));
    }
}

/// Télécharge la release et remplace l'exe en cours (Windows autorise à renommer un exe lancé).
pub fn install(rel: &Release, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    let dir = data_dir().join("update");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let zip = dir.join("braise.zip");
    download(&rel.zip_url, &zip, cancel, progress)?;
    let unpacked = dir.join("unpacked");
    extract_zip(&zip, &unpacked)?;
    let new_exe = find_file(&unpacked, "Braise.exe").ok_or("Braise.exe absent de la mise à jour")?;

    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let old = old_exe(&current);
    let _ = fs::remove_file(&old);
    fs::rename(&current, &old).map_err(|e| format!("Remplacement impossible : {e}"))?;
    if let Err(e) = fs::copy(&new_exe, &current) {
        let _ = fs::rename(&old, &current); // on remet l'ancienne version
        return Err(format!("Copie de la nouvelle version impossible : {e}"));
    }
    let _ = fs::remove_dir_all(&dir);
    Ok(current)
}

/// Relance Braise (après une mise à jour).
pub fn restart(exe: &Path) {
    let _ = Command::new(exe).spawn();
}

// ------------------------------------------------------------------ installation

pub fn install_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Programs")
        .join("Braise")
}

pub fn installed_exe() -> PathBuf {
    install_dir().join("Braise.exe")
}

fn start_menu_link() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("Microsoft").join("Windows").join("Start Menu").join("Programs").join("Braise.lnk"))
}

fn desktop_link() -> Option<PathBuf> {
    dirs::desktop_dir().map(|d| d.join("Braise.lnk"))
}

pub fn has_start_menu_link() -> bool {
    start_menu_link().is_some_and(|p| p.is_file())
}

/// Crée un raccourci Windows (.lnk) via PowerShell.
fn create_link(link: &Path, target: &Path) -> Result<(), String> {
    let q = |p: &Path| p.display().to_string().replace('\'', "''");
    let script = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}'); $s.TargetPath='{}'; \
         $s.WorkingDirectory='{}'; $s.IconLocation='{},0'; $s.Description='Braise - assistant IA local'; $s.Save()",
        q(link),
        q(target),
        q(target.parent().unwrap_or(Path::new("."))),
        q(target)
    );
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() && link.is_file() {
        Ok(())
    } else {
        Err(format!("Création du raccourci impossible : {}", String::from_utf8_lossy(&out.stderr)))
    }
}

/// Copie Braise dans %LOCALAPPDATA%\Programs\Braise et crée les raccourcis.
pub fn install_on_pc(desktop: bool) -> Result<PathBuf, String> {
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let target = installed_exe();
    let same = current.canonicalize().ok() == target.canonicalize().ok();
    if !same {
        fs::create_dir_all(install_dir()).map_err(|e| e.to_string())?;
        fs::copy(&current, &target).map_err(|e| format!("Copie impossible (Braise installé est-il ouvert ?) : {e}"))?;
    }
    if let Some(l) = start_menu_link() {
        create_link(&l, &target)?;
    }
    if desktop {
        if let Some(l) = desktop_link() {
            create_link(&l, &target)?;
        }
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert!(is_newer("v0.2.0", "0.1.2"));
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(!is_newer("v0.1.2", "0.1.2"));
        assert!(!is_newer("v0.1.1", "0.1.2"));
    }
}
