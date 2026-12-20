//! Lecture des documents de bureau : PDF, Word, Excel, PowerPoint, OpenDocument → texte pour le modèle.
//! Tout se fait sur le PC, sans logiciel externe. On ne lit que le texte, jamais les macros.

use crate::i18n::tr;
use calamine::{Data, Reader};
use roxmltree::{Document, Node};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

/// Taille maximale d'un document.
const MAX_FILE: u64 = 100_000_000;
/// Taille maximale d'un fichier XML décompressé (protège des archives piégées).
const MAX_XML: u64 = 80_000_000;
/// Texte maximal gardé en mémoire (bien plus que ce qu'un modèle peut lire).
const MAX_TEXT: usize = 4_000_000;

const PDF: &[&str] = &["pdf"];
const SHEETS: &[&str] = &["xlsx", "xlsm", "xlsb", "xls", "ods"];
const OTHERS: &[&str] = &["docx", "docm", "pptx", "pptm", "odt", "odp"];

fn ext(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Document que Braise sait convertir en texte ?
pub fn is_doc(path: &Path) -> bool {
    let e = ext(path);
    [PDF, SHEETS, OTHERS].iter().any(|l| l.contains(&e.as_str()))
}

/// Texte d'un document. Lent sur un gros PDF : à appeler hors de l'interface.
pub fn extract(path: &Path) -> Result<String, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_FILE {
        return Err(tr("document trop gros (100 Mo max)").into());
    }
    // Fil séparé : un fichier abîmé peut faire planter une bibliothèque ou la faire tourner sans fin
    let (tx, rx) = std::sync::mpsc::channel();
    let p = path.to_path_buf();
    std::thread::Builder::new()
        .name("document".into())
        .stack_size(16 << 20)
        .spawn(move || {
            let r = std::panic::catch_unwind(|| read(&p)).unwrap_or_else(|_| Err(tr("document illisible ou abîmé").into()));
            let _ = tx.send(r);
        })
        .map_err(|e| e.to_string())?;
    let text = rx
        .recv_timeout(Duration::from_secs(90))
        .map_err(|_| tr("document trop long à lire (plus de 90 s)").to_string())??;
    let text = tidy(&text);
    if text.trim().is_empty() {
        return Err(if ext(path) == "pdf" {
            tr("aucun texte dans ce PDF : c'est sans doute un scan. Colle plutôt des captures de ses pages (vision).")
        } else {
            tr("aucun texte dans ce document (seulement des images ?)")
        }
        .into());
    }
    Ok(text)
}

fn read(path: &Path) -> Result<String, String> {
    let e = ext(path);
    match e.as_str() {
        "pdf" => pdf(path),
        "docx" | "docm" => docx(path),
        "pptx" | "pptm" => pptx(path),
        "odt" | "odp" => {
            let xml = part(&mut open(path)?, "content.xml")?;
            let doc = parse(&xml)?;
            let mut out = String::new();
            blocks(doc.root_element(), &mut out);
            Ok(out)
        }
        _ => sheets(path),
    }
}

fn pdf(path: &Path) -> Result<String, String> {
    let locked = |e: &str| {
        let l = e.to_lowercase();
        l.contains("encrypt") || l.contains("password") || l.contains("decrypt")
    };
    // pdf-extract garde la mise en page ; il s'arrête sur certaines polices : lopdf prend alors le relais
    let first = std::panic::catch_unwind(|| pdf_extract::extract_text_by_pages(path));
    let pages = match first {
        Ok(Ok(pages)) => pages,
        Ok(Err(e)) if locked(&e.to_string()) => return Err(tr("PDF protégé par un mot de passe").into()),
        _ => pdf_simple(path).map_err(|e| {
            if locked(&e) { tr("PDF protégé par un mot de passe").to_string() } else { tr("PDF illisible : {e}").replace("{e}", &e) }
        })?,
    };
    if pages.iter().all(|p| p.trim().is_empty()) {
        return Ok(String::new());
    }
    let mut out = String::new();
    for (i, p) in pages.iter().enumerate() {
        out.push_str(&format!("--- page {} ---\n{}\n", i + 1, p.trim()));
        if out.len() > MAX_TEXT {
            break;
        }
    }
    Ok(out)
}

/// Lecture plus simple, page par page : une page illisible n'empêche pas de lire les autres.
fn pdf_simple(path: &Path) -> Result<Vec<String>, String> {
    let doc = lopdf::Document::load(path).map_err(|e| e.to_string())?;
    if doc.is_encrypted() {
        return Err("encrypted".into());
    }
    let pages = doc.get_pages().into_keys().collect::<Vec<_>>();
    Ok(pages
        .iter()
        .map(|n| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| doc.extract_text(&[*n]))).ok().and_then(Result::ok).unwrap_or_default())
        .collect())
}

// ------------------------------------------------------------------ archives XML (Word, PowerPoint, OpenDocument)

type Zip = zip::ZipArchive<File>;

fn open(path: &Path) -> Result<Zip, String> {
    let f = File::open(path).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(f).map_err(|_| tr("document illisible ou abîmé").to_string())
}

fn part(z: &mut Zip, name: &str) -> Result<String, String> {
    let f = z.by_name(name).map_err(|_| tr("document illisible ou abîmé").to_string())?;
    let mut s = String::new();
    f.take(MAX_XML).read_to_string(&mut s).map_err(|e| e.to_string())?;
    Ok(s)
}

fn parse(xml: &str) -> Result<Document<'_>, String> {
    Document::parse(xml).map_err(|_| tr("document illisible ou abîmé").to_string())
}

fn docx(path: &Path) -> Result<String, String> {
    let mut z = open(path)?;
    let mut out = String::new();
    blocks(parse(&part(&mut z, "word/document.xml")?)?.root_element(), &mut out);
    if let Ok(xml) = part(&mut z, "word/footnotes.xml") {
        let mut notes = String::new();
        blocks(parse(&xml)?.root_element(), &mut notes);
        if !notes.trim().is_empty() {
            out.push_str(&format!("\n--- notes ---\n{}", notes.trim_start()));
        }
    }
    Ok(out)
}

fn pptx(path: &Path) -> Result<String, String> {
    let mut z = open(path)?;
    let mut slides: Vec<(u32, String)> = z
        .file_names()
        .filter_map(|n| {
            let n = n.ok()?;
            let k = n.strip_prefix("ppt/slides/slide")?.strip_suffix(".xml")?.parse().ok()?;
            Some((k, n.to_string()))
        })
        .collect();
    slides.sort();
    let mut out = String::new();
    for (k, name) in slides {
        out.push_str(&format!("--- diapositive {k} ---\n"));
        blocks(parse(&part(&mut z, &name)?)?.root_element(), &mut out);
    }
    Ok(out)
}

/// Balises à ignorer : texte supprimé (suivi des modifications), codes de champ, doublons de compatibilité.
fn skipped(n: &Node) -> bool {
    matches!(
        n.tag_name().name(),
        "del" | "moveFrom" | "instrText" | "delText" | "Fallback" | "tracked-changes" | "annotation" | "pPr" | "rPr"
    )
}

/// Paragraphes, titres et tableaux, dans l'ordre. Les trois formats partagent la même forme :
/// un paragraphe (`p` ou `h`), et des tableaux faits de lignes (`tr` / `table-row`) et de cellules.
fn blocks(n: Node, out: &mut String) {
    for c in n.children().filter(|c| c.is_element() && !skipped(c)) {
        if out.len() > MAX_TEXT {
            return;
        }
        match c.tag_name().name() {
            "p" | "h" => {
                let mut line = String::new();
                inline(c, &mut line);
                let line = line.trim_end();
                if !line.trim().is_empty() {
                    if let Some(level) = heading(&c) {
                        out.push_str(&format!("\n{} ", "#".repeat(level)));
                    } else if is_item(&c) {
                        out.push_str("- ");
                    }
                    out.push_str(line);
                }
                out.push('\n');
            }
            "tr" | "table-row" => {
                let cells: Vec<String> = c
                    .children()
                    .filter(|x| matches!(x.tag_name().name(), "tc" | "table-cell"))
                    .map(|x| {
                        let mut s = String::new();
                        blocks(x, &mut s);
                        s.split_whitespace().collect::<Vec<_>>().join(" ")
                    })
                    .collect();
                if cells.iter().any(|x| !x.is_empty()) {
                    out.push_str(&format!("| {} |\n", cells.join(" | ")));
                }
            }
            _ => blocks(c, out),
        }
    }
}

/// Texte d'un paragraphe.
fn inline(n: Node, out: &mut String) {
    // OpenDocument met le texte directement dans le paragraphe ; Word et PowerPoint dans une balise <t>
    let odf = n.tag_name().namespace().is_some_and(|s| s.starts_with("urn:oasis"));
    for c in n.children() {
        if c.is_text() {
            if odf || n.tag_name().name() == "t" {
                out.push_str(c.text().unwrap_or(""));
            }
        } else if c.is_element() && !skipped(&c) {
            match c.tag_name().name() {
                "tab" => out.push('\t'),
                "br" | "cr" | "line-break" => out.push('\n'),
                "s" if odf => out.push(' '),
                "noBreakHyphen" => out.push('-'),
                // zone de texte placée dans un paragraphe
                "txbxContent" | "text-box" => {
                    out.push('\n');
                    blocks(c, out);
                }
                _ => inline(c, out),
            }
        }
    }
}

fn child<'a, 'b>(n: &Node<'a, 'b>, name: &str) -> Option<Node<'a, 'b>> {
    n.children().find(|c| c.tag_name().name() == name)
}

fn attr<'a>(n: &Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attributes().find(|a| a.name() == name).map(|a| a.value())
}

fn heading(p: &Node) -> Option<usize> {
    if p.tag_name().name() == "h" {
        return Some(attr(p, "outline-level").and_then(|v| v.parse().ok()).unwrap_or(1).clamp(1, 6));
    }
    let style = attr(&child(&child(p, "pPr")?, "pStyle")?, "val")?.to_lowercase();
    if style == "title" || style == "titre" {
        return Some(1);
    }
    let n = style.strip_prefix("heading").or_else(|| style.strip_prefix("titre"))?;
    n.trim().parse::<usize>().ok().map(|n| n.clamp(1, 6))
}

fn is_item(p: &Node) -> bool {
    child(p, "pPr").is_some_and(|x| child(&x, "numPr").is_some())
        || p.parent().is_some_and(|x| x.tag_name().name() == "list-item")
}

// ------------------------------------------------------------------ tableurs

fn sheets(path: &Path) -> Result<String, String> {
    let bad = |e: calamine::Error| {
        let e = e.to_string();
        if e.to_lowercase().contains("password") { tr("classeur protégé par un mot de passe").to_string() } else { e }
    };
    let mut wb = calamine::open_workbook_auto(path).map_err(bad)?;
    let mut out = String::new();
    for name in wb.sheet_names() {
        let Ok(range) = wb.worksheet_range(&name) else { continue };
        let Some((r0, c0)) = range.start() else { continue };
        out.push_str(&format!("--- feuille « {name} », première cellule {}{} ---\n", column(c0), r0 + 1));
        for (i, row) in range.rows().enumerate() {
            let cells: Vec<String> = row.iter().map(cell).collect();
            let used = cells.iter().rposition(|c| !c.is_empty()).map_or(0, |k| k + 1);
            if used > 0 {
                out.push_str(&format!("{}\t{}\n", r0 as usize + i + 1, cells[..used].join("\t")));
            }
            if out.len() > MAX_TEXT {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

/// Nom d'une colonne : 0 → A, 26 → AA.
fn column(mut c: u32) -> String {
    let mut s = String::new();
    loop {
        s.insert(0, (b'A' + (c % 26) as u8) as char);
        if c < 26 {
            return s;
        }
        c = c / 26 - 1;
    }
}

fn cell(d: &Data) -> String {
    match d {
        Data::Empty => String::new(),
        Data::DateTime(t) if t.is_datetime() => {
            let (y, mo, d, h, mi, s, _) = t.to_ymd_hms_milli();
            if (h, mi, s) == (0, 0, 0) {
                format!("{y:04}-{mo:02}-{d:02}")
            } else {
                format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
            }
        }
        // 0,1 + 0,2 s'écrit 0.3, pas 0.30000000000000004
        Data::Float(f) => format!("{}", format!("{f:.10}").parse::<f64>().unwrap_or(*f)),
        other => other.to_string().replace(['\n', '\r', '\t'], " ").trim().to_string(),
    }
}

/// Espaces de fin et suites de lignes vides retirés : ils coûtent des tokens pour rien.
fn tidy(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut empty = 0;
    for l in t.lines() {
        let l = l.trim_end();
        empty = if l.is_empty() { empty + 1 } else { 0 };
        if empty <= 1 {
            out.push_str(&l.replace('\0', ""));
            out.push('\n');
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;

    fn zip_file(name: &str, parts: &[(&str, &str)]) -> PathBuf {
        let p = std::env::temp_dir().join(format!("braise_{}_{name}", std::process::id()));
        let mut z = zip::ZipWriter::new(File::create(&p).unwrap());
        for (n, body) in parts {
            z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(body.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        p
    }

    /// Petit PDF d'une page, écrit à la main.
    pub fn tiny_pdf(text: &str) -> Vec<u8> {
        let stream = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
        let objs = [
            "<</Type/Catalog/Pages 2 0 R>>".to_string(),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>".into(),
            format!("<</Length {}>>stream\n{stream}\nendstream", stream.len()),
            "<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>".into(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut at = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            at.push(out.len());
            out.extend(format!("{} 0 obj{o}endobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
        for a in at {
            out.extend(format!("{a:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer<</Size {}/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF", objs.len() + 1).bytes());
        out
    }

    #[test]
    fn reads_pdf_and_reports_scans() {
        let dir = std::env::temp_dir();
        let p = dir.join(format!("braise_{}_a.PDF", std::process::id()));
        std::fs::write(&p, tiny_pdf("Facture numero 42")).unwrap();
        assert!(is_doc(&p), "extension en majuscules");
        let t = extract(&p).unwrap();
        assert!(t.contains("page 1") && t.contains("Facture numero 42"), "{t}");
        std::fs::write(&p, tiny_pdf("")).unwrap();
        assert!(extract(&p).unwrap_err().contains("scan"));
        std::fs::write(&p, b"%PDF-1.4 n'importe quoi").unwrap();
        assert!(extract(&p).is_err(), "fichier abîmé : erreur, pas de plantage");
        std::fs::remove_file(p).ok();
    }

    #[test]
    fn reads_word() {
        let w = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"";
        let p = zip_file("a.docx", &[(
            "word/document.xml",
            &format!(
                "<w:document {w}><w:body>\
                 <w:p><w:pPr><w:pStyle w:val=\"Titre1\"/></w:pPr><w:r><w:t>Contrat</w:t></w:r></w:p>\
                 <w:p><w:r><w:t xml:space=\"preserve\">Prix : </w:t></w:r><w:del><w:r><w:delText>90</w:delText></w:r></w:del><w:r><w:t>100 &amp; plus</w:t></w:r></w:p>\
                 <w:tbl><w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr></w:tbl>\
                 </w:body></w:document>"
            ),
        )]);
        let t = extract(&p).unwrap();
        assert!(t.contains("# Contrat") && t.contains("Prix : 100 & plus") && t.contains("| A | B |"), "{t}");
        assert!(!t.contains("90"), "texte supprimé ignoré");
        std::fs::remove_file(p).ok();
    }

    #[test]
    fn reads_slides_in_order_and_opendocument() {
        let slide = |t: &str| format!("<p:sld xmlns:p=\"p\" xmlns:a=\"a\"><a:p><a:r><a:t>{t}</a:t></a:r></a:p></p:sld>");
        let p = zip_file("a.pptx", &[("ppt/slides/slide10.xml", &slide("dix")), ("ppt/slides/slide2.xml", &slide("deux"))]);
        let t = extract(&p).unwrap();
        assert!(t.find("deux").unwrap() < t.find("dix").unwrap(), "{t}");
        std::fs::remove_file(p).ok();
        let p = zip_file("a.odt", &[(
            "content.xml",
            "<o:doc xmlns:o=\"urn:oasis:o\" xmlns:t=\"urn:oasis:t\"><t:h t:outline-level=\"2\">Titre</t:h><t:p>Un<t:s/>deux</t:p></o:doc>",
        )]);
        assert_eq!(extract(&p).unwrap(), "## Titre\nUn deux");
        std::fs::remove_file(p).ok();
    }

    #[test]
    fn reads_a_workbook() {
        let p = zip_file("a.xlsx", &[
            ("[Content_Types].xml", "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>"),
            ("_rels/.rels", "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"),
            ("xl/workbook.xml", "<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets><sheet name=\"Ventes\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>"),
            ("xl/_rels/workbook.xml.rels", "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/></Relationships>"),
            ("xl/worksheets/sheet1.xml", "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData><row r=\"2\"><c r=\"B2\" t=\"inlineStr\"><is><t>Total</t></is></c><c r=\"C2\"><v>0.30000000000000004</v></c></row></sheetData></worksheet>"),
        ]);
        let t = extract(&p).unwrap();
        assert!(t.contains("« Ventes », première cellule B2") && t.contains("2\tTotal\t0.3"), "{t}");
        assert_eq!((column(0), column(27)), ("A".into(), "AB".into()));
        std::fs::remove_file(p).ok();
    }
}

#[cfg(test)]
mod real {
    /// Essai sur de vrais fichiers sans afficher leur contenu :
    /// BRAISE_DOCS="dossier1;dossier2" cargo test -- --ignored real_documents --nocapture
    #[test]
    #[ignore]
    fn real_documents() {
        let dirs = std::env::var("BRAISE_DOCS").unwrap();
        for d in dirs.split(';') {
            for e in ignore::WalkBuilder::new(d).max_depth(Some(2)).hidden(false).git_ignore(false).build().flatten() {
                let p = e.path();
                if !e.file_type().is_some_and(|t| t.is_file()) || !super::is_doc(p) {
                    continue;
                }
                let t0 = std::time::Instant::now();
                let r = super::extract(p);
                let ext = p.extension().unwrap_or_default().to_string_lossy().to_lowercase();
                match r {
                    Ok(t) => println!("ok   {ext:5} {:>8} car. {:>6} ms", t.chars().count(), t0.elapsed().as_millis()),
                    Err(e) => println!("ERR  {ext:5} {e}"),
                }
            }
        }
    }
}
