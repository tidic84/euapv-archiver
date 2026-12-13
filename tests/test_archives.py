"""Outils MCP des archives .zip : lister, lire un fichier dedans, extraire, chemin local.

Lancer : python3 -m unittest discover tests
"""
import asyncio
import base64
import hashlib
import io
import json
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import moodle_mcp  # noqa: E402


def tool(name):
    f = getattr(moodle_mcp, name)
    return getattr(f, "fn", f)  # fonction d'origine, quel que soit le décorateur


def make_docx(text):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        z.writestr("word/document.xml",
                   '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/'
                   f'2006/main"><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body>'
                   "</w:document>")
    return buf.getvalue()


PNG = b"\x89PNG\r\n\x1a\n" + bytes(range(256)) * 40


class Archives(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.home = Path(self.tmp.name).resolve() / "maison"
        self.root = self.home / "cours"
        (self.root / "IA").mkdir(parents=True)
        self.zip = self.root / "IA" / "TP4.zip"
        with zipfile.ZipFile(self.zip, "w", zipfile.ZIP_DEFLATED) as z:
            z.writestr("TP4/qlearning.py", "import numpy as np\nQ = np.zeros((5, 2))\n")
            z.writestr("TP4/data/notes.csv", "id;note\n1;15\n")
            z.writestr("TP4/sujet.docx", make_docx("Implémenter le Q-learning"))
            z.writestr("TP4/img/chat.png", PNG)
            z.writestr("TP4/modele.bin", bytes(5000))
            z.writestr("__MACOSX/TP4/._qlearning.py", b"\x00\x05junk")
        patches = [mock.patch.object(moodle_mcp, "ROOT", self.root),
                   mock.patch("pathlib.Path.home", return_value=self.home)]
        for p in patches:
            p.start()
            self.addCleanup(p.stop)

    def tearDown(self):
        self.tmp.cleanup()

    def test_list_archive(self):
        out = tool("list_archive")("IA/TP4.zip")
        self.assertIn("TP4/qlearning.py", out)
        self.assertRegex(out, r"TP4/qlearning.py\t.*\ttexte")
        self.assertRegex(out, r"TP4/img/chat.png\t.*\tbinaire")
        self.assertRegex(out, r"TP4/modele.bin\t.*\tbinaire")
        self.assertRegex(out, r"TP4/sujet.docx\t.*\tsupport")
        self.assertNotIn("__MACOSX", out)

    def test_read_text_member(self):
        out = tool("read_archive_file")("IA/TP4.zip", "TP4/qlearning.py")
        self.assertIn("Q = np.zeros((5, 2))", out)
        # Le nom seul suffit s'il est unique.
        out = tool("read_archive_file")("IA/TP4.zip", "notes.csv")
        self.assertIn("1;15", out)

    def test_read_document_member(self):
        out = tool("read_archive_file")("IA/TP4.zip", "sujet.docx")
        self.assertIn("Implémenter le Q-learning", out)

    def test_binary_is_refused(self):
        for member in ("chat.png", "modele.bin"):
            with self.assertRaisesRegex(ValueError, "extract_archive"):
                tool("read_archive_file")("IA/TP4.zip", member)

    def test_read_file_on_zip_lists_it(self):
        out = tool("read_file")("IA/TP4.zip")
        self.assertIn("read_archive_file", out)
        self.assertIn("TP4/qlearning.py", out)

    def test_extract_default_and_keep_existing(self):
        out = tool("extract_archive")("IA/TP4.zip")
        dest = self.root / "IA" / "TP4"
        self.assertTrue((dest / "TP4" / "img" / "chat.png").read_bytes() == PNG)
        self.assertIn(str(dest / "TP4" / "qlearning.py"), out)
        self.assertFalse((dest / "__MACOSX").exists())
        # Une modif locale n'est jamais écrasée.
        (dest / "TP4" / "qlearning.py").write_text("# ma version\n")
        out = tool("extract_archive")("IA/TP4.zip")
        self.assertIn("gardés tels quels", out)
        self.assertEqual((dest / "TP4" / "qlearning.py").read_text(), "# ma version\n")
        # Les fichiers extraits sont visibles et lisibles comme les autres.
        self.assertIn("IA/TP4/TP4/qlearning.py", tool("list_files")())

    def test_extract_to_home_folder(self):
        out = tool("extract_archive")("IA/TP4.zip", str(self.home / "tp-ia"))
        self.assertTrue((self.home / "tp-ia" / "TP4" / "modele.bin").exists())
        self.assertIn(str(self.home / "tp-ia"), out)

    def test_extract_refuses_bad_destinations(self):
        for dest in ("/etc/agora-test", str(self.home / ".ssh"), str(self.home),
                     "../../../../tmp/x"):
            with self.assertRaises(ValueError, msg=dest):
                tool("extract_archive")("IA/TP4.zip", dest)

    def test_zip_slip_is_refused(self):
        evil = self.root / "IA" / "evil.zip"
        with zipfile.ZipFile(evil, "w") as z:
            z.writestr("../../hors.txt", "non")
        with self.assertRaisesRegex(ValueError, "dangereux"):
            tool("extract_archive")("IA/evil.zip")
        self.assertFalse((self.root / "hors.txt").exists())

    def test_read_binary_rebuilds_member(self):
        out, offset = b"", 0
        while True:
            r = json.loads(tool("read_binary")("IA/TP4.zip", "chat.png", offset, 1024))
            out += base64.b64decode(r["base64"])
            if r["done"]:
                break
            offset = r["next_offset"]
        self.assertEqual(out, PNG)
        self.assertEqual(r["sha256"], hashlib.sha256(PNG).hexdigest())
        # L'archive entière aussi.
        r = json.loads(tool("read_binary")("IA/TP4.zip", None, 0, 512 * 1024))
        self.assertTrue(r["done"])
        self.assertEqual(base64.b64decode(r["base64"]), self.zip.read_bytes())

    def test_download_link_serves_file(self):
        moodle_mcp.SECRET = "s3cret"
        with mock.patch.object(moodle_mcp, "PUBLIC_HOST", "pc.exemple.ts.net"):
            out = tool("download_link")("IA/TP4.zip", "TP4/modele.bin")
        self.assertIn("https://pc.exemple.ts.net/s3cret/download/", out)
        self.assertIn(hashlib.sha256(bytes(5000)).hexdigest(), out)
        url = out.split("https://pc.exemple.ts.net", 1)[1].split()[0]
        inner = url[len("/s3cret"):]

        async def fallback(scope, receive, send):
            raise AssertionError("ne doit pas passer au serveur MCP")

        sent = []

        async def send(msg):
            sent.append(msg)

        app = moodle_mcp.Downloads(fallback)
        asyncio.run(app({"type": "http", "method": "GET", "path": inner}, None, send))
        self.assertEqual(sent[0]["status"], 200)
        body = b"".join(m.get("body", b"") for m in sent[1:])
        self.assertEqual(body, bytes(5000))
        # Jeton inconnu : 404.
        sent.clear()
        asyncio.run(app({"type": "http", "method": "GET", "path": "/download/faux/x"}, None, send))
        self.assertEqual(sent[0]["status"], 404)

    def test_local_path(self):
        out = tool("local_path")("IA/TP4.zip")
        self.assertTrue(out.startswith(str(self.zip)))
        self.assertTrue(tool("local_path")().startswith(str(self.root)))
        with self.assertRaises(ValueError):
            tool("local_path")("../../etc/passwd")


if __name__ == "__main__":
    unittest.main()
