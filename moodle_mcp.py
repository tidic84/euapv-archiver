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
  pdf_to_text         texte brut d'un PDF (ou d'un PDF dans un .zip), pages au choix
  save_pdf_text       écrit ce texte brut dans un .txt à côté du PDF
  list_archive        contenu d'une archive .zip (noms, tailles, texte ou binaire)
  read_archive_file   texte d'un fichier rangé dans un .zip, sans tout extraire
  extract_archive     extrait un .zip sur le disque (pour copier/lancer les fichiers)
  local_path          chemin absolu d'un fichier sur le PC qui fait tourner le serveur
  download_link       lien de téléchargement temporaire (fichier, .zip ou fichier d'un .zip)
  read_binary         contenu brut en base64 par morceaux, à reconstituer ailleurs
  timetable           emploi du temps d'une semaine (celui de l'appli, matières masquées exclues)
  upcoming_evaluations  évaluations (contrôles, examens, oraux) des prochains jours
  list_mails / read_mail / search_mails  boîte mail de la fac (si Agora garde le mot de passe)

Accès protégé par un secret dans l'URL : https://<ton-pc>.ts.net/<secret>/mcp
(Claude ne sait pas envoyer d'en-tête personnalisé pour un connecteur ; l'URL
secrète est donc la clé. Garde-la pour toi.)

Lancement :  python3 moodle_mcp.py --dest ~/cours --port 8765
Dépendances : pip install -r requirements.txt (mcp, uvicorn, pdfminer.six, pypdf)
"""

import argparse
import contextlib
import hashlib
import email
import email.header
import email.policy
import email.utils
import hmac
import imaplib
import io
import json
import logging
import os
import re
import secrets
import sys
import threading
import time
import unicodedata
import urllib.parse
import urllib.request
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
LOCAL_WRITE = ToolAnnotations(readOnlyHint=False, destructiveHint=False,
                              idempotentHint=True, openWorldHint=False)
TEXT_EXT = {".txt", ".md", ".csv", ".tsv", ".json", ".ipynb", ".xml", ".yaml", ".yml",
            ".tex", ".c", ".h", ".ini", ".cfg", ".toml", ".log", ".dat",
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
        "continue avec next_offset si besoin. search_files retrouve une notion. "
        "pdf_to_text donne le texte brut d'un PDF (pages au choix, avec ou sans repères "
        "de page, aussi pour un PDF rangé dans un .zip) et save_pdf_text l'écrit dans un "
        "fichier .txt à côté du PDF. "
        "timetable donne l'emploi du temps de la semaine et upcoming_evaluations les "
        "prochaines évaluations, pour planifier les révisions. list_mails, search_mails et "
        "read_mail lisent la boîte mail de la fac (sans rien marquer comme lu). "
        "Archives .zip (TP, données, modèles) : list_archive montre leur contenu, "
        "read_archive_file lit un fichier texte ou un support rangé dedans (code, csv, "
        "notebook, pdf...) sans rien extraire ; les fichiers binaires (images, modèles, "
        "données compressées) ne sont jamais renvoyés en texte. Pour s'en servir en local "
        "(les copier, lancer le code du TP) depuis une AUTRE machine, download_link donne "
        "un lien temporaire à récupérer avec curl (une archive entière, ou un seul fichier "
        "dedans avec member), avec son sha256 ; si curl est impossible, read_binary renvoie "
        "le contenu en base64 par morceaux (offset, next_offset) à recoller dans l'ordre. "
        "Sur la machine du serveur elle-même, extract_archive extrait le .zip et donne le "
        "chemin absolu de chaque fichier, et local_path le chemin de n'importe quel fichier."),
)


# --------------------------------------------------------------------------- helpers

def moodle():
    cfg = mf.load_config()
    if not cfg.get("url") or not cfg.get("token"):
        # Sinon, le compte Moodle connecté dans Agora (même PC).
        agora = app_config()
        if agora.get("moodle_url") and agora.get("token"):
            cfg = {"url": agora["moodle_url"], "token": agora["token"]}
    if not cfg.get("url") or not cfg.get("token"):
        raise RuntimeError("Pas connecté à Moodle : connecte-toi dans Agora (ou lance "
                           "`python3 moodle_fetch.py login`) sur le PC qui fait tourner le serveur.")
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
    if ext == ".zip":
        return ("Archive .zip : son contenu est listé ci-dessous. Lis un fichier avec "
                "read_archive_file, ou extrais-la avec extract_archive.\n\n"
                + archive_listing(p))
    raise ValueError(f"Format {ext or '(sans extension)'} non lisible en texte. "
                     f"Formats lus : {', '.join(sorted(DOC_EXT))}. "
                     "local_path donne son chemin sur le PC pour l'ouvrir autrement.")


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
    return (f"{len(rows)} fichier(s), dans {ROOT} sur le PC du serveur :\n"
            + "\n".join(rows))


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
    saved = _saved_index()  # .txt écrits par save_pdf_text : le PDF est déjà cherché
    for p, rel in iter_files(course):
        if p.suffix.lower() not in DOC_EXT or (rel in saved and _is_our_txt(p, rel, saved)):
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


# --------------------------------------------------------------------------- PDF -> texte brut
#
# Même extraction que read_file (pdfminer, repli pypdf, cache), mais page par page :
# on choisit les pages, on garde ou non les repères de page, et save_pdf_text écrit le
# résultat dans un .txt à côté du PDF (que download_link peut ensuite envoyer ailleurs).

_PAGE_RE = re.compile(r"^--- page (\d+) ---$", re.M)
_SCAN_NOTE = "[Peu ou pas de texte : PDF probablement scanné (images).]"
SAVED_TXT_INDEX = ".moodle-fetch-text/pdf-texte-ecrits.json"


def _pdf_source(path, member=None):
    """Chemin du PDF (fichier de cours ou PDF rangé dans un .zip) et son nom."""
    if member:
        zp = safe_path(path)
        if not zipfile.is_zipfile(zp):
            raise ValueError(f"{path} n'est pas une archive .zip : enlève member.")
        with zipfile.ZipFile(zp) as z:
            info = find_member(z, member)
            if info.file_size > ZIP_MAX_DOC:
                raise ValueError(f"{info.filename} fait {_human(info.file_size)} : trop gros "
                                 "pour être lu ici : récupère-le avec download_link.")
            src = materialize(zp, z, info)
        name = Path(info.filename).name
    else:
        src = safe_path(path)
        name = src.name
    with open(src, "rb") as f:
        head = f.read(1024)
    if b"%PDF" not in head:
        raise ValueError(f"{name} n'est pas un PDF. read_file lit les autres formats.")
    return src, name


def pdf_pages(p):
    """Texte de chaque page (la page 1 en premier) et si le PDF semble scanné."""
    text = cached_text(p)
    scanned = _SCAN_NOTE in text
    parts = _PAGE_RE.split(text.replace(_SCAN_NOTE, ""))
    # parts = [avant, "1", texte de la page 1, "2", texte de la page 2, …]
    return [parts[i + 1].strip() for i in range(1, len(parts) - 1, 2)], scanned


def parse_pages(spec, n):
    """« 3 », « 2-5 », « 1,4,7-9 », « 10- » -> liste de numéros de page (1 = première)."""
    if spec is None or not str(spec).strip():
        return list(range(1, n + 1))
    s = re.sub(r"\s*-\s*", "-", str(spec).strip().lower().replace("à", "-"))
    out = []
    for part in re.split(r"[,;\s]+", s):
        if not part:
            continue
        m = re.fullmatch(r"(\d*)-(\d*)", part)
        if m and (m[1] or m[2]):
            a, b = int(m[1] or 1), int(m[2] or n)
        elif part.isdigit():
            a = b = int(part)
        else:
            raise ValueError(f"Pages « {spec} » incomprises. Exemples : \"3\", \"2-5\", "
                             "\"1,4,7-9\", \"10-\".")
        if a < 1 or a > b:
            raise ValueError(f"Plage de pages « {part} » invalide.")
        if a > n:
            raise ValueError(f"Le PDF n'a que {n} page(s).")
        out.extend(range(a, min(b, n) + 1))
    return list(dict.fromkeys(out))


def _ranges(nums):
    """[1, 2, 3, 7] -> « 1-3, 7 »."""
    out, start, prev = [], None, None
    for x in nums + [None]:
        if start is not None and x == prev + 1:
            prev = x
            continue
        if start is not None:
            out.append(str(start) if start == prev else f"{start}-{prev}")
        start = prev = x
    return ", ".join(out)


def pdf_text(path, member=None, pages=None, page_numbers=True):
    src, name = _pdf_source(path, member)
    texts, scanned = pdf_pages(src)
    n = len(texts)
    if n == 0:
        raise ValueError(f"{name} : aucune page lisible.")
    wanted = parse_pages(pages, n)
    if page_numbers:
        body = "\n\n".join(f"--- page {i} ---\n{texts[i - 1]}" for i in wanted)
    else:
        body = "\n\n".join(texts[i - 1] for i in wanted if texts[i - 1])
    sel = "toutes les pages" if len(wanted) == n and wanted == list(range(1, n + 1)) \
        else f"page{'s' if len(wanted) > 1 else ''} {_ranges(wanted)}"
    info = f"{name} : {n} page(s), {sel}"
    if scanned or len(re.sub(r"\s", "", body)) < 20:
        info += (" ; peu ou pas de texte : PDF probablement scanné (images), "
                 "le texte n'est pas reconnu (pas d'OCR)")
    return body, info, src, name, wanted, n


def _saved_index():
    """{chemin relatif: sha256 du contenu écrit} pour les .txt écrits par save_pdf_text."""
    f = ROOT / SAVED_TXT_INDEX
    try:
        data = json.loads(f.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    return data if isinstance(data, dict) else {}


def _remember_saved(rel, digest):
    idx = _saved_index()
    idx[rel] = digest
    f = ROOT / SAVED_TXT_INDEX
    f.parent.mkdir(parents=True, exist_ok=True)
    f.write_text(json.dumps(idx, ensure_ascii=False, sort_keys=True), encoding="utf-8")


def _is_our_txt(out, rel, idx=None):
    """Vrai seulement si le fichier est encore exactement celui écrit par save_pdf_text
    (pas un fichier mis à la même place ensuite, par Moodle ou à la main)."""
    idx = _saved_index() if idx is None else idx
    want = idx.get(rel)
    if not want or not out.is_file():
        return False
    return hashlib.sha256(out.read_bytes()).hexdigest() == want


@mcp.tool(annotations=READ)
def pdf_to_text(path: str, member: str | None = None, pages: str | None = None,
                page_numbers: bool = True, offset: int = 0, max_chars: int = 20000) -> str:
    """Texte brut d'un PDF de cours, ou d'un PDF rangé dans un .zip, page par page.

    path : chemin donné par list_files. member : un PDF dans l'archive .zip (vois
    list_archive), ou rien. pages : pages voulues, par ex. "3", "2-5", "1,4,7-9" ou
    "10-" ; par défaut tout le PDF. page_numbers=false enlève les repères
    « --- page N --- » (pages séparées par une ligne vide). Texte par morceaux de
    max_chars (40000 au plus) : rappelle avec offset=next_offset et les mêmes pages.
    Un PDF scanné (images) ne donne pas de texte : pas d'OCR.
    Pour en faire un fichier .txt, utilise save_pdf_text.
    """
    body, info, *_ = pdf_text(path, member, pages, page_numbers)
    max_chars = max(1000, min(int(max_chars), 40000))
    offset = max(0, int(offset))
    chunk = body[offset:offset + max_chars]
    end = offset + len(chunk)
    tail = (f"\n\n[suite : next_offset={end}, total={len(body)} caractères]"
            if end < len(body) else "\n\n[fin du texte]")
    return f"[{info}]\n\n" + chunk + tail


@mcp.tool(annotations=LOCAL_WRITE)
def save_pdf_text(path: str, member: str | None = None, pages: str | None = None,
                  page_numbers: bool = False) -> str:
    """Écrit le texte brut d'un PDF dans un fichier .txt (UTF-8) à côté du PDF, sur le
    PC du serveur : « cours.pdf » donne « cours.pdf.txt » ; un PDF rangé dans
    « TP4.zip » donne « TP4 - sujet.pdf.txt » à côté de l'archive. Ne remplace qu'un
    .txt écrit par cet outil (jamais un fichier venu de Moodle ou fait à la main).

    path, member, pages : comme pdf_to_text. page_numbers : garder les repères
    « --- page N --- » (non par défaut, pour un texte brut). Le fichier apparaît dans
    list_files ; download_link l'envoie sur une autre machine.
    """
    body, info, src, name, wanted, n = pdf_text(path, member, pages, page_numbers)
    folder = safe_path(path).parent
    base = f"{Path(path).stem} - {name}" if member else name
    if len(wanted) != n or wanted != list(range(1, n + 1)):
        base += f" (pages {_ranges(wanted).replace(', ', ',')})"
    out = folder / (base + ".txt")
    rel = out.relative_to(ROOT).as_posix()
    if out.exists() and not _is_our_txt(out, rel):
        raise ValueError(f"{rel} existe déjà et n'a pas été écrit par cet outil (ou a "
                         "changé depuis) : rien n'est remplacé.")
    data = (body + "\n").encode("utf-8")
    tmp = out.with_name(out.name + ".part")
    tmp.write_bytes(data)
    tmp.replace(out)
    _remember_saved(rel, hashlib.sha256(data).hexdigest())
    return (f"Texte écrit ({len(body)} caractères ; {info}).\n"
            f"Fichier : {rel}\nChemin sur le PC du serveur : {out}\n"
            "download_link donne un lien pour le récupérer ailleurs.")


# --------------------------------------------------------------------------- archives .zip
#
# Les TP arrivent souvent en .zip (code, données, images, modèles). On peut en voir le
# contenu et lire un fichier texte sans rien extraire ; pour s'en servir en local, on
# extrait l'archive sur le disque et on donne les chemins absolus. Rien de binaire
# n'est jamais renvoyé en texte.

ZIP_MAX_ENTRIES = 20000
ZIP_MAX_TOTAL = 4 * 1024 ** 3           # 4 Go une fois extraite
ZIP_MAX_RATIO = 200                     # au-delà : bombe de décompression probable
ZIP_MAX_DOC = 100 * 1024 ** 2           # 100 Mo pour un support lu dans l'archive
ZIP_MAX_TEXT = 20 * 1024 ** 2           # 20 Mo pour un fichier texte lu dans l'archive


def _human(n):
    for unit in ("o", "Ko", "Mo", "Go"):
        if n < 1024 or unit == "Go":
            return f"{n:.0f} {unit}" if unit == "o" else f"{n:.1f} {unit}"
        n /= 1024


def safe_any(rel):
    """Fichier ou dossier relatif au dossier de cours, sans possibilité d'en sortir."""
    p = (ROOT / rel).resolve()
    if p != ROOT and ROOT not in p.parents:
        raise ValueError("Chemin en dehors du dossier de cours.")
    if not p.exists():
        raise FileNotFoundError(f"Introuvable : {rel}. Vois list_files.")
    return p


def open_zip(path):
    p = safe_path(path)
    if not zipfile.is_zipfile(p):
        raise ValueError(f"{path} n'est pas une archive .zip lisible.")
    return p, zipfile.ZipFile(p)


def _is_dir(info):
    return info.is_dir() or info.filename.endswith("/")


def _skip_member(name):
    """Fichiers parasites des archives faites sur Mac."""
    return name.startswith("__MACOSX/") or name.rsplit("/", 1)[-1] in (".DS_Store", "Thumbs.db")


def _looks_text(sample):
    if b"\x00" in sample:
        return False
    try:
        sample.decode("utf-8")
        return True
    except UnicodeDecodeError as e:
        # Un caractère coupé en fin d'échantillon n'est pas une erreur.
        if e.start >= len(sample) - 3:
            return True
    try:
        sample.decode("cp1252")
        return not re.search(rb"[\x01-\x08\x0e-\x1f]", sample)
    except UnicodeDecodeError:
        return False


def member_kind(z, info):
    """'texte', 'support' (pdf, docx…) ou 'binaire'."""
    ext = Path(info.filename).suffix.lower()
    if ext in TEXT_EXT:
        return "texte"
    if ext in DOC_EXT:
        return "support"
    if ext in (".zip",):
        return "archive"
    if info.file_size == 0:
        return "texte"
    with z.open(info) as f:
        return "texte" if _looks_text(f.read(8192)) else "binaire"


def archive_listing(p, max_rows=400):
    with zipfile.ZipFile(p) as z:
        infos = [i for i in z.infolist() if not _is_dir(i) and not _skip_member(i.filename)]
        total = sum(i.file_size for i in infos)
        rows = []
        for i in infos[:max_rows]:
            try:
                kind = member_kind(z, i)
            except Exception:
                kind = "illisible"
            rows.append(f"{i.filename}\t{_human(i.file_size)}\t{kind}")
    head = f"{len(infos)} fichier(s), {_human(total)} une fois extraits"
    more = f"\n… et {len(infos) - max_rows} autre(s)" if len(infos) > max_rows else ""
    return head + " :\nchemin dans l'archive\ttaille\ttype\n" + "\n".join(rows) + more


def find_member(z, member):
    infos = [i for i in z.infolist() if not _is_dir(i)]
    want = member.strip().lstrip("/").replace("\\", "/")
    for i in infos:
        if i.filename == want:
            return i
    low = want.lower()
    cands = [i for i in infos if i.filename.lower() == low
             or i.filename.lower().endswith("/" + low)]
    if len(cands) == 1:
        return cands[0]
    if len(cands) > 1:
        raise ValueError(f"Plusieurs fichiers correspondent à « {member} » : "
                         + ", ".join(c.filename for c in cands[:10]) + ". Donne le chemin complet.")
    raise FileNotFoundError(f"« {member} » n'est pas dans l'archive. Vois list_archive.")


def _check_bomb(infos):
    if len(infos) > ZIP_MAX_ENTRIES:
        raise ValueError(f"Archive trop grosse ({len(infos)} fichiers).")
    total = sum(i.file_size for i in infos)
    if total > ZIP_MAX_TOTAL:
        raise ValueError(f"Archive trop grosse une fois extraite ({_human(total)}).")
    for i in infos:
        if i.file_size > 10 * 1024 ** 2 and i.file_size > ZIP_MAX_RATIO * max(i.compress_size, 1):
            raise ValueError(f"{i.filename} gonfle de façon anormale à l'extraction : refusé.")
    return total


def materialize(zpath, z, info):
    """Copie un fichier de l'archive dans le cache (une seule fois) et renvoie son chemin."""
    _check_bomb([info])
    st = zpath.stat()
    key = hashlib.sha1(f"{zpath}|{st.st_mtime_ns}|{info.filename}".encode()).hexdigest()
    out = ROOT / ".moodle-fetch-text" / "zip" / key / Path(info.filename).name
    if not out.exists():
        out.parent.mkdir(parents=True, exist_ok=True)
        tmp = out.with_name(out.name + ".part")
        with z.open(info) as src, open(tmp, "wb") as dst:
            for block in iter(lambda: src.read(1 << 20), b""):
                dst.write(block)
        tmp.replace(out)
    return out


def member_text(zpath, z, info):
    kind = member_kind(z, info)
    if kind == "binaire" or kind == "archive":
        raise ValueError(
            f"{info.filename} est un fichier {'zip' if kind == 'archive' else 'binaire'} "
            f"({_human(info.file_size)}) : il n'est pas renvoyé en texte. "
            "Récupère-le avec download_link (ou read_binary), ou extract_archive sur le "
            "PC du serveur.")
    _check_bomb([info])
    if kind == "texte":
        if info.file_size > ZIP_MAX_TEXT:
            raise ValueError(f"{info.filename} fait {_human(info.file_size)} : trop gros pour "
                             "être lu ici : récupère-le avec download_link.")
        data = z.read(info)
        try:
            return data.decode("utf-8")
        except UnicodeDecodeError:
            return data.decode("cp1252", errors="replace")
    # Support (pdf, docx, pptx…) : extrait à part dans le cache, puis lu comme les autres.
    if info.file_size > ZIP_MAX_DOC:
        raise ValueError(f"{info.filename} fait {_human(info.file_size)} : trop gros pour être "
                         "lu ici : récupère-le avec download_link.")
    out = materialize(zpath, z, info)
    return cached_text(out)


def _extract_dest(zpath, dest):
    """Dossier d'extraction : à côté de l'archive par défaut, sinon dans le dossier de
    cours ou dans le dossier personnel (jamais dans un dossier caché)."""
    if not dest:
        return zpath.with_suffix("")
    raw = Path(dest).expanduser()
    target = (raw if raw.is_absolute() else ROOT / raw).resolve()
    home = Path.home().resolve()
    allowed = [ROOT, home]
    base = next((b for b in allowed if target == b or b in target.parents), None)
    if base is None:
        raise ValueError(f"Dossier refusé : {target}. Choisis un dossier dans {ROOT} "
                         f"ou dans {home}.")
    if target == base:
        raise ValueError("Donne un sous-dossier, pas la racine elle-même.")
    if any(part.startswith(".") for part in target.relative_to(base).parts):
        raise ValueError("Pas d'extraction dans un dossier caché (nom qui commence par un point).")
    return target


@mcp.tool(annotations=READ)
def list_archive(path: str) -> str:
    """Contenu d'une archive .zip téléchargée : chemin de chaque fichier, taille, et
    type (texte, support lisible, binaire). Rien n'est extrait.

    path : chemin de l'archive donné par list_files.
    """
    zpath, z = open_zip(path)
    z.close()
    return f"{path}\n" + archive_listing(zpath)


@mcp.tool(annotations=READ)
def read_archive_file(path: str, member: str, offset: int = 0, max_chars: int = 20000) -> str:
    """Texte d'un fichier rangé dans une archive .zip, sans l'extraire : code, csv,
    notebook, txt… et aussi pdf, pptx, docx. Les binaires (images, modèles, données
    compressées) sont refusés : utilise extract_archive pour eux.

    path : l'archive (chemin de list_files). member : chemin dans l'archive (vois
    list_archive), ou juste le nom du fichier s'il est unique. Texte par morceaux de
    max_chars (40000 au plus) : rappelle avec offset=next_offset pour la suite.
    """
    zpath, z = open_zip(path)
    with z:
        info = find_member(z, member)
        text = member_text(zpath, z, info)
    max_chars = max(1000, min(int(max_chars), 40000))
    offset = max(0, int(offset))
    chunk = text[offset:offset + max_chars]
    end = offset + len(chunk)
    tail = (f"\n\n[suite : next_offset={end}, total={len(text)} caractères]"
            if end < len(text) else "\n\n[fin du fichier]")
    return f"[{info.filename}]\n" + chunk + tail


@mcp.tool(annotations=LOCAL_WRITE)
def extract_archive(path: str, dest: str | None = None) -> str:
    """Extrait une archive .zip sur le PC du serveur et donne le chemin absolu de chaque
    fichier, pour les copier ou lancer le code du TP en local. Ne remplace jamais un
    fichier qui existe déjà (il est gardé tel quel et signalé).

    path : l'archive (chemin de list_files).
    dest : dossier où extraire. Par défaut, un dossier du même nom à côté de l'archive
    (ses fichiers apparaissent alors dans list_files). Sinon un chemin relatif au dossier
    de cours, ou un chemin absolu dans le dossier personnel (pas de dossier caché).
    """
    zpath, z = open_zip(path)
    with z:
        infos = [i for i in z.infolist() if not _skip_member(i.filename)]
        files = [i for i in infos if not _is_dir(i)]
        total = _check_bomb(files)
        target = _extract_dest(zpath, dest)
        written, kept = [], []
        for i in files:
            out = (target / i.filename).resolve()
            if target not in out.parents:  # « ../ » ou chemin absolu dans l'archive
                raise ValueError(f"Chemin dangereux dans l'archive : {i.filename}. Rien de plus "
                                 "n'est extrait.")
            if out.exists():
                kept.append(out)
                continue
            out.parent.mkdir(parents=True, exist_ok=True)
            tmp = out.with_name(out.name + ".part")
            with z.open(i) as src, open(tmp, "wb") as dst:
                for block in iter(lambda: src.read(1 << 20), b""):
                    dst.write(block)
            tmp.replace(out)
            written.append(out)
    lines = [f"Archive extraite dans {target} ({len(written)} fichier(s) écrits, "
             f"{_human(total)} au total) :"]
    lines += [f"{o}\t{_human(o.stat().st_size)}" for o in written[:400]]
    if len(written) > 400:
        lines.append(f"… et {len(written) - 400} autre(s)")
    if kept:
        lines.append(f"\nDéjà présents, gardés tels quels ({len(kept)}) :")
        lines += [str(o) for o in kept[:100]]
    lines.append("\nCes chemins sont ceux du PC qui fait tourner le serveur Agora.")
    return "\n".join(lines)


@mcp.tool(annotations=READ)
def local_path(path: str = "") -> str:
    """Chemin absolu d'un fichier ou dossier de cours sur le PC qui fait tourner le
    serveur, pour qu'une session locale puisse le copier ou l'ouvrir. Sans path : le
    dossier de cours lui-même.

    path : chemin donné par list_files (fichier ou dossier).
    """
    p = safe_any(path) if path else ROOT
    if p.is_dir():
        n = sum(1 for f in p.rglob("*") if f.is_file())
        return f"{p}\t(dossier, {n} fichier(s))"
    info = f"{p}\t{_human(p.stat().st_size)}"
    if p.suffix.lower() == ".zip":
        info += "\t(archive : vois list_archive ou extract_archive)"
    return info


# --------------------------------------------------------------------------- envoi de fichiers
#
# Pour une session Claude qui tourne sur une AUTRE machine (elle passe par l'adresse
# Tailscale) : un lien de téléchargement temporaire (le plus simple, un seul curl même
# pour 50 Mo), ou le contenu brut par morceaux en base64 si elle ne peut rien télécharger.

PUBLIC_HOST = ""        # nom Tailscale du PC (--public-host)
LOCAL_PORT = 8765
SECRET = ""
DOWNLOADS = {}          # jeton -> (chemin, nom, expiration)
DOWNLOAD_TTL = 3600
CHUNK_DEFAULT = 48 * 1024
CHUNK_MAX = 512 * 1024
_SHA_CACHE = {}


def source_file(path, member=None):
    """Fichier de cours, ou fichier rangé dans une archive (copié dans le cache)."""
    p = safe_path(path)
    if not member:
        return p, p.name
    if not zipfile.is_zipfile(p):
        raise ValueError(f"{path} n'est pas une archive .zip : enlève member.")
    with zipfile.ZipFile(p) as z:
        info = find_member(z, member)
        return materialize(p, z, info), Path(info.filename).name


def sha256_of(p):
    st = p.stat()
    key = (str(p), st.st_mtime_ns, st.st_size)
    if key not in _SHA_CACHE:
        h = hashlib.sha256()
        with open(p, "rb") as f:
            for block in iter(lambda: f.read(1 << 20), b""):
                h.update(block)
        _SHA_CACHE[key] = h.hexdigest()
    return _SHA_CACHE[key]


@mcp.tool(annotations=READ)
def download_link(path: str, member: str | None = None) -> str:
    """Lien de téléchargement temporaire (1 h) d'un fichier de cours, d'une archive .zip
    entière ou d'un fichier rangé dedans, pour le récupérer sur une AUTRE machine avec
    curl. C'est le moyen à préférer pour les binaires et les gros fichiers.

    path : chemin donné par list_files. member : un fichier dans l'archive (vois
    list_archive), ou rien pour le fichier lui-même.
    """
    src, name = source_file(path, member)
    now = time.time()
    for k in [k for k, v in DOWNLOADS.items() if v[2] < now]:
        DOWNLOADS.pop(k, None)
    token = secrets.token_urlsafe(16)
    DOWNLOADS[token] = (src, name, now + DOWNLOAD_TTL)
    quoted = urllib.parse.quote(name)
    rel = f"/{SECRET}/download/{token}/{quoted}"
    size, digest = src.stat().st_size, sha256_of(src)
    lines = [f"{name} : {_human(size)}, sha256 {digest}"]
    if PUBLIC_HOST and "TON-PC" not in PUBLIC_HOST:
        lines.append(f"Lien (valable 1 h) : https://{PUBLIC_HOST}{rel}")
        lines.append(f"curl -fL -o '{name}' 'https://{PUBLIC_HOST}{rel}'")
    else:
        lines.append("Adresse Tailscale du serveur inconnue (Réglages › Serveur MCP dans Agora) : "
                     f"mets-la devant {rel}")
    lines.append(f"Sur le PC du serveur lui-même : http://127.0.0.1:{LOCAL_PORT}{rel}")
    lines.append("Vérifie ensuite avec sha256sum. Le lien contient le secret du connecteur : "
                 "ne le montre pas ailleurs.")
    return "\n".join(lines)


@mcp.tool(annotations=READ)
def read_binary(path: str, member: str | None = None, offset: int = 0,
                length: int = CHUNK_DEFAULT) -> str:
    """Contenu brut d'un fichier, en base64, par morceaux : pour reconstituer un binaire
    sur une autre machine quand download_link n'est pas utilisable (beaucoup d'appels
    pour un gros fichier). Décode chaque morceau et ajoute-le au fichier dans l'ordre,
    puis compare le sha256.

    path : chemin donné par list_files. member : un fichier dans l'archive, ou rien.
    offset : octet de départ. length : taille du morceau en octets (512 Kio au plus).
    """
    import base64
    src, name = source_file(path, member)
    size = src.stat().st_size
    offset = max(0, int(offset))
    length = max(1024, min(int(length), CHUNK_MAX))
    with open(src, "rb") as f:
        f.seek(offset)
        data = f.read(length)
    end = offset + len(data)
    return json.dumps({
        "name": name, "size": size, "sha256": sha256_of(src),
        "offset": offset, "next_offset": end if end < size else None,
        "done": end >= size, "base64": base64.b64encode(data).decode("ascii"),
    })


class Downloads:
    """Sert /download/<jeton>/<nom> (derrière le secret), en flux, sans tout charger."""

    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        path = scope.get("path", "") if scope["type"] == "http" else ""
        if not path.startswith("/download/"):
            return await self.app(scope, receive, send)
        token = path[len("/download/"):].split("/", 1)[0]
        entry = DOWNLOADS.get(token)
        if not entry or entry[2] < time.time() or not entry[0].is_file():
            await send({"type": "http.response.start", "status": 404,
                        "headers": [(b"content-type", b"text/plain")]})
            return await send({"type": "http.response.body",
                               "body": b"Lien inconnu ou expire : redemande download_link."})
        src, name = entry[0], entry[1]
        disp = "attachment; filename*=UTF-8''" + urllib.parse.quote(name)
        await send({"type": "http.response.start", "status": 200, "headers": [
            (b"content-type", b"application/octet-stream"),
            (b"content-length", str(src.stat().st_size).encode()),
            (b"content-disposition", disp.encode("latin-1")),
        ]})
        if scope.get("method") == "HEAD":
            return await send({"type": "http.response.body", "body": b""})
        with open(src, "rb") as f:
            while True:
                block = f.read(1 << 20)
                await send({"type": "http.response.body", "body": block,
                            "more_body": bool(block)})
                if not block:
                    break


# --------------------------------------------------------------------------- emploi du temps
#
# Le même que dans l'appli Agora : ses liens iCal, ses matières masquées et ses
# calendriers gardés sur le disque (export HYPERPLANNING de edt.univ-avignon.fr). Du lundi au
# vendredi, à l'heure de Paris.

DAY = 86400
TT_REFRESH = 3600
MONTHS = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août",
          "septembre", "octobre", "novembre", "décembre"]
WEEKDAYS = ["Lun.", "Mar.", "Mer.", "Jeu.", "Ven.", "Sam.", "Dim."]


def app_config_dir():
    """Dossier des réglages de l'appli (le même que dirs::config_dir() en Rust)."""
    env = os.environ.get("EUAPV_ARCHIVER_CONFIG")
    if env:
        return Path(env).expanduser().parent
    if sys.platform == "win32":
        base = Path(os.environ.get("APPDATA") or Path.home() / "AppData" / "Roaming")
    elif sys.platform == "darwin":
        base = Path.home() / "Library" / "Application Support"
    else:
        base = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    return base / "euapv-archiver"


def app_config():
    path = Path(os.environ["EUAPV_ARCHIVER_CONFIG"]).expanduser() if os.environ.get(
        "EUAPV_ARCHIVER_CONFIG") else app_config_dir() / "config.json"
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}


def _fold(s):
    s = unicodedata.normalize("NFD", s or "")
    return "".join(c for c in s if unicodedata.category(c) != "Mn").lower().strip()


def _days_from_civil(y, m, d):
    y -= m <= 2
    era = y // 400
    yoe = y - era * 400
    doy = (153 * (m - 3 if m > 2 else m + 9) + 2) // 5 + d - 1
    doe = yoe * 365 + yoe // 4 - yoe // 100 + doy
    return era * 146097 + doe - 719468


def _civil(secs):
    t = time.gmtime(secs)
    return t.tm_year, t.tm_mon, t.tm_mday


def _weekday(secs):
    return (secs // DAY + 3) % 7  # 0 = lundi


def _last_sunday(y, m):
    nxt = _days_from_civil(y + 1, 1, 1) if m == 12 else _days_from_civil(y, m + 1, 1)
    last = (nxt - 1) * DAY
    return last - ((_weekday(last) + 1) % 7) * DAY


def paris_offset(utc):
    """+2 h du dernier dimanche de mars au dernier dimanche d'octobre (1 h UTC), +1 h sinon."""
    y = _civil(utc)[0]
    return 7200 if _last_sunday(y, 3) + 3600 <= utc < _last_sunday(y, 10) + 3600 else 3600


def to_paris(utc):
    return utc + paris_offset(utc)


def from_paris(wall):
    return wall - paris_offset(wall - 3600)


def parse_ics_time(value):
    """Date iCal -> (instant UTC, journée entière ?). Sans « Z » : heure de Paris."""
    v = (value or "").strip()
    m = re.fullmatch(r"(\d{4})(\d{2})(\d{2})(?:T(\d{2})(\d{2})(\d{2})?(Z)?)?", v)
    if not m:
        return None
    y, mo, d = int(m[1]), int(m[2]), int(m[3])
    if not (1 <= mo <= 12 and 1 <= d <= 31):
        return None
    day = _days_from_civil(y, mo, d) * DAY
    if m[4] is None:
        return from_paris(day), True
    wall = day + int(m[4]) * 3600 + int(m[5]) * 60 + int(m[6] or 0)
    return (wall if m[7] else from_paris(wall)), False


def _ics_unescape(v):
    return re.sub(r"\\([\;,nN])", lambda x: "\n" if x[1] in "nN" else x[1], v)


def _field(desc, *keys):
    for line in desc.splitlines():
        if ":" not in line:
            continue
        k, v = line.split(":", 1)
        k = _fold(k)
        if v.strip() and any(k.startswith(key[:-1]) if key.endswith("*") else k == key for key in keys):
            return v.strip()
    return ""


def parse_ics(text):
    """Les créneaux d'un calendrier iCal (export HYPERPLANNING de l'université)."""
    if not text.lstrip("\ufeff").lstrip().startswith("BEGIN:VCALENDAR"):
        raise ValueError("ce lien ne renvoie pas un calendrier iCal")
    lines = re.sub(r"\r?\n[ \t]", "", text.lstrip("\ufeff")).splitlines()
    events, props = [], None
    for line in lines:
        name, sep, value = line.partition(":")
        if not sep:
            continue
        key, _, params = name.partition(";")
        key = key.upper()
        if key == "BEGIN" and value.strip() == "VEVENT":
            props = {}
        elif key == "END" and value.strip() == "VEVENT" and props is not None:
            ev = _build_event(props)
            if ev:
                events.append(ev)
            props = None
        elif props is not None and key not in props:
            props[key] = (params.upper(), value)
    return sorted(events, key=lambda e: (e["start"], e["end"]))


def _build_event(props):
    start = parse_ics_time(props.get("DTSTART", ("", ""))[1])
    if not start:
        return None
    start, all_day = start
    all_day = all_day or "VALUE=DATE" in props["DTSTART"][0] and "DATE-TIME" not in props["DTSTART"][0]
    end = parse_ics_time(props.get("DTEND", ("", ""))[1])
    end = end[0] if end and end[0] > start else start + (DAY if all_day else 3600)
    text = {k: _ics_unescape(v[1]) for k, v in props.items()}
    summary = text.get("SUMMARY", "").strip()
    desc = text.get("DESCRIPTION", "")
    subject = _field(desc, "matiere") or summary.split(" - ")[0].strip() or "Sans titre"
    return {
        "uid": text.get("UID", ""), "start": start, "end": end, "all_day": all_day,
        "summary": summary, "subject": subject, "kind": _field(desc, "type"),
        "group": _field(desc, "td", "groupe", "groupes"), "teacher": _field(desc, "enseignant*"),
        "room": _field(desc, "salle", "salles") or text.get("LOCATION", "").strip(),
        "memo": _field(desc, "memo"),
    }


def is_evaluation(ev):
    return any(_fold(ev["kind"]).startswith(w) for w in ("eval", "exam", "partiel", "controle"))


def _fetch_ics(link):
    link = link.strip()
    if link.startswith("file://"):
        from urllib.parse import urlparse, unquote
        path = unquote(urlparse(link).path)
        return Path(path.lstrip("/") if re.match(r"/[A-Za-z]:", path) else path).read_text(encoding="utf-8")
    if Path(link).is_file():
        return Path(link).read_text(encoding="utf-8")
    url = "https://" + link[len("webcal://"):] if link.startswith("webcal://") else link
    req = urllib.request.Request(url, headers={"User-Agent": "euapv-archiver-mcp"})
    with urllib.request.urlopen(req, timeout=60) as resp:
        return resp.read().decode("utf-8", errors="replace")


def _cache_file(link):
    return app_config_dir() / "emploi-du-temps" / (hashlib.sha256(link.strip().encode()).hexdigest()[:16] + ".ics")


def timetable_events():
    """Créneaux de tous les calendriers de l'appli, en semaine, sans les matières masquées.

    Un calendrier gardé depuis plus d'une heure est retéléchargé (en cas d'échec, l'ancienne
    version sert). Renvoie (créneaux, avertissements).
    """
    cfg = app_config()
    links = cfg.get("timetable_links") or []
    if not links:
        raise RuntimeError("Aucun emploi du temps : colle ton lien iCal dans l'appli "
                           "Agora (page Emploi du temps).")
    hidden = set(cfg.get("timetable_hidden") or [])
    events, warnings = [], []
    for link in links:
        cache = _cache_file(link)
        text = None
        if not cache.exists() or time.time() - cache.stat().st_mtime > TT_REFRESH:
            try:
                fresh = _fetch_ics(link)
                parse_ics(fresh)
                cache.parent.mkdir(parents=True, exist_ok=True)
                cache.write_text(fresh, encoding="utf-8")
                text = fresh
            except Exception as e:
                warnings.append(f"calendrier non mis à jour ({e})")
        if text is None and cache.exists():
            text = cache.read_text(encoding="utf-8")
        if text:
            for ev in parse_ics(text):
                dup = any((x["start"], x["end"]) == (ev["start"], ev["end"]) and
                          ((ev["uid"] and x["uid"] == ev["uid"]) or x["summary"] == ev["summary"])
                          for x in events)
                if not dup:
                    events.append(ev)
    _complete_subjects(events, cfg)
    events = [e for e in events if (e["all_day"] or _weekday(to_paris(e["start"])) < 5)
              and _fold(e["subject"]) not in hidden]
    return sorted(events, key=lambda e: (e["start"], e["end"])), warnings


def _complete_subjects(events, cfg):
    """L'export coupe les noms à 30 caractères : complétés avec les cours de l'archive."""
    root = Path(cfg.get("archive_dir") or Path.home() / "Documents" / "Archive e-uapv").expanduser()
    known = []
    for manifest in root.glob("*/*/_archive.json"):
        try:
            known.append(json.loads(manifest.read_text(encoding="utf-8")).get("fullname", ""))
        except (OSError, ValueError):
            pass
    for e in events:
        if len(e["subject"]) < 28:
            continue
        start = _fold(e["subject"])
        found = [n for n in known if _fold(n).startswith(start)]
        if len(found) == 1:
            full = found[0].split(" (")[0].strip()
            if len(full) > len(e["subject"].strip()):
                e["subject"] = full


def _hm(wall):
    s = wall % DAY
    return f"{s // 3600:02d}:{s % 3600 // 60:02d}"


def _day_label(wall):
    y, m, d = _civil(wall)
    return f"{WEEKDAYS[_weekday(wall)]} {d:02d}/{m:02d}"


def _event_line(e):
    when = "journée" if e["all_day"] else f"{_hm(to_paris(e['start']))}-{_hm(to_paris(e['end']))}"
    flag = "[ÉVALUATION] " if is_evaluation(e) else ""
    kind = "" if is_evaluation(e) else e["kind"]
    extra = " · ".join(x for x in (kind, e["room"], e["group"], e["teacher"], e["memo"]) if x)
    return f"  {when}  {flag}{e['subject']}" + (f"  ({extra})" if extra else "")


@mcp.tool(annotations=READ)
def timetable(week: int = 0) -> str:
    """Emploi du temps d'une semaine, du lundi au vendredi, à l'heure de Paris.

    week : 0 = cette semaine, 1 = la suivante, -1 = la précédente…
    Ce sont les cours de l'appli Agora (matières masquées exclues). Les
    évaluations (contrôles, examens, oraux) sont marquées [ÉVALUATION].
    """
    events, warnings = timetable_events()
    wall = to_paris(int(time.time()))
    monday = wall - wall % DAY - _weekday(wall) * DAY + int(week) * 7 * DAY
    (y1, m1, d1), (y2, m2, d2) = _civil(monday), _civil(monday + 4 * DAY)
    title = f"{d1} {MONTHS[m1 - 1]} – {d2} {MONTHS[m2 - 1]} {y2}" if (y1, m1) != (y2, m2) \
        else f"{d1} – {d2} {MONTHS[m1 - 1]} {y1}"
    out, evals = [], 0
    for i in range(5):
        day = monday + i * DAY
        todays = [e for e in events if (to_paris(e["start"]) < day + DAY and to_paris(e["end"]) > day)
                  if e["all_day"]] + \
                 [e for e in events if not e["all_day"] and day <= to_paris(e["start"]) < day + DAY]
        evals += sum(1 for e in todays if is_evaluation(e))
        out.append(_day_label(day))
        out.extend(_event_line(e) for e in todays) if todays else out.append("  (rien)")
    head = f"Semaine du {title}" + (f" — {evals} évaluation(s)" if evals else "")
    notes = [f"! {w}" for w in warnings]
    return "\n".join([head, *notes, "", *out])


@mcp.tool(annotations=READ)
def upcoming_evaluations(days: int = 30) -> str:
    """Évaluations (contrôles, examens, oraux, QCM…) des `days` prochains jours, avec date,
    horaire, salle et mémo, pour planifier les révisions.
    """
    events, warnings = timetable_events()
    now = int(time.time())
    horizon = now + max(1, min(int(days), 365)) * DAY
    found = [e for e in events if is_evaluation(e) and e["end"] > now and e["start"] < horizon]
    notes = [f"! {w}" for w in warnings]
    if not found:
        return "\n".join([*notes, f"Aucune évaluation dans les {days} prochains jours."])
    lines = [f"{_day_label(to_paris(e['start']))}{_event_line(e)}" for e in found]
    return "\n".join([*notes, f"{len(found)} évaluation(s) dans les {days} prochains jours :", *lines])


# --------------------------------------------------------------------------- mails
#
# La boîte Partage de la fac, en lecture seule (rien n'est marqué comme lu), avec le compte
# configuré dans Agora. Seulement si Agora garde le mot de passe : il est alors chiffré dans le
# Gestionnaire d'identification de Windows (cible « Agora/mail ») ou, sous Linux, dans le
# trousseau du bureau (Secret Service, service « Agora/mail »), relu ici.

MAIL_TARGET = "Agora/mail"


def _stored_mail_password_linux(user, service):
    """Le trousseau Secret Service, par secret-tool (libsecret), comme Agora."""
    import shutil
    import subprocess

    if not shutil.which("secret-tool"):
        return None
    try:
        out = subprocess.run(["secret-tool", "lookup", "service", service, "username", user],
                             stdin=subprocess.DEVNULL, capture_output=True, timeout=30)
    except (OSError, subprocess.SubprocessError):
        return None
    if out.returncode != 0 or not out.stdout:
        return None
    return out.stdout.decode("utf-8")


def _stored_mail_password(user, target=MAIL_TARGET):
    if sys.platform.startswith("linux"):
        return _stored_mail_password_linux(user, target)
    if sys.platform != "win32":
        return None
    import ctypes
    from ctypes import wintypes

    class FILETIME(ctypes.Structure):
        _fields_ = [("lo", wintypes.DWORD), ("hi", wintypes.DWORD)]

    class CREDENTIAL(ctypes.Structure):
        _fields_ = [("Flags", wintypes.DWORD), ("Type", wintypes.DWORD),
                    ("TargetName", wintypes.LPWSTR), ("Comment", wintypes.LPWSTR),
                    ("LastWritten", FILETIME), ("CredentialBlobSize", wintypes.DWORD),
                    ("CredentialBlob", ctypes.POINTER(ctypes.c_ubyte)), ("Persist", wintypes.DWORD),
                    ("AttributeCount", wintypes.DWORD), ("Attributes", ctypes.c_void_p),
                    ("TargetAlias", wintypes.LPWSTR), ("UserName", wintypes.LPWSTR)]

    advapi = ctypes.WinDLL("advapi32", use_last_error=True)
    advapi.CredReadW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD,
                                 ctypes.POINTER(ctypes.POINTER(CREDENTIAL))]
    advapi.CredFree.argtypes = [ctypes.c_void_p]
    found = ctypes.POINTER(CREDENTIAL)()
    if not advapi.CredReadW(target, 1, 0, ctypes.byref(found)):  # 1 = CRED_TYPE_GENERIC
        return None
    try:
        cred = found.contents
        if cred.UserName != user:
            return None
        return ctypes.string_at(cred.CredentialBlob, cred.CredentialBlobSize).decode("utf-16-le")
    finally:
        advapi.CredFree(found)


def _mailbox():
    """Connexion IMAP avec le compte d'Agora (erreur claire sinon)."""
    cfg = app_config().get("mail") or {}
    user = cfg.get("user")
    if not user:
        raise RuntimeError("Messagerie non configurée : connecte-toi dans Agora (page Mails).")
    if not cfg.get("remember"):
        raise RuntimeError("Dans Agora, le mot de passe de la messagerie est demandé à chaque "
                           "ouverture : Claude ne peut pas lire les mails. Choisis « Le garder » "
                           "dans Agora pour l'autoriser.")
    password = _stored_mail_password(user)
    if not password:
        raise RuntimeError("Mot de passe de la messagerie introuvable : reconnecte-toi dans "
                           "Agora (page Mails).")
    m = imaplib.IMAP4_SSL(cfg.get("host") or "partage.univ-avignon.fr", int(cfg.get("port") or 993),
                          timeout=60)
    # AUTHENTICATE PLAIN accepte les mots de passe accentués (LOGIN d'imaplib non).
    m.authenticate("PLAIN", lambda _: f"\0{user}\0{password}".encode("utf-8"))
    return m


def _header(value):
    try:
        return str(email.header.make_header(email.header.decode_header(value or ""))).strip()
    except Exception:
        return (value or "").strip()


def _mail_line(uid, raw_headers, flags):
    h = email.message_from_bytes(raw_headers)
    sender = email.utils.parseaddr(_header(h.get("From")))
    who = sender[0] or sender[1] or "?"
    try:
        when = email.utils.parsedate_to_datetime(h.get("Date")).astimezone()
        when = when.strftime("%d/%m %H:%M")
    except Exception:
        when = "?"
    unread = "" if b"\\Seen" in flags else "[non lu] "
    return f"uid {uid} · {when} · {unread}{who} — {_header(h.get('Subject')) or '(sans objet)'}"


def _summaries(m, uids):
    if not uids:
        return []
    _, data = m.uid("FETCH", b",".join(uids),
                    "(UID FLAGS BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE)])")
    lines = []
    for part in data:
        if not isinstance(part, tuple):
            continue
        meta = part[0]
        uid = re.search(rb"UID (\d+)", meta)
        flags = re.search(rb"FLAGS \(([^)]*)\)", meta)
        lines.append((int(uid[1]) if uid else 0,
                      _mail_line(uid[1].decode() if uid else "?", part[1], flags[1] if flags else b"")))
    return [line for _, line in sorted(lines, reverse=True)]


def _select(m, folder):
    typ, _ = m.select('"' + folder.replace('"', '\\"') + '"', readonly=True)
    if typ != "OK":
        raise ValueError(f"Dossier « {folder} » introuvable (INBOX, Sent, Drafts, Trash…).")


@mcp.tool(annotations=READ)
def list_mails(folder: str = "INBOX", limit: int = 20, unread_only: bool = False) -> str:
    """Derniers mails de la boîte de la fac (le plus récent d'abord) : uid, date, expéditeur,
    objet, [non lu]. folder : INBOX, Sent, Drafts, Trash… Ne marque rien comme lu.
    """
    m = _mailbox()
    try:
        _select(m, folder)
        _, data = m.uid("SEARCH", "UNSEEN" if unread_only else "ALL")
        uids = data[0].split()[-max(1, min(int(limit), 100)):]
        lines = _summaries(m, uids)
    finally:
        m.logout()
    if not lines:
        return "Aucun mail non lu." if unread_only else f"Aucun mail dans {folder}."
    return f"{len(lines)} mail(s) dans {folder} :\n" + "\n".join(lines)


@mcp.tool(annotations=READ)
def search_mails(query: str, folder: str = "INBOX", limit: int = 20) -> str:
    """Cherche un mot dans les mails (expéditeur, objet, texte), le plus récent d'abord.
    Ne marque rien comme lu.
    """
    if len(query.strip()) < 2:
        raise ValueError("Requête trop courte.")
    m = _mailbox()
    try:
        _select(m, folder)
        m.literal = query.strip().encode("utf-8")
        _, data = m.uid("SEARCH", "CHARSET", "UTF-8", "TEXT")
        uids = data[0].split()[-max(1, min(int(limit), 100)):]
        lines = _summaries(m, uids)
    finally:
        m.logout()
    if not lines:
        return f"Aucun mail ne contient « {query} » dans {folder}."
    return f"{len(lines)} mail(s) avec « {query} » :\n" + "\n".join(lines)


@mcp.tool(annotations=READ)
def read_mail(uid: int, folder: str = "INBOX") -> str:
    """Un mail en entier : en-têtes, texte (le HTML est converti), pièces jointes. uid : celui
    donné par list_mails ou search_mails. Ne le marque pas comme lu.
    """
    m = _mailbox()
    try:
        _select(m, folder)
        _, data = m.uid("FETCH", str(int(uid)), "(BODY.PEEK[])")
    finally:
        m.logout()
    raw = next((part[1] for part in data if isinstance(part, tuple)), None)
    if raw is None:
        raise ValueError(f"Mail uid {uid} introuvable dans {folder}.")
    msg = email.message_from_bytes(raw, policy=email.policy.default)
    body = msg.get_body(preferencelist=("plain", "html"))
    text = ""
    if body is not None:
        text = body.get_content()
        if body.get_content_type() == "text/html":
            text = mf.html_to_text(text)
    attachments = [a.get_filename() or "pièce jointe" for a in msg.iter_attachments()]
    head = [f"De : {msg.get('From', '')}", f"À : {msg.get('To', '')}", f"Date : {msg.get('Date', '')}",
            f"Objet : {msg.get('Subject', '')}"]
    if attachments:
        head.append("Pièces jointes : " + ", ".join(attachments))
    text = text.strip()
    if len(text) > 30000:
        text = text[:30000] + "\n\n[… mail coupé]"
    return "\n".join(head) + "\n\n" + (text or "(mail vide)")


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
    global SECRET
    SECRET = secret
    return SecretPath(Downloads(app), secret)


def main():
    global ROOT, PUBLIC_HOST, LOCAL_PORT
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
    PUBLIC_HOST, LOCAL_PORT = args.public_host.strip(), args.port
    ROOT.mkdir(parents=True, exist_ok=True)
    secret = get_secret(args.new_secret)

    import atexit
    import uvicorn
    pid_file = app_config_dir() / "mcp.pid"
    try:
        pid_file.parent.mkdir(parents=True, exist_ok=True)
        pid_file.write_text(json.dumps({"pid": os.getpid(), "port": args.port}), encoding="utf-8")
        atexit.register(lambda: pid_file.unlink(missing_ok=True))
    except OSError:
        pass
    print(f"Dossier des cours : {ROOT}")
    print("URL du connecteur à coller dans Claude (garde-la secrète) :")
    print(f"  https://{args.public_host}/{secret}/mcp\n")
    uvicorn.run(build_app(secret), host=args.host, port=args.port, log_level="warning")


if __name__ == "__main__":
    main()
