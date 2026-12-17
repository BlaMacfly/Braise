"""Régénère catalog/models.json : tailles et noms de fichiers lus sur Hugging Face.

    python catalog/generate.py

Pour conseiller un modèle : l'ajouter dans MODELS, relancer, vérifier, pousser sur main.
Braise lit la liste de la branche main à l'ouverture du catalogue : pas besoin de publier une version.

rank   : préférence (plus haut = conseillé d'abord), à la main, d'après les fiches des modèles
active : milliards de paramètres actifs par token (vitesse) ; petit pour les modèles MoE
spill  : préfixe des fichiers gardés en mémoire vive ou sur SSD, hors carte graphique
"""

import json
import pathlib
import re
import urllib.request

MODELS = [
    dict(repo="unsloth/Inkling-2-Mini-GGUF", name="Inkling 2 Mini", rank=90, active=5.4, uses=["code", "chat", "vision"],
         fr="Très bon en code et pour utiliser des outils, rapide pour sa taille. Le modèle de référence de Braise.",
         en="Very good at code and tool use, fast for its size. Braise's reference model.",
         quants=["UD-IQ3_XXS", "UD-Q3_K_XL", "UD-IQ4_XS", "UD-Q4_K_M", "UD-Q4_K_XL", "UD-Q8_K_XL"]),
    dict(repo="unsloth/Qwen3.8-27B-GGUF", name="Qwen3.8 27B", rank=88, active=27, uses=["code", "chat", "vision"],
         fr="Excellent en code et sur les longues tâches, mais plus lent : tout le modèle travaille à chaque mot.",
         en="Excellent at code and long tasks, but slower: the whole model works on every word.",
         quants=["UD-IQ3_XXS", "UD-Q3_K_XL", "UD-IQ4_XS", "UD-Q4_K_M", "UD-Q5_K_M", "UD-Q6_K", "Q8_0"]),
    dict(repo="unsloth/Qwen4-35B-A3B-GGUF", name="Qwen4 35B", rank=86, active=3, uses=["code", "chat", "vision"], spill="-00002-of-00002",
         fr="Très récent, conçu pour les longues tâches. Gros téléchargement : une partie reste en mémoire vive ou sur le SSD.",
         en="Very recent, designed for long tasks. Large download: part of it stays in RAM or on the SSD.",
         quants=["UD-IQ3_XXS", "UD-Q3_K_XL", "UD-IQ4_XS", "UD-Q4_K_M", "UD-Q5_K_M", "UD-Q6_K"]),
    dict(repo="ornith-ai/Ornith-1.5-9B-GGUF", name="Ornith 1.5 9B", rank=74, active=9, uses=["code", "chat", "vision"],
         fr="Petit modèle spécialisé dans le code et les outils. Bon choix pour une carte de 8 à 12 Go.",
         en="Small model specialised in code and tools. A good choice for an 8 to 12 GB card.",
         quants=["Q4_K_M", "Q5_K_M", "Q6_K", "Q8_0"]),
    dict(repo="unsloth/gemma-4-26B-A4B-it-GGUF", name="Gemma 4 26B", rank=70, active=4, uses=["chat", "vision"],
         fr="Rapide et agréable pour discuter, écrire et lire des images. Moins bon en code.",
         en="Fast and pleasant for chatting, writing and reading images. Weaker at code.",
         quants=["UD-IQ3_XXS", "UD-Q3_K_XL", "UD-IQ4_XS", "UD-Q4_K_M", "UD-Q5_K_M", "UD-Q6_K", "Q8_0"]),
    dict(repo="unsloth/Qwen3.5-9B-GGUF", name="Qwen3.5 9B", rank=62, active=9, uses=["chat", "vision"],
         fr="Polyvalent et léger, pour discuter et lire des images.",
         en="Versatile and light, for chatting and reading images.",
         quants=["Q4_K_M", "Q5_K_M", "Q6_K", "Q8_0"]),
    dict(repo="unsloth/gemma-4-E4B-it-GGUF", name="Gemma 4 E4B", rank=50, active=4, uses=["chat", "vision"],
         fr="Pour les petites cartes et les portables. Limité en code.",
         en="For small cards and laptops. Limited at code.",
         quants=["Q4_K_M", "Q5_K_M", "Q6_K", "Q8_0"]),
    dict(repo="unsloth/Qwen3.5-4B-GGUF", name="Qwen3.5 4B", rank=46, active=4.2, uses=["chat", "vision"],
         fr="Très léger, utilisable sans carte graphique. Réponses simples.",
         en="Very light, usable without a graphics card. Simple answers.",
         quants=["Q4_K_M", "Q5_K_M", "Q6_K", "Q8_0"]),
    dict(repo="unsloth/gemma-4-E2B-it-GGUF", name="Gemma 4 E2B", rank=36, active=2, uses=["chat", "vision"],
         fr="Pour les ordinateurs modestes : discussion simple et résumés.",
         en="For modest computers: simple chat and summaries.",
         quants=["Q4_K_M", "Q5_K_M", "Q6_K", "Q8_0"]),
    dict(repo="unsloth/Qwen3.5-2B-GGUF", name="Qwen3.5 2B", rank=28, active=1.9, uses=["chat"],
         fr="Le plus petit, pour essayer Braise sur presque n'importe quel PC.",
         en="The smallest, to try Braise on almost any PC.",
         quants=["Q4_K_M", "Q6_K", "Q8_0"]),
]


def get(url):
    req = urllib.request.Request(url, headers={"User-Agent": "braise-local-assistant"})
    with urllib.request.urlopen(req, timeout=60) as r:
        return json.load(r)


out = []
for m in MODELS:
    repo = m["repo"]
    info = get(f"https://huggingface.co/api/models/{repo}?expand[]=gguf&expand[]=tags&expand[]=gated")
    tree = [f for f in get(f"https://huggingface.co/api/models/{repo}/tree/main?recursive=true") if f["path"].endswith(".gguf")]
    assert not info.get("gated"), f"{repo} : accès restreint"
    assert "tools" in info["gguf"].get("chat_template", "") or "code" not in m["uses"], f"{repo} : pas d'outils"
    variants = []
    for q in m["quants"]:
        pat = re.compile(rf"(^|/)[^/]*[A-Za-z0-9]-{re.escape(q)}(-\d{{5}}-of-(\d{{5}}))?\.gguf$")
        files = sorted((f["path"], f["size"]) for f in tree if pat.search(f["path"]) and not f["path"].lower().startswith("mtp"))
        if not q.startswith("UD-"):
            files = [f for f in files if f"UD-{q}" not in f[0]]
        assert files, f"{repo} : {q} introuvable"
        parts = re.search(r"-of-(\d{5})\.gguf$", files[0][0])
        assert len(files) == (int(parts.group(1)) if parts else 1), f"{repo} {q} : {files}"
        spill = sum(s for p, s in files if m.get("spill") and m["spill"] in p)
        variants.append(dict(quant=q, files=[list(f) for f in files], spill=spill))
    mm = sorted((f for f in tree if "mmproj" in f["path"].lower() and "F32" not in f["path"]), key=lambda f: "BF16" in f["path"])
    lic = next((t[8:] for t in info["tags"] if t.startswith("license:")), "")
    out.append(dict(repo=repo, name=m["name"], fr=m["fr"], en=m["en"], uses=m["uses"], rank=m["rank"], active=m["active"],
                    params=round(info["gguf"]["total"] / 1e9, 1), arch=info["gguf"]["architecture"], license=lic,
                    mmproj=[mm[0]["path"], mm[0]["size"]] if mm and "vision" in m["uses"] else None, variants=variants))
    print(repo, lic, [(v["quant"], round(sum(f[1] for f in v["files"]) / 1e9, 2)) for v in variants])

path = pathlib.Path(__file__).with_name("models.json")
path.write_text(json.dumps(dict(version=1, models=out), ensure_ascii=False, indent=1) + "\n", encoding="utf-8", newline="\n")
print("écrit :", path, path.stat().st_size, "octets")
