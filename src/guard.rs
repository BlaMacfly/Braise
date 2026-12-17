//! Détection des boucles : distingue une répétition utile d'une répétition qui n'apprend rien.
//!
//! Règle de base : un appel d'outil fait avancer la tâche s'il apporte un résultat jamais vu depuis la
//! dernière modification. Refaire le même appel après avoir modifié un fichier, ou appeler dix fois le même
//! outil avec des arguments différents, est donc normal et n'est jamais compté.

use crate::llm::ChatMessage;
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::LazyLock;

/// Appels de suite sans rien de nouveau avant d'avertir le modèle (2 = le 3e appel identique).
const WARN_AT: u32 = 2;
/// … avant de nettoyer l'historique et de lui demander une autre stratégie.
const RECOVER_AT: u32 = 4;
/// Même appel, même résultat, mais entrecoupé d'autres choses.
const SPREAD_WARN: u32 = 6;
const SPREAD_RECOVER: u32 = 10;
/// Appels différents qui donnent tous exactement le même résultat.
const SAME_OUTPUT_WARN: u32 = 5;
const SAME_OUTPUT_RECOVER: u32 = 9;
/// Changements de stratégie demandés avant d'arrêter pour de bon.
const MAX_RECOVERIES: u32 = 2;
/// Nouveautés de suite qui effacent l'ardoise.
const FRESH_RESET: u32 = 8;

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Fine,
    /// Note à ajouter au résultat de l'outil
    Warn(String),
    /// Nettoyer l'historique et demander une autre approche
    Recover(String),
    /// Arrêter la tâche proprement (raison)
    Stop(String),
}

#[derive(Default)]
pub struct Guard {
    /// (appel, résultat) vus depuis la dernière modification → nombre de fois
    seen: HashMap<(u64, u64), u32>,
    /// Modifications déjà faites à l'identique (jamais oubliées : A→B puis B→A est aussi une boucle)
    edits: HashSet<u64>,
    /// Appels de suite sans rien de nouveau
    stale: u32,
    /// Nouveautés de suite
    fresh: u32,
    recoveries: u32,
    /// Dernier résultat, appels différents qui l'ont donné
    same_output: (u64, HashSet<u64>),
    last_text: String,
    similar_texts: u32,
}

fn hash(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Arguments sous une forme comparable (ordre des clés et espaces sans importance).
fn canonical(name: &str, args: &Value) -> String {
    let mut pairs: Vec<String> = match args {
        Value::Object(o) => o
            .iter()
            .map(|(k, v)| match v {
                Value::String(s) if k == "command" => format!("{k}={}", s.split_whitespace().collect::<Vec<_>>().join(" ")),
                v => format!("{k}={v}"),
            })
            .collect(),
        v => vec![v.to_string()],
    };
    pairs.sort();
    format!("{name}\n{}", pairs.join("\n"))
}

/// Résultat sans les durées, heures et dates : « terminé en 2,31 s » ne doit pas passer pour du nouveau.
fn stable(output: &str) -> String {
    static VOLATILE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\d{4}-\d\d-\d\d|\d\d?:\d\d(:\d\d)?([.,]\d+)?|\d+([.,]\d+)?\s?(ms|µs|s|sec|secs|seconds|min)\b").unwrap()
    });
    VOLATILE.replace_all(output, "#").into_owned()
}

impl Guard {
    /// À appeler après chaque outil. Renvoie (nombre de fois que ce résultat a été obtenu, décision).
    pub fn record(&mut self, name: &str, args: &Value, output: &str, is_error: bool) -> (u32, Verdict) {
        let call = hash(&canonical(name, args));
        let out = stable(output);
        let result = hash(&out);

        // Une vraie modification change l'état du projet : tout peut légitimement être refait ensuite
        let edit = !is_error && matches!(name, "write_file" | "edit_file");
        if edit && self.edits.insert(call) {
            self.seen.clear();
            self.same_output = Default::default();
            self.progress();
            return (1, Verdict::Fine);
        }

        let n = {
            let c = self.seen.entry((call, result)).or_insert(0);
            *c += 1;
            *c
        };
        // une commande silencieuse qui réussit n'est pas « toujours le même résultat »
        let silent = !is_error && out.trim().len() < 40;
        if self.same_output.0 != result || silent {
            self.same_output = (result, HashSet::new());
        }
        self.same_output.1.insert(call);
        let same_out = self.same_output.1.len() as u32;

        if n == 1 && !edit {
            if same_out >= SAME_OUTPUT_WARN {
                let msg = format!(
                    "{same_out} appels différents viennent de donner exactement le même résultat. Cette piste n'apporte \
                     rien : vérifie ton hypothèse de départ ou change de méthode."
                );
                return if same_out >= SAME_OUTPUT_RECOVER {
                    self.same_output = Default::default();
                    (n, self.recover(msg))
                } else {
                    (n, Verdict::Warn(msg))
                };
            }
            self.progress();
            return (n, Verdict::Fine);
        }

        self.stale += 1;
        self.fresh = 0;
        let msg = if n > 1 {
            format!(
                "Cet appel a déjà été fait {n} fois avec exactement ce résultat. Le refaire n'apprendra rien de nouveau : \
                 utilise ce résultat, change d'approche, ou réponds si tu as ce qu'il te faut."
            )
        } else {
            "Cette modification a déjà été faite à l'identique plus tôt : tu tournes en rond. Relis l'état actuel du fichier \
             et cherche la vraie cause du problème."
                .to_string()
        };
        let verdict = if self.stale >= RECOVER_AT || n >= SPREAD_RECOVER {
            if n >= SPREAD_RECOVER {
                self.seen.insert((call, result), SPREAD_WARN);
            }
            self.recover(msg)
        } else if self.stale >= WARN_AT || n >= SPREAD_WARN {
            Verdict::Warn(msg)
        } else {
            Verdict::Fine
        };
        (n, verdict)
    }

    fn progress(&mut self) {
        self.stale = 0;
        self.fresh += 1;
        if self.fresh >= FRESH_RESET {
            self.recoveries = 0;
        }
    }

    fn recover(&mut self, msg: String) -> Verdict {
        self.stale = 1; // encore une répétition = avertissement, puis nouvelle étape
        self.fresh = 0;
        self.recoveries += 1;
        if self.recoveries > MAX_RECOVERIES {
            return Verdict::Stop(msg);
        }
        Verdict::Recover(format!(
            "{msg}\nAvant d'appeler un autre outil, fais le point : qu'est-ce que tu sais déjà, qu'est-ce qui manque \
             vraiment pour terminer la demande ? Puis prends une action DIFFÉRENTE, ou donne ta réponse finale."
        ))
    }

    /// Texte du modèle à ce tour : renvoie combien de réponses de suite sont quasiment identiques.
    pub fn note_text(&mut self, text: &str) -> u32 {
        let t = text.trim();
        if t.chars().count() < 60 {
            return 1; // « Je continue. » peut revenir sans que ce soit une boucle
        }
        self.similar_texts = if similar(&self.last_text, t) { self.similar_texts + 1 } else { 1 };
        self.last_text = t.to_string();
        self.similar_texts
    }
}

/// Deux textes quasiment identiques (90 % des suites de trois mots en commun) ?
pub fn similar(a: &str, b: &str) -> bool {
    fn grams(s: &str) -> HashSet<u64> {
        let w: Vec<String> = s
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| w.to_lowercase())
            .collect();
        w.windows(3).map(|g| hash(&g.join(" "))).collect()
    }
    let (a, b) = (grams(a), grams(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let common = a.intersection(&b).count();
    common * 10 >= (a.len() + b.len() - common) * 9
}

/// La fin du texte n'est-elle qu'un même passage répété (au moins 4 fois, sur `min` octets) ?
/// `digits` = false : les chiffres sont ignorés (« 486. … », « 487. … » compte comme répété).
pub fn looping(text: &str, min: usize, digits: bool) -> bool {
    // au-delà, un passage répété 4 fois ne tient plus dans la fenêtre
    let window = min.max(8_000);
    let mut tail: Vec<u8> = Vec::with_capacity(window);
    for b in text.bytes().rev().filter(|b| digits || !b.is_ascii_digit()) {
        tail.push(b);
        if tail.len() == window {
            break;
        }
    }
    if tail.len() < min {
        return false;
    }
    (1..=tail.len() / 4).any(|p| {
        let need = min.max(p * 4).min(tail.len());
        (p..need).all(|i| tail[i] == tail[i - p])
    })
}

/// Retire de l'historique les appels refaits à l'identique avec le même résultat depuis la dernière
/// modification. Ces copies entretiennent la boucle : le modèle imite ce qu'il voit dans sa conversation.
pub fn collapse_repeats(history: &mut Vec<ChatMessage>) -> usize {
    let mut seen: HashMap<(u64, u64), usize> = HashMap::new();
    let mut counts: HashMap<usize, u32> = HashMap::new();
    let mut out: Vec<ChatMessage> = Vec::with_capacity(history.len());
    let mut removed = 0;
    let mut it = std::mem::take(history).into_iter().peekable();
    while let Some(m) = it.next() {
        let ChatMessage::Assistant { tool_calls, .. } = &m else {
            out.push(m);
            continue;
        };
        // seulement les tours à un seul appel suivi de son résultat
        let single = match (&tool_calls[..], it.peek()) {
            ([c], Some(ChatMessage::Tool { call_id, content })) if *call_id == c.id => {
                let args = serde_json::from_str(&c.arguments).unwrap_or(Value::String(c.arguments.clone()));
                let edit = matches!(c.name.as_str(), "write_file" | "edit_file") && !content.starts_with("Error:");
                // sans la note ajoutée par Braise, pour reconnaître les copies déjà signalées
                let body = content.split(NOTE).next().unwrap_or(content);
                Some((hash(&canonical(&c.name, &args)), hash(&stable(body)), edit))
            }
            _ => None,
        };
        let Some((call, result, edit)) = single else {
            if tool_calls.iter().any(|c| matches!(c.name.as_str(), "write_file" | "edit_file")) {
                seen.clear();
            }
            out.push(m);
            continue;
        };
        let tool = it.next().unwrap();
        if edit {
            seen.clear();
        } else if let Some(&at) = seen.get(&(call, result)) {
            *counts.entry(at).or_insert(1) += 1;
            removed += 1;
            continue;
        }
        out.push(m);
        if !edit {
            seen.insert((call, result), out.len());
        }
        out.push(tool);
    }
    for (at, n) in counts {
        if let ChatMessage::Tool { content, .. } = &mut out[at] {
            let body = content.split(NOTE).next().unwrap_or(content).to_string();
            *content = format!("{body}{NOTE}Appel fait {n} fois, toujours avec ce résultat.");
        }
    }
    *history = out;
    removed
}

/// Séparateur entre le résultat d'un outil et une remarque de Braise.
pub const NOTE: &str = "\n\n[Braise] ";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolCall;
    use serde_json::json;

    fn cmd(c: &str) -> Value {
        json!({ "command": c })
    }

    #[test]
    fn identical_calls_warn_then_recover_then_stop() {
        let mut g = Guard::default();
        let mut kinds = Vec::new();
        for _ in 0..40 {
            let (_, v) = g.record("run_command", &cmd("type data.json"), "\"arcs\":[[[0]],[[1]]] et la suite du fichier", false);
            kinds.push(match v {
                Verdict::Fine => '.',
                Verdict::Warn(_) => 'w',
                Verdict::Recover(_) => 'r',
                Verdict::Stop(_) => 's',
            });
            if kinds.last() == Some(&'s') {
                break;
            }
        }
        let s: String = kinds.iter().collect();
        assert_eq!(s, "..wwrwwrws");
    }

    #[test]
    fn useful_repetitions_are_never_flagged() {
        // même outil, arguments différents
        let mut g = Guard::default();
        for i in 0..200 {
            let (_, v) = g.record("read_file", &json!({"path": format!("src/f{i}.rs")}), &format!("contenu du fichier {i}, assez long"), false);
            assert_eq!(v, Verdict::Fine);
        }
        // même commande refaite après chaque correction, même échec
        let mut g = Guard::default();
        for i in 0..30 {
            assert_eq!(g.record("edit_file", &json!({"path": "a.rs", "new_text": i}), "Modifié", false).1, Verdict::Fine);
            assert_eq!(g.record("run_command", &cmd("cargo test"), "Code de sortie : 101\nerreur identique à chaque fois", false).1, Verdict::Fine);
        }
        // même commande dont le résultat évolue (attente d'un serveur)
        let mut g = Guard::default();
        for i in 0..30 {
            let (_, v) = g.record("run_command", &cmd("Get-Content log.txt"), &format!("ligne {i} du journal du serveur en cours"), false);
            assert_eq!(v, Verdict::Fine);
        }
        // commandes silencieuses différentes
        let mut g = Guard::default();
        for i in 0..30 {
            assert_eq!(g.record("run_command", &cmd(&format!("mkdir d{i}")), "Code de sortie : 0", false).1, Verdict::Fine);
        }
        // deux relectures de suite : encore permis
        let mut g = Guard::default();
        assert_eq!(g.record("list_dir", &json!({"path": "."}), "a b c", false).1, Verdict::Fine);
        assert_eq!(g.record("list_dir", &json!({"path": "."}), "a b c", false).1, Verdict::Fine);
    }

    #[test]
    fn cycles_and_dead_ends_are_flagged() {
        // A, B, A, B…
        let mut g = Guard::default();
        let stop = (0..60).position(|i| {
            let c = if i % 2 == 0 { "dir a" } else { "dir b" };
            matches!(g.record("run_command", &cmd(c), &format!("résultat toujours identique de {c}"), false).1, Verdict::Stop(_))
        });
        assert!(stop.is_some_and(|i| i < 14), "{stop:?}");
        // une modification défaite puis refaite sans fin
        let mut g = Guard::default();
        let stop = (0..60).position(|i| {
            let a = json!({"path": "a.rs", "old_text": i % 2, "new_text": (i + 1) % 2});
            matches!(g.record("edit_file", &a, "Modifié", false).1, Verdict::Stop(_))
        });
        assert!(stop.is_some_and(|i| i < 16), "{stop:?}");
        // arguments toujours différents, toujours la même erreur
        let mut g = Guard::default();
        let mut warned = false;
        for i in 0..12 {
            let (_, v) = g.record("run_command", &cmd(&format!("outil --essai {i}")), "outil : commande introuvable", true);
            warned |= matches!(v, Verdict::Recover(_));
        }
        assert!(warned);
        // seules les durées changent : c'est le même résultat
        let mut g = Guard::default();
        g.record("run_command", &cmd("cargo  build"), "Code de sortie : 0\nFinished in 1.23s le 2026-12-17 à 10:11:12", false);
        assert_eq!(g.record("run_command", &cmd("cargo build"), "Code de sortie : 0\nFinished in 0.98s le 2026-12-18 à 11:12:13", false).0, 2);
    }

    #[test]
    fn detects_endless_text() {
        // les trois formes vues dans une vraie conversation
        let path = "C:\\VC\\lib\\x64\\ucrt\\x64\\ucrt, ".repeat(400);
        let list: String = (0..400).map(|i| format!("{i}. Assistant: run_command (arcs) — many times\n")).collect();
        let para = "Actually, I have enough info. Let me now check the geoPath usage. It returns a path string.\n\n".repeat(60);
        for t in [path, list, para] {
            assert!(looping(&format!("Un début de réflexion normal. {t}"), 3_000, false));
        }
        // un long raisonnement varié, du code, un tableau : jamais
        let varied: String = (0..600).map(|i| format!("Le point {} concerne {}. ", i, "abcdefghijklmnop".chars().cycle().skip(i * 7 % 16).take(5 + i % 11).collect::<String>())).collect();
        assert!(!looping(&varied, 3_000, false));
        let code: String = (0..200).map(|i| format!("fn f{i}(x: u32) -> u32 {{ x * {} }}\n", i * 31 % 17)).collect();
        assert!(!looping(&code, 4_000, true));
        assert!(!looping(&"-".repeat(500), 3_000, false));
    }

    #[test]
    fn compares_texts() {
        let a = "Je vérifie la structure des données et l'environnement avant de construire le projet demandé.";
        assert!(similar(a, "Je vérifie la structure des données, et l'environnement, avant de construire le projet demandé !"));
        assert!(!similar(a, "Je lis le fichier de configuration puis je corrige la fonction qui calcule la projection."));
        let mut g = Guard::default();
        assert_eq!((g.note_text(a), g.note_text(a), g.note_text("ok"), g.note_text(a)), (1, 2, 1, 3));
    }

    #[test]
    fn collapses_copies_but_keeps_useful_calls() {
        let pair = |id: usize, name: &str, args: &str, out: &str| {
            vec![
                ChatMessage::Assistant {
                    content: String::new(),
                    tool_calls: vec![ToolCall { id: id.to_string(), name: name.into(), arguments: args.into() }],
                    reasoning: String::new(),
                },
                ChatMessage::Tool { call_id: id.to_string(), content: out.into() },
            ]
        };
        let mut h = vec![ChatMessage::System("s".into()), ChatMessage::User("demande".into())];
        for i in 0..20 {
            h.extend(pair(i, "run_command", r#"{"command":"a"}"#, "même résultat"));
        }
        h.extend(pair(30, "edit_file", r#"{"path":"x"}"#, "Modifié"));
        h.extend(pair(31, "run_command", r#"{"command":"a"}"#, "même résultat")); // refait après modification : gardé
        assert_eq!(collapse_repeats(&mut h), 19);
        assert_eq!(h.len(), 2 + 2 + 2 + 2);
        assert!(matches!(&h[3], ChatMessage::Tool { content, call_id } if content.contains("fait 20 fois") && call_id == "0"));
        assert_eq!(collapse_repeats(&mut h), 0, "stable au second passage");
    }
}
