//! Mode vocal 100 % local :
//! micro → détection de parole → whisper.cpp (transcription)
//! réponse du modèle → découpage en phrases → Piper (synthèse) → haut-parleur.

use crate::engine::{data_dir, download, extract_zip, find_file, http};
use crate::i18n::tr;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde_json::Value;
use std::collections::VecDeque;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SR: u32 = 16_000; // fréquence attendue par whisper

pub const STT_MODELS: &[(&str, &str)] = &[
    ("small-q5_1", "Small · 181 Mo · rapide (conseillé)"),
    ("large-v3-turbo-q5_0", "Large v3 Turbo · 547 Mo · plus précis, plus lent"),
    ("base-q5_1", "Base · 57 Mo · très rapide, moins précis"),
];

pub const VOICES: &[(&str, &str)] = &[
    ("fr_FR-siwis-medium", "Siwis · voix féminine"),
    ("fr_FR-tom-medium", "Tom · voix masculine"),
    ("fr_FR-upmc-medium", "UPMC · voix féminine"),
    ("fr_FR-gilles-low", "Gilles · voix masculine (légère)"),
];

pub const LANGS: &[(&str, &str)] = &[("fr", "Français"), ("auto", "Détection automatique"), ("en", "Anglais")];

// ------------------------------------------------------------------ fichiers

fn voice_dir() -> PathBuf {
    data_dir().join("voice")
}
fn whisper_dir() -> PathBuf {
    voice_dir().join("whisper.cpp")
}
fn piper_dir() -> PathBuf {
    voice_dir().join("piper")
}
fn stt_model_path(name: &str) -> PathBuf {
    voice_dir().join(format!("ggml-{name}.bin"))
}
fn voice_model_path(name: &str) -> PathBuf {
    voice_dir().join("voices").join(format!("{name}.onnx"))
}
fn voice_json_path(name: &str) -> PathBuf {
    voice_dir().join("voices").join(format!("{name}.onnx.json"))
}
fn exe(n: &str) -> String {
    if cfg!(windows) { format!("{n}.exe") } else { n.to_string() }
}
fn whisper_server() -> Option<PathBuf> {
    find_file(&whisper_dir(), &exe("whisper-server"))
}
fn piper_exe() -> Option<PathBuf> {
    find_file(&piper_dir(), &exe("piper"))
}

/// Ce qu'il manque pour le mode vocal (vide = prêt).
pub fn missing(stt: &str, voice: &str) -> Vec<&'static str> {
    let mut m = Vec::new();
    if whisper_server().is_none() {
        m.push("whisper.cpp");
    }
    if !stt_model_path(stt).is_file() {
        m.push(tr("modèle de reconnaissance vocale"));
    }
    if piper_exe().is_none() {
        m.push("Piper");
    }
    if !voice_model_path(voice).is_file() || !voice_json_path(voice).is_file() {
        m.push(tr("voix"));
    }
    m
}

fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let _ = cmd;
}

// ------------------------------------------------------------------ installation

#[derive(Clone)]
pub enum InstallState {
    Idle,
    Busy { what: String, done: u64, total: u64 },
    Error(String),
}

pub struct Installer {
    state: Arc<Mutex<InstallState>>,
    cancel: Arc<AtomicBool>,
}

impl Installer {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(InstallState::Idle)),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn state(&self) -> InstallState {
        self.state.lock().unwrap().clone()
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.state(), InstallState::Busy { .. })
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Télécharge ce qui manque : whisper.cpp, modèle whisper, Piper, voix.
    pub fn install(&self, stt: &str, voice: &str, ctx: &eframe::egui::Context) {
        if self.is_busy() {
            return;
        }
        self.cancel.store(false, Ordering::Relaxed);
        let state = self.state.clone();
        let cancel = self.cancel.clone();
        let ctx = ctx.clone();
        let (stt, voice) = (stt.to_string(), voice.to_string());
        std::thread::spawn(move || {
            let set = |s: InstallState| {
                *state.lock().unwrap() = s;
                ctx.request_repaint();
            };
            let step = |what: &str, url: &str, dest: &PathBuf| -> Result<(), String> {
                set(InstallState::Busy { what: what.into(), done: 0, total: 0 });
                if let Some(p) = dest.parent() {
                    fs::create_dir_all(p).map_err(|e| e.to_string())?;
                }
                download(url, dest, &cancel, &mut |d, t| {
                    set(InstallState::Busy { what: what.into(), done: d, total: t })
                })
            };
            let res = (|| -> Result<(), String> {
                let tmp = voice_dir().join("download");
                if whisper_server().is_none() {
                    set(InstallState::Busy { what: tr("Recherche de whisper.cpp").into(), done: 0, total: 0 });
                    let releases: Value = http()
                        .get("https://api.github.com/repos/ggml-org/whisper.cpp/releases?per_page=10")
                        .send()
                        .and_then(|r| r.error_for_status())
                        .map_err(|e| tr("GitHub injoignable : {e}").replace("{e}", &e.to_string()))?
                        .json()
                        .map_err(|e| e.to_string())?;
                    let wanted: &[&str] = if cfg!(windows) {
                        &["whisper-blas-bin-x64.zip", "whisper-bin-x64.zip"]
                    } else {
                        &["whisper-bin-ubuntu-x64.tar.gz"]
                    };
                    let url = wanted
                        .iter()
                        .find_map(|wanted| {
                            releases.as_array()?.iter().find_map(|r| {
                                r["assets"].as_array()?.iter().find_map(|a| {
                                    (a["name"].as_str()? == *wanted)
                                        .then(|| a["browser_download_url"].as_str().map(String::from))
                                        .flatten()
                                })
                            })
                        })
                        .ok_or(tr("Aucune version de whisper.cpp pour ce système trouvée"))?;
                    let zip = tmp.join(if url.ends_with(".tar.gz") { "whisper.tar.gz" } else { "whisper.zip" });
                    step(tr("Téléchargement de whisper.cpp"), &url, &zip)?;
                    extract_zip(&zip, &whisper_dir())?;
                    let _ = fs::remove_file(&zip);
                    if whisper_server().is_none() {
                        return Err(tr("whisper-server absent de l'archive whisper.cpp").into());
                    }
                }
                if !stt_model_path(&stt).is_file() {
                    step(
                        tr("Téléchargement du modèle de reconnaissance vocale"),
                        &format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-{stt}.bin"),
                        &stt_model_path(&stt),
                    )?;
                }
                if piper_exe().is_none() {
                    let (asset, zip) = if cfg!(windows) {
                        ("piper_windows_amd64.zip", tmp.join("piper.zip"))
                    } else {
                        ("piper_linux_x86_64.tar.gz", tmp.join("piper.tar.gz"))
                    };
                    step(
                        tr("Téléchargement de Piper (synthèse vocale)"),
                        &format!("https://github.com/rhasspy/piper/releases/download/2023.11.14-2/{asset}"),
                        &zip,
                    )?;
                    extract_zip(&zip, &piper_dir())?;
                    let _ = fs::remove_file(&zip);
                    if piper_exe().is_none() {
                        return Err(tr("Piper absent de l'archive").into());
                    }
                }
                if !voice_model_path(&voice).is_file() || !voice_json_path(&voice).is_file() {
                    // fr_FR-siwis-medium -> fr/fr_FR/siwis/medium/
                    let parts: Vec<&str> = voice.split('-').collect();
                    if parts.len() != 3 {
                        return Err(tr("Nom de voix invalide : {voice}").replace("{voice}", &voice));
                    }
                    let family = parts[0].split('_').next().unwrap_or("fr");
                    let base = format!(
                        "https://huggingface.co/rhasspy/piper-voices/resolve/main/{family}/{}/{}/{}/{voice}",
                        parts[0], parts[1], parts[2]
                    );
                    step(tr("Téléchargement de la voix"), &format!("{base}.onnx.json"), &voice_json_path(&voice))?;
                    step(tr("Téléchargement de la voix"), &format!("{base}.onnx"), &voice_model_path(&voice))?;
                }
                Ok(())
            })();
            set(match res {
                Ok(()) => InstallState::Idle,
                Err(e) => InstallState::Error(e),
            });
        });
    }
}

// ------------------------------------------------------------------ audio

/// Rééchantillonnage linéaire en flux continu.
struct Resampler {
    step: f64,
    t: f64,
    last: f32,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        Self { step: from as f64 / to as f64, t: 0.0, last: 0.0 }
    }
    fn push(&mut self, x: f32, out: &mut Vec<f32>) {
        while self.t <= 1.0 {
            out.push(self.last + (x - self.last) * self.t as f32);
            self.t += self.step;
        }
        self.t -= 1.0;
        self.last = x;
    }
}

fn store_level(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed);
}
fn load_level(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}

fn build_input<T>(
    dev: &cpal::Device,
    cfg: cpal::StreamConfig,
    queue: Arc<Mutex<VecDeque<f32>>>,
    listening: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let ch = (cfg.channels as usize).max(1);
    let mut rs = Resampler::new(cfg.sample_rate, SR);
    let mut buf = Vec::new();
    dev.build_input_stream::<T, _, _>(
        cfg,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            buf.clear();
            let mut peak = 0f32;
            for frame in data.chunks(ch) {
                let s = frame
                    .iter()
                    .map(|x| <f32 as cpal::FromSample<T>>::from_sample_(*x))
                    .sum::<f32>()
                    / ch as f32;
                peak = peak.max(s.abs());
                rs.push(s, &mut buf);
            }
            store_level(&level, peak);
            if listening.load(Ordering::Relaxed) {
                if let Ok(mut q) = queue.lock() {
                    q.extend(buf.iter().copied());
                }
            }
        },
        |e| eprintln!("micro : {e}"),
        None,
    )
    .map_err(|e| format!("Micro : {e}"))
}

fn build_output<T>(
    dev: &cpal::Device,
    cfg: cpal::StreamConfig,
    queue: Arc<Mutex<VecDeque<f32>>>,
    level: Arc<AtomicU32>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let ch = (cfg.channels as usize).max(1);
    dev.build_output_stream::<T, _, _>(
        cfg,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            let mut q = queue.lock().unwrap();
            let mut peak = 0f32;
            for frame in data.chunks_mut(ch) {
                let s = q.pop_front().unwrap_or(0.0);
                peak = peak.max(s.abs());
                for c in frame {
                    *c = T::from_sample_(s);
                }
            }
            store_level(&level, peak);
        },
        |e| eprintln!("haut-parleur : {e}"),
        None,
    )
    .map_err(|e| format!("Haut-parleur : {e}"))
}

fn wav_bytes(samples: &[f32], rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + data_len as usize);
    w.extend(b"RIFF");
    w.extend((36 + data_len).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes()); // PCM
    w.extend(1u16.to_le_bytes()); // mono
    w.extend(rate.to_le_bytes());
    w.extend((rate * 2).to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(data_len.to_le_bytes());
    for s in samples {
        w.extend(((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    w
}

fn clean_transcript(t: &str) -> String {
    let re = regex::Regex::new(r"\[[^\]]*\]|\([^)]*\)|\*[^*]*\*|♪").unwrap();
    let t = re.replace_all(t, " ");
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = t.to_lowercase();
    // Hallucinations classiques de whisper sur du bruit
    for bad in ["sous-titres", "sous-titrage", "amara.org", "merci d'avoir regardé", "abonnez-vous"] {
        if lower.contains(bad) {
            return String::new();
        }
    }
    if t.chars().filter(|c| c.is_alphanumeric()).count() < 2 {
        return String::new();
    }
    t
}

// ------------------------------------------------------------------ exécution

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    Loading = 0,
    Listening = 1,
    Hearing = 2,
    Transcribing = 3,
    Thinking = 4,
    Speaking = 5,
    Paused = 6,
}

impl Phase {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Phase::Listening,
            2 => Phase::Hearing,
            3 => Phase::Transcribing,
            4 => Phase::Thinking,
            5 => Phase::Speaking,
            6 => Phase::Paused,
            _ => Phase::Loading,
        }
    }
}

pub enum VoiceEvent {
    Heard(String),
    /// L'utilisateur parle par-dessus Braise : couper sa réponse
    BargeIn,
    Error(String),
}

pub struct VoiceRuntime {
    _input: cpal::Stream,
    _output: cpal::Stream,
    alive: Arc<AtomicBool>,
    listening: Arc<AtomicBool>,
    phase: Arc<AtomicU8>,
    mic_level: Arc<AtomicU32>,
    out_level: Arc<AtomicU32>,
    out_queue: Arc<Mutex<VecDeque<f32>>>,
    tts_tx: Sender<(u64, String)>,
    tts_pending: Arc<AtomicUsize>,
    tts_gen: Arc<AtomicU64>,
    pub events: Receiver<VoiceEvent>,
    whisper: Arc<Mutex<Option<Child>>>,
    barge_in: Arc<AtomicBool>,
    ptt: Arc<AtomicBool>,
    ptt_down: Arc<AtomicBool>,
}

impl VoiceRuntime {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        stt: &str,
        voice: &str,
        lang: &str,
        speed: f32,
        push_to_talk: bool,
        barge_in: bool,
        ctx: &eframe::egui::Context,
    ) -> Result<Self, String> {
        let barge_in = Arc::new(AtomicBool::new(barge_in));
        let ptt = Arc::new(AtomicBool::new(push_to_talk));
        let ptt_down = Arc::new(AtomicBool::new(false));
        let whisper_exe = whisper_server().ok_or(tr("whisper.cpp n'est pas installé"))?;
        let piper = piper_exe().ok_or(tr("Piper n'est pas installé"))?;
        let stt_model = stt_model_path(stt);
        let voice_model = voice_model_path(voice);
        let voice_json: Value = fs::read_to_string(voice_json_path(voice))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .ok_or(tr("Fichier de configuration de la voix illisible"))?;
        let voice_rate = voice_json["audio"]["sample_rate"].as_u64().unwrap_or(22050) as u32;

        let host = cpal::default_host();
        let in_dev = host.default_input_device().ok_or(tr("Aucun micro détecté"))?;
        let out_dev = host.default_output_device().ok_or(tr("Aucune sortie audio détectée"))?;
        let in_cfg = in_dev.default_input_config().map_err(|e| tr("Micro : {e}").replace("{e}", &e.to_string()))?;
        let out_cfg = out_dev.default_output_config().map_err(|e| tr("Haut-parleur : {e}").replace("{e}", &e.to_string()))?;
        let out_rate = out_cfg.sample_rate();

        let alive = Arc::new(AtomicBool::new(true));
        let listening = Arc::new(AtomicBool::new(false));
        let phase = Arc::new(AtomicU8::new(Phase::Loading as u8));
        let mic_level = Arc::new(AtomicU32::new(0));
        let out_level = Arc::new(AtomicU32::new(0));
        let in_queue = Arc::new(Mutex::new(VecDeque::<f32>::new()));
        let out_queue = Arc::new(Mutex::new(VecDeque::<f32>::new()));

        use cpal::SampleFormat as F;
        let (q, l, lv) = (in_queue.clone(), listening.clone(), mic_level.clone());
        let input = match in_cfg.sample_format() {
            F::F32 => build_input::<f32>(&in_dev, in_cfg.config(), q, l, lv),
            F::I16 => build_input::<i16>(&in_dev, in_cfg.config(), q, l, lv),
            F::U16 => build_input::<u16>(&in_dev, in_cfg.config(), q, l, lv),
            F::I32 => build_input::<i32>(&in_dev, in_cfg.config(), q, l, lv),
            f => Err(tr("Format de micro non géré : {f}").replace("{f}", &format!("{f:?}"))),
        }?;
        let (q, lv) = (out_queue.clone(), out_level.clone());
        let output = match out_cfg.sample_format() {
            F::F32 => build_output::<f32>(&out_dev, out_cfg.config(), q, lv),
            F::I16 => build_output::<i16>(&out_dev, out_cfg.config(), q, lv),
            F::U16 => build_output::<u16>(&out_dev, out_cfg.config(), q, lv),
            F::I32 => build_output::<i32>(&out_dev, out_cfg.config(), q, lv),
            f => Err(tr("Format de sortie audio non géré : {f}").replace("{f}", &format!("{f:?}"))),
        }?;
        input.play().map_err(|e| tr("Micro : {e}").replace("{e}", &e.to_string()))?;
        output.play().map_err(|e| tr("Haut-parleur : {e}").replace("{e}", &e.to_string()))?;

        // Serveur whisper (garde le modèle en mémoire)
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map(|a| a.port())
            .map_err(|e| e.to_string())?;
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
        let mut cmd = Command::new(&whisper_exe);
        crate::engine::lib_env(&mut cmd, &whisper_exe);
        cmd.arg("-m")
            .arg(&stt_model)
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            .args(["-l", lang, "-t", &threads.to_string()])
            .current_dir(whisper_exe.parent().unwrap())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        no_window(&mut cmd);
        let child = cmd.spawn().map_err(|e| tr("Lancement de whisper-server impossible : {e}").replace("{e}", &e.to_string()))?;
        let whisper = Arc::new(Mutex::new(Some(child)));

        let (ev_tx, events) = mpsc::channel();

        // Thread écoute : détection de parole + transcription
        {
            let (alive, listening, phase, ctx, ev_tx) =
                (alive.clone(), listening.clone(), phase.clone(), ctx.clone(), ev_tx.clone());
            let in_queue = in_queue.clone();
            let ctl = ListenCtl {
                alive: alive.clone(),
                listening: listening.clone(),
                phase: phase.clone(),
                barge_in: barge_in.clone(),
                ptt: ptt.clone(),
                ptt_down: ptt_down.clone(),
                out_level: out_level.clone(),
            };
            std::thread::spawn(move || {
                // attendre que whisper-server réponde
                let t0 = Instant::now();
                while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
                    if !alive.load(Ordering::Relaxed) {
                        return;
                    }
                    if t0.elapsed() > Duration::from_secs(90) {
                        let _ = ev_tx.send(VoiceEvent::Error(tr("whisper-server ne démarre pas").into()));
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                if Phase::from_u8(phase.load(Ordering::Relaxed)) == Phase::Loading {
                    phase.store(Phase::Listening as u8, Ordering::Relaxed);
                    listening.store(!ctl.ptt.load(Ordering::Relaxed), Ordering::Relaxed);
                }
                ctx.request_repaint();
                listen_loop(port, &ctl, &in_queue, &ev_tx, &ctx);
            });
        }

        // Thread synthèse : une phrase à la fois avec Piper
        let (tts_tx, tts_rx) = mpsc::channel::<(u64, String)>();
        let tts_pending = Arc::new(AtomicUsize::new(0));
        let tts_gen = Arc::new(AtomicU64::new(0));
        {
            let (pending, gen_now, out_queue, ev_tx) =
                (tts_pending.clone(), tts_gen.clone(), out_queue.clone(), ev_tx.clone());
            let length_scale = (1.0 / speed.clamp(0.5, 2.0)).to_string();
            std::thread::spawn(move || {
                for (g, text) in tts_rx {
                    if g == gen_now.load(Ordering::Relaxed) {
                        match synth(&piper, &voice_model, &length_scale, &text) {
                            Ok(pcm) => {
                                let mut rs = Resampler::new(voice_rate, out_rate);
                                let mut out = Vec::with_capacity(pcm.len() * 3);
                                for s in pcm {
                                    rs.push(s, &mut out);
                                }
                                if g == gen_now.load(Ordering::Relaxed) {
                                    out_queue.lock().unwrap().extend(out);
                                }
                            }
                            Err(e) => {
                                let _ = ev_tx.send(VoiceEvent::Error(e));
                            }
                        }
                    }
                    pending.fetch_sub(1, Ordering::Relaxed);
                }
            });
        }

        Ok(Self {
            _input: input,
            _output: output,
            alive,
            listening,
            phase,
            mic_level,
            out_level,
            out_queue,
            tts_tx,
            tts_pending,
            tts_gen,
            events,
            whisper,
            barge_in,
            ptt,
            ptt_down,
        })
    }

    /// Mode « appuyer pour parler » actif ?
    pub fn is_ptt(&self) -> bool {
        self.ptt.load(Ordering::Relaxed)
    }

    /// Touche / cercle enfoncé (mode appuyer pour parler).
    pub fn ptt_press(&self, down: bool) {
        self.ptt_down.store(down, Ordering::Relaxed);
    }

    pub fn set_modes(&self, push_to_talk: bool, barge_in: bool) {
        self.ptt.store(push_to_talk, Ordering::Relaxed);
        self.barge_in.store(barge_in, Ordering::Relaxed);
    }

    pub fn phase(&self) -> Phase {
        let p = Phase::from_u8(self.phase.load(Ordering::Relaxed));
        if matches!(p, Phase::Thinking | Phase::Speaking) && !self.out_queue.lock().unwrap().is_empty() {
            return Phase::Speaking;
        }
        p
    }

    pub fn set_phase(&self, p: Phase) {
        self.phase.store(p as u8, Ordering::Relaxed);
    }

    pub fn mic_level(&self) -> f32 {
        load_level(&self.mic_level)
    }

    pub fn out_level(&self) -> f32 {
        load_level(&self.out_level)
    }

    pub fn listen(&self) {
        if Phase::from_u8(self.phase.load(Ordering::Relaxed)) == Phase::Loading {
            return; // le thread d'écoute démarrera tout seul
        }
        self.set_phase(Phase::Listening);
        // en mode « appuyer pour parler », le micro ne s'ouvre que touche enfoncée
        self.listening.store(!self.is_ptt(), Ordering::Relaxed);
    }

    pub fn pause(&self) {
        self.listening.store(false, Ordering::Relaxed);
        self.stop_speaking();
        if Phase::from_u8(self.phase.load(Ordering::Relaxed)) != Phase::Loading {
            self.set_phase(Phase::Paused);
        }
    }

    pub fn say(&self, text: &str) {
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        self.tts_pending.fetch_add(1, Ordering::Relaxed);
        let g = self.tts_gen.load(Ordering::Relaxed);
        if self.tts_tx.send((g, t.to_string())).is_err() {
            self.tts_pending.fetch_sub(1, Ordering::Relaxed);
        }
    }

    pub fn stop_speaking(&self) {
        self.tts_gen.fetch_add(1, Ordering::Relaxed);
        self.out_queue.lock().unwrap().clear();
    }

    /// Plus rien à dire ni à jouer.
    pub fn is_silent(&self) -> bool {
        self.tts_pending.load(Ordering::Relaxed) == 0 && self.out_queue.lock().unwrap().is_empty()
    }
}

impl Drop for VoiceRuntime {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
        if let Some(mut c) = self.whisper.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Réglages partagés entre l'interface et le thread d'écoute.
struct ListenCtl {
    alive: Arc<AtomicBool>,
    listening: Arc<AtomicBool>,
    phase: Arc<AtomicU8>,
    /// Casque : on peut couper Braise en parlant
    barge_in: Arc<AtomicBool>,
    /// Mode « appuyer pour parler »
    ptt: Arc<AtomicBool>,
    ptt_down: Arc<AtomicBool>,
    out_level: Arc<AtomicU32>,
}

fn listen_loop(
    port: u16,
    c: &ListenCtl,
    in_queue: &Mutex<VecDeque<f32>>,
    ev_tx: &Sender<VoiceEvent>,
    ctx: &eframe::egui::Context,
) {
    const FRAME: usize = 480; // 30 ms
    let mut pending: Vec<f32> = Vec::new();
    let mut noise = 0.004f32;
    let mut preroll: VecDeque<Vec<f32>> = VecDeque::new();
    let mut speech: Option<Vec<f32>> = None;
    let (mut voiced, mut voiced_total, mut silence) = (0u32, 0u32, 0u32);
    let mut ptt_buf: Vec<f32> = Vec::new();
    let mut was_down = false;
    let client = http();

    while c.alive.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(20));

        // --- Mode « appuyer pour parler » : on enregistre tant que la touche est enfoncée
        if c.ptt.load(Ordering::Relaxed) {
            let down = c.ptt_down.load(Ordering::Relaxed);
            if down {
                c.listening.store(true, Ordering::Relaxed);
                ptt_buf.extend(in_queue.lock().unwrap().drain(..));
                if !was_down {
                    // appuyer pour parler coupe toujours la parole de Braise
                    let _ = ev_tx.send(VoiceEvent::BargeIn);
                    c.phase.store(Phase::Hearing as u8, Ordering::Relaxed);
                    ctx.request_repaint();
                }
                was_down = true;
            } else if was_down {
                was_down = false;
                c.listening.store(false, Ordering::Relaxed);
                ptt_buf.extend(in_queue.lock().unwrap().drain(..));
                let audio = std::mem::take(&mut ptt_buf);
                if audio.len() > SR as usize * 4 / 10 {
                    handle_utterance(&client, port, &audio, c, ev_tx, ctx);
                } else {
                    c.phase.store(Phase::Listening as u8, Ordering::Relaxed);
                    ctx.request_repaint();
                }
            } else {
                in_queue.lock().unwrap().clear();
            }
            continue;
        }

        // --- Mode automatique : détection de la parole
        if !c.listening.load(Ordering::Relaxed) {
            in_queue.lock().unwrap().clear();
            pending.clear();
            preroll.clear();
            speech = None;
            voiced = 0;
            continue;
        }
        pending.extend(in_queue.lock().unwrap().drain(..));
        while pending.len() >= FRAME {
            let f: Vec<f32> = pending.drain(..FRAME).collect();
            let rms = (f.iter().map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt();
            let mut th = (noise * 3.0).max(0.012);
            if load_level(&c.out_level) > 0.01 {
                th = th.max(0.06); // Braise parle : on exige une voix nettement plus forte (écho)
            }
            match speech.as_mut() {
                None => {
                    if rms > th {
                        voiced += 1;
                    } else {
                        voiced = 0;
                        noise = noise * 0.95 + rms * 0.05;
                    }
                    preroll.push_back(f);
                    if preroll.len() > 12 {
                        preroll.pop_front();
                    }
                    if voiced >= 3 {
                        speech = Some(preroll.drain(..).flatten().collect());
                        voiced_total = voiced;
                        silence = 0;
                        let p = Phase::from_u8(c.phase.load(Ordering::Relaxed));
                        if matches!(p, Phase::Thinking | Phase::Speaking) && c.barge_in.load(Ordering::Relaxed) {
                            let _ = ev_tx.send(VoiceEvent::BargeIn);
                        }
                        c.phase.store(Phase::Hearing as u8, Ordering::Relaxed);
                        ctx.request_repaint();
                    }
                }
                Some(s) => {
                    s.extend(&f);
                    if rms > th * 0.7 {
                        silence = 0;
                        voiced_total += 1;
                    } else {
                        silence += 1;
                    }
                    let too_long = s.len() > SR as usize * 30;
                    if silence >= 30 || too_long {
                        let audio = speech.take().unwrap();
                        voiced = 0;
                        preroll.clear();
                        if voiced_total >= 8 {
                            handle_utterance(&client, port, &audio, c, ev_tx, ctx);
                            pending.clear();
                            break;
                        } else {
                            c.phase.store(Phase::Listening as u8, Ordering::Relaxed);
                        }
                    }
                }
            }
        }
    }
}

/// Transcrit une phrase et la transmet à l'interface.
fn handle_utterance(
    client: &reqwest::blocking::Client,
    port: u16,
    audio: &[f32],
    c: &ListenCtl,
    ev_tx: &Sender<VoiceEvent>,
    ctx: &eframe::egui::Context,
) {
    c.listening.store(false, Ordering::Relaxed);
    c.phase.store(Phase::Transcribing as u8, Ordering::Relaxed);
    ctx.request_repaint();
    match transcribe(client, port, audio) {
        Ok(t) if !t.is_empty() => {
            c.phase.store(Phase::Thinking as u8, Ordering::Relaxed);
            let _ = ev_tx.send(VoiceEvent::Heard(t));
            // avec un casque, on continue d'écouter pendant que Braise répond
            if c.barge_in.load(Ordering::Relaxed) && !c.ptt.load(Ordering::Relaxed) {
                c.listening.store(true, Ordering::Relaxed);
            }
        }
        Ok(_) => {
            c.phase.store(Phase::Listening as u8, Ordering::Relaxed);
            c.listening.store(!c.ptt.load(Ordering::Relaxed), Ordering::Relaxed);
        }
        Err(e) => {
            let _ = ev_tx.send(VoiceEvent::Error(e));
            c.phase.store(Phase::Listening as u8, Ordering::Relaxed);
            c.listening.store(!c.ptt.load(Ordering::Relaxed), Ordering::Relaxed);
        }
    }
    ctx.request_repaint();
}

fn transcribe(client: &reqwest::blocking::Client, port: u16, audio: &[f32]) -> Result<String, String> {
    use reqwest::blocking::multipart::{Form, Part};
    let part = Part::bytes(wav_bytes(audio, SR))
        .file_name("speech.wav")
        .mime_str("audio/wav")
        .map_err(|e| e.to_string())?;
    let form = Form::new()
        .part("file", part)
        .text("response_format", "json")
        .text("temperature", "0.0");
    let resp = client
        .post(format!("http://127.0.0.1:{port}/inference"))
        .multipart(form)
        .timeout(Duration::from_secs(120))
        .send()
        .map_err(|e| tr("Transcription impossible : {e}").replace("{e}", &e.to_string()))?;
    let v: Value = resp.json().map_err(|e| tr("Réponse de whisper invalide : {e}").replace("{e}", &e.to_string()))?;
    Ok(clean_transcript(v["text"].as_str().unwrap_or("")))
}

fn synth(piper: &PathBuf, model: &PathBuf, length_scale: &str, text: &str) -> Result<Vec<f32>, String> {
    let mut cmd = Command::new(piper);
    crate::engine::lib_env(&mut cmd, piper);
    cmd.arg("--model")
        .arg(model)
        .args(["--output_raw", "--length_scale", length_scale])
        .current_dir(piper.parent().unwrap())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("Piper : {e}"))?;
    {
        let mut stdin = child.stdin.take().unwrap();
        let line = text.replace(['\n', '\r'], " ");
        stdin.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
        stdin.write_all(b"\n").map_err(|e| e.to_string())?;
    }
    let mut raw = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    let _ = child.wait();
    Ok(raw
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
        .collect())
}

// ------------------------------------------------------------------ texte → phrases

/// Découpe la réponse du modèle (reçue en flux) en phrases prononçables.
#[derive(Default)]
pub struct SpeechBuffer {
    buf: String,
    in_code: bool,
    in_think: bool,
}

impl SpeechBuffer {
    pub fn feed(&mut self, delta: &str) -> Vec<String> {
        self.buf.push_str(delta);
        self.drain(false)
    }

    pub fn flush(&mut self) -> Vec<String> {
        self.drain(true)
    }

    fn drain(&mut self, all: bool) -> Vec<String> {
        let mut out = Vec::new();
        loop {
            if self.in_think {
                match self.buf.find("</think>") {
                    Some(i) => {
                        self.buf.drain(..i + 8);
                        self.in_think = false;
                        continue;
                    }
                    None => break,
                }
            }
            if self.in_code {
                match self.buf.find("```") {
                    Some(i) => {
                        self.buf.drain(..i + 3);
                        self.in_code = false;
                        continue;
                    }
                    None => break,
                }
            }
            if let Some(i) = self.buf.find("<think>") {
                if self.buf[..i].trim().is_empty() {
                    self.buf.drain(..i + 7);
                    self.in_think = true;
                    continue;
                }
            }
            if let Some(i) = self.buf.find("```") {
                let before: String = self.buf.drain(..i + 3).collect();
                let mut rest = &before[..i];
                while let Some(end) = find_boundary(rest) {
                    out.push(rest[..end].to_string());
                    rest = &rest[end..];
                }
                out.push(rest.to_string());
                out.push("Je t'ai mis le code à l'écran.".into());
                self.in_code = true;
                continue;
            }
            match find_boundary(&self.buf) {
                Some(end) => {
                    let s: String = self.buf.drain(..end).collect();
                    out.push(s);
                }
                None => {
                    if all {
                        out.push(std::mem::take(&mut self.buf));
                    }
                    break;
                }
            }
        }
        if all {
            self.buf.clear();
            self.in_code = false;
            self.in_think = false;
        }
        out.into_iter().map(|s| speakable(&s)).filter(|s| !s.is_empty()).collect()
    }
}

fn find_boundary(s: &str) -> Option<usize> {
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let end = i + c.len_utf8();
        let long_enough = s[..i].trim().chars().count() >= 12;
        match c {
            '\n' if long_enough || s[..i].trim().is_empty() => return Some(end),
            '.' | '!' | '?' | '…' | ';' | ':' => {
                if let Some(&(_, n)) = it.peek() {
                    if n.is_whitespace() && long_enough {
                        return Some(end);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// Retire la mise en forme Markdown pour la lecture à voix haute.
pub fn speakable(s: &str) -> String {
    let link = regex::Regex::new(r"\[([^\]]+)\]\([^)]*\)").unwrap();
    let url = regex::Regex::new(r"https?://\S+").unwrap();
    let s = link.replace_all(s, "$1");
    let s = url.replace_all(&s, "le lien");
    let mut out = String::new();
    for line in s.lines() {
        let l = line.trim_start();
        let l = l.trim_start_matches(['#', '>', '-', '*', '+']).trim_start();
        out.push_str(l);
        out.push(' ');
    }
    let out: String = out.chars().filter(|c| !matches!(c, '*' | '`' | '#' | '|' | '_' | '~')).collect();
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ------------------------------------------------------------------ lecture à voix haute (sans mode vocal)

static SPEAK_GEN: AtomicU64 = AtomicU64::new(0);
static SPEAKING: AtomicBool = AtomicBool::new(false);

/// Une lecture « 🔊 » est-elle en cours ?
pub fn is_speaking() -> bool {
    SPEAKING.load(Ordering::Relaxed)
}

/// Arrête la lecture « 🔊 » en cours.
pub fn stop_reading() {
    SPEAK_GEN.fetch_add(1, Ordering::Relaxed);
    SPEAKING.store(false, Ordering::Relaxed);
}

/// Lit un texte à voix haute avec Piper (le code n'est pas lu). Remplace la lecture précédente.
pub fn speak_once(text: String, voice: &str, speed: f32) -> Result<(), String> {
    let piper = piper_exe().ok_or(tr("Installe d'abord le mode vocal (Moteur & réglages → Mode vocal)."))?;
    let model = voice_model_path(voice);
    let rate = fs::read_to_string(voice_json_path(voice))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["audio"]["sample_rate"].as_u64())
        .ok_or(tr("Voix non installée (Moteur & réglages → Mode vocal)."))? as u32;
    let generation = SPEAK_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let length_scale = (1.0 / speed.clamp(0.5, 2.0)).to_string();
    std::thread::spawn(move || {
        SPEAKING.store(true, Ordering::Relaxed);
        let current = || SPEAK_GEN.load(Ordering::Relaxed) == generation;
        let _ = (|| -> Result<(), String> {
            let host = cpal::default_host();
            let dev = host.default_output_device().ok_or("Aucune sortie audio")?;
            let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
            let out_rate = cfg.sample_rate();
            let queue = Arc::new(Mutex::new(VecDeque::<f32>::new()));
            let level = Arc::new(AtomicU32::new(0));
            use cpal::SampleFormat as F;
            let stream = match cfg.sample_format() {
                F::F32 => build_output::<f32>(&dev, cfg.config(), queue.clone(), level),
                F::I16 => build_output::<i16>(&dev, cfg.config(), queue.clone(), level),
                F::U16 => build_output::<u16>(&dev, cfg.config(), queue.clone(), level),
                F::I32 => build_output::<i32>(&dev, cfg.config(), queue.clone(), level),
                f => Err(format!("Format audio non géré : {f:?}")),
            }?;
            stream.play().map_err(|e| e.to_string())?;
            let mut sb = SpeechBuffer::default();
            let mut sentences = sb.feed(&text);
            sentences.extend(sb.flush());
            for s in sentences {
                if !current() {
                    break;
                }
                let pcm = synth(&piper, &model, &length_scale, &s)?;
                let mut rs = Resampler::new(rate, out_rate);
                let mut out = Vec::with_capacity(pcm.len() * 3);
                for x in pcm {
                    rs.push(x, &mut out);
                }
                queue.lock().unwrap().extend(out);
            }
            while current() && !queue.lock().unwrap().is_empty() {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(())
        })();
        if current() {
            SPEAKING.store(false, Ordering::Relaxed);
        }
    });
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_sentences_and_skips_code() {
        let mut b = SpeechBuffer::default();
        let mut said = Vec::new();
        for chunk in ["Bonjour ! Voici **la** réponse", " complète. Et le code :\n```rust\nfn main", "() {}\n```\nVoilà, c'est tout"] {
            said.extend(b.feed(chunk));
        }
        said.extend(b.flush());
        assert_eq!(
            said,
            vec![
                "Bonjour ! Voici la réponse complète.",
                "Et le code :",
                "Je t'ai mis le code à l'écran.",
                "Voilà, c'est tout",
            ]
        );
    }

    #[test]
    fn cleans_whisper_output() {
        assert_eq!(clean_transcript(" [Musique] Bonjour Braise "), "Bonjour Braise");
        assert_eq!(clean_transcript("Sous-titres réalisés par la communauté d'Amara.org"), "");
        assert_eq!(clean_transcript(" . "), "");
    }

    #[test]
    fn resampler_ratio() {
        let mut r = Resampler::new(48_000, 16_000);
        let mut out = Vec::new();
        for i in 0..48_000 {
            r.push((i as f32).sin(), &mut out);
        }
        assert!((out.len() as i32 - 16_000).abs() <= 2, "{}", out.len());
    }
}
