# Agora

<img src="crates/archiver-app/assets/agora.png" width="96" alt="Logo d'Agora">

Agora (anciennement « Archiveur e-uapv ») réunit tes cours e-uapv, ton emploi du temps et ton
archive de l'Université d'Avignon.

Les cours de e-uapv (le Moodle de l'Université d'Avignon) sont remis à zéro chaque
année : une fois l'année finie, on n'a plus accès aux anciens supports. L'archiveur
les garde sur ton ordinateur, **rangés par année universitaire**, pour toujours.

C'est une appli de bureau locale, écrite entièrement en Rust, avec une interface
épurée façon shadcn/ui ([GPUI](https://gpui.rs/) + [gpui-component](https://github.com/longbridge/gpui-component)).
C'est la première brique d'un futur ENT personnel (cours par année, emploi du temps…).

## Ce qu'elle fait

- **Synchroniser** : connexion à Moodle (CAS de la fac, URL collée ou clé), choix des
  cours, archivage dans l'année choisie (l'année en cours par défaut). Relancer ne
  télécharge que ce qui est nouveau ou a changé.
- **Nouveautés** : au lancement puis au plus une fois par heure, l'appli demande à Moodle
  ce qui a changé dans les cours déjà archivés (`core_course_get_updates_since`, celle de
  l'app mobile : une requête par cours, plus une lecture du cours seulement s'il a bougé) et
  récupère tout seule les fichiers nouveaux ou modifiés. Ils portent un badge **nouveau**
  jusqu'à ce que tu ouvres le cours. Désactivable dans **Réglages**.
- **Emploi du temps** : colle le lien iCal (.ics) de ton emploi du temps, copié depuis
  edt.univ-avignon.fr (pas de connexion ENT). Semaine par semaine, lisible hors ligne, mis à
  jour au lancement puis toutes les heures, du lundi au vendredi en grille horaire. Le bouton
  **Personnaliser** permet de décocher ce que tu ne suis pas
  (options non choisies, cours déjà validés…). Tu peux ajouter plusieurs liens, par exemple
  celui d'une autre promo si tu redoubles, et n'y garder que tes cours.
- **Mails** : ta boîte de la fac (Partage), avec ton adresse mail de la fac et ton mot de passe ENT.
  Dossiers, messages, pièces jointes listées ; les nouveaux mails sont signalés (vérification
  toutes les 5 minutes, nombre de non lus dans la barre latérale). Le mot de passe n'est jamais
  écrit dans un fichier : au choix, il est gardé chiffré par Windows (Gestionnaire
  d'identification), ou demandé à chaque ouverture et oublié à la fermeture.
- **Parcourir** : les années dans la barre latérale, une fiche par cours, les fichiers
  rangés par section. Un clic ouvre le fichier avec l'appli du système.
- **Exporter** : toute l'archive, une année ou un seul cours, dans un fichier `.euapv`.
- **Importer** : un `.euapv`, un dossier d'archive ou un dossier de cours simple (comme
  celui de `moodle_fetch.py`). L'import **ajoute toujours, il ne remplace jamais** :
  - un cours absent est ajouté ;
  - un cours déjà présent (même année, même cours Moodle ou même nom) reçoit seulement
    les fichiers qui lui manquent ;
  - un fichier identique (même empreinte SHA-256) est ignoré ;
  - un fichier différent qui porte le même nom est gardé à côté : `cm1 (2).pdf`.
  Rien n'est jamais supprimé, ni par l'import, ni par la synchronisation.

## Installer et lancer

Il faut Rust (stable récent) : <https://rustup.rs>.

**Linux** : GPUI a besoin de quelques bibliothèques système. Sous Ubuntu / Debian :

```bash
sudo apt install pkg-config cmake clang libxkbcommon-dev libxkbcommon-x11-dev \
  libwayland-dev libvulkan-dev libx11-xcb-dev libxcb1-dev libfontconfig1-dev \
  libfreetype6-dev libzstd-dev libasound2-dev libssl-dev
```

**macOS** : Xcode (pas seulement les outils en ligne de commande) pour Metal.
**Windows** : rien de plus que Rust et les outils de build MSVC.

Puis :

```bash
git clone https://github.com/tidic84/euapv-archiver
cd euapv-archiver
cargo run --release -p archiver-app        # l'appli
```

La première compilation est longue (GPUI est gros), les suivantes sont rapides.
L'exécutable est ensuite dans `target/release/agora` (`agora.exe` sous Windows).

### Arch Linux : paquet tout prêt

Le dossier `packaging/arch` contient un `PKGBUILD` : il compile Agora, ajoute le raccourci et
l'icône au menu des applis, et installe le serveur MCP avec sa venv Python.

```bash
sudo pacman -S --needed base-devel git
git clone https://github.com/tidic84/euapv-archiver
cd euapv-archiver/packaging/arch
makepkg -si
```

Pour mettre à jour : `git pull` puis `makepkg -si` dans le même dossier. Après une mise à jour
de Python par pacman (3.13 → 3.14 par exemple), refais `makepkg -si` : la venv du serveur MCP
est liée à la version de Python.

Sous Linux, le mot de passe des mails est gardé dans le trousseau du bureau (Secret Service :
GNOME Keyring, KWallet ou KeePassXC), par `secret-tool` (paquet `libsecret`). Le serveur MCP
installé par le paquet est trouvé tout seul : dans Réglages › Serveur MCP, laisse « Dossier du
serveur » vide.

### Tailscale sous Linux

```bash
sudo pacman -S tailscale
sudo systemctl enable --now tailscaled
sudo tailscale up
sudo tailscale set --operator=$USER   # une fois : Agora peut alors activer Funnel sans sudo
```

Ensuite, dans Agora : Réglages › Serveur MCP › Paramètres, « Détecter » remplit l'adresse
Tailscale et « Activer Funnel » ouvre le serveur à Claude (la première fois, Tailscale peut
demander d'autoriser Funnel sur ton tailnet). Ces deux boutons marchent aussi sous Windows.

## Première utilisation

1. Onglet **Synchroniser** : colle l'adresse de ton Moodle (le début de l'adresse,
   avant `/my/` ou `/course/`), puis connecte-toi avec ton identifiant ENT.
   - Le mot de passe sert seulement à la connexion au CAS : il n'est **jamais** enregistré.
     L'appli garde un jeton d'accès en lecture, comme l'app mobile Moodle, dans
     `~/.config/euapv-archiver/config.json` (lisible par toi seul).
   - Si le CAS demande une double authentification, choisis **Coller l'URL** et suis
     les trois étapes affichées.
2. Coche les cours, vérifie l'année (ex. `2025-2026`) et clique **Archiver**.
3. Onglet **Archive** : tes cours, année par année.

À faire chaque année avant la remise à zéro : une synchronisation, et c'est gardé.

## Où sont les fichiers

Par défaut dans `~/Documents/Archive e-uapv` (modifiable dans **Réglages**) :

```
Archive e-uapv/
  archive.json                       marqueur de format
  2025-2026/
    PROGRAMMATION DES SYSTÈMES …/
      _archive.json                  manifeste : fichiers, empreintes, plan du cours
      _plan_du_cours.md              sections, annonces et liens, lisibles sans l'appli
      00 - Généralités/cm1.pdf
      01 - TP/TP 1/sujet.pdf
  2026-2027/
    …
```

Ce sont des fichiers normaux : tu peux les ouvrir, les sauvegarder ou les copier sans
l'appli. Un fichier `.euapv` est une archive tar de cette même arborescence.

## En ligne de commande

Le même moteur existe en ligne de commande, pratique pour les scripts :

```bash
cargo run --release -p archiver-core --bin euapv-cli -- --help
euapv-cli login --url https://ADRESSE-DU-MOODLE
euapv-cli sync --year 2025-2026
euapv-cli check                             # ce qui a changé sur Moodle, sans télécharger
euapv-cli update                            # récupère seulement les nouveautés
euapv-cli timetable add LIEN-ICAL           # emploi du temps
euapv-cli timetable --week 1                # la semaine prochaine
euapv-cli timetable hide "option robotique" # masquer une matière
euapv-cli export ~/archive.euapv
euapv-cli import ~/archive-d-un-ami.euapv
euapv-cli import ~/cours --year 2024-2025   # un ancien dossier de moodle_fetch.py
```

## Organisation du code

```
crates/
  archiver-core/     le moteur, sans interface
    src/moodle/      client de l'API Moodle et connexion (CAS, URL collée, clé)
    src/archive.rs   archive par année, manifestes, ajout sans écrasement
    src/sync.rs      Moodle → archive
    src/updates.rs   nouveautés : ce qui a changé, puis seulement les fichiers manquants
    src/timetable.rs emploi du temps : lecture iCal, heure de Paris, matières masquées
    src/transfer.rs  export .euapv, import additif
    src/year.rs      année universitaire (bascule en août)
    src/bin/cli.rs   euapv-cli
    tests/           export puis import, import de dossier simple
  archiver-app/      l'interface GPUI
    src/app.rs       fenêtre, pages Archive / Synchroniser / Réglages
    src/ui.rs        cartes, badges, barre de progression façon shadcn
```

Tests du moteur : `cargo test -p archiver-core`.

Choix faits par défaut (modifiables plus tard) :
- L'année d'un archivage est l'année universitaire en cours (bascule le 1er août),
  modifiable avant de lancer. Les noms des cours e-uapv ne contiennent pas l'année.
- Les versions de GPUI (0.2.2) et de gpui-component (0.5.1) sont figées : leur API
  change vite.
- Pas de compression dans les `.euapv` : les PDF et diapos le sont déjà.

---

# Outils Python d'origine

Les scripts Python ci-dessous restent disponibles : `moodle_fetch.py` (téléchargement en
ligne de commande) et `moodle_mcp.py` (connecteur MCP pour Claude).

## moodle-fetch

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

PDF en texte brut : `pdf_to_text` renvoie le texte d'un PDF de cours (ou d'un PDF rangé
dans un `.zip`, avec `member`), pages au choix (`pages` = `"3"`, `"2-5"`, `"1,4,7-9"`,
`"10-"`), avec ou sans repères `--- page N ---` (`page_numbers`), par morceaux comme
`read_file`. `save_pdf_text` écrit ce texte dans un `.txt` à côté du PDF
(`cours.pdf` → `cours.pdf.txt`, `TP4.zip` + `sujet.pdf` → `TP4 - sujet.pdf.txt`) ; il ne
remplace jamais un fichier qu'il n'a pas écrit lui-même, et `search_files` ne compte pas
ce `.txt` en double. Pas d'OCR : un PDF scanné (images) ne donne pas de texte.

Il donne aussi ton emploi du temps, celui de l'appli (mêmes liens iCal, matières masquées
exclues, du lundi au vendredi) : `timetable` (une semaine, `week` = 0 pour celle-ci,
1 pour la suivante…) et `upcoming_evaluations` (les contrôles, examens et oraux des
prochains jours), pour planifier les révisions avec Claude.

Les TP en archive .zip (code, données, images, modèles) : `list_archive` montre ce qu'il
y a dedans, `read_archive_file` lit un fichier texte ou un support rangé dedans sans rien
extraire (les binaires ne sont jamais renvoyés en texte), `extract_archive` extrait le
.zip sur ton PC et donne le chemin absolu de chaque fichier, et `local_path` donne le
chemin absolu de n'importe quel fichier de cours. Une session Claude Code sur le même PC
peut ainsi copier les fichiers du TP et lancer son code.

Depuis une autre machine (par l'adresse Tailscale) : `download_link` donne un lien
temporaire (1 h) vers un fichier, une archive entière ou un seul fichier dedans, à
récupérer avec `curl`, avec son sha256. Si `curl` est impossible, `read_binary` renvoie le
contenu en base64 par morceaux, à recoller dans l'ordre. Le lien contient le secret du
connecteur : ne le partage pas.

Et ta boîte mail de la fac, en lecture seule (rien n'est marqué comme lu) : `list_mails`,
`search_mails` et `read_mail`. Seulement si Agora garde le mot de passe (chiffré par Windows) :
en mode « demander à chaque ouverture », Claude n'y a pas accès.

**Depuis l'appli** : Réglages > Serveur MCP. Indique le dossier de ce dépôt (avec sa
`.venv`), le dossier des cours, le port et ton adresse Tailscale, puis **Démarrer**.
L'appli le lance en arrière-plan (il continue si tu la fermes), l'arrête, le redémarre,
peut le démarrer avec elle, et copie l'URL du connecteur. Sa sortie va dans `mcp.log`,
à côté des réglages de l'appli.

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
- `extract_archive` n'écrit que dans le dossier `--dest` ou dans ton dossier personnel
  (jamais dans un dossier caché comme `~/.ssh`), refuse les chemins piégés (`../`) et les
  archives qui gonflent anormalement, et n'écrase jamais un fichier existant.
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
