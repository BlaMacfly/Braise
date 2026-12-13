//! « Tester mon installation » : vitesse, appels d'outils, contexte réel, déchargement GPU,
//! avec des recommandations concrètes.

use crate::i18n::{pick, tr};
use crate::llm::{ChatMessage, Client};
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Level {
    Ok,
    Warn,
    Bad,
    Info,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub level: Level,
    pub text: String,
}

#[derive(Clone, Default)]
pub struct Report {
    pub running: bool,
    pub step: String,
    pub lines: Vec<Line>,
}

fn push(r: &Arc<Mutex<Report>>, level: Level, text: impl Into<String>) {
    r.lock().unwrap().lines.push(Line { level, text: text.into() });
}

/// Couches déchargées sur la carte graphique, lues dans le journal de llama-server.
pub fn offload_from_log(log: &str) -> Option<(u32, u32)> {
    let re = regex::Regex::new(r"offloaded (\d+)/(\d+) layers to GPU").ok()?;
    let c = re.captures_iter(log).last()?;
    Some((c[1].parse().ok()?, c[2].parse().ok()?))
}

/// Lance le diagnostic en arrière-plan. `base_url` : serveur du modèle ; `ctx_setting` : contexte réglé.
pub fn run(
    client: Client,
    base_url: String,
    ctx_setting: u32,
    engine_log: Option<String>,
    report: Arc<Mutex<Report>>,
    ctx: eframe::egui::Context,
) {
    *report.lock().unwrap() = Report { running: true, step: tr("Démarrage du test…").into(), lines: Vec::new() };
    std::thread::spawn(move || {
        let step = |s: &str| {
            report.lock().unwrap().step = s.to_string();
            ctx.request_repaint();
        };
        let stop = AtomicBool::new(false);

        // 1. Serveur joignable + contexte réel
        step(tr("Connexion au serveur du modèle…"));
        let http = reqwest::blocking::Client::builder().timeout(Duration::from_secs(10)).build().unwrap();
        let root = base_url.trim_end_matches('/').trim_end_matches("/v1").to_string();
        match http.get(format!("{root}/props")).send().and_then(|r| r.json::<Value>()) {
            Ok(v) => {
                let n_ctx = v["default_generation_settings"]["n_ctx"]
                    .as_u64()
                    .or_else(|| v["n_ctx"].as_u64())
                    .unwrap_or(0);
                if n_ctx > 0 {
                    let level = if n_ctx < 16_384 { Level::Warn } else { Level::Ok };
                    push(&report, level, tr("Contexte réel du serveur : {n} tokens.").replace("{n}", &n_ctx.to_string()));
                    if ctx_setting as u64 > n_ctx + 512 {
                        push(
                            &report,
                            Level::Warn,
                            pick(
                                "Le réglage « contexte » ({setting}) dépasse ce que le serveur offre ({n}) : \
                                 la jauge et la compaction risquent de déborder. Mets le même chiffre des deux côtés.",
                                "The “context” setting ({setting}) exceeds what the server offers ({n}): \
                                 the gauge and compaction may overflow. Use the same number on both sides.",
                            )
                            .replace("{setting}", &ctx_setting.to_string())
                            .replace("{n}", &n_ctx.to_string()),
                        );
                    }
                }
                if let Some(m) = v["model_path"].as_str() {
                    push(&report, Level::Info, tr("Modèle chargé : {name}").replace("{name}", m.rsplit(['/', '\\']).next().unwrap_or(m)));
                }
            }
            Err(_) => push(&report, Level::Info, tr("Serveur joignable, mais il ne donne pas ses réglages (serveur externe ?).")),
        }

        // 2. Déchargement sur la carte graphique (moteur intégré)
        if let Some(log) = &engine_log {
            match offload_from_log(log) {
                Some((a, b)) if a >= b => {
                    push(
                        &report,
                        Level::Ok,
                        tr("Tout le modèle est sur la carte graphique ({a}/{b} couches).")
                            .replace("{a}", &a.to_string())
                            .replace("{b}", &b.to_string()),
                    )
                }
                Some((a, b)) => push(
                    &report,
                    Level::Warn,
                    pick(
                        "Seulement {a}/{b} couches sur la carte graphique : le reste tourne sur le processeur, \
                         beaucoup plus lentement. Baisse le contexte, désactive la vision, ou prends une version \
                         plus compacte du modèle (ex. Q3/IQ4).",
                        "Only {a}/{b} layers on the graphics card: the rest runs on the CPU, \
                         much more slowly. Lower the context, disable vision, or pick a more \
                         compact version of the model (e.g. Q3/IQ4).",
                    )
                    .replace("{a}", &a.to_string())
                    .replace("{b}", &b.to_string()),
                ),
                None => {}
            }
        }

        // 3. Vitesse de génération
        step(tr("Mesure de la vitesse…"));
        let t0 = Instant::now();
        let msgs = [
            ChatMessage::System("Tu réponds brièvement.".into()),
            ChatMessage::User("Écris les nombres de un à quarante en toutes lettres, séparés par des virgules.".into()),
        ];
        let mut first_token: Option<Duration> = None;
        let res = client.chat_stream(&msgs, &json!([]), &stop, &mut |_| {
            if first_token.is_none() {
                first_token = Some(t0.elapsed());
            }
        });
        match res {
            Ok(r) => {
                let total = t0.elapsed().as_secs_f64();
                let tps = r.usage.and_then(|u| u.tokens_per_sec).or_else(|| {
                    r.usage.map(|u| u.completion_tokens as f64 / total.max(0.1))
                });
                match tps {
                    Some(t) => {
                        let (level, comment) = if t >= 30.0 {
                            (Level::Ok, tr("très fluide"))
                        } else if t >= 12.0 {
                            (Level::Ok, tr("confortable"))
                        } else if t >= 5.0 {
                            (Level::Warn, tr("utilisable, mais lent pour le mode Autonome"))
                        } else {
                            (Level::Bad, tr("trop lent : le modèle ne tient sans doute pas dans la mémoire vidéo"))
                        };
                        push(
                            &report,
                            level,
                            tr("Vitesse : {t} tokens/s ({comment}).")
                                .replace("{t}", &format!("{t:.0}"))
                                .replace("{comment}", comment),
                        );
                    }
                    None => push(
                        &report,
                        Level::Info,
                        tr("Réponse reçue en {s} s (vitesse non fournie par le serveur).").replace("{s}", &format!("{total:.1}")),
                    ),
                }
                if let Some(ft) = first_token {
                    let s = ft.as_secs_f64();
                    let level = if s < 3.0 { Level::Ok } else { Level::Warn };
                    push(&report, level, tr("Délai avant le premier mot : {s} s.").replace("{s}", &format!("{s:.1}")));
                }
            }
            Err(e) => {
                push(&report, Level::Bad, tr("Le modèle ne répond pas : {e}").replace("{e}", &e.to_string()));
                finish(&report, &ctx);
                return;
            }
        }

        // 4. Appels d'outils (indispensable pour l'onglet Codage)
        step(tr("Test des appels d'outils…"));
        let tools = json!([{"type": "function", "function": {
            "name": "lire_meteo",
            "description": "Donne la météo d'une ville.",
            "parameters": {"type": "object", "properties": {"ville": {"type": "string"}}, "required": ["ville"]}
        }}]);
        let msgs = [
            ChatMessage::System("Tu utilises les outils quand c'est utile.".into()),
            ChatMessage::User("Quel temps fait-il à Lyon ? Utilise l'outil.".into()),
        ];
        match client.chat_stream(&msgs, &tools, &stop, &mut |_| {}) {
            Ok(r) => {
                let ok = r.calls.iter().any(|c| {
                    c.name == "lire_meteo"
                        && serde_json::from_str::<Value>(&c.arguments)
                            .ok()
                            .and_then(|v| v["ville"].as_str().map(|s| s.to_lowercase().contains("lyon")))
                            .unwrap_or(false)
                });
                if ok {
                    push(&report, Level::Ok, tr("Appels d'outils : le modèle sait utiliser les outils (indispensable pour coder)."));
                } else if r.calls.is_empty() {
                    push(&report, Level::Bad, pick("Appels d'outils : le modèle n'a pas appelé l'outil. L'onglet Codage fonctionnera mal. \
                        Avec llama.cpp, l'option --jinja est indispensable (le moteur intégré l'active) ; sinon, choisis un modèle qui gère les outils.",
                        "Tool calls: the model did not call the tool. The Coding tab will work poorly. \
                        With llama.cpp, the --jinja option is essential (the built-in engine enables it); otherwise, choose a model that supports tools."));
                } else {
                    push(&report, Level::Warn, tr("Appels d'outils : appel fait, mais avec de mauvais arguments. Le modèle risque de se tromper sur les tâches complexes."));
                }
            }
            Err(e) => push(&report, Level::Bad, tr("Test des outils impossible : {e}").replace("{e}", &e.to_string())),
        }
        finish(&report, &ctx);
    });
}

fn finish(report: &Arc<Mutex<Report>>, ctx: &eframe::egui::Context) {
    let mut r = report.lock().unwrap();
    r.running = false;
    let bad = r.lines.iter().filter(|l| l.level == Level::Bad).count();
    let warn = r.lines.iter().filter(|l| l.level == Level::Warn).count();
    r.step = if bad > 0 {
        tr("Terminé : {n} problème(s) à corriger.").replace("{n}", &bad.to_string())
    } else if warn > 0 {
        tr("Terminé : fonctionne, avec {n} point(s) à améliorer.").replace("{n}", &warn.to_string())
    } else {
        tr("Terminé : tout est bon !").into()
    };
    drop(r);
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_gpu_offload_from_llama_log() {
        let log = "load_tensors: offloading 24 repeating layers to GPU\nload_tensors: offloaded 25/25 layers to GPU\n";
        assert_eq!(offload_from_log(log), Some((25, 25)));
        assert_eq!(offload_from_log("rien"), None);
    }
}
