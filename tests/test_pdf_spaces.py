"""Vérifie que le texte des PDF façon LaTeX/Beamer garde ses espaces.

Le PDF de test imite pdfTeX avec une police T1 : aucun caractère espace, mots séparés
par des décalages TJ, et un glyphe large (l'espace visible) à la place du code 32.
C'est ce cas qui donnait « Algorithmepourapprendrelespoids » avec pypdf seul.

Lancer : python3 -m unittest discover tests
"""
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import moodle_mcp  # noqa: E402


def make_beamer_like_pdf(path):
    lines = [
        b"BT /F1 1 Tf 10.9091 0 0 10.9091 20 170 Tm "
        b"[(Algorithme)-333(p)28(our)-333(apprendre)-333(les)-333(p)28(oids)-333(de)-333(r\\351seaux)]TJ ET",
        b"BT /F1 1 Tf 10.9091 0 0 10.9091 20 150 Tm [(R\\351tropropagation)-333(\\(backpropagation\\))]TJ ET",
        b"BT /F1 1 Tf 10.9091 0 0 10.9091 20 130 Tm [(avec)-333(une)-333(couche)-333(cach\\351e)]TJ ET",
    ]
    stream = b"\n".join(lines)
    widths = b"1000 " + b" ".join([b"500"] * (255 - 32))  # code 32 = espace visible, large
    font = (b"<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+LMRoman10 /FirstChar 32 "
            b"/LastChar 255 /Widths [" + widths + b"] /Encoding /WinAnsiEncoding >>")
    objs = [b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 360 200] /Contents 4 0 R "
            b"/Resources << /Font << /F1 5 0 R >> >> >>",
            b"<< /Length %d >>\nstream\n" % len(stream) + stream + b"\nendstream",
            font]
    out = b"%PDF-1.4\n"
    offs = []
    for i, o in enumerate(objs, 1):
        offs.append(len(out))
        out += b"%d 0 obj\n" % i + o + b"\nendobj\n"
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objs) + 1)
    for o in offs:
        out += b"%010d 00000 n \n" % o
    out += b"trailer << /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objs) + 1, xref)
    Path(path).write_bytes(out)


EXPECTED = ["Algorithme pour apprendre les poids de réseaux",
            "Rétropropagation (backpropagation)",
            "avec une couche cachée"]


class PdfSpaces(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.pdf = Path(self.tmp.name) / "beamer.pdf"
        make_beamer_like_pdf(self.pdf)

    def tearDown(self):
        self.tmp.cleanup()

    def test_pdfminer_keeps_spaces(self):
        text = moodle_mcp.extract_pdf(self.pdf)
        self.assertIn("--- page 1 ---", text)
        for line in EXPECTED:
            self.assertIn(line, text)

    def test_pypdf_fallback_keeps_spaces(self):
        real_import = __import__

        def no_pdfminer(name, *args, **kwargs):
            if name == "pdfminer" or name.startswith("pdfminer."):
                raise ImportError(name)
            return real_import(name, *args, **kwargs)

        with mock.patch("builtins.__import__", side_effect=no_pdfminer):
            text = moodle_mcp.extract_pdf(self.pdf)
        for line in EXPECTED:
            self.assertIn(line, text)


if __name__ == "__main__":
    unittest.main()
