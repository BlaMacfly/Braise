# Braise

![icône](assets/braise.png)

Assistant IA **100 % local**, écrit en Rust (egui). Il fait tourner le modèle lui-même sur ta carte graphique : pas de LM Studio, pas de cloud.

- **Onglet Chat** : discussion libre avec le modèle (sans accès à tes fichiers).
- **Onglet Codage** : agent de code qui lit, cherche et modifie ton projet et lance des commandes PowerShell, avec ton accord à chaque modification.
- **Mode vocal** (🎤) : tu parles, Braise répond à voix haute, comme le mode vocal de ChatGPT. Tout reste local.
- **Conversations sauvegardées** : la liste à gauche (bouton 💬 pour l'afficher ou la masquer) garde toutes tes discussions, une liste par onglet. Clique pour en reprendre une. Clic droit pour la renommer ou la supprimer. Tout est enregistré automatiquement dans `%APPDATA%\Braise\conversations\`.
- **Mémoire du modèle** : la jauge « Mémoire » en bas à droite montre la place occupée dans le contexte, d'après les chiffres réels du serveur, ainsi que la vitesse en tokens/s. Vers 70 %, Braise raccourcit les anciennes sorties d'outils, puis résume automatiquement le début de la conversation, pour que les longues sessions ne plantent pas.
- **Recherche web** (🌐) : dans les deux onglets, le modèle peut chercher sur internet (DuckDuckGo, sans clé API) et lire des pages, puis il cite ses sources. Tu peux le couper avec la case « 🌐 Recherche web » sous la zone de saisie. Le modèle reste local, mais tes recherches et les pages consultées passent par internet. Par sécurité, il ne peut pas ouvrir d'adresses de ton réseau local (localhost, 192.168.x.x…).

## Démarrage

```powershell
& "H:\Agent IA Local\target\release\braise.exe"
```

Au premier lancement, la fenêtre **Moteur & réglages** s'ouvre :

1. **Moteur llama.cpp** → *Installer* (≈ 50 Mo, version Vulkan, compatible avec ta RX 7900 XT).
2. **Modèle** → *Télécharger* `Inkling-2-Mini-UD-Q4_K_M.gguf` (16,6 Go, tient entièrement dans les 20 Go de VRAM). Le téléchargement reprend là où il s'est arrêté si tu l'interromps. Tu peux aussi choisir un `.gguf` déjà présent sur ton PC : Braise détecte les modèles de LM Studio.
3. Le moteur démarre tout seul. Le point vert en haut à droite indique que c'est prêt. Aux lancements suivants, il redémarre automatiquement.

Tout est installé dans `%LOCALAPPDATA%\Braise\` (moteur, modèles, voix). Les réglages sont dans `%APPDATA%\Braise\settings.json`.

Tu préfères garder LM Studio ou Ollama ? Choisis **Serveur externe** dans les réglages.

## Mode vocal

1. Réglages → **Mode vocal** → *Installer le mode vocal* (≈ 300 Mo, une seule fois) : whisper.cpp (reconnaissance), Piper (synthèse) et une voix française.
2. Clique sur **🎤 Vocal** sous le bouton Envoyer.
3. Parle normalement. Braise répond quand tu fais une pause (~1 s de silence), puis se remet à écouter.
   - *Interrompre* coupe sa réponse.
   - *Terminer le mode vocal* (ou Échap) revient au clavier.
   - Le code n'est pas lu à voix haute : il s'affiche à l'écran.

Réglages : modèle de reconnaissance (Small conseillé, Large v3 Turbo plus précis), langue, voix (Siwis, Tom, UPMC, Gilles) et vitesse. Le micro et les haut-parleurs utilisés sont ceux par défaut de Windows. Prends un casque si le micro capte trop la voix de Braise.

## Utilisation de l'onglet Codage

- **Dossier** (barre du haut) : le projet sur lequel Braise travaille.
- **Entrée** envoie, **Maj+Entrée** passe à la ligne, **Échap** arrête.
- Écrire un fichier, le modifier ou lancer une commande demande ton **autorisation** (aperçu du diff ou de la commande). Entrée pour autoriser, Échap pour refuser.
- `/clear` démarre une nouvelle conversation, `/help` affiche l'aide.
- Un fichier **`BRAISE.md`** à la racine de ton projet est ajouté aux instructions du modèle.

| Outil | Rôle | Autorisation |
|---|---|---|
| `read_file` | lire un fichier | non |
| `list_dir` | lister un dossier | non |
| `find_files` | trouver des fichiers (glob) | non |
| `search` | chercher par regex | non |
| `edit_file` | remplacer un passage exact | **oui** |
| `write_file` | créer ou réécrire un fichier | **oui** |
| `run_command` | commande PowerShell | **oui** |
| `web_search` | recherche DuckDuckGo (aussi dans l'onglet Chat) | non |
| `fetch_url` | lire une page web en texte (aussi dans l'onglet Chat) | non |

## Code

- `src/app.rs` : interface (onglets, fil de discussion, autorisations, mode vocal, réglages)
- `src/engine.rs` : moteur intégré (téléchargement de llama.cpp et des modèles, lancement de `llama-server`)
- `src/voice.rs` : micro, détection de parole, whisper.cpp, Piper, découpage en phrases
- `src/agent.rs` : boucle agent et prompts
- `src/llm.rs` : client OpenAI-compatible en streaming
- `src/tools.rs` : outils (fichiers, commandes, web)
- `src/web.rs` : recherche DuckDuckGo et lecture de pages (HTML → texte)
- `src/store.rs` : sauvegarde des conversations
- `src/icon.rs` + `build.rs` : icône dessinée par le code
- `cargo test` : 17 tests (boucle agent, compaction du contexte, sauvegarde des conversations, outils, voix, web…). `cargo test -- --ignored` lance en plus une vraie recherche web.

## Licence

Braise est distribué sous licence [MIT](LICENSE). Les composants téléchargés au premier lancement (llama.cpp, whisper.cpp, Piper, modèles et voix) gardent leurs propres licences.

