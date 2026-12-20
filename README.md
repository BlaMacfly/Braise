# Braise

**🇫🇷 Français** · [🇬🇧 English](README.en.md)

[![Release](https://img.shields.io/github/v/release/BlaMacfly/Braise)](https://github.com/BlaMacfly/Braise/releases/latest)
[![Licence : MIT](https://img.shields.io/badge/licence-MIT-orange.svg)](LICENSE)
![Plateforme](https://img.shields.io/badge/plateforme-Windows%20%7C%20Linux-blue)
![Rust](https://img.shields.io/badge/fait%20en-Rust-b7410e)

![icône](assets/braise.png)

Assistant IA **100 % local** pour Windows et Linux, écrit en Rust (egui). Il fait tourner le modèle lui-même sur ta carte graphique : pas de LM Studio, pas de cloud.

- **Onglet Chat** : discussion libre avec le modèle (sans accès à tes fichiers).
- **Onglet Codage** : agent de code qui lit, cherche et modifie ton projet et lance des commandes PowerShell, avec ton accord à chaque modification.
- **Mode vocal** (🎤) : tu parles, Braise répond à voix haute, comme le mode vocal de ChatGPT. Tout reste local.
- **Catalogue de modèles** : Braise détecte ta carte graphique, ta mémoire et ton disque, puis conseille les modèles adaptés à ton PC et la version à prendre. Un clic sur *Installer* télécharge tout (moteur compris) et règle le contexte. Tu peux aussi chercher parmi les modèles GGUF de Hugging Face, avec une pastille qui dit si chacun tient sur ta machine, et gérer les modèles déjà installés.
- **Garde-fous contre les boucles** : Braise repère un modèle qui refait les mêmes actions sans rien apprendre, ou dont la réflexion se répète sans fin. Il l'avertit, lui demande de changer d'approche, puis arrête proprement la tâche avec un bilan ; « continue » la reprend. Les répétitions utiles (relancer les tests après une correction, lire dix fichiers de suite) ne sont pas touchées. Limites d'étapes et d'appels d'outils réglables.
- **Diagnostic** (en bas à droite) : chaque étape de la dernière tâche avec sa durée, l'outil et ses arguments, le résultat, les répétitions, les tokens et la raison de l'arrêt. Les journaux restent sur ton PC, dans `%LOCALAPPDATA%\Braise\journaux`.
- **Conversations sauvegardées** : la liste à gauche (bouton 💬 pour l'afficher ou la masquer) garde toutes tes discussions, une liste par onglet. Clique pour en reprendre une. Clic droit pour la renommer ou la supprimer. Tout est enregistré automatiquement dans `%APPDATA%\Braise\conversations\`.
- **Mémoire du modèle** : la jauge « Mémoire » en bas à droite montre la place occupée dans le contexte, d'après les chiffres réels du serveur, ainsi que la vitesse en tokens/s. Vers 65 %, Braise raccourcit les anciennes sorties d'outils, puis résume automatiquement le début de la conversation, pour que les longues sessions ne plantent pas.
- **Images (vision)** : glisse une capture d'écran ou une photo dans la fenêtre, colle-la avec Ctrl+V (ou le bouton 🖼 Coller), et Braise l'analyse. Pour l'activer : Moteur & réglages → 2. Modèle → *Télécharger la vision* (610 Mo, fichier `mmproj`).
- **Fichiers joints** : glisse des fichiers texte, de code, des logs, des **PDF, documents Word, Excel, PowerPoint ou OpenDocument** dans la fenêtre, ou utilise 📎 Joindre. Leur texte est lu sur ton PC et envoyé avec ton message. Un fichier trop long pour la mémoire du modèle est coupé, avec le pourcentage joint affiché. Dans l'onglet Codage, le modèle sait aussi ouvrir lui-même ces documents. Un PDF scanné n'a pas de texte : colle plutôt des captures de ses pages.
- **Revenir à un message** (↶ sur chacun de tes messages, ↻ sous la dernière réponse) : modifie un message puis relance, ou relance-le tel quel. La suite de la conversation est effacée, ou gardée si tu choisis de continuer dans une copie. Dans l'onglet Codage, Braise peut aussi remettre les fichiers du projet comme ils étaient avant ce message.
- **Fichiers protégés** : `.env`, clés (`*.pem`, `*.key`, `.ssh`…) et autres fichiers de secrets ne sont ni lus, ni cherchés, ni indexés. En mode Autonome, les commandes qui les nomment sont refusées ; sinon, la carte d'autorisation te prévient. Les valeurs des `.env` du projet sont masquées dans la sortie des commandes. Réglages → *Fichiers protégés* pour ajouter des motifs, ou un fichier `.braiseignore` dans le projet.
- **`AGENTS.md` et skills** : Braise lit les consignes `AGENTS.md` (ou `CLAUDE.md`) du projet, comme Codex, Claude Code ou Cursor. Un **skill** est un savoir-faire réutilisable : un dossier avec un fichier `SKILL.md` (nom, description, puis les instructions). Braise lit ceux du projet (`.braise/skills`, `.agents/skills`, `.claude/skills`) et ceux de ton PC (`%APPDATA%\Braise\skills`, `~/.agents/skills`, `~/.claude/skills`). Le modèle ouvre un skill quand la tâche s'y prête ; tu peux aussi taper `/nom-du-skill`. Réglages → *Skills et AGENTS.md* pour les voir et les désactiver.
- **Annuler les modifications** : après une réponse qui a modifié des fichiers, un encadré « ✏ fichiers modifiés » propose *↶ Annuler ces modifications*. Les fichiers reviennent exactement à leur état d'avant, et les fichiers créés sont supprimés. Les effets des commandes lancées ne sont pas annulés.
- **Instructions personnalisées** : Réglages → *Instructions personnalisées*. Écris tes consignes (ton, langue, habitudes de code) : Braise les suit dans toutes les conversations, dans les deux onglets. Pour un seul projet, utilise `BRAISE.md`, qui prime en cas de conflit.
- **Mémoire personnelle** : dis « retiens que… » et Braise s'en souvient dans toutes les conversations. Les faits sont rangés dans `%APPDATA%\Braise\memoire.md`, modifiable depuis les réglages.
- **Recherche par le sens** (onglet Codage) : Braise retrouve le code pertinent même sans connaître les noms exacts (« où sont validées les sessions ? »). Il utilise un petit modèle d'embeddings local (Nomic, 139 Mo, ou Qwen3, 610 Mo) et un index du projet mis à jour automatiquement.
- **Mode Plan pour les grosses tâches** (bouton 🗺 Plan, onglet Codage) :
  1. Décris la tâche : Braise explore le projet **sans rien modifier** et propose un plan de 2 à 8 étapes, affiché au-dessus de la zone de saisie (enregistré aussi dans `.braise/plan.md`).
  2. Corrige-le en discutant si besoin, puis clique sur **▶ Exécuter le plan**.
  3. Chaque étape tourne dans une **session neuve, au contexte vide**, avec seulement le plan, `BRAISE.md` et les comptes rendus des étapes précédentes. La mémoire ne déborde plus, même sur une longue tâche.
  4. À la fin, la conversation principale reçoit seulement le bilan. Si une étape échoue, le plan s'arrête ; tu corriges, puis **▶ Reprendre** saute les étapes déjà faites.
- **Mode Autonome** (bouton 🔁 Autonome, onglet Codage) : Braise code **sans s'arrêter** jusqu'à ce que la tâche soit finie.
  1. **Cadrage** : au début, il pose **toutes** ses questions en une fois (objectifs, périmètre, choix techniques), chacune avec une réponse proposée. Tu réponds dans une carte, ou tu cliques sur *Laisse-le décider*.
  2. **Travail en continu** : ensuite, il ne demande plus rien. Aucune validation à donner, et une limite très haute (2 000 étapes, réglable). Il tient une liste de tâches et repart tant qu'elle n'est pas terminée. Avec 🗺 Plan, le plan s'exécute tout seul, et une étape ratée a droit à un second essai.
  3. **Robustesse** : si le serveur du modèle coupe, Braise attend puis réessaie, et relance le moteur au besoin. Quand la mémoire est pleine, il résume la conversation et repart. Le PC ne se met pas en veille pendant le travail.
  4. **Garde-fous** : les écritures hors du dossier du projet et les commandes dangereuses (suppressions massives, formatage, `git push --force`, scripts téléchargés et exécutés…) sont **refusées d'office**. À la fin, *Annuler ces modifications* remet tout en place si besoin.
- **File d'attente** : pendant que Braise travaille, tape la suite et appuie sur Entrée. Tes messages sont envoyés l'un après l'autre dès qu'il a fini.
- **Vérification automatique** : après chaque modification de code, Braise lance la compilation (`cargo check`, `tsc`, `go build`, `dotnet build`… détectée automatiquement, ou ta propre commande dans les réglages). En cas d'erreur, il renvoie l'erreur exacte au modèle pour qu'il corrige, jusqu'à 3 fois.
- **Liste de tâches** : sur un travail en plusieurs parties, le modèle tient une liste (⬜ / ⏳ / ✅) affichée au-dessus de la zone de saisie.
- **Formatage automatique** : le code modifié est formaté avant la vérification (`cargo fmt`, `prettier`, `ruff format`, `black`, `gofmt`, détecté automatiquement).
- **Carte du dépôt** : la liste des fichiers de code et de leurs déclarations (fonctions, types…) est ajoutée aux instructions de l'onglet Codage, pour environ 2 000 tokens. Le modèle voit l'architecture sans lire des dizaines de fichiers.
- **Relecture critique** : en fin de tâche, une session neuve ne reçoit que le diff et cherche les vrais bugs. S'il y en a, le modèle les corrige (une fois). En mode Plan, les points relevés figurent dans le bilan.
- **Mentions `@fichier`** : tape `@` dans la zone de saisie. Des suggestions apparaissent (Tab choisit la première), et le fichier est joint au message.
- **Génération accélérée (décodage spéculatif)** : Moteur & réglages → 3. Lancement → Accélération. Le mode *Brouillon* utilise le petit modèle `dspark` (0,5 Go, bouton de téléchargement) et rend souvent la génération 1,5 à 2,5× plus rapide. Le mode *Répétitions* ne demande aucun modèle en plus. Le mode *Automatique* (par défaut) choisit le brouillon s'il est installé, sinon les répétitions.
- **Température basse pour le code** (0,3 par défaut, réglable) : un code plus prévisible et moins d'inventions.
- **Économiser la mémoire du modèle** :
  - `/init` (onglet Codage) : Braise explore ton projet une fois et écrit `BRAISE.md` (structure, commandes, conventions). Ce résumé est relu à chaque conversation, ce qui évite de réexplorer le projet.
  - `/compact` : résume la conversation à la demande, par exemple quand tu changes de sujet.
  - Sorties d'outils raccourcies : lecture de fichiers par tranches de 400 lignes, et pour les commandes, seulement le début et la fin (là où sont les erreurs).
  - Cache compressé (réglages → 3. Lancement, activé par défaut) : environ 2× plus de contexte pour la même mémoire vidéo. Boutons 32k / 48k / 64k pour régler la taille du contexte.
- **Connecteurs MCP** : Braise utilise le standard de connecteurs de Claude Code et Claude Desktop (Model Context Protocol). Ajoute des serveurs MCP (GitHub, bases de données, navigateur, documentation…) dans `%APPDATA%\Braise\mcp.json` ou dans `.braise/mcp.json` pour un projet, au même format que Claude Code :
  ```json
  { "mcpServers": { "memoire": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-memory"] } } }
  ```
  Leurs outils sont donnés au modèle. Réglages → **Connecteurs** : état de chaque connecteur, ajout en un clic (mémoire, Context7, Playwright, fetch, git), et case « sans demander » pour les connecteurs de confiance. Sinon, chaque appel demande ta validation, et il est refusé d'office en mode Autonome.
- **Thèmes de couleur** (bouton 🎨 en haut à droite, ou Réglages → Thème) : Braise (sombre), Clair, Tokyo Night, Dracula, Nord, Gruvbox, Catppuccin Mocha et Solarized clair.
- **Interface en français ou en anglais** : la langue du système est détectée automatiquement, et tu peux la changer dans les réglages.
- **Panneau Projet** (bouton 🗂 Projet en haut, onglet Codage), quatre onglets :
  - **Modifications** : les fichiers modifiés depuis le dernier commit Git, avec le diff coloré de chacun. Le bouton ↶ annule les changements d'un fichier. Tu peux commiter tout, avec un message que Braise rédige pour toi (✨).
  - **Points de sauvegarde** : avant chaque tâche de codage, Braise prend une sauvegarde Git de tout le dossier (fichiers non suivis compris), sans toucher à tes branches ni à ton index. La chronologie permet de **restaurer** n'importe quel point ; l'état actuel est sauvegardé d'abord, donc on peut toujours revenir. Si le dossier n'est pas un dépôt Git, un bouton propose de l'initialiser.
  - **Fichiers** : l'arborescence du projet, un filtre, et un aperçu avec coloration syntaxique et numéros de ligne. *@ Mentionner* joint le fichier au prochain message.
  - **Terminal** : la sortie des commandes lancées par Braise, en direct, et une ligne pour lancer tes propres commandes dans le dossier du projet.
  - **Problèmes** : lance la vérification du projet (`cargo check`, `tsc`…) et liste les erreurs et avertissements. Clique sur un problème pour ouvrir le fichier à la bonne ligne, ou sur *🔧 Demander à Braise de corriger*.
- **Tester mon installation** (Moteur & réglages) : mesure la vitesse (tokens/s) et le délai avant le premier mot, vérifie que le modèle sait utiliser les outils (indispensable pour coder), contrôle le contexte réel du serveur et le nombre de couches chargées sur la carte graphique, puis donne des conseils.
- **Lire à voix haute** (🔊 sous chaque réponse) : Braise lit la réponse avec la voix du mode vocal, sans passer en mode vocal. Le code n'est pas lu.
- **Rechercher dans les conversations** (champ 🔍 en haut de la liste) : cherche dans les titres et les messages de toutes tes conversations, Chat et Codage. Clic droit sur une conversation pour l'**exporter** en Markdown ou en page web, à imprimer en PDF depuis le navigateur.
- **Notifications** : quand une tâche de plus de 30 secondes se termine et que la fenêtre de Braise est en arrière-plan, une notification Windows te prévient.
- **Commandes personnalisées** : un fichier `.braise/commandes/revue.md` dans ton projet (ou `%APPDATA%\Braise\commandes\` pour tous les projets) devient la commande `/revue`. Son contenu est envoyé au modèle ; `$ARGUMENTS` est remplacé par ce que tu tapes après la commande. `/help` liste tes commandes.
- **Recherche web** (🌐) : dans les deux onglets, le modèle peut chercher sur internet (DuckDuckGo, sans clé API) et lire des pages, puis il cite ses sources. Tu peux le couper avec la case « 🌐 Recherche web » sous la zone de saisie. Le modèle reste local, mais tes recherches et les pages consultées passent par internet. Par sécurité, il ne peut pas ouvrir d'adresses de ton réseau local (localhost, 192.168.x.x…).

## Démarrage

Télécharge `Braise-vX.Y.Z-windows-x64.zip` depuis la [dernière release](https://github.com/BlaMacfly/Braise/releases/latest), décompresse-le et lance `Braise.exe`. Windows SmartScreen peut afficher un avertissement, car l'exécutable n'est pas signé : clique sur *Informations complémentaires*, puis *Exécuter quand même*.

Au premier lancement, le **catalogue de modèles** s'ouvre : clique sur *Installer* sous le modèle conseillé, Braise s'occupe du reste (moteur llama.cpp, modèle, réglages).

Tu préfères tout choisir toi-même ? Ouvre **Moteur & réglages** :

1. **Moteur llama.cpp** → *Installer* (≈ 50 Mo, version Vulkan, compatible avec les cartes AMD, NVIDIA et Intel).
2. **Modèle** → *Catalogue de modèles*, ou *Télécharger un fichier précis* depuis Hugging Face. Le téléchargement reprend là où il s'est arrêté si tu l'interromps. Tu peux aussi choisir un `.gguf` déjà présent sur ton PC : Braise détecte les modèles de LM Studio.
3. Le moteur démarre tout seul. Le point vert en haut à droite indique que c'est prêt. Aux lancements suivants, il redémarre automatiquement.

**Installer Braise sur le PC** : Moteur & réglages → Installation et mises à jour → *Installer Braise sur ce PC*. Braise est copié dans `%LOCALAPPDATA%\Programs\Braise` et ajouté au menu Démarrer, avec un raccourci sur le Bureau en option.

**Mises à jour** : au démarrage, Braise vérifie s'il existe une nouvelle version sur GitHub. Si oui, une bannière propose *Mettre à jour et redémarrer*. Tout se fait automatiquement, et tes réglages, modèles et conversations sont conservés.

Tout est installé dans `%LOCALAPPDATA%\Braise\` (moteur, modèles, voix). Les réglages sont dans `%APPDATA%\Braise\settings.json`.

### Désinstallation

Ferme Braise, puis supprime :
- le programme : `%LOCALAPPDATA%\Programs\Braise` (ou le dossier où tu as décompressé le zip) ;
- les raccourcis *Braise* du menu Démarrer (`%APPDATA%\Microsoft\Windows\Start Menu\Programs\Braise.lnk`) et du Bureau ;
- le moteur, les modèles et les voix : `%LOCALAPPDATA%\Braise` (plusieurs Go) ;
- les réglages, les conversations et la mémoire personnelle : `%APPDATA%\Braise`. Garde ce dossier si tu comptes réinstaller Braise.

Sous Linux, supprime `~/Applications/Braise.AppImage`, `~/.local/share/applications/braise.desktop` et les dossiers `Braise` de `~/.local/share` et `~/.config`.

### Linux (AppImage)

Télécharge `Braise-vX.Y.Z-x86_64.AppImage` depuis la [dernière release](https://github.com/BlaMacfly/Braise/releases/latest), puis :

```bash
chmod +x Braise-*-x86_64.AppImage
./Braise-*-x86_64.AppImage
```

L'AppImage est compilée sur Ubuntu 22.04 : elle fonctionne sur la plupart des distributions récentes (glibc 2.35 ou plus). Il faut un pilote Vulkan pour l'accélération par la carte graphique (Mesa RADV pour AMD, pilote NVIDIA…). Le moteur intégré télécharge la version Linux Vulkan de llama.cpp, et le mode vocal les versions Linux de whisper.cpp et de Piper. Dans les réglages, *Installer Braise sur ce PC* copie l'AppImage dans `~/Applications` et ajoute un lanceur au menu des applications. Les mises à jour automatiques remplacent directement le fichier AppImage.

Tu préfères garder LM Studio ou Ollama ? Choisis **Serveur externe** dans les réglages.

## Mode vocal

1. Réglages → **Mode vocal** → *Installer le mode vocal* (≈ 300 Mo, une seule fois) : whisper.cpp (reconnaissance), Piper (synthèse) et une voix française.
2. Clique sur **🎤 Vocal** sous le bouton Envoyer.
3. Parle normalement. Braise répond quand tu fais une pause (~1 s de silence), puis se remet à écouter.
   - *Interrompre* coupe sa réponse.
   - *Terminer le mode vocal* (ou Échap) revient au clavier.
   - Le code n'est pas lu à voix haute : il s'affiche à l'écran.

Deux modes d'écoute :
- **Automatique** : Braise détecte quand tu parles.
- **Appuyer pour parler** : maintiens Espace (ou le cercle) pendant que tu parles, relâche pour envoyer. Appuyer coupe aussi la réponse en cours.

Avec un casque, coche « je peux couper Braise en parlant » : tu l'interromps simplement en parlant, comme dans ChatGPT.

Réglages : modèle de reconnaissance (Small conseillé, Large v3 Turbo plus précis), langue, voix (Siwis, Tom, UPMC, Gilles) et vitesse. Le micro et les haut-parleurs utilisés sont ceux par défaut de Windows. Prends un casque si le micro capte trop la voix de Braise.

## Utilisation de l'onglet Codage

- **Dossier** (barre du haut) : le projet sur lequel Braise travaille.
- **Entrée** envoie, **Maj+Entrée** passe à la ligne, **Échap** arrête.
- Écrire un fichier, le modifier ou lancer une commande demande ton **autorisation** (aperçu du diff ou de la commande). Entrée pour autoriser, Échap pour refuser.
- `/clear` nouvelle conversation, `/compact` résumer la conversation, `/init` créer `BRAISE.md`, `/help` aide (avec la liste de tes commandes et de tes skills). Taper `/` affiche les suggestions.
- Les fichiers **`AGENTS.md`** (ou `CLAUDE.md`) et **`BRAISE.md`** du projet sont ajoutés aux instructions du modèle. `BRAISE.md` prime en cas de conflit.

| Outil | Rôle | Autorisation |
|---|---|---|
| `read_file` | lire un fichier (aussi PDF, Word, Excel, PowerPoint) | non |
| `list_dir` | lister un dossier | non |
| `find_files` | trouver des fichiers (glob) | non |
| `search` | chercher par regex | non |
| `edit_file` | remplacer un passage exact | **oui** |
| `write_file` | créer ou réécrire un fichier | **oui** |
| `run_command` | commande PowerShell | **oui** |
| `web_search` | recherche DuckDuckGo (aussi dans l'onglet Chat) | non |
| `fetch_url` | lire une page web en texte (aussi dans l'onglet Chat) | non |
| `semantic_search` | chercher dans le projet par le sens | non |
| `remember` | retenir un fait dans la mémoire personnelle (les deux onglets) | non |
| `skill` | ouvrir un skill (savoir-faire) | non |

## Compiler depuis les sources

```powershell
git clone https://github.com/BlaMacfly/Braise.git
cd Braise
cargo build --release
```

Il faut Rust (stable) et la chaîne de compilation MSVC.

## Code

- `src/app.rs` : interface (onglets, fil de discussion, autorisations, mode vocal, réglages)
- `src/engine.rs` : moteur intégré (téléchargement de llama.cpp et des modèles, lancement de `llama-server`)
- `src/voice.rs` : micro, détection de parole, whisper.cpp, Piper, découpage en phrases
- `src/agent.rs` : boucle agent et prompts
- `src/guard.rs` : détection des boucles
- `src/trace.rs` : journal et fenêtre Diagnostic
- `src/hardware.rs` : détection du matériel, calcul de ce qui tient en mémoire
- `src/catalog.rs` + `catalog/` : catalogue de modèles et liste conseillée
- `src/llm.rs` : client OpenAI-compatible en streaming
- `src/tools.rs` : outils (fichiers, commandes, web)
- `src/web.rs` : recherche DuckDuckGo et lecture de pages (HTML → texte)
- `src/store.rs` : sauvegarde des conversations
- `src/rag.rs` : recherche sémantique (embeddings locaux, index du projet)
- `src/mcp.rs` : connecteurs MCP (client stdio)
- `src/theme.rs` : thèmes de couleur
- `src/i18n.rs` : langue de l'interface (français / anglais)
- `src/workspace.rs` : panneau Projet (modifications, fichiers, terminal, problèmes)
- `src/git.rs` : points de sauvegarde, restauration, diff et commit
- `src/docs.rs` : lecture des PDF, Word, Excel, PowerPoint et OpenDocument
- `src/rewind.rs` : retour à un message
- `src/secret.rs` : fichiers protégés et masquage des secrets
- `src/skills.rs` : `AGENTS.md` et skills
- `src/diag.rs` : « Tester mon installation »
- `src/update.rs` : mises à jour GitHub et installation (raccourcis)
- `src/icon.rs` + `build.rs` : icône dessinée par le code
- `cargo test` : 89 tests (boucle agent, détection des boucles, catalogue, mode Plan et sous-sessions, vérification automatique, compaction, sauvegarde, annulation, points de sauvegarde Git, outils, voix, web, recherche sémantique, documents, fichiers protégés, skills, retour à un message, traductions…). `cargo test -- --ignored` lance en plus une vraie recherche web.

## Signature du code (Code signing policy)

Les versions Windows ne sont pas encore signées : Windows affiche donc « Éditeur inconnu ». Le projet prépare sa candidature au programme gratuit de SignPath Foundation pour l'open source. Voir la [politique de signature](CODE_SIGNING.md) et la [politique de confidentialité](PRIVACY.md).

## Licence

Braise est distribué sous licence [MIT](LICENSE). Les composants téléchargés au premier lancement (llama.cpp, whisper.cpp, Piper, modèles et voix) gardent leurs propres licences.

