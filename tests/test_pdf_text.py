"""Outils MCP pdf_to_text et save_pdf_text : texte brut d'un PDF, pages au choix.

Lancer : python3 -m unittest discover tests
"""
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import moodle_mcp  # noqa: E402
from pdf_factory import make_pdf  # noqa: E402

PAGES = [["Chapitre 1 : les processus", "fork() cree un processus fils"],
         ["Chapitre 2 : les signaux", "kill envoie SIGCHLD au pere"],
         ["Chapitre 3 : les tubes", "pipe() renvoie deux descripteurs"],
         ["Annexe : exercices corrigés"]]


def tool(name):
    f = getattr(moodle_mcp, name)
    return getattr(f, "fn", f)


class PdfText(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name).resolve() / "cours"
        (self.root / "SE").mkdir(parents=True)
        make_pdf(self.root / "SE" / "cours.pdf", PAGES)
        make_pdf(Path(self.tmp.name) / "sujet.pdf", [["Sujet du TP noté", "serveur de calcul bc"]])
        with zipfile.ZipFile(self.root / "SE" / "TP4.zip", "w") as z:
            z.write(Path(self.tmp.name) / "sujet.pdf", "TP4/sujet.pdf")
            z.writestr("TP4/main.c", "int main(void) { return 0; }")
        p = mock.patch.object(moodle_mcp, "ROOT", self.root)
        p.start()
        self.addCleanup(p.stop)

    def tearDown(self):
        self.tmp.cleanup()

    def test_whole_pdf_with_page_numbers(self):
        out = tool("pdf_to_text")("SE/cours.pdf")
        self.assertIn("cours.pdf : 4 page(s), toutes les pages", out)
        for i in range(1, 5):
            self.assertIn(f"--- page {i} ---", out)
        self.assertIn("kill envoie SIGCHLD au pere", out)
        self.assertIn("exercices corrigés", out)
        self.assertTrue(out.endswith("[fin du texte]"))

    def test_page_selection(self):
        out = tool("pdf_to_text")("SE/cours.pdf", pages="2-3")
        self.assertIn("pages 2-3", out)
        self.assertIn("les signaux", out)
        self.assertIn("les tubes", out)
        self.assertNotIn("les processus", out)
        self.assertNotIn("Annexe", out)
        out = tool("pdf_to_text")("SE/cours.pdf", pages="1, 3-")
        self.assertIn("pages 1, 3-4", out)
        self.assertNotIn("les signaux", out)

    def test_raw_without_markers(self):
        out = tool("pdf_to_text")("SE/cours.pdf", pages="1-2", page_numbers=False)
        self.assertNotIn("--- page", out)
        self.assertIn("fork() cree un processus fils\n\nChapitre 2", out)

    def test_bad_pages(self):
        with self.assertRaises(ValueError):
            tool("pdf_to_text")("SE/cours.pdf", pages="9")
        with self.assertRaises(ValueError):
            tool("pdf_to_text")("SE/cours.pdf", pages="abc")
        with self.assertRaises(ValueError):
            tool("pdf_to_text")("SE/cours.pdf", pages="3-1")

    def test_chunks(self):
        first = tool("pdf_to_text")("SE/cours.pdf", max_chars=1000)
        self.assertIn("fin du texte", first)  # petit PDF : un seul morceau
        moodle_mcp.cached_text(self.root / "SE" / "cours.pdf")
        long = [[f"ligne {k} de la page {i}" for k in range(30)] for i in range(1, 8)]
        make_pdf(self.root / "SE" / "long.pdf", long)
        a = tool("pdf_to_text")("SE/long.pdf", max_chars=1000)
        self.assertIn("next_offset=1000", a)
        b = tool("pdf_to_text")("SE/long.pdf", offset=1000, max_chars=1000)
        self.assertNotEqual(a, b)

    def test_pdf_in_zip(self):
        out = tool("pdf_to_text")("SE/TP4.zip", member="sujet.pdf")
        self.assertIn("sujet.pdf : 1 page(s)", out)
        self.assertIn("serveur de calcul bc", out)
        with self.assertRaises(ValueError):
            tool("pdf_to_text")("SE/TP4.zip", member="main.c")

    def test_not_a_pdf(self):
        (self.root / "SE" / "notes.txt").write_text("rien")
        with self.assertRaises(ValueError):
            tool("pdf_to_text")("SE/notes.txt")

    def test_outside_root(self):
        with self.assertRaises(ValueError):
            tool("pdf_to_text")("../sujet.pdf")

    def test_save_txt(self):
        out = tool("save_pdf_text")("SE/cours.pdf")
        self.assertIn("SE/cours.pdf.txt", out)
        txt = (self.root / "SE" / "cours.pdf.txt").read_text(encoding="utf-8")
        self.assertNotIn("--- page", txt)
        self.assertIn("pipe() renvoie deux descripteurs", txt)
        # Il le remplace sans souci (c'est le sien), et la recherche ne compte pas deux fois.
        tool("save_pdf_text")("SE/cours.pdf", page_numbers=True)
        self.assertIn("--- page 2 ---", (self.root / "SE" / "cours.pdf.txt").read_text())
        hits = tool("search_files")("SIGCHLD")
        self.assertIn("SE/cours.pdf (offset", hits)
        self.assertNotIn("cours.pdf.txt", hits)

    def test_save_pages_and_zip(self):
        out = tool("save_pdf_text")("SE/cours.pdf", pages="2-3")
        self.assertIn("cours.pdf (pages 2-3).txt", out)
        out = tool("save_pdf_text")("SE/TP4.zip", member="TP4/sujet.pdf")
        self.assertIn("SE/TP4 - sujet.pdf.txt", out)
        self.assertIn("serveur de calcul", (self.root / "SE" / "TP4 - sujet.pdf.txt").read_text())

    def test_save_never_replaces_foreign_file(self):
        foreign = self.root / "SE" / "cours.pdf.txt"
        foreign.write_text("mes notes à moi")
        with self.assertRaises(ValueError):
            tool("save_pdf_text")("SE/cours.pdf")
        self.assertEqual(foreign.read_text(), "mes notes à moi")

    def test_save_never_replaces_file_put_back_later(self):
        tool("save_pdf_text")("SE/cours.pdf")
        txt = self.root / "SE" / "cours.pdf.txt"
        txt.unlink()
        txt.write_text("un fichier arrivé ensuite au même endroit")
        with self.assertRaises(ValueError):
            tool("save_pdf_text")("SE/cours.pdf")
        self.assertEqual(txt.read_text(), "un fichier arrivé ensuite au même endroit")
        self.assertIn("cours.pdf.txt", tool("search_files")("ensuite"))


if __name__ == "__main__":
    unittest.main()
