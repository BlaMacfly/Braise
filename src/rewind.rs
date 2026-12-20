//! Retour à un message : retrouver la place d'un message affiché dans l'historique du modèle, récupérer
//! ses pièces jointes, et reconstruire l'historique quand le début a été résumé.

use crate::agent::VOICE_HINT;
use crate::app::{AttKind, Attachment, Entry};
use crate::llm::{ChatMessage, ToolCall};

/// Étapes ajoutées par Braise lui-même : elles n'ont pas été demandées par le modèle.
const OWN_STEPS: &[&str] = &["verify", "format", "review"];
/// Taille gardée pour une sortie d'outil dans un historique reconstruit.
const OUTPUT_KEEP: usize = 3_000;

pub const ATT_TEXT: &str = "📎 ";
pub const ATT_IMAGE: &str = "🖼 ";

/// Sépare un message affiché en texte tapé et noms des pièces jointes (vrai = image).
pub fn split_shown(shown: &str) -> (&str, Vec<(bool, &str)>) {
    let mut text = shown;
    let mut names = Vec::new();
    while let Some((before, last)) = text.rsplit_once('\n') {
        if let Some(n) = last.strip_prefix(ATT_TEXT) {
            names.push((false, n));
        } else if let Some(n) = last.strip_prefix(ATT_IMAGE) {
            names.push((true, n));
        } else {
            break;
        }
        text = before;
    }
    names.reverse();
    (text, names)
}

fn file_header(name: &str) -> String {
    format!("\n\n<fichier nom=\"{name}\">\n")
}

/// Bloc ajouté au message du modèle pour un fichier joint.
pub fn file_block(name: &str, content: &str) -> String {
    format!("{}{content}\n</fichier>", file_header(name))
}

/// Ce message de l'historique a-t-il été envoyé avec ce texte ?
fn sent_as(m: &ChatMessage, sent: &str) -> bool {
    let Some(t) = m.user_text() else { return false };
    let t = t.strip_prefix(VOICE_HINT).unwrap_or(t);
    // ce qui peut suivre : pièces jointes, ou consignes ajoutées par Braise
    t.strip_prefix(sent).is_some_and(|r| r.is_empty() || r.starts_with("\n\n<fichier nom=") || r.starts_with("\n\n["))
}

/// Place d'un message dans l'historique. `later` : combien de messages identiques ont été envoyés après lui
/// (on compte depuis la fin, car le début de l'historique peut avoir été résumé).
pub fn locate(history: &[ChatMessage], sent: &str, later: usize) -> Option<usize> {
    history.iter().enumerate().rev().filter(|(_, m)| sent_as(m, sent)).nth(later).map(|(i, _)| i)
}

/// Pièces jointes d'un message déjà envoyé.
pub fn attachments(m: &ChatMessage, names: &[(bool, &str)]) -> Vec<Attachment> {
    let text = m.user_text().unwrap_or("");
    let mut images = match m {
        ChatMessage::UserMedia { images, .. } => images.iter(),
        _ => [].iter(),
    };
    let files: Vec<&str> = names.iter().filter(|(img, _)| !img).map(|(_, n)| *n).collect();
    let mut out = Vec::new();
    let mut from = 0;
    let mut k = 0;
    for (image, name) in names {
        if *image {
            if let Some(url) = images.next() {
                out.push(Attachment { name: name.to_string(), kind: AttKind::Image(url.clone()), part: None });
            }
            continue;
        }
        k += 1;
        let head = file_header(name);
        let Some(i) = text[from..].find(&head) else { continue };
        let start = from + i + head.len();
        // fin du bloc : juste avant le fichier suivant, sinon la dernière balise fermante
        let stop = files.get(k).and_then(|n| text[start..].find(&file_header(n))).map_or(text.len(), |i| start + i);
        let end = text[start..stop].rfind("\n</fichier>").map_or(stop, |i| start + i);
        out.push(Attachment { name: name.to_string(), kind: AttKind::Text(text[start..end].to_string()), part: None });
        from = end;
    }
    out
}

/// Historique reconstruit depuis ce qui est affiché, quand la version du modèle a été résumée.
/// S'il est trop long, l'agent le résumera de nouveau avant de répondre.
pub fn rebuild(entries: &[Entry]) -> Vec<ChatMessage> {
    let mut out: Vec<ChatMessage> = Vec::new();
    let mut current: Option<usize> = None; // réponse du modèle à laquelle rattacher les outils
    for (n, e) in entries.iter().enumerate() {
        match e {
            Entry::User(t) => {
                current = None;
                out.push(ChatMessage::User(t.clone()));
            }
            Entry::Assistant { text, reasoning } => {
                current = Some(out.len());
                out.push(ChatMessage::Assistant { content: text.clone(), tool_calls: vec![], reasoning: reasoning.clone() });
            }
            Entry::Tool { name, args, output, is_error, .. } if !OWN_STEPS.contains(&name.as_str()) => {
                let at = *current.get_or_insert_with(|| {
                    out.push(ChatMessage::Assistant { content: String::new(), tool_calls: vec![], reasoning: String::new() });
                    out.len() - 1
                });
                let id = format!("r{n}");
                if let ChatMessage::Assistant { tool_calls, .. } = &mut out[at] {
                    tool_calls.push(ToolCall { id: id.clone(), name: name.clone(), arguments: args.to_string() });
                }
                let full = output.as_deref().unwrap_or("Interrompu par l'utilisateur.");
                let mut content: String = full.chars().take(OUTPUT_KEEP).collect();
                if content.len() < full.len() {
                    content.push_str("\n…[ancienne sortie raccourcie]");
                }
                out.push(ChatMessage::Tool { call_id: id, content: if *is_error { format!("Error: {content}") } else { content } });
            }
            _ => {}
        }
    }
    // une réponse vide sans outil n'apprend rien et gêne certains modèles
    out.retain(|m| !matches!(m, ChatMessage::Assistant { content, tool_calls, .. } if content.trim().is_empty() && tool_calls.is_empty()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_messages_from_the_end() {
        let user = |t: &str| ChatMessage::User(t.into());
        let h = vec![
            ChatMessage::System("s".into()),
            user("[Suite après résumé automatique de la mémoire]\nDemande en cours :\ncontinue"),
            user("continue\n\n[Mode autonome] note"),
            user("continue le travail"),
            user(&format!("{VOICE_HINT}bonjour")),
            user("continue"),
        ];
        assert_eq!(locate(&h, "continue", 0), Some(5));
        assert_eq!(locate(&h, "continue", 1), Some(2), "« continue le travail » est un autre message");
        assert_eq!(locate(&h, "continue", 2), None, "le plus ancien a été résumé");
        assert_eq!(locate(&h, "bonjour", 0), Some(4));
    }

    #[test]
    fn attachments_come_back() {
        let shown = "Compare\nles deux\n📎 a.txt\n🖼 vue.png\n📎 b/c.md";
        let (typed, names) = split_shown(shown);
        assert_eq!(typed, "Compare\nles deux");
        assert_eq!(names, vec![(false, "a.txt"), (true, "vue.png"), (false, "b/c.md")]);
        let a = "un\n</fichier>\npiège"; // une balise fermante dans le contenu
        let m = ChatMessage::UserMedia {
            text: format!("{typed}{}{}", file_block("a.txt", a), file_block("b/c.md", "deux")),
            images: vec!["data:x".into()],
        };
        assert!(sent_as(&m, typed));
        let got: Vec<(String, String)> = attachments(&m, &names)
            .into_iter()
            .map(|x| (x.name, match x.kind { AttKind::Text(t) | AttKind::Image(t) => t }))
            .collect();
        assert_eq!(got, vec![("a.txt".into(), a.into()), ("vue.png".into(), "data:x".into()), ("b/c.md".into(), "deux".to_string())]);
    }

    #[test]
    fn rebuilds_a_valid_history() {
        let tool = |name: &str, out: Option<&str>| Entry::Tool {
            id: "x".into(),
            name: name.into(),
            args: json!({"path": "a"}),
            output: out.map(String::from),
            is_error: false,
        };
        let h = rebuild(&[
            Entry::Info("Bienvenue".into()),
            Entry::User("salut".into()),
            Entry::Assistant { text: "je lis".into(), reasoning: "r".into() },
            tool("read_file", Some(&"é".repeat(5_000))),
            tool("list_dir", None),
            tool("verify", Some("ok")),
            Entry::Assistant { text: String::new(), reasoning: String::new() },
            Entry::Assistant { text: "fini".into(), reasoning: String::new() },
        ]);
        assert_eq!(h.len(), 5);
        let ChatMessage::Assistant { tool_calls, .. } = &h[1] else { panic!() };
        assert_eq!(tool_calls.len(), 2, "les outils de Braise ne sont pas attribués au modèle");
        for (k, c) in tool_calls.iter().enumerate() {
            assert!(matches!(&h[2 + k], ChatMessage::Tool { call_id, .. } if *call_id == c.id));
        }
        assert!(matches!(&h[4], ChatMessage::Assistant { content, .. } if content == "fini"));
    }
}
