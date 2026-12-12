//! Petits outils : noms de fichiers sûrs, HTML vers texte, dates sans dépendance.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;

/// Secondes Unix actuelles.
pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// (année, mois 1-12, jour 1-31) d'un instant Unix, en UTC.
/// Algorithme « civil_from_days » de Howard Hinnant.
pub fn ymd_from_unix(secs: i64) -> (i32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m, d)
}

/// Instant Unix du jour donné à 0 h UTC (inverse de [`ymd_from_unix`]).
/// Algorithme « days_from_civil » de Howard Hinnant.
pub fn unix_from_ymd(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468) * 86_400
}

/// Jour de la semaine d'un instant : 0 = lundi … 6 = dimanche.
pub fn weekday(secs: i64) -> u32 {
    (secs.div_euclid(86_400) + 3).rem_euclid(7) as u32
}

/// Date lisible « 12/12/2026 » (UTC, suffisant pour un affichage).
pub fn format_date(secs: i64) -> String {
    if secs <= 0 {
        return "—".into();
    }
    let (y, m, d) = ymd_from_unix(secs);
    format!("{d:02}/{m:02}/{y}")
}

/// Taille lisible : « 1,2 Mo ».
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["o", "Ko", "Mo", "Go", "To"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} o")
    } else {
        format!("{:.1} {}", v, UNITS[u]).replace('.', ",")
    }
}

/// Décode les entités HTML courantes (&amp;, &#233;, &#xE9;, &nbsp;...).
pub fn html_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.char_indices().take(12).find(|&(_, c)| c == ';').map(|(i, _)| i);
        let Some(end) = end else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let decoded = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("regex valide"))
}

/// HTML de Moodle (résumés, étiquettes) vers texte simple, liens gardés entre crochets.
pub fn html_to_text(html: &str) -> String {
    static LINK: OnceLock<Regex> = OnceLock::new();
    static BREAK: OnceLock<Regex> = OnceLock::new();
    static LI: OnceLock<Regex> = OnceLock::new();
    static TAG: OnceLock<Regex> = OnceLock::new();
    static BLANKS: OnceLock<Regex> = OnceLock::new();
    if html.trim().is_empty() {
        return String::new();
    }
    let s = re(&LINK, r#"(?is)<a\s[^>]*href\s*=\s*["']([^"']+)["'][^>]*>"#).replace_all(html, " [$1] ");
    let s = re(&BREAK, r"(?i)<br\s*/?>|</?(p|div|tr|h[1-6]|ul|ol)(\s[^>]*)?>").replace_all(&s, "\n");
    let s = re(&LI, r"(?i)<li(\s[^>]*)?>").replace_all(&s, "\n- ");
    let s = re(&TAG, r"(?s)<[^>]*>").replace_all(&s, "");
    let s = html_unescape(&s);
    let lines: Vec<&str> = s.lines().map(|l| l.trim_end()).collect();
    let s = lines.join("\n");
    re(&BLANKS, r"\n\s*\n+").replace_all(&s, "\n\n").trim().to_string()
}

/// Nom de fichier ou de dossier valable partout (Windows compris).
pub fn safe_name(name: &str, max_chars: usize) -> String {
    let name = html_unescape(name);
    let mut out = String::with_capacity(name.len());
    let mut last_space = false;
    for c in name.chars() {
        let c = if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
            '_'
        } else {
            c
        };
        if c.is_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    let trimmed = out.trim_matches(|c: char| c == ' ' || c == '.');
    let mut s: String = trimmed.chars().take(max_chars).collect();
    s = s.trim_end_matches(|c: char| c == ' ' || c == '.').to_string();
    if s.is_empty() {
        "sans_nom".into()
    } else {
        s
    }
}

/// « cours.pdf » + 2 → « cours (2).pdf ».
pub fn numbered_name(file_name: &str, n: u32) -> String {
    match file_name.rfind('.') {
        Some(i) if i > 0 => format!("{} ({n}){}", &file_name[..i], &file_name[i..]),
        _ => format!("{file_name} ({n})"),
    }
}

/// Texte sans accents ni majuscules, pour les recherches.
pub fn fold(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' | 'á' | 'À' | 'Â' | 'Ä' | 'Á' => 'a',
            'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
            'î' | 'ï' | 'í' | 'Î' | 'Ï' | 'Í' => 'i',
            'ô' | 'ö' | 'ó' | 'Ô' | 'Ö' | 'Ó' => 'o',
            'ù' | 'û' | 'ü' | 'ú' | 'Ù' | 'Û' | 'Ü' | 'Ú' => 'u',
            'ç' | 'Ç' => 'c',
            'ÿ' | 'Ÿ' => 'y',
            c => c,
        })
        .flat_map(|c| c.to_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(ymd_from_unix(0), (1970, 1, 1));
        // 2026-12-12T14:36:20Z
        assert_eq!(ymd_from_unix(1_797_086_180), (2026, 12, 12));
        // 2024-02-29
        assert_eq!(ymd_from_unix(1_709_164_800), (2024, 2, 29));
        for t in [0, 1_709_164_800, 1_797_033_600, -86_400 * 400] {
            let (y, m, d) = ymd_from_unix(t);
            assert_eq!(unix_from_ymd(y, m, d), t - t.rem_euclid(86_400));
        }
        assert_eq!(weekday(0), 3); // 1er janvier 1970 : un jeudi
        assert_eq!(weekday(unix_from_ymd(2026, 12, 14)), 0); // un lundi
    }

    #[test]
    fn names() {
        assert_eq!(safe_name("  TP 1 : réseau / IP?  ", 120), "TP 1 _ réseau _ IP_");
        assert_eq!(safe_name("...", 120), "sans_nom");
        assert_eq!(safe_name("L&#39;IA &amp; moi", 120), "L'IA & moi");
        assert_eq!(numbered_name("cm1.pdf", 2), "cm1 (2).pdf");
        assert_eq!(numbered_name("README", 3), "README (3)");
        assert_eq!(numbered_name(".bashrc", 2), ".bashrc (2)");
    }

    #[test]
    fn html() {
        let t = html_to_text("<p>Bonjour&nbsp;!</p><ul><li>un</li><li><a href=\"https://x.fr\">lien</a></li></ul>");
        assert!(t.contains("Bonjour !"));
        assert!(t.contains("- un"));
        assert!(t.contains("[https://x.fr]"));
        assert_eq!(html_unescape("&#233;t&#xE9; &amp; &unknown; &"), "été & &unknown; &");
    }

    #[test]
    fn sizes() {
        assert_eq!(format_size(12), "12 o");
        assert_eq!(format_size(1536), "1,5 Ko");
        assert_eq!(fold("Modélisation ÉTÉ"), "modelisation ete");
    }
}
