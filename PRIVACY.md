# Privacy policy / Politique de confidentialité

## English

Braise has no account, no telemetry and no server of its own. The model, your conversations, your files and your voice are processed on your computer. Braise does use the internet in these cases:

| When | Contacted service | What is sent | How to turn it off |
|---|---|---|---|
| At startup, to look for a new version | GitHub | A request for the latest release | Settings → *Check for updates at startup* |
| When you install an update, the engine, a model or voice mode | GitHub, Hugging Face | The download request | Only happens when you ask for it |
| When you open the model catalog | GitHub | A request for the up-to-date recommended list | Do not open the catalog (your hardware details are never sent) |
| When you search for models in the catalog | Hugging Face | The words you type, and the pages of the models you open | Do not use the *Search* tab |
| When the model searches the web | DuckDuckGo | The search terms, which the model writes from your conversation | 🌐 Web button |
| When the model reads a web page | The site in question | The page request | 🌐 Web button |
| When you add an MCP connector | The service behind that connector | What the model passes to its tools | Remove or disable the connector in the settings |
| When you choose an external server | The server you entered | The conversation and attached files | Use the built-in engine |

Web search is on by default. Like any internet connection, these requests show your IP address to the service contacted. In the Coding tab, commands run by the model can also use the network; they need your approval unless you turn on *Accept all* or Autonomous mode.

These services have their own privacy policies: [GitHub](https://docs.github.com/site-policy/privacy-policies/github-privacy-statement), [Hugging Face](https://huggingface.co/privacy), [DuckDuckGo](https://duckduckgo.com/privacy).

Settings, conversations and personal memory are stored in `%APPDATA%\Braise`; the engine, models, voices and task logs (the last 50, in `journaux`) in `%LOCALAPPDATA%\Braise`. Delete these folders to erase everything.

## Français

Braise n'a ni compte, ni télémétrie, ni serveur à lui. Le modèle, tes conversations, tes fichiers et ta voix sont traités sur ton ordinateur. Braise utilise internet dans ces cas :

| Quand | Service contacté | Ce qui est envoyé | Comment le couper |
|---|---|---|---|
| Au démarrage, pour chercher une nouvelle version | GitHub | Une demande de la dernière release | Réglages → *Vérifier les mises à jour au démarrage* |
| Quand tu installes une mise à jour, le moteur, un modèle ou le mode vocal | GitHub, Hugging Face | La demande de téléchargement | Seulement à ta demande |
| Quand tu ouvres le catalogue de modèles | GitHub | Une demande de la liste conseillée à jour | Ne pas ouvrir le catalogue (ton matériel n'est jamais envoyé) |
| Quand tu cherches un modèle dans le catalogue | Hugging Face | Les mots tapés, et les modèles que tu ouvres | Ne pas utiliser l'onglet *Rechercher* |
| Quand le modèle cherche sur le web | DuckDuckGo | Les mots recherchés, que le modèle écrit d'après ta conversation | Bouton 🌐 Web |
| Quand le modèle lit une page web | Le site concerné | La demande de la page | Bouton 🌐 Web |
| Quand tu ajoutes un connecteur MCP | Le service derrière ce connecteur | Ce que le modèle transmet à ses outils | Retirer ou désactiver le connecteur dans les réglages |
| Quand tu choisis un serveur externe | Le serveur que tu as indiqué | La conversation et les fichiers joints | Utiliser le moteur intégré |

La recherche web est activée par défaut. Comme toute connexion à internet, ces demandes montrent ton adresse IP au service contacté. Dans l'onglet Codage, les commandes lancées par le modèle peuvent aussi utiliser le réseau ; elles demandent ton accord, sauf avec *Tout accepter* ou le mode Autonome.

Ces services ont leurs propres politiques : [GitHub](https://docs.github.com/site-policy/privacy-policies/github-privacy-statement), [Hugging Face](https://huggingface.co/privacy), [DuckDuckGo](https://duckduckgo.com/privacy).

Les réglages, les conversations et la mémoire personnelle sont dans `%APPDATA%\Braise` ; le moteur, les modèles, les voix et les journaux de tâches (les 50 derniers, dans `journaux`) dans `%LOCALAPPDATA%\Braise`. Supprime ces dossiers pour tout effacer.
