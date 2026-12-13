//! Mises à jour (releases GitHub) et installation sur le PC (raccourcis menu Démarrer / Bureau).

use crate::engine::{data_dir, download, extract_zip, find_file, http};
use crate::i18n::tr;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

pub const REPO: &str = "BlaMacfly/Braise";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Fichier de la release correspondant à ce système.
#[cfg(windows)]
const ASSET_SUFFIX: &str = "-windows-x64.zip";
#[cfg(not(windows))]
const ASSET_SUFFIX: &str = "-x86_64.AppImage";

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
        .map_err(|e| tr("Vérification des mises à jour impossible : {e}").replace("{e}", &e.to_string()))?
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
            n.ends_with(ASSET_SUFFIX).then(|| a["browser_download_url"].as_str().map(String::from))?
        })
        .ok_or(tr("La nouvelle version n'a pas de fichier pour ce système"))?;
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

/// Linux : remplace le fichier AppImage en cours d'exécution (autorisé sous Linux).
#[cfg(not(windows))]
pub fn install(rel: &Release, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;
    let target = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .ok_or(tr("La mise à jour automatique ne fonctionne que depuis l'AppImage. Télécharge la nouvelle version sur GitHub."))?;
    let tmp = target.with_extension("new");
    download(&rel.zip_url, &tmp, cancel, progress)?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &target).map_err(|e| tr("Remplacement impossible : {e}").replace("{e}", &e.to_string()))?;
    Ok(target)
}

/// Windows : télécharge la release et remplace l'exe en cours (Windows autorise à renommer un exe lancé).
#[cfg(windows)]
pub fn install(rel: &Release, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    let dir = data_dir().join("update");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let zip = dir.join("braise.zip");
    download(&rel.zip_url, &zip, cancel, progress)?;
    let unpacked = dir.join("unpacked");
    extract_zip(&zip, &unpacked)?;
    let new_exe = find_file(&unpacked, "Braise.exe").ok_or(tr("Braise.exe absent de la mise à jour"))?;

    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let old = old_exe(&current);
    let _ = fs::remove_file(&old);
    fs::rename(&current, &old).map_err(|e| tr("Remplacement impossible : {e}").replace("{e}", &e.to_string()))?;
    if let Err(e) = fs::copy(&new_exe, &current) {
        let _ = fs::rename(&old, &current); // on remet l'ancienne version
        return Err(tr("Copie de la nouvelle version impossible : {e}").replace("{e}", &e.to_string()));
    }
    let _ = fs::remove_dir_all(&dir);
    Ok(current)
}

/// Relance Braise (après une mise à jour).
pub fn restart(exe: &Path) {
    let _ = Command::new(exe).spawn();
}

// ------------------------------------------------------------------ installation

/// Dossier d'installation : %LOCALAPPDATA%\Programs\Braise (Windows), ~/Applications (Linux).
pub fn install_dir() -> PathBuf {
    if cfg!(windows) {
        dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join("Programs").join("Braise")
    } else {
        dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join("Applications")
    }
}

pub fn installed_exe() -> PathBuf {
    install_dir().join(if cfg!(windows) { "Braise.exe" } else { "Braise.AppImage" })
}

/// Raccourci du menu : menu Démarrer (Windows) ou menu des applications (Linux).
fn start_menu_link() -> Option<PathBuf> {
    if cfg!(windows) {
        dirs::data_dir().map(|d| d.join("Microsoft").join("Windows").join("Start Menu").join("Programs").join("Braise.lnk"))
    } else {
        dirs::data_dir().map(|d| d.join("applications").join("braise.desktop"))
    }
}

fn desktop_link() -> Option<PathBuf> {
    dirs::desktop_dir().map(|d| d.join(if cfg!(windows) { "Braise.lnk" } else { "braise.desktop" }))
}

pub fn has_start_menu_link() -> bool {
    start_menu_link().is_some_and(|p| p.is_file())
}

/// Crée un raccourci Windows (.lnk) via PowerShell.
#[cfg(windows)]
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
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() && link.is_file() {
        Ok(())
    } else {
        Err(tr("Création du raccourci impossible : {e}").replace("{e}", &String::from_utf8_lossy(&out.stderr)))
    }
}

/// Crée un lanceur Linux (.desktop) avec l'icône de Braise.
#[cfg(not(windows))]
fn create_link(link: &Path, target: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    // icône 256 px dans le thème d'icônes de l'utilisateur
    let icon_path = dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("icons/hicolor/256x256/apps/braise.png");
    if let Some(d) = icon_path.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let rgba = crate::icon::render(256);
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 256, 256);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().map_err(|e| e.to_string())?;
        w.write_image_data(&rgba).map_err(|e| e.to_string())?;
    }
    fs::write(&icon_path, png_bytes).map_err(|e| e.to_string())?;
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Braise\nComment=Assistant IA 100 % local\n\
         Exec=\"{}\"\nIcon={}\nTerminal=false\nCategories=Development;Utility;\n",
        target.display(),
        icon_path.display()
    );
    if let Some(d) = link.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    fs::write(link, entry).map_err(|e| tr("Création du lanceur impossible : {e}").replace("{e}", &e.to_string()))?;
    let _ = fs::set_permissions(link, fs::Permissions::from_mode(0o755));
    Ok(())
}

/// Copie Braise dans le dossier d'installation et crée les raccourcis.
pub fn install_on_pc(desktop: bool) -> Result<PathBuf, String> {
    // Sous Linux, on copie le fichier AppImage lui-même (et non le binaire monté temporairement)
    let current = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .filter(|_| !cfg!(windows))
        .map(Ok)
        .unwrap_or_else(|| std::env::current_exe().map_err(|e| e.to_string()))?;
    let target = installed_exe();
    let same = current.canonicalize().ok() == target.canonicalize().ok();
    if !same {
        fs::create_dir_all(install_dir()).map_err(|e| e.to_string())?;
        fs::copy(&current, &target).map_err(|e| tr("Copie impossible (Braise installé est-il ouvert ?) : {e}").replace("{e}", &e.to_string()))?;
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&target, fs::Permissions::from_mode(0o755));
        }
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
