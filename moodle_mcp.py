#!/usr/bin/env python3
"""
moodle_mcp.py - Serveur MCP (Streamable HTTP) pour réviser ses cours Moodle avec Claude.

Il réutilise moodle_fetch.py (même dossier) pour la connexion et le téléchargement.
Ne fait que LIRE sur Moodle. Il écrit seulement dans ton dossier de cours local.

Outils exposés :
  list_courses        tes cours Moodle
  course_outline      plan d'un cours (sections, activités, annonces, liens)
  sync_courses        télécharge / met à jour les supports (en arrière-plan)
  sync_status         avancement du téléchargement
  list_files          fichiers déjà téléchargés
  read_file           texte d'un support (PDF, diapos, Word, pages, texte), par morceaux
  search_files        recherche d'un mot dans tous les supports

Accès protégé par un secret dans l'URL : https://<ton-pc>.ts.net/<secret>/mcp
(Claude ne sait pas envoyer d'en-tête personnalisé pour un connecteur ; l'URL
secrète est donc la clé. Garde-la pour toi.)

Lancement :  python3 moodle_mcp.py --dest ~/cours --port 8765
Dépendances : pip install -r requirements.txt (mcp, uvicorn, pdfminer.six, pypdf)
"""

import argparse
import contextlib
import hashlib
import hmac
import io
import json
import logging
import re
import secrets
import sys
import threading
import time
import unicodedata
import zipfile
from pathlib import Path
from xml.etree import ElementTree as ET

sys.path.insert(0, str(Path(__file__).resolve().parent))
import moodle_fetch as mf  # noqa: E402

from mcp.server.mcpserver import MCPServer  # noqa: E402
from mcp.server.transport_security import TransportSecuritySettings  # noqa: E402
from mcp.types import ToolAnnotations  # noqa: E402

for _name in ("pdfminer", "pypdf"):  # avertissements de polices sans intérêt
    logging.getLogger(_name).setLevel(logging.ERROR)

READ = ToolAnnotations(readOnlyHint=True, openWorldHint=False)
TEXT_EXT = {".txt", ".md", ".csv", ".json", ".xml", ".yaml", ".yml", ".tex", ".c", ".h",
            ".cpp", ".hpp", ".py", ".java", ".js", ".ts", ".sql", ".sh", ".jl", ".php",
            ".rb", ".go", ".rs", ".asm", ".s", ".ml", ".hs", ".r", ".m", ".kt", ".css"}
DOC_EXT = TEXT_EXT | {".pdf", ".pptx", ".docx", ".odt", ".odp", ".html", ".htm"}

ROOT = Path("cours")
SYNC = {"running": False, "started": None, "finished": None, "log": [], "error": None}

mcp = MCPServer(
    name="moodle-cours",
    instructions=(
        "Accès aux cours Moodle de l'étudiant pour l'aider à réviser. "
        "Commence par list_files (ou sync_courses si rien n'est téléchargé), "
        "puis read_file pour lire un support. read_file renvoie le texte par morceaux : "
        "continue avec next_offset si besoin. search_files retrouve une notion."),
)


# --------------------------------------------------------------------------- helpers

def moodle():
    cfg = mf.load_config()
    if not cfg.get("url") or not cfg.get("token"):
        raise RuntimeError("Pas connecté à Moodle : lance `python3 moodle_fetch.py login` "
                           "sur le PC qui fait tourner le serveur.")
    return mf.Moodle(cfg["url"], cfg["token"])


def pick_courses(m, course):
    courses = mf.get_courses(m)
    if course:
        courses = [c for c in courses if mf.matches(c, [course])]
        if not courses:
            raise ValueError(f"Aucun cours ne correspond à « {course} ». Vois list_courses.")
    return courses


def safe_path(rel):
    """Chemin relatif au dossier de cours, sans possibilité d'en sortir."""
    p = (ROOT / rel).resolve()
    if p != ROOT and ROOT not in p.parents:
        raise ValueError("Chemin en dehors du dossier de cours.")
    if not p.is_file():
        raise FileNotFoundError(f"Fichier introuvable : {rel}. Vois list_files.")
    return p


def iter_files(course=None):
    want = mf._norm(course) if course else None
    for p in sorted(ROOT.rglob("*")):
        if not p.is_file() or any(part.startswith(".") for part in p.relative_to(ROOT).parts):
            continue
        rel = p.relative_to(ROOT).as_posix()
        if want and want not in mf._norm(rel.split("/")[0]):
            continue
        yield p, rel


# --------------------------------------------------------------------------- extraction

def _xml_text(data, tags_par, tag_text):
    """Texte des balises tag_text, avec saut de ligne à chaque tags_par."""
    out = []
    for el in ET.fromstring(data).iter():
        t = el.tag.rsplit("}", 1)[-1]
        if t in tags_par:
            out.append("\n")
        if t in tag_text and el.text:
            out.append(el.text)
        if t == "tab":
            out.append("\t")
    return re.sub(r"\n{3,}", "\n\n", "".join(out)).strip()


# Version de l'extraction : la changer rend obsolète le texte déjà en cache.
EXTRACT_VERSION = 2


def _pdf_pages_pdfminer(path):
    """pdfminer place les espaces selon l'écart réel entre les lettres.

    C'est ce qu'il faut pour les PDF LaTeX/Beamer : ils n'ont pas de caractère espace,
    et leur police T1 met un glyphe large à la place de l'espace, ce qui trompe pypdf
    (mots collés : « avecunecouche »).
    """
    from pdfminer.high_level import extract_pages
    from pdfminer.layout import LAParams, LTTextContainer
    params = LAParams(char_margin=2.0, word_margin=0.1, line_margin=0.5)
    for layout in extract_pages(str(path), laparams=params):
        blocks = [el.get_text().strip() for el in layout if isinstance(el, LTTextContainer)]
        yield "\n".join(b for b in blocks if b)


def _pdf_pages_pypdf(path):
    """Repli sans pdfminer : mode « layout » de pypdf, espaces multiples resserrés."""
    from pypdf import PdfReader
    for page in PdfReader(str(path)).pages:
        try:
            txt = page.extract_text(extraction_mode="layout") or ""
        except Exception:
            txt = page.extract_text() or ""
        lines = [re.sub(r"[ \t]{2,}", " ", ln).strip() for ln in txt.splitlines()]
        yield "\n".join(ln for ln in lines if ln)


def extract_pdf(p):
    readers = []
    try:
        import pdfminer  # noqa: F401
        readers.append(_pdf_pages_pdfminer)
    except ImportError:
        pass
    try:
        import pypdf  # noqa: F401
        readers.append(_pdf_pages_pypdf)
    except ImportError:
        pass
    if not readers:
        raise RuntimeError("Installe pdfminer.six (pip install -r requirements.txt) pour lire les PDF.")
    last_error = None
    for reader in readers:
        try:
            pages = [f"--- page {i} ---\n{t.strip()}" for i, t in enumerate(reader(p), 1)]
        except Exception as e:  # PDF abîmé ou chiffré : on essaie l'autre lecteur
            last_error = e
            continue
        text = "\n\n".join(pages)
        if len(re.sub(r"--- page \d+ ---|\s", "", text)) < 20:
            text += "\n\n[Peu ou pas de texte : PDF probablement scanné (images).]"
        return text
    raise RuntimeError(f"PDF illisible : {last_error}")


def extract(p):
    ext = p.suffix.lower()
    if ext == ".pdf":
        return extract_pdf(p)
    if ext == ".pptx":
        with zipfile.ZipFile(p) as z:
            names = sorted((n for n in z.namelist()
                            if re.match(r"ppt/slides/slide\d+\.xml$", n)),
                           key=lambda n: int(re.search(r"(\d+)", n.rsplit("/", 1)[1]).group(1)))
            parts = []
            for i, n in enumerate(names, 1):
                parts.append(f"--- diapo {i} ---\n" + _xml_text(z.read(n), {"p"}, {"t"}))
                notes = n.replace("slides/slide", "notesSlides/notesSlide")
                if notes in z.namelist():
                    nt = _xml_text(z.read(notes), {"p"}, {"t"})
                    if nt:
                        parts.append(f"[notes] {nt}")
        return "\n\n".join(parts)
    if ext == ".docx":
        with zipfile.ZipFile(p) as z:
            return _xml_text(z.read("word/document.xml"), {"p", "br"}, {"t"})
    if ext in (".odt", ".odp"):
        with zipfile.ZipFile(p) as z:
            return _xml_text(z.read("content.xml"), {"p", "h", "page", "line-break"}, {"p", "h", "span"})
    if ext in (".html", ".htm"):
        return mf.html_to_text(p.read_text(encoding="utf-8", errors="replace"))
    if ext in TEXT_EXT:
        return p.read_text(encoding="utf-8", errors="replace")
    raise ValueError(f"Format {ext or '(sans extension)'} non lisible en texte. "
                     f"Formats lus : {', '.join(sorted(DOC_EXT))}")


def cached_text(p):
    st = p.stat()
    key = hashlib.sha1(f"v{EXTRACT_VERSION}|{p}|{st.st_mtime_ns}|{st.st_size}".encode()).hexdigest()
    cache = ROOT / ".moodle-fetch-text" / f"{key}.txt"
    if cache.exists():
        return cache.read_text(encoding="utf-8")
    text = extract(p)
    cache.parent.mkdir(parents=True, exist_ok=True)
    cache.write_text(text, encoding="utf-8")
    return text


# --------------------------------------------------------------------------- outils

@mcp.tool(annotations=READ)
def list_courses() -> str:
    """Liste les cours Moodle de l'étudiant (id, nom court, nom complet)."""
    rows = [f"{c['id']}\t{c.get('shortname', '')}\t{c.get('fullname', '')}"
            for c in mf.get_courses(moodle())]
    return "id\tnom court\tnom complet\n" + "\n".join(rows)


@mcp.tool(annotations=READ)
def course_outline(course: str) -> str:
    """Plan d'un cours tel qu'il est sur Moodle : sections, activités, annonces, liens.

    course : id, nom court ou bout du nom du cours.
    """
    m = moodle()
    out = []
    for c in pick_courses(m, course):
        out.append(f"# {c.get('fullname')} ({c.get('shortname')}, id {c['id']})")
        if c.get("summary"):
            out.append(mf.html_to_text(c["summary"]))
        for si, sec in enumerate(m.call("core_course_get_contents", courseid=c["id"])):
            out.append(f"\n## {sec.get('name') or f'Section {si}'}")
            if sec.get("summary"):
                out.append(mf.html_to_text(sec["summary"]))
            for mod in sec.get("modules", []):
                if not mod.get("uservisible", True):
                    continue
                out.append(f"- [{mod.get('modname')}] {mod.get('name')}")
                desc = mf.html_to_text(mod.get("description"))
                if desc:
                    out.append("  " + desc.replace("\n", "\n  "))
                for ct in mod.get("contents") or []:
                    if ct.get("type") == "url":
                        out.append(f"  lien : {ct.get('fileurl')}")
                    elif ct.get("type") == "file":
                        out.append(f"  fichier : {ct.get('filename')}")
    return "\n".join(out)


def _sync_worker(course):
    try:
        m = moodle()
        state_file = ROOT / mf.STATE_NAME
        state = json.loads(state_file.read_text()) if state_file.exists() else {}
        for c in pick_courses(m, course):
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                n, s = mf.sync_course(m, c, ROOT, state, False)
            state_file.write_text(json.dumps(state, indent=1), encoding="utf-8")
            SYNC["log"].append(f"{c.get('shortname')} : {n} nouveau(x), {s} déjà à jour")
            for line in buf.getvalue().splitlines():
                if line.strip().startswith("!"):
                    SYNC["log"].append(f"  {line.strip()}")
    except Exception as e:
        SYNC["error"] = str(e)
    finally:
        SYNC["running"] = False
        SYNC["finished"] = time.strftime("%H:%M:%S")


@mcp.tool()
def sync_courses(course: str | None = None) -> str:
    """Télécharge ou met à jour les supports depuis Moodle (lecture seule sur Moodle).

    Tourne en arrière-plan : suis l'avancement avec sync_status.
    course : un cours (id, nom court ou bout du nom), ou rien pour tous.
    """
    if SYNC["running"]:
        return "Un téléchargement est déjà en cours. Vois sync_status."
    SYNC.update(running=True, started=time.strftime("%H:%M:%S"), finished=None,
                log=[], error=None)
    threading.Thread(target=_sync_worker, args=(course,), daemon=True).start()
    return "Téléchargement lancé. Vois sync_status dans quelques secondes."


@mcp.tool(annotations=READ)
def sync_status() -> str:
    """Avancement du dernier téléchargement lancé par sync_courses."""
    if not SYNC["started"]:
        return "Aucun téléchargement lancé depuis le démarrage du serveur."
    head = ("En cours" if SYNC["running"] else f"Terminé à {SYNC['finished']}") + \
        f" (lancé à {SYNC['started']})"
    lines = [head] + SYNC["log"]
    if SYNC["error"]:
        lines.append(f"Erreur : {SYNC['error']}")
    return "\n".join(lines)


@mcp.tool(annotations=READ)
def list_files(course: str | None = None) -> str:
    """Fichiers déjà téléchargés (chemin relatif, taille). course filtre sur le nom de dossier."""
    rows = [f"{rel}\t{p.stat().st_size // 1024} Ko" for p, rel in iter_files(course)]
    if not rows:
        return "Aucun fichier. Lance sync_courses d'abord."
    return f"{len(rows)} fichier(s) :\n" + "\n".join(rows)


@mcp.tool(annotations=READ)
def read_file(path: str, offset: int = 0, max_chars: int = 20000) -> str:
    """Texte d'un support téléchargé (PDF, pptx, docx, odt/odp, html, texte, code).

    path : chemin donné par list_files. Le texte est renvoyé par morceaux de max_chars
    caractères (40000 au plus) : rappelle avec offset=next_offset pour la suite.
    """
    p = safe_path(path)
    text = cached_text(p)
    max_chars = max(1000, min(int(max_chars), 40000))
    offset = max(0, int(offset))
    chunk = text[offset:offset + max_chars]
    end = offset + len(chunk)
    tail = (f"\n\n[suite : next_offset={end}, total={len(text)} caractères]"
            if end < len(text) else "\n\n[fin du document]")
    return chunk + tail


@mcp.tool(annotations=READ)
def search_files(query: str, course: str | None = None, max_results: int = 20) -> str:
    """Cherche un mot ou une expression (sans tenir compte des accents) dans les supports.

    Renvoie le fichier, la position (offset pour read_file) et un extrait.
    """
    q = mf._norm(query).strip()
    if len(q) < 2:
        raise ValueError("Requête trop courte.")
    hits, skipped = [], 0
    for p, rel in iter_files(course):
        if p.suffix.lower() not in DOC_EXT:
            continue
        try:
            text = cached_text(p)
        except Exception:
            skipped += 1
            continue
        # _norm garde la même longueur que le texte d'origine pour les lettres courantes
        norm = "".join(mf._norm(ch) or " " for ch in text)
        start = 0
        while len(hits) < max_results:
            i = norm.find(q, start)
            if i < 0:
                break
            snip = text[max(0, i - 150): i + len(q) + 150].replace("\n", " ")
            hits.append(f"{rel} (offset {max(0, i - 500)}) : …{snip}…")
            start = i + len(q)
        if len(hits) >= max_results:
            break
    if not hits:
        return f"Aucun résultat pour « {query} »." + \
            (f" ({skipped} fichier(s) illisible(s))" if skipped else "")
    return "\n\n".join(hits)


# --------------------------------------------------------------------------- HTTP + secret

class SecretPath:
    """N'accepte que /<secret>/... (ou l'en-tête Authorization: Bearer <secret>)."""

    def __init__(self, app, secret):
        self.app, self.secret = app, secret
        self.prefix = f"/{secret}"

    async def __call__(self, scope, receive, send):
        if scope["type"] != "http":
            return await self.app(scope, receive, send)
        path = scope.get("path", "")
        ok = False
        if path == self.prefix or path.startswith(self.prefix + "/"):
            ok = hmac.compare_digest(path[:len(self.prefix)], self.prefix)
            if ok:
                scope = dict(scope, path=path[len(self.prefix):] or "/")
                scope.pop("raw_path", None)
        else:
            auth = dict(scope.get("headers") or []).get(b"authorization", b"").decode()
            ok = hmac.compare_digest(auth, f"Bearer {self.secret}")
        if not ok:
            await send({"type": "http.response.start", "status": 404,
                        "headers": [(b"content-type", b"text/plain")]})
            return await send({"type": "http.response.body", "body": b"Not found"})
        return await self.app(scope, receive, send)


def get_secret(new=False):
    cfg = {}
    if mf.CONFIG_PATH.exists():
        cfg = json.loads(mf.CONFIG_PATH.read_text(encoding="utf-8"))
    if new or not cfg.get("mcp_secret"):
        cfg["mcp_secret"] = secrets.token_urlsafe(32)
        mf.save_config(cfg, "Secret du serveur MCP")
    return cfg["mcp_secret"]


def build_app(secret):
    app = mcp.streamable_http_app(
        stateless_http=True, json_response=True,
        # Le secret protège déjà l'accès ; le Host est celui de Tailscale Funnel.
        transport_security=TransportSecuritySettings(enable_dns_rebinding_protection=False))
    return SecretPath(app, secret)


def main():
    global ROOT
    ap = argparse.ArgumentParser(description="Serveur MCP pour tes cours Moodle.")
    ap.add_argument("--dest", default="~/cours", help="Dossier des cours (défaut ~/cours)")
    ap.add_argument("--port", type=int, default=8765)
    ap.add_argument("--host", default="127.0.0.1",
                    help="Laisse 127.0.0.1 : Tailscale Funnel vient en local")
    ap.add_argument("--public-host", default="TON-PC.TON-RESEAU.ts.net",
                    help="Nom Tailscale du PC, pour afficher l'URL du connecteur")
    ap.add_argument("--new-secret", action="store_true", help="Changer le secret (révoque l'ancien)")
    args = ap.parse_args()

    ROOT = Path(args.dest).expanduser().resolve()
    ROOT.mkdir(parents=True, exist_ok=True)
    secret = get_secret(args.new_secret)

    import uvicorn
    print(f"Dossier des cours : {ROOT}")
    print("URL du connecteur à coller dans Claude (garde-la secrète) :")
    print(f"  https://{args.public_host}/{secret}/mcp\n")
    uvicorn.run(build_app(secret), host=args.host, port=args.port, log_level="warning")


if __name__ == "__main__":
    main()
