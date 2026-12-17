//! Détection du matériel (carte graphique, mémoire, processeur, disque) et calcul de ce qui tient dessus.

use crate::engine;
use regex::Regex;
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq)]
pub struct Gpu {
    pub name: String,
    pub total: u64,
    /// Puce intégrée au processeur : sa mémoire est prise sur la mémoire vive
    pub integrated: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hardware {
    pub gpus: Vec<Gpu>,
    pub ram: u64,
    pub cpu: String,
    pub cores: u32,
}

impl Hardware {
    /// Cartes graphiques dédiées (celles que llama.cpp utilise en priorité).
    pub fn dedicated(&self) -> impl Iterator<Item = &Gpu> {
        self.gpus.iter().filter(|g| !g.integrated)
    }

    pub fn vram(&self) -> u64 {
        self.dedicated().map(|g| g.total).sum()
    }

    /// Part de la mémoire vive qu'un modèle peut occuper sans étouffer le système.
    pub fn usable_ram(&self) -> u64 {
        self.ram / 10 * 6
    }
}

/// Reconnaît les puces intégrées d'après leur nom.
fn is_integrated(name: &str) -> bool {
    static ARC_CARD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(pro )?[ab]\d{2,3}m?\b").unwrap());
    static RADEON_M: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"radeon(\(tm\))? \d{3}m\b").unwrap());
    let n = name.to_lowercase();
    if n.contains("arc") && n.contains("intel") {
        return !ARC_CARD.is_match(&n);
    }
    n.contains("uhd graphics")
        || n.contains("hd graphics")
        || n.contains("iris")
        || n.contains("radeon graphics")
        || n.contains("radeon(tm) graphics")
        || n.contains("vega") && n.contains("graphics")
        || RADEON_M.is_match(&n)
        || n == "intel(r) graphics"
}

fn is_real_gpu(name: &str) -> bool {
    let n = name.to_lowercase();
    !["llvmpipe", "microsoft basic", "virtual", "swiftshader", "remote display"].iter().any(|b| n.contains(b))
}

/// Sortie de `llama-server --list-devices` : « Vulkan0: Nom (20464 MiB, 15340 MiB free) ».
fn parse_devices(text: &str) -> Vec<Gpu> {
    static LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*\w+:\s+(.+) \((\d+) MiB, \d+ MiB free\)").unwrap());
    LINE.captures_iter(text)
        .filter(|c| is_real_gpu(&c[1]))
        .filter_map(|c| {
            let total = c[2].parse::<u64>().ok()? * 1024 * 1024;
            (total > 0).then(|| Gpu { integrated: is_integrated(&c[1]), name: c[1].trim().to_string(), total })
        })
        .collect()
}

/// Réponse du script PowerShell ci-dessous.
#[cfg(any(windows, test))]
fn parse_windows(json: &str) -> Option<Hardware> {
    let v: Value = serde_json::from_str(json.trim()).ok()?;
    let list = match &v["gpus"] {
        Value::Array(a) => a.clone(),
        Value::Null => Vec::new(),
        one => vec![one.clone()],
    };
    let gpus = list
        .iter()
        .filter_map(|g| {
            let name = g["name"].as_str()?.trim().to_string();
            let total = g["mem"].as_u64().unwrap_or(0);
            (total > 0 && is_real_gpu(&name)).then(|| Gpu { integrated: is_integrated(&name), name, total })
        })
        .collect();
    Some(Hardware {
        gpus,
        ram: v["ram"].as_u64().unwrap_or(0),
        cpu: v["cpu"].as_str().unwrap_or("").trim().to_string(),
        cores: v["cores"].as_u64().unwrap_or(0) as u32,
    })
}

/// La mémoire vidéo vient du registre : WMI (AdapterRAM) plafonne à 4 Go.
/// On part des cartes présentes, car le registre garde aussi les anciennes.
#[cfg(windows)]
const WINDOWS_SCRIPT: &str = r#"
$ErrorActionPreference='SilentlyContinue'
$o=Get-CimInstance Win32_OperatingSystem
$c=@(Get-CimInstance Win32_Processor)
$reg=@(Get-ChildItem 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}' | ForEach-Object { Get-ItemProperty $_.PSPath })
$g=@(Get-CimInstance Win32_VideoController | ForEach-Object { $n=$_.Name; $m=[uint64]0; foreach($r in $reg){ if($r.DriverDesc -eq $n){ $q=$r.'HardwareInformation.qwMemorySize'; if($q -is [long] -or $q -is [uint64]){ if([uint64]$q -gt $m){ $m=[uint64]$q } } } }; if($m -eq 0 -and $_.AdapterRAM){ $m=[uint64]$_.AdapterRAM }; @{name=$n; mem=$m} })
@{ram=[uint64]$o.TotalVisibleMemorySize*1024; cpu=$c[0].Name; cores=($c | Measure-Object NumberOfCores -Sum).Sum; gpus=$g} | ConvertTo-Json -Depth 4 -Compress
"#;

fn output(mut cmd: Command) -> Option<String> {
    cmd.stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // pas de fenêtre console
    }
    cmd.output().ok().map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
}

#[cfg(windows)]
fn system_info() -> Hardware {
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", WINDOWS_SCRIPT]);
    output(cmd).and_then(|t| parse_windows(&t)).unwrap_or_default()
}

#[cfg(not(windows))]
fn system_info() -> Hardware {
    use std::fs::read_to_string;
    let mem = read_to_string("/proc/meminfo").unwrap_or_default();
    let ram = mem
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:")?.split_whitespace().next()?.parse::<u64>().ok())
        .unwrap_or(0)
        * 1024;
    let info = read_to_string("/proc/cpuinfo").unwrap_or_default();
    let field = |k: &str| {
        info.lines().find_map(|l| l.strip_prefix(k)?.split_once(':').map(|(_, v)| v.trim().to_string())).unwrap_or_default()
    };
    let mut gpus = Vec::new();
    // NVIDIA
    let mut smi = Command::new("nvidia-smi");
    smi.args(["--query-gpu=name,memory.total", "--format=csv,noheader,nounits"]);
    for l in output(smi).unwrap_or_default().lines() {
        if let Some((n, m)) = l.rsplit_once(',') {
            if let Ok(mib) = m.trim().parse::<u64>() {
                gpus.push(Gpu { name: n.trim().to_string(), total: mib * 1024 * 1024, integrated: false });
            }
        }
    }
    // AMD : mémoire exposée par le pilote (les puces intégrées n'ont qu'une petite réserve)
    for i in 0..8 {
        let p = format!("/sys/class/drm/card{i}/device/mem_info_vram_total");
        if let Some(total) = read_to_string(p).ok().and_then(|t| t.trim().parse::<u64>().ok()) {
            gpus.push(Gpu { name: "AMD Radeon".into(), total, integrated: total < 3_000_000_000 });
        }
    }
    Hardware { gpus, ram, cpu: field("model name"), cores: field("cpu cores").parse().unwrap_or(0) }
}

/// Détecte le matériel (1 à 2 s, à lancer dans un thread).
pub fn detect() -> Hardware {
    let mut hw = system_info();
    // llama.cpp est la meilleure source : il liste les cartes qu'il saura vraiment utiliser
    if let Some(exe) = engine::server_exe() {
        let mut cmd = Command::new(&exe);
        engine::lib_env(&mut cmd, &exe);
        cmd.arg("--list-devices");
        if let Some(d) = exe.parent() {
            cmd.current_dir(d);
        }
        let found = output(cmd).map(|t| parse_devices(&t)).unwrap_or_default();
        if !found.is_empty() {
            hw.gpus = found;
        }
    }
    hw
}

/// Place libre sur le disque qui contient `dir` (ou son premier parent existant).
pub fn disk_free(dir: &Path) -> Option<u64> {
    let dir = dir.ancestors().find(|p| p.is_dir())?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(dir: *const u16, free: *mut u64, total: *mut u64, total_free: *mut u64) -> i32;
        }
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let (mut free, mut total, mut all) = (0u64, 0u64, 0u64);
        // SAFETY : chaîne terminée par zéro et pointeurs valides pendant l'appel
        let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, &mut all) };
        (ok != 0).then_some(free)
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("df");
        cmd.arg("-Pk").arg(dir);
        let out = output(cmd)?;
        out.lines().nth(1)?.split_whitespace().nth(3)?.parse::<u64>().ok().map(|k| k * 1024)
    }
}

// ------------------------------------------------------------------ ce qui tient

/// Marge laissée sur chaque carte pour l'écran et les autres logiciels.
const RESERVE: u64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// Tient dans la carte graphique : rapide
    Gpu,
    /// Réparti entre la carte et la mémoire vive : plus lent
    Shared,
    /// Pas de carte dédiée : processeur ou puce intégrée
    Cpu,
    /// Trop gros pour cette machine
    No,
}

/// Ce qu'il faut savoir d'un modèle pour estimer sa place.
#[derive(Clone, Debug)]
pub struct Load {
    /// Poids du modèle chargés sur la carte
    pub weights: u64,
    /// Poids qui restent en mémoire vive ou sur le SSD
    pub spill: u64,
    pub mmproj: u64,
    /// Milliards de paramètres (0 = inconnu)
    pub params: f32,
    pub arch: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub fit: Fit,
    /// Contexte conseillé (tokens)
    pub ctx: u32,
    pub vision: bool,
    /// Mémoire nécessaire, marge non comprise
    pub need: u64,
}

impl Load {
    /// Estimation prudente de la mémoire du contexte. Étalonnée avec `llama-fit-params` :
    /// Inkling 2 Mini (26 milliards) occupe 0,7 Go à 32k, on en compte 1,4.
    fn context_bytes(&self, ctx: u32, kv_quant: bool) -> u64 {
        let params = if self.params > 0.0 { self.params as f64 } else { self.weights as f64 / 0.62e9 };
        // Architectures récentes : attention linéaire ou à fenêtre, cache bien plus petit
        let a = self.arch.to_lowercase();
        let light = ["qwen35", "qwen4", "gemma4", "inkling", "gpt-oss", "gpt_oss"].iter().any(|p| a.starts_with(p));
        let at_32k = if light { 0.4 + 0.04 * params } else { 1.5 + 0.1 * params };
        let gb = at_32k * ctx as f64 / 32_768.0 * if kv_quant { 1.0 } else { 1.9 };
        let compute = (0.3 + 0.02 * params).min(0.85);
        ((gb + compute) * 1e9) as u64
    }

    fn need(&self, ctx: u32, vision: bool, kv_quant: bool) -> u64 {
        self.weights + if vision { self.mmproj } else { 0 } + self.context_bytes(ctx, kv_quant)
    }

    /// Meilleure façon de faire tourner ce modèle sur cette machine.
    pub fn plan(&self, hw: &Hardware, kv_quant: bool) -> Plan {
        let has_vision = self.mmproj > 0;
        let vram = hw.vram();
        if vram > 0 {
            let budget = vram.saturating_sub(RESERVE * hw.dedicated().count() as u64);
            // du plus confortable au plus serré
            for (ctx, vision) in [
                (65_536, true),
                (49_152, true),
                (32_768, true),
                (16_384, true),
                (32_768, false),
                (16_384, false),
            ] {
                if vision && !has_vision {
                    continue;
                }
                let need = self.need(ctx, vision, kv_quant);
                if need <= budget {
                    return Plan { fit: Fit::Gpu, ctx, vision, need };
                }
            }
            // sans vision : contextes plus grands possibles aussi
            let need = self.need(32_768, has_vision, kv_quant);
            let fit = if need + self.spill <= budget + hw.usable_ram() { Fit::Shared } else { Fit::No };
            return Plan { fit, ctx: 32_768, vision: has_vision, need };
        }
        for ctx in [32_768, 16_384] {
            let need = self.need(ctx, has_vision, kv_quant);
            if need + self.spill <= hw.usable_ram() {
                return Plan { fit: Fit::Cpu, ctx, vision: has_vision, need };
            }
        }
        Plan { fit: Fit::No, ctx: 16_384, vision: false, need: self.need(16_384, false, kv_quant) }
    }
}

/// Mémoire vidéo exacte d'un modèle installé, calculée par llama.cpp sans le charger.
pub fn exact_need(model: &Path, ctx: u32, kv_quant: bool) -> Option<u64> {
    let exe = engine::tool_exe("llama-fit-params")?;
    let mut cmd = Command::new(&exe);
    engine::lib_env(&mut cmd, &exe);
    cmd.arg("-m").arg(model).args(["-c", &ctx.to_string(), "-ngl", "999", "-np", "1", "--fit-print", "on"]);
    if kv_quant {
        cmd.args(["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]);
    }
    parse_fit(&output(cmd)?)
}

/// Lignes « appareil modèle contexte calcul » en Mio ; la ligne Host est de la mémoire vive.
fn parse_fit(text: &str) -> Option<u64> {
    let mib: u64 = text
        .lines()
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            (w.len() == 4 && w[0] != "Host").then_some(())?;
            w[1..].iter().map(|n| n.parse::<u64>().ok()).sum::<Option<u64>>()
        })
        .sum();
    (mib > 0).then_some(mib * 1024 * 1024)
}

/// Un modèle installé tient-il dans la carte, d'après la mesure exacte ?
pub fn exact_fit(hw: &Hardware, need: u64) -> Fit {
    let vram = hw.vram();
    if vram == 0 {
        return if need <= hw.usable_ram() { Fit::Cpu } else { Fit::No };
    }
    if need + RESERVE / 2 <= vram {
        Fit::Gpu
    } else if need <= vram + hw.usable_ram() {
        Fit::Shared
    } else {
        Fit::No
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn machine(vram_gib: u64, ram_gib: u64) -> Hardware {
        let gib = 1024 * 1024 * 1024;
        let gpus = if vram_gib > 0 {
            vec![Gpu { name: "Carte".into(), total: vram_gib * gib, integrated: false }]
        } else {
            vec![]
        };
        Hardware { gpus, ram: ram_gib * gib, cpu: "CPU".into(), cores: 8 }
    }

    #[test]
    fn reads_llama_device_list() {
        let t = "Available devices:\n  Vulkan0: AMD Radeon RX 7900 XT (20464 MiB, 15340 MiB free)\n  \
                 Vulkan1: AMD Radeon(TM) Graphics (16000 MiB, 15000 MiB free)\n  Vulkan2: llvmpipe (LLVM 15) (9000 MiB, 1 MiB free)\n";
        let g = parse_devices(t);
        assert_eq!(g.len(), 2);
        assert_eq!((g[0].name.as_str(), g[0].total, g[0].integrated), ("AMD Radeon RX 7900 XT", 20464 * 1024 * 1024, false));
        assert!(g[1].integrated);
        // la mémoire partagée de la puce intégrée ne compte pas comme mémoire vidéo
        let hw = Hardware { gpus: g, ..Default::default() };
        assert_eq!(hw.vram(), 20464 * 1024 * 1024);
    }

    #[test]
    fn recognises_integrated_chips() {
        for n in ["Intel(R) UHD Graphics 770", "Intel(R) Iris(R) Xe Graphics", "AMD Radeon 780M Graphics", "AMD Radeon(TM) 890M",
            "Intel(R) Arc(TM) Graphics", "Intel(R) Arc(TM) 140V GPU (16GB)", "AMD Radeon(TM) Graphics"] {
            assert!(is_integrated(n), "{n}");
        }
        for n in ["NVIDIA GeForce RTX 4060 Laptop GPU", "AMD Radeon RX 7900 XT", "AMD Radeon RX 6800M", "Intel(R) Arc(TM) B580 Graphics",
            "Intel(R) Arc(TM) A770M Graphics", "NVIDIA GeForce GTX 1060 6GB", "Intel(R) Arc(TM) Pro B60 Graphics"] {
            assert!(!is_integrated(n), "{n}");
        }
    }

    #[test]
    fn reads_windows_report() {
        let j = r#"{"cpu":"AMD Ryzen 7 5700X 8-Core Processor   ","ram":34281975808,"cores":8,"gpus":[{"name":"AMD Radeon RX 7900 XT","mem":21458059264},{"name":"Meta Virtual Monitor","mem":0}]}"#;
        let h = parse_windows(j).unwrap();
        assert_eq!((h.gpus.len(), h.cores, h.vram()), (1, 8, 21458059264));
        assert_eq!(h.cpu, "AMD Ryzen 7 5700X 8-Core Processor");
        // une seule carte : PowerShell peut renvoyer un objet au lieu d'une liste
        assert_eq!(parse_windows(r#"{"ram":1,"gpus":{"name":"RTX","mem":8}}"#).unwrap().gpus.len(), 1);
        assert!(parse_windows("erreur").is_none());
    }

    #[test]
    fn reads_fit_params() {
        let t = "journal quelconque de llama\nVulkan0 16408 678 787 \nHost 248 0 109 \n";
        assert_eq!(parse_fit(t), Some((16408 + 678 + 787) * 1024 * 1024));
        assert_eq!(parse_fit("error: failed to load model"), None);
    }

    #[test]
    fn plans_by_memory() {
        let inkling = Load { weights: 16_610_000_000, spill: 0, mmproj: 640_000_000, params: 26.1, arch: "inkling2_loop".into() };
        let p = inkling.plan(&machine(20, 32), true);
        assert!(p.fit == Fit::Gpu && p.ctx >= 32_768 && p.vision, "{p:?}");
        assert_eq!(inkling.plan(&machine(12, 32), true).fit, Fit::Shared);
        assert_eq!(inkling.plan(&machine(8, 8), true).fit, Fit::No);
        assert_eq!(inkling.plan(&machine(0, 64), true).fit, Fit::Cpu);
        // une architecture inconnue est estimée plus prudemment
        let old = Load { arch: "llama".into(), ..inkling.clone() };
        assert!(old.need(32_768, true, true) > inkling.need(32_768, true, true));
    }

    #[test]
    fn disk_space_is_readable() {
        assert!(disk_free(&std::env::temp_dir().join("dossier_absent")).unwrap() > 0);
    }
}
