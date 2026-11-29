//! Accès web pour le modèle : recherche (DuckDuckGo, sans clé API) et lecture de pages.
//! Le modèle reste local ; seules les requêtes de recherche / pages demandées sortent sur internet.

use scraper::{Html, Selector};
use std::io::Read;
use std::net::IpAddr;
use std::time::Duration;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";
const MAX_PAGE_BYTES: u64 = 4_000_000;
const MAX_PAGE_CHARS: usize = 15_000;

fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .user_agent(UA)
        .timeout(Duration::from_secs(25))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .expect("client HTTP")
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

struct Hit {
    title: String,
    url: String,
    snippet: String,
}

/// Recherche sur DuckDuckGo et renvoie une liste numérotée (titre, URL, extrait).
pub fn search(query: &str, max: usize) -> Result<String, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("Requête vide".into());
    }
    let c = client();
    let html = c
        .post("https://html.duckduckgo.com/html/")
        .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(reqwest::header::ACCEPT_LANGUAGE, "fr-FR,fr;q=0.9,en;q=0.8")
        .body(format!("q={}&kl=fr-fr", enc(query)))
        .send()
        .and_then(|r| r.text())
        .map_err(|e| format!("Recherche impossible (pas de connexion internet ?) : {e}"))?;
    let mut hits = parse_html_results(&html);
    let mut blocked = looks_blocked(&html);

    if hits.is_empty() {
        // Repli sur la version « lite »
        if let Ok(lite) = c
            .get(format!("https://lite.duckduckgo.com/lite/?q={}&kl=fr-fr", enc(query)))
            .send()
            .and_then(|r| r.text())
        {
            hits = parse_lite_results(&lite);
            blocked = blocked && looks_blocked(&lite);
        }
    }
    if hits.is_empty() {
        if blocked {
            return Err("DuckDuckGo a temporairement bloqué la recherche (protection anti-robot). Réessaie dans une minute.".into());
        }
        return Ok(format!("Aucun résultat pour « {query} »."));
    }

    let mut out = format!("Résultats de recherche pour « {query} » :\n\n");
    for (i, h) in hits.iter().take(max).enumerate() {
        out.push_str(&format!("{}. {}\n   {}\n", i + 1, h.title, h.url));
        if !h.snippet.is_empty() {
            out.push_str(&format!("   {}\n", h.snippet));
        }
        out.push('\n');
    }
    out.push_str("Utilise fetch_url pour lire une page en entier.");
    Ok(out)
}

fn looks_blocked(html: &str) -> bool {
    let l = html.to_lowercase();
    l.contains("anomaly") || l.contains("captcha") || l.contains("unusual traffic")
}

fn text_of(el: scraper::ElementRef) -> String {
    el.text().collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Les liens DuckDuckGo passent par une redirection //duckduckgo.com/l/?uddg=<url>.
fn real_url(href: &str) -> String {
    let full = if href.starts_with("//") { format!("https:{href}") } else { href.to_string() };
    if let Ok(u) = url::Url::parse(&full) {
        if u.host_str().is_some_and(|h| h.ends_with("duckduckgo.com")) {
            if let Some((_, v)) = u.query_pairs().find(|(k, _)| k == "uddg") {
                return v.into_owned();
            }
        }
    }
    full
}

fn parse_html_results(html: &str) -> Vec<Hit> {
    let doc = Html::parse_document(html);
    let result = Selector::parse("div.result").unwrap();
    let link = Selector::parse("a.result__a").unwrap();
    let snippet = Selector::parse(".result__snippet").unwrap();
    let mut out = Vec::new();
    for r in doc.select(&result) {
        let classes = r.value().attr("class").unwrap_or("");
        if classes.contains("result--ad") {
            continue;
        }
        let Some(a) = r.select(&link).next() else { continue };
        let Some(href) = a.value().attr("href") else { continue };
        let url = real_url(href);
        if url.contains("duckduckgo.com/y.js") {
            continue; // publicité
        }
        out.push(Hit {
            title: text_of(a),
            url,
            snippet: r.select(&snippet).next().map(text_of).unwrap_or_default(),
        });
    }
    out
}

fn parse_lite_results(html: &str) -> Vec<Hit> {
    let doc = Html::parse_document(html);
    let link = Selector::parse("a.result-link").unwrap();
    let snippet = Selector::parse("td.result-snippet").unwrap();
    let snippets: Vec<String> = doc.select(&snippet).map(text_of).collect();
    doc.select(&link)
        .enumerate()
        .filter_map(|(i, a)| {
            let url = real_url(a.value().attr("href")?);
            (!url.contains("duckduckgo.com/y.js")).then(|| Hit {
                title: text_of(a),
                url,
                snippet: snippets.get(i).cloned().unwrap_or_default(),
            })
        })
        .collect()
}

/// Refuse les adresses locales / du réseau privé (le modèle ne doit pas sonder ton réseau).
fn check_public(u: &url::Url) -> Result<(), String> {
    if !matches!(u.scheme(), "http" | "https") {
        return Err("Seules les adresses http(s) sont autorisées".into());
    }
    let host = u.host_str().ok_or("Adresse sans hôte")?;
    let h = host.trim_matches(['[', ']']).to_lowercase();
    if h == "localhost" || h.ends_with(".localhost") || h.ends_with(".local") || h.ends_with(".lan") {
        return Err("Les adresses locales ne sont pas autorisées".into());
    }
    if let Ok(ip) = h.parse::<IpAddr>() {
        let private = match ip {
            IpAddr::V4(v) => {
                v.is_private() || v.is_loopback() || v.is_link_local() || v.is_unspecified() || v.is_broadcast()
            }
            IpAddr::V6(v) => v.is_loopback() || v.is_unspecified() || (v.segments()[0] & 0xfe00) == 0xfc00,
        };
        if private {
            return Err("Les adresses du réseau local ne sont pas autorisées".into());
        }
    }
    Ok(())
}

/// Télécharge une page et la convertit en texte lisible.
pub fn fetch(raw_url: &str) -> Result<String, String> {
    let u = url::Url::parse(raw_url.trim()).map_err(|e| format!("Adresse invalide : {e}"))?;
    check_public(&u)?;
    let resp = client()
        .get(u.as_str())
        .header(reqwest::header::ACCEPT_LANGUAGE, "fr-FR,fr;q=0.9,en;q=0.8")
        .send()
        .map_err(|e| format!("Page inaccessible : {e}"))?;
    // Après redirection, vérifier encore la destination finale
    check_public(resp.url())?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("La page a répondu {status}"));
    }
    let final_url = resp.url().to_string();
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    let mut bytes = Vec::new();
    resp.take(MAX_PAGE_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Lecture interrompue : {e}"))?;

    let text = if ctype.contains("html") || ctype.is_empty() && bytes.starts_with(b"<") {
        html_to_text(&bytes)
    } else if ctype.starts_with("text/") || ctype.contains("json") || ctype.contains("xml") || ctype.contains("javascript") {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        return Err(format!("Type de contenu non lisible : {ctype}"));
    };

    let mut out = format!("Contenu de {final_url} :\n\n");
    let total = text.chars().count();
    if total > MAX_PAGE_CHARS {
        out.extend(text.chars().take(MAX_PAGE_CHARS));
        out.push_str(&format!("\n\n… (page tronquée : {total} caractères au total)"));
    } else {
        out.push_str(&text);
    }
    Ok(out)
}

fn html_to_text(bytes: &[u8]) -> String {
    // Retire les parties sans contenu utile avant conversion
    let html = String::from_utf8_lossy(bytes);
    let re = regex::Regex::new(r"(?is)<(script|style|noscript|svg|nav|footer|header|form|iframe)\b.*?</\s*(script|style|noscript|svg|nav|footer|header|form|iframe)\s*>").unwrap();
    let cleaned = re.replace_all(&html, " ");
    let text = html2text::config::plain()
        .link_footnotes(false)
        .string_from_read(cleaned.as_bytes(), 110)
        .unwrap_or_else(|_| cleaned.to_string());
    // Compacter les lignes vides
    let mut out = String::new();
    let mut blank = 0;
    for line in text.lines() {
        let l = line.trim_end();
        if l.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(l);
        out.push('\n');
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_duckduckgo_links() {
        assert_eq!(
            real_url("//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.rust-lang.org%2Ffr&rut=abc"),
            "https://www.rust-lang.org/fr"
        );
    }

    #[test]
    fn blocks_private_addresses() {
        for bad in ["http://localhost:8080", "http://127.0.0.1/", "http://192.168.1.10", "file:///C:/x", "http://[::1]/"] {
            let u = url::Url::parse(bad).unwrap();
            assert!(check_public(&u).is_err(), "{bad}");
        }
        assert!(check_public(&url::Url::parse("https://doc.rust-lang.org").unwrap()).is_ok());
    }

    #[test]
    fn parses_result_page() {
        let html = r#"<div class="result results_links"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2F">Example <b>Domain</b></a>
            <a class="result__snippet">Un  extrait</a></div>
            <div class="result result--ad"><a class="result__a" href="https://ad.example">Pub</a></div>"#;
        let hits = parse_html_results(html);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Example Domain");
        assert_eq!(hits[0].url, "https://example.com/");
        assert_eq!(hits[0].snippet, "Un extrait");
    }

    #[test]
    fn html_to_text_strips_scripts() {
        let t = html_to_text(b"<html><script>var x=1;</script><body><h1>Titre</h1><p>Bonjour <b>monde</b></p></body></html>");
        assert!(t.contains("Titre") && t.contains("Bonjour") && t.contains("monde") && !t.contains("var x"), "{t}");
    }

    /// Test réseau réel (ignoré par défaut) : cargo test -- --ignored
    #[test]
    #[ignore]
    fn live_search() {
        let r = search("rust programming language", 5).unwrap();
        println!("{r}");
        assert!(r.contains("http"));
    }
}
