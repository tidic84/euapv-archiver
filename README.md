# moodle-fetch

Télécharge les supports de tous tes cours Moodle (PDF, diapos, dossiers, pages,
annonces) dans un dossier par cours, pour pouvoir les réviser ensuite.

Python 3.8+ seulement, aucune bibliothèque à installer.

## 1. Trouver l'adresse de ton Moodle

Ouvre ton Moodle dans le navigateur et garde seulement le début de l'adresse,
avant `/my/`, `/course/`, etc. Exemple : `https://moodle.exemple.fr`.

```bash
export MOODLE_URL="https://ADRESSE-DE-TON-MOODLE"
python3 moodle_fetch.py diagnose
```

`diagnose` dit si la connexion passe par le CAS de la fac et si l'accès
« application mobile » est ouvert (l'outil passe par la même API que l'app Moodle).

## 2. Se connecter (une seule fois)

```bash
python3 moodle_fetch.py login            # via le CAS : identifiant + mot de passe ENT
```

Le mot de passe est demandé au clavier et n'est jamais enregistré. Seul un jeton
d'API est gardé dans `~/.config/moodle-fetch/config.json` (droits 600).

Si le CAS demande une double authentification ou que ça échoue :

```bash
python3 moodle_fetch.py login --paste    # tu te connectes dans ton navigateur, tu colles l'URL moodlemobile://
python3 moodle_fetch.py login --token XXX  # clé copiée depuis Préférences > Clés de sécurité (si la page existe)
```

## 3. Télécharger les cours

```bash
python3 moodle_fetch.py courses                      # liste tes cours
python3 moodle_fetch.py sync --dest ~/cours          # tout télécharger
python3 moodle_fetch.py sync --dest ~/cours --course reseau --course 1234
python3 moodle_fetch.py sync --dest ~/cours --dry-run  # voir sans télécharger
```

Relancer `sync` ne télécharge que ce qui est nouveau ou a changé
(état gardé dans `.moodle-fetch-state.json`).

Structure obtenue :

```
~/cours/
  NOM-COURT-DU-COURS/
    _plan_du_cours.md          # sections, annonces, liens, descriptions
    00 - Généralités/cm1.pdf
    01 - TP/TP Dossier/tp1.pdf
```

## Ce qui est récupéré

- Fichiers, dossiers, pages, pièces jointes visibles des activités
- Textes des sections et des étiquettes (annonces), liens externes : dans `_plan_du_cours.md`
- Les éléments cachés pour toi sont ignorés

Pas récupéré pour l'instant : messages des forums, sujets de devoirs rendus
via `mod_assign` quand ils ne sont pas joints à l'activité, quiz.

## Si le jeton expire

`Erreur : ... invalidtoken` : relance `login`.

---

# Serveur MCP : tes cours comme connecteur Claude

`moodle_mcp.py` tourne sur ton PC et donne à Claude des outils pour lire tes cours :
`list_courses`, `course_outline`, `sync_courses` / `sync_status`, `list_files`,
`read_file` (texte des PDF, pptx, docx, odt/odp, pages, code) et `search_files`.
Il ne fait que lire sur Moodle.

Claude appelle les connecteurs depuis les serveurs d'Anthropic, pas depuis ton
réseau Tailscale : le serveur doit donc être joignable en HTTPS public, ce que fait
**Tailscale Funnel**. L'accès est protégé par un secret de 43 caractères dans l'URL.

## 1. Installer

```bash
cd euapv-archiver
python3 -m venv .venv && . .venv/bin/activate
pip install -r requirements.txt
```

## 2. Se connecter à Moodle (une fois)

```bash
export MOODLE_URL="https://ADRESSE-DE-TON-MOODLE"
python3 moodle_fetch.py login
```

## 3. Lancer le serveur

```bash
python3 moodle_mcp.py --dest ~/cours --port 8765 --public-host TON-PC.TON-RESEAU.ts.net
```

Il affiche l'URL du connecteur : `https://TON-PC.TON-RESEAU.ts.net/<secret>/mcp`.
Ton nom Tailscale complet s'obtient avec `tailscale status --json | jq -r .Self.DNSName`
(sans le point final).

## 4. Ouvrir avec Tailscale Funnel

```bash
sudo tailscale funnel --bg 8765
tailscale funnel status
```

La première fois, Tailscale peut te donner un lien pour autoriser Funnel sur ton tailnet.
`sudo tailscale funnel --https=443 off` pour le couper.

## 5. Ajouter le connecteur dans Claude

Dans les réglages de Claude, section des connecteurs, choisis « Ajouter un connecteur
personnalisé », colle l'URL du point 3 et laisse les champs OAuth vides.

## Sécurité

- L'URL contient le secret : ne la partage pas. Pour le changer (et couper l'ancienne
  URL) : `python3 moodle_mcp.py --new-secret ...`, puis remets la nouvelle URL dans Claude.
- Sans le bon secret, le serveur répond 404.
- `read_file` ne peut rien lire en dehors du dossier `--dest`.
- Le serveur écoute sur 127.0.0.1 : seul Funnel l'expose.

## Garder le serveur lancé (optionnel)

`~/.config/systemd/user/moodle-mcp.service` :

```ini
[Unit]
Description=Moodle MCP
[Service]
WorkingDirectory=%h/euapv-archiver
ExecStart=%h/euapv-archiver/.venv/bin/python moodle_mcp.py --dest %h/cours --port 8765
Restart=on-failure
[Install]
WantedBy=default.target
```

```bash
systemctl --user enable --now moodle-mcp
```

## Mettre à jour

```bash
git pull
pip install -r requirements.txt
```

Puis relance le serveur. Le texte déjà extrait des supports est recalculé tout seul
quand la méthode d'extraction change.

## Tests

```bash
python3 -m unittest discover tests
```
