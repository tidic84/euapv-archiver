#!/usr/bin/env python3
"""
moodle_fetch.py - Récupère tous les supports de cours d'un Moodle (ENT de fac).

Aucune dépendance : bibliothèque standard Python 3.8+ uniquement.

Commandes :
  diagnose   Vérifie le Moodle (version, mode de connexion, app mobile activée ?)
  login      Obtient un jeton (token) d'API et le garde dans ~/.config/moodle-fetch/config.json
  courses    Liste tes cours
  sync       Télécharge les supports de tous tes cours (ou de ceux choisis)

Le jeton se récupère de trois façons (voir README.md) :
  1. automatiquement via le CAS de la fac (login --cas), le plus simple ;
  2. en collant l'URL "moodlemobile://token=..." obtenue dans ton navigateur (login --paste) ;
  3. en collant une "clé de sécurité" depuis Préférences > Clés de sécurité (login --token).

Le mot de passe n'est jamais écrit sur le disque : il est demandé au clavier
(ou lu dans la variable d'environnement MOODLE_PASSWORD) puis oublié.
"""

import argparse
import base64
import getpass
import hashlib
import html
import http.cookiejar
import json
import os
import re
import secrets
import sys
import time
import unicodedata
import urllib.error
import urllib.parse
import urllib.request
from html.parser import HTMLParser
from pathlib import Path

CONFIG_PATH = Path(os.environ.get("MOODLE_FETCH_CONFIG",
                                  Path.home() / ".config" / "moodle-fetch" / "config.json"))
STATE_NAME = ".moodle-fetch-state.json"
USER_AGENT = "Mozilla/5.0 (X11; Linux x86_64) MoodleMobile moodle-fetch/1.0"
MOBILE_SERVICE = "moodle_mobile_app"


# --------------------------------------------------------------------------- config

def load_config():
    cfg = {}
    if CONFIG_PATH.exists():
        cfg = json.loads(CONFIG_PATH.read_text(encoding="utf-8"))
    # Les variables d'environnement passent devant le fichier.
    if os.environ.get("MOODLE_URL"):
        cfg["url"] = os.environ["MOODLE_URL"]
    if os.environ.get("MOODLE_TOKEN"):
        cfg["token"] = os.environ["MOODLE_TOKEN"]
    if cfg.get("url"):
        cfg["url"] = cfg["url"].rstrip("/")
    return cfg


def save_config(cfg, what="Jeton"):
    CONFIG_PATH.parent.mkdir(parents=True, exist_ok=True)
    tmp = CONFIG_PATH.with_suffix(".tmp")
    tmp.write_text(json.dumps(cfg, indent=2), encoding="utf-8")
    os.chmod(tmp, 0o600)
    tmp.replace(CONFIG_PATH)
    print(f"{what} enregistré dans {CONFIG_PATH} (lisible par toi seul).")


def need(cfg, key, hint):
    if not cfg.get(key):
        sys.exit(f"Erreur : {key} manquant. {hint}")
    return cfg[key]


# --------------------------------------------------------------------------- HTTP

class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """On suit les redirections à la main pour attraper moodlemobile://..."""
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def make_opener(follow=True):
    jar = http.cookiejar.CookieJar()
    handlers = [urllib.request.HTTPCookieProcessor(jar)]
    if not follow:
        handlers.append(_NoRedirect())
    op = urllib.request.build_opener(*handlers)
    op.addheaders = [("User-Agent", USER_AGENT)]
    return op


def http_get(opener, url, data=None, headers=None):
    """Renvoie (code, headers, body_bytes, final_url) sans lever sur 3xx/4xx."""
    req = urllib.request.Request(url, data=data, headers=headers or {})
    try:
        with opener.open(req, timeout=60) as r:
            return r.status, r.headers, r.read(), r.geturl()
    except urllib.error.HTTPError as e:
        return e.code, e.headers, e.read(), url


# --------------------------------------------------------------------------- API Moodle

class MoodleError(Exception):
    pass


class Moodle:
    def __init__(self, url, token):
        self.url = url.rstrip("/")
        self.token = token
        self.opener = make_opener()

    def call(self, function, **params):
        data = {"wstoken": self.token, "wsfunction": function,
                "moodlewsrestformat": "json"}
        data.update(_flatten(params))
        body = urllib.parse.urlencode(data).encode()
        code, _, raw, _ = http_get(self.opener, f"{self.url}/webservice/rest/server.php", body)
        try:
            res = json.loads(raw.decode("utf-8"))
        except ValueError:
            raise MoodleError(f"Réponse inattendue (HTTP {code}) pour {function}")
        if isinstance(res, dict) and res.get("exception"):
            raise MoodleError(f"{function} : {res.get('errorcode')} - {res.get('message')}")
        return res

    def download(self, fileurl, dest):
        sep = "&" if "?" in fileurl else "?"
        url = f"{fileurl}{sep}token={urllib.parse.quote(self.token)}"
        req = urllib.request.Request(url)
        tmp = dest.with_name(dest.name + ".part")
        with self.opener.open(req, timeout=300) as r:
            ctype = r.headers.get("Content-Type", "")
            first = r.read(65536)
            # Moodle renvoie parfois une erreur JSON avec un code 200.
            if "json" in ctype and first.lstrip().startswith(b"{") and b'"error' in first:
                raise MoodleError(first.decode("utf-8", "replace")[:300])
            dest.parent.mkdir(parents=True, exist_ok=True)
            with open(tmp, "wb") as f:
                f.write(first)
                while True:
                    chunk = r.read(1 << 20)
                    if not chunk:
                        break
                    f.write(chunk)
        tmp.replace(dest)


def _flatten(params, prefix=""):
    """{'options': [{'name': 'x'}]} -> {'options[0][name]': 'x'} (format REST Moodle)."""
    out = {}
    for k, v in params.items():
        key = f"{prefix}[{k}]" if prefix else str(k)
        if isinstance(v, dict):
            out.update(_flatten(v, key))
        elif isinstance(v, (list, tuple)):
            out.update(_flatten({i: x for i, x in enumerate(v)}, key))
        elif isinstance(v, bool):
            out[key] = int(v)
        else:
            out[key] = v
    return out


# --------------------------------------------------------------------------- diagnose

def public_config(url):
    """tool_mobile_get_public_config : marche sans être connecté."""
    op = make_opener()
    payload = json.dumps([{"index": 0, "methodname": "tool_mobile_get_public_config",
                           "args": {}}]).encode()
    code, _, raw, _ = http_get(
        op, f"{url}/lib/ajax/service-nologin.php?info=tool_mobile_get_public_config",
        payload, {"Content-Type": "application/json"})
    try:
        res = json.loads(raw.decode("utf-8"))[0]
    except (ValueError, IndexError, KeyError, TypeError):
        return None
    if res.get("error"):
        return None
    return res.get("data")


def cmd_diagnose(cfg, args):
    url = need(cfg, "url", "Passe --url https://... ou définis MOODLE_URL.")
    pc = public_config(url)
    if not pc:
        print("Impossible de lire la config publique : l'app mobile Moodle est peut-être "
              "désactivée, ou l'URL n'est pas la bonne (elle doit être la racine du Moodle).")
        return
    kinds = {1: "dans l'app", 2: "dans le navigateur (SSO/CAS)", 3: "navigateur intégré (SSO/CAS)"}
    print(f"Site           : {pc.get('sitename')}")
    print(f"Version        : {pc.get('release')}")
    print(f"Connexion      : {kinds.get(pc.get('typeoflogin'), pc.get('typeoflogin'))}")
    print(f"Page de login  : {pc.get('launchurl') or '-'}")
    for idp in pc.get("identityproviders") or []:
        print(f"Fournisseur    : {idp.get('name')} -> {idp.get('url')}")
    if pc.get("typeoflogin") in (2, 3):
        print("\n=> Connexion par CAS/SSO : utilise `login --cas` (ou `login --paste`).")
    else:
        print("\n=> Connexion directe possible : `login --password` devrait marcher.")


# --------------------------------------------------------------------------- login

def launch_url(base, passport):
    q = urllib.parse.urlencode({"service": MOBILE_SERVICE, "passport": passport,
                                "urlscheme": "moodlemobile"})
    return f"{base}/admin/tool/mobile/launch.php?{q}"


def decode_mobile_url(base, passport, murl):
    """moodlemobile://token=BASE64(signature:::token[:::privatetoken]) -> token."""
    m = re.search(r"token=([A-Za-z0-9+/=_-]+)", murl)
    if not m:
        raise MoodleError("Pas de 'token=' dans l'URL collée.")
    b64 = m.group(1)
    b64 += "=" * (-len(b64) % 4)
    parts = base64.b64decode(b64).decode("utf-8").split(":::")
    if len(parts) < 2:
        raise MoodleError("Contenu du jeton inattendu.")
    signature, token = parts[0], parts[1]
    if passport:
        expected = hashlib.md5(f"{base}{passport}".encode()).hexdigest()
        if signature != expected:
            print("Attention : la signature ne correspond pas (URL de site différente ?). "
                  "Le jeton est quand même testé.")
    return token


class _FormParser(HTMLParser):
    """Récupère le formulaire de login du CAS (action + champs cachés)."""
    def __init__(self):
        super().__init__()
        self.forms, self._cur = [], None

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag == "form":
            self._cur = {"action": a.get("action", ""), "fields": {}, "names": []}
            self.forms.append(self._cur)
        elif tag == "input" and self._cur is not None and a.get("name"):
            self._cur["names"].append(a["name"])
            if a.get("type", "text").lower() in ("hidden", "submit") or a.get("value"):
                self._cur["fields"][a["name"]] = a.get("value", "")

    def handle_endtag(self, tag):
        if tag == "form":
            self._cur = None


def cas_login(base, username, password):
    """Joue le parcours de l'app mobile : launch.php -> CAS -> moodlemobile://token=..."""
    passport = secrets.token_hex(8)
    op = make_opener(follow=False)
    url = launch_url(base, passport)
    posted = False
    for _ in range(25):
        code, headers, body, _ = http_get(op, url)
        if code in (301, 302, 303, 307, 308):
            loc = headers.get("Location", "")
            if loc.startswith("moodlemobile://"):
                return decode_mobile_url(base, passport, loc)
            url = urllib.parse.urljoin(url, loc)
            continue
        text = body.decode("utf-8", "replace")
        m = re.search(r"(moodlemobile://token=[A-Za-z0-9+/=_-]+)", text)
        if m:  # certains Moodle renvoient une page avec un lien plutôt qu'une redirection
            return decode_mobile_url(base, passport, m.group(1))
        if posted:
            hint = re.search(r'class="[^"]*(?:alert|errors?)[^"]*"[^>]*>(.*?)<', text, re.S)
            msg = html.unescape(hint.group(1)).strip() if hint else ""
            raise MoodleError("Le CAS n'a pas accepté la connexion" +
                              (f" : {msg}" if msg else ".") +
                              " (identifiants, double authentification ou formulaire "
                              "inhabituel : essaie `login --paste`).")
        # Page de login Moodle avec un bouton "CAS" : on le suit au lieu du formulaire local.
        cas_link = re.search(r'href="([^"]*authCAS=CAS[^"]*)"', text)
        if cas_link and "authCAS" not in url:
            url = urllib.parse.urljoin(url, html.unescape(cas_link.group(1)))
            continue
        p = _FormParser()
        p.feed(text)
        form = next((f for f in p.forms if "password" in f["names"]), None)
        if not form:
            raise MoodleError(f"Formulaire de connexion introuvable sur {url} "
                              "(essaie `login --paste`).")
        fields = dict(form["fields"])
        fields["username"] = username
        fields["password"] = password
        fields.setdefault("_eventId", "submit")
        action = urllib.parse.urljoin(url, form["action"] or url)
        code, headers, body, _ = http_get(op, action, urllib.parse.urlencode(fields).encode(),
                                          {"Content-Type": "application/x-www-form-urlencoded"})
        posted = True
        if code in (301, 302, 303, 307, 308):
            loc = headers.get("Location", "")
            if loc.startswith("moodlemobile://"):
                return decode_mobile_url(base, passport, loc)
            url = urllib.parse.urljoin(action, loc)
            continue
        hint = re.search(r'class="[^"]*(?:alert|errors?)[^"]*"[^>]*>(.*?)<',
                         body.decode("utf-8", "replace"), re.S)
        msg = html.unescape(hint.group(1)).strip() if hint else ""
        raise MoodleError("Le CAS a refusé la connexion" + (f" : {msg}" if msg else "") +
                          " (mauvais identifiants, ou double authentification : "
                          "essaie `login --paste`).")
    raise MoodleError("Trop de redirections.")


def password_login(base, username, password):
    """Connexion directe (comptes non-CAS) via login/token.php."""
    op = make_opener()
    data = urllib.parse.urlencode({"username": username, "password": password,
                                   "service": MOBILE_SERVICE}).encode()
    _, _, raw, _ = http_get(op, f"{base}/login/token.php", data)
    res = json.loads(raw.decode("utf-8"))
    if "token" not in res:
        raise MoodleError(res.get("error") or str(res))
    return res["token"]


def ask_credentials(args):
    user = args.username or os.environ.get("MOODLE_USERNAME") or input("Identifiant ENT : ")
    pwd = os.environ.get("MOODLE_PASSWORD") or getpass.getpass("Mot de passe (non affiché) : ")
    return user.strip(), pwd


def cmd_login(cfg, args):
    url = need(cfg, "url", "Passe --url https://... ou définis MOODLE_URL.")
    if args.token:
        token = args.token.strip()
    elif args.paste:
        passport = secrets.token_hex(8)
        print("1. Ouvre cette adresse dans ton navigateur, connecte-toi normalement :\n")
        print("   " + launch_url(url, passport) + "\n")
        print("2. À la fin, le navigateur essaie d'ouvrir l'app Moodle (moodlemobile://...).")
        print("   Ouvre les outils de dév (F12) > onglet Réseau, repère la dernière requête")
        print("   launch.php : son en-tête 'Location' commence par moodlemobile://token=")
        print("   (sous Firefox/Chrome, le lien apparaît aussi dans la console).\n")
        murl = input("3. Colle ici l'URL moodlemobile://token=... : ").strip()
        token = decode_mobile_url(url, passport, murl)
    elif args.password:
        token = password_login(url, *ask_credentials(args))
    else:  # --cas par défaut
        token = cas_login(url, *ask_credentials(args))
    info = Moodle(url, token).call("core_webservice_get_site_info")
    print(f"Connecté en tant que {info.get('fullname')} sur {info.get('sitename')}.")
    cfg["token"] = token
    old = json.loads(CONFIG_PATH.read_text(encoding="utf-8")) if CONFIG_PATH.exists() else {}
    old.update(url=url, token=token)  # garde le secret du serveur MCP s'il existe
    save_config(old)


# --------------------------------------------------------------------------- cours

def get_courses(m):
    info = m.call("core_webservice_get_site_info")
    courses = m.call("core_enrol_get_users_courses", userid=info["userid"])
    return sorted(courses, key=lambda c: (c.get("fullname") or "").lower())


def cmd_courses(cfg, args):
    m = Moodle(need(cfg, "url", "Lance d'abord `login`."),
               need(cfg, "token", "Lance d'abord `login`."))
    for c in get_courses(m):
        print(f"{c['id']:>6}  {c.get('shortname', '')[:28]:<28}  {c.get('fullname', '')}")


# --------------------------------------------------------------------------- sync

_BAD = re.compile(r'[<>:"/\\|?*\x00-\x1f]')


def safe(name, maxlen=120):
    name = html.unescape(str(name or "")).strip()
    name = _BAD.sub("_", name)
    name = re.sub(r"\s+", " ", name).strip(" .")
    return (name or "sans_nom")[:maxlen]


class _Text(HTMLParser):
    def __init__(self):
        super().__init__()
        self.out = []

    def handle_starttag(self, tag, attrs):
        if tag in ("br", "p", "div", "li", "tr", "h1", "h2", "h3", "h4"):
            self.out.append("\n")
        if tag == "li":
            self.out.append("- ")
        if tag == "a":
            href = dict(attrs).get("href")
            if href:
                self.out.append(f"[{href}] ")

    def handle_data(self, data):
        self.out.append(data)


def html_to_text(h):
    if not h:
        return ""
    p = _Text()
    p.feed(h)
    txt = "".join(p.out)
    return re.sub(r"\n\s*\n+", "\n\n", txt).strip()


def _norm(s):
    s = unicodedata.normalize("NFKD", html.unescape(str(s or "")))
    return "".join(c for c in s if not unicodedata.combining(c)).lower()


def matches(course, wanted):
    """Id exact, ou bout du nom court / du nom complet (sans accents ni majuscules)."""
    if not wanted:
        return True
    names = _norm(course.get("shortname")) + " | " + _norm(course.get("fullname"))
    return any(str(course["id"]) == w or _norm(w) in names for w in wanted)


def sync_course(m, course, root, state, dry):
    cdir = root / safe(course.get("shortname") or course.get("fullname"))
    try:
        sections = m.call("core_course_get_contents", courseid=course["id"])
    except MoodleError as e:
        print(f"  ! contenu illisible : {e}")
        return 0, 0
    new = skipped = 0
    index = [f"# {html.unescape(course.get('fullname', ''))}\n"]
    if course.get("summary"):
        index.append(html_to_text(course["summary"]) + "\n")

    for si, sec in enumerate(sections):
        sname = sec.get("name") or f"Section {si}"
        sdir = cdir / f"{si:02d} - {safe(sname, 80)}"
        index.append(f"\n## {html.unescape(sname)}\n")
        if sec.get("summary"):
            index.append(html_to_text(sec["summary"]) + "\n")
        for mod in sec.get("modules", []):
            if not mod.get("uservisible", True):
                continue
            mname = html.unescape(mod.get("name", ""))
            modname = mod.get("modname")
            index.append(f"- [{modname}] {mname}")
            desc = html_to_text(mod.get("description"))
            if desc:
                index.append("  " + desc.replace("\n", "\n  "))
            contents = mod.get("contents") or []
            for ct in contents:
                if ct.get("type") == "url":
                    index.append(f"  lien : {ct.get('fileurl')}")
                    continue
                if ct.get("type") != "file" or not ct.get("fileurl"):
                    continue
                # Une ressource seule va dans la section ; dossier/page/devoir ont leur sous-dossier.
                if modname == "resource" and len(contents) == 1:
                    base = sdir
                else:
                    base = sdir / safe(mname, 80)
                sub = [safe(p) for p in (ct.get("filepath") or "/").strip("/").split("/") if p]
                fname = safe(ct.get("filename"))
                if modname == "page" and fname == "index.html":
                    fname = f"{safe(mname, 80)}.html"
                dest = base.joinpath(*sub, fname)
                rel = str(dest.relative_to(root))
                sig = [ct.get("timemodified"), ct.get("filesize")]
                if dest.exists() and state.get(rel) == sig:
                    skipped += 1
                    continue
                if dest.exists() and rel not in state and dest.stat().st_size == ct.get("filesize"):
                    state[rel] = sig  # déjà là (téléchargé avant l'état), on l'adopte
                    skipped += 1
                    continue
                print(f"  + {rel}")
                if dry:
                    new += 1
                    continue
                try:
                    m.download(ct["fileurl"], dest)
                    if ct.get("timemodified"):
                        os.utime(dest, (time.time(), ct["timemodified"]))
                    state[rel] = sig
                    new += 1
                except (MoodleError, urllib.error.URLError, OSError) as e:
                    print(f"    ! échec : {e}")

    if not dry:
        cdir.mkdir(parents=True, exist_ok=True)
        (cdir / "_plan_du_cours.md").write_text("\n".join(index) + "\n", encoding="utf-8")
    return new, skipped


def cmd_sync(cfg, args):
    m = Moodle(need(cfg, "url", "Lance d'abord `login`."),
               need(cfg, "token", "Lance d'abord `login`."))
    root = Path(args.dest).expanduser().resolve()
    root.mkdir(parents=True, exist_ok=True)
    state_file = root / STATE_NAME
    state = json.loads(state_file.read_text()) if state_file.exists() else {}
    courses = [c for c in get_courses(m) if matches(c, args.course)]
    if not courses:
        sys.exit("Aucun cours ne correspond.")
    tot_new = tot_skip = 0
    for c in courses:
        print(f"\n== {c.get('fullname')} ({c.get('shortname')})")
        n, s = sync_course(m, c, root, state, args.dry_run)
        tot_new += n
        tot_skip += s
        if not args.dry_run:
            state_file.write_text(json.dumps(state, indent=1), encoding="utf-8")
    verb = "à télécharger" if args.dry_run else "téléchargés"
    print(f"\nTerminé : {tot_new} fichier(s) {verb}, {tot_skip} déjà à jour, dans {root}")


# --------------------------------------------------------------------------- main

def main():
    ap = argparse.ArgumentParser(description="Récupère tes cours Moodle.")
    ap.add_argument("--url", help="Racine du Moodle, ex. https://moodle.exemple.fr")
    sub = ap.add_subparsers(dest="cmd", required=True)

    sub.add_parser("diagnose", help="Infos publiques du Moodle (mode de connexion)")

    lp = sub.add_parser("login", help="Obtenir et enregistrer un jeton")
    g = lp.add_mutually_exclusive_group()
    g.add_argument("--cas", action="store_true", help="Connexion via le CAS (défaut)")
    g.add_argument("--password", action="store_true", help="Connexion directe (comptes non-CAS)")
    g.add_argument("--paste", action="store_true", help="Coller l'URL moodlemobile:// du navigateur")
    g.add_argument("--token", help="Coller une clé de sécurité existante")
    lp.add_argument("--username", help="Identifiant ENT (sinon demandé)")

    sub.add_parser("courses", help="Lister tes cours")

    sp = sub.add_parser("sync", help="Télécharger les supports")
    sp.add_argument("--dest", default="cours", help="Dossier de destination (défaut : ./cours)")
    sp.add_argument("--course", action="append",
                    help="Id, nom court ou bout du nom d'un cours (répétable). Défaut : tous.")
    sp.add_argument("--dry-run", action="store_true", help="Montrer sans télécharger")

    args = ap.parse_args()
    cfg = load_config()
    if args.url:
        cfg["url"] = args.url.rstrip("/")
    try:
        {"diagnose": cmd_diagnose, "login": cmd_login, "courses": cmd_courses,
         "sync": cmd_sync}[args.cmd](cfg, args)
    except MoodleError as e:
        msg = str(e)
        if "invalidtoken" in msg:
            msg += "\nLe jeton a expiré : relance `login`."
        sys.exit(f"Erreur : {msg}")
    except urllib.error.URLError as e:
        sys.exit(f"Erreur réseau : {e}")
    except KeyboardInterrupt:
        sys.exit("\nInterrompu (relance `sync` : il reprend où il s'est arrêté).")


if __name__ == "__main__":
    main()
