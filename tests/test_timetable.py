"""Emploi du temps du serveur MCP : lecture iCal, heure de Paris, évaluations."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

try:
    import moodle_mcp as mm
except ImportError as e:  # paquet mcp absent : pip install -r requirements.txt
    mm = None
    MISSING = str(e)

FEED = (
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n"
    "BEGIN:VEVENT\r\nUID:a\r\nDTSTART:20261214T090000Z\r\nDTEND:20261214T103000Z\r\n"
    "SUMMARY:MODÉLISATION OBJET UML - VERNET M - Evaluation\r\n"
    "DESCRIPTION:Matière : MODÉLISATION OBJET UML\\nEnseignante : VERNET M\\nSalle : Amphi \r\n"
    " Blaise\\nType : Evaluation\\nMémo : QCM TP\\n\r\nEND:VEVENT\r\n"
    "BEGIN:VEVENT\r\nUID:b\r\nDTSTART:20260701T100000\r\nDTEND:20260701T120000\r\n"
    "SUMMARY:RÉSEAUX - DUPONT - TD\r\nEND:VEVENT\r\n"
    "BEGIN:VEVENT\r\nUID:c\r\nDTSTART;VALUE=DATE:20261225\r\nSUMMARY:Férié\r\nEND:VEVENT\r\n"
    "END:VCALENDAR\r\n"
)


@unittest.skipIf(mm is None, "moodle_mcp non importable (dépendances absentes)")
class TimetableTest(unittest.TestCase):
    def test_reads_the_export(self):
        events = mm.parse_ics(FEED)
        self.assertEqual(len(events), 3)
        uml = next(e for e in events if e["uid"] == "a")
        self.assertEqual(uml["subject"], "MODÉLISATION OBJET UML")
        self.assertEqual(uml["room"], "Amphi Blaise")
        self.assertEqual(uml["memo"], "QCM TP")
        self.assertTrue(mm.is_evaluation(uml))
        # 9 h UTC en décembre = 10 h à Paris.
        self.assertEqual(mm._hm(mm.to_paris(uml["start"])), "10:00")
        # Sans « Z » : heure de Paris (10 h en juillet = 8 h UTC).
        td = next(e for e in events if e["uid"] == "b")
        self.assertEqual(td["start"] % 86400, 8 * 3600)
        self.assertFalse(mm.is_evaluation(td))
        self.assertTrue(next(e for e in events if e["uid"] == "c")["all_day"])

    def test_paris_offset(self):
        day = lambda y, m, d, h: mm._days_from_civil(y, m, d) * 86400 + h * 3600  # noqa: E731
        self.assertEqual(mm.paris_offset(day(2026, 3, 29, 0)), 3600)
        self.assertEqual(mm.paris_offset(day(2026, 3, 29, 1)), 7200)
        self.assertEqual(mm.paris_offset(day(2026, 10, 25, 1)), 3600)

    def test_rejects_error_pages(self):
        with self.assertRaises(ValueError):
            mm.parse_ics("<html>404</html>")


if __name__ == "__main__":
    unittest.main()
