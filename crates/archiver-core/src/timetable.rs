//! Emploi du temps : un ou plusieurs liens iCal (l'export de edt.univ-avignon.fr, produit par
//! HYPERPLANNING), lus sans connexion à l'ENT. On le personnalise en masquant les matières qu'on
//! ne suit pas (options, cours déjà validés…) ; un redoublant peut ajouter le lien d'une autre
//! promo et n'y garder que ses cours.
//!
//! Forme des événements de l'export :
//! - `DTSTART` / `DTEND` en UTC (`…Z`) ; une heure sans `Z` est lue à l'heure de Paris ;
//! - jours fériés : `DTSTART;VALUE=DATE:20261225`, sur toute la journée ;
//! - `DESCRIPTION` : « Matière : …\nEnseignant : …\nTD : …\nSalle : …\nType : TD » ;
//! - `SUMMARY` : « MATIÈRE - Enseignant - groupe - Type », `LOCATION` : la salle.
//!
//! Les calendriers téléchargés sont gardés sur le disque : l'emploi du temps reste lisible hors
//! ligne et s'affiche tout de suite au lancement.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::error::{Error, Result};
use crate::moodle::hex;
use crate::util::{fold, now_unix, unix_from_ymd, weekday, ymd_from_unix};

/// Pas plus d'une mise à jour automatique par heure.
pub const REFRESH_INTERVAL_SECS: i64 = 3600;

const DAY: i64 = 86_400;

/// Un créneau de l'emploi du temps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub uid: String,
    /// Début et fin, instants Unix (UTC).
    pub start: i64,
    pub end: i64,
    /// Sur toute la journée (jour férié, vacances).
    pub all_day: bool,
    pub summary: String,
    /// La matière (« Matière : » de la description, sinon le début du titre).
    pub subject: String,
    /// CM, TD, TP, Evaluation… (vide si inconnu).
    pub kind: String,
    /// Groupe de TD.
    pub group: String,
    pub teacher: String,
    pub room: String,
    /// « Mémo » de la description (« ORAL TP6 », « Partiel »…).
    pub memo: String,
}

impl Event {
    /// Clé de la matière, pour la masquer : sans accents ni majuscules.
    pub fn subject_key(&self) -> String {
        subject_key(&self.subject)
    }

    /// Une évaluation (contrôle, examen, oral…) : l'export la marque « Type : Evaluation ».
    pub fn is_evaluation(&self) -> bool {
        let kind = fold(&self.kind);
        ["eval", "exam", "partiel", "controle"]
            .iter()
            .any(|w| kind.starts_with(w))
    }
}

pub fn subject_key(subject: &str) -> String {
    fold(subject.trim())
}

#[derive(Debug, Clone, Default)]
pub struct Calendar {
    /// Nom donné par l'export (« <L3 INFORMATIQUE> <TD> … »).
    pub name: String,
    pub events: Vec<Event>,
}

/// Le texte ressemble-t-il à un calendrier iCal ?
pub fn is_ics(text: &str) -> bool {
    text.trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with("BEGIN:VCALENDAR")
}

/// Recolle les lignes repliées (une ligne qui commence par une espace continue la précédente).
fn unfold(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.trim_start_matches('\u{feff}').split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(rest) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if let Some(last) = out.last_mut() {
                last.push_str(rest);
                continue;
            }
        }
        out.push(line.to_string());
    }
    out
}

/// `\n`, `\,`, `\;`, `\\` → caractères.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') | Some('N') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// « NOM;PARAM=…:valeur » → (NOM, PARAMS, valeur). Les « : » entre guillemets ne comptent pas.
fn split_prop(line: &str) -> Option<(String, String, &str)> {
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => {
                let head = &line[..i];
                let (name, params) = head.split_once(';').unwrap_or((head, ""));
                return Some((name.to_ascii_uppercase(), params.to_ascii_uppercase(), &line[i + 1..]));
            }
            _ => {}
        }
    }
    None
}

/// Décalage de l'heure de Paris à un instant UTC : +2 h en été (du dernier dimanche de mars au
/// dernier dimanche d'octobre, bascule à 1 h UTC), +1 h sinon.
pub fn paris_offset(utc: i64) -> i64 {
    let (y, _, _) = ymd_from_unix(utc);
    let summer = last_sunday(y, 3) + 3600..last_sunday(y, 10) + 3600;
    if summer.contains(&utc) {
        7200
    } else {
        3600
    }
}

fn last_sunday(y: i32, m: u32) -> i64 {
    let next_month = if m == 12 {
        unix_from_ymd(y + 1, 1, 1)
    } else {
        unix_from_ymd(y, m + 1, 1)
    };
    let last_day = next_month - DAY;
    last_day - i64::from((weekday(last_day) + 1) % 7) * DAY
}

/// Instant UTC → heure « murale » de Paris (secondes, à lire comme si c'était de l'UTC).
pub fn to_paris(utc: i64) -> i64 {
    utc + paris_offset(utc)
}

/// Heure murale de Paris → instant UTC.
pub fn from_paris(wall: i64) -> i64 {
    wall - paris_offset(wall - 3600)
}

/// Date iCal → (instant UTC, sur toute la journée ?). Sans « Z » : heure de Paris.
pub fn parse_time(value: &str) -> Option<(i64, bool)> {
    let v = value.trim();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let date = v.get(0..8).filter(|s| digits(s))?;
    let (y, m, d): (i32, u32, u32) = (
        date[0..4].parse().ok()?,
        date[4..6].parse().ok()?,
        date[6..8].parse().ok()?,
    );
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let day = unix_from_ymd(y, m, d);
    if v.len() == 8 {
        return Some((from_paris(day), true));
    }
    let rest = v.get(8..)?.strip_prefix('T')?;
    let (time, utc) = match rest.strip_suffix('Z') {
        Some(t) => (t, true),
        None => (rest, false),
    };
    if !(time.len() == 4 || time.len() == 6) || !digits(time) {
        return None;
    }
    let h: i64 = time[0..2].parse().ok()?;
    let min: i64 = time[2..4].parse().ok()?;
    let s: i64 = time.get(4..6).and_then(|x| x.parse().ok()).unwrap_or(0);
    if h > 23 || min > 59 || s > 60 {
        return None;
    }
    let wall = day + h * 3600 + min * 60 + s;
    Some((if utc { wall } else { from_paris(wall) }, false))
}

/// Valeur d'une ligne « Clé : valeur » de la description. `keys` : clés sans accents, en
/// minuscules ; une clé finissant par `*` accepte les variantes (« enseignant* » : enseignante…).
fn field(description: &str, keys: &[&str]) -> String {
    for line in description.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let k = fold(k.trim());
        let hit = keys.iter().any(|key| match key.strip_suffix('*') {
            Some(prefix) => k.starts_with(prefix),
            None => k == *key,
        });
        if hit && !v.trim().is_empty() {
            return v.trim().to_string();
        }
    }
    String::new()
}

fn build_event(props: &[(String, String, String)]) -> Option<Event> {
    let get = |name: &str| props.iter().find(|(n, _, _)| n == name);
    let text = |name: &str| get(name).map(|(_, _, v)| unescape(v)).unwrap_or_default();
    let (_, start_params, start_value) = get("DTSTART")?;
    let (start, mut all_day) = parse_time(start_value)?;
    all_day |= start_params.contains("VALUE=DATE") && !start_params.contains("VALUE=DATE-TIME");
    let end = get("DTEND")
        .and_then(|(_, _, v)| parse_time(v))
        .map(|(t, _)| t)
        .filter(|t| *t > start)
        .unwrap_or(start + if all_day { DAY } else { 3600 });

    let summary = text("SUMMARY").trim().to_string();
    let description = text("DESCRIPTION");
    let mut subject = field(&description, &["matiere"]);
    if subject.is_empty() {
        subject = summary.split(" - ").next().unwrap_or("").trim().to_string();
    }
    if subject.is_empty() {
        subject = "Sans titre".into();
    }
    let mut room = field(&description, &["salle", "salles"]);
    if room.is_empty() {
        room = text("LOCATION").trim().to_string();
    }
    Some(Event {
        uid: text("UID"),
        start,
        end,
        all_day,
        summary,
        subject,
        kind: field(&description, &["type"]),
        group: field(&description, &["td", "groupe", "groupes"]),
        teacher: field(&description, &["enseignant*"]),
        room,
        memo: field(&description, &["memo"]),
    })
}

/// Lit un calendrier iCal. Les événements illisibles sont ignorés.
pub fn parse_ics(text: &str) -> Result<Calendar> {
    if !is_ics(text) {
        return Err(Error::Timetable(
            "ce lien ne renvoie pas un calendrier iCal (lien expiré ou page d'erreur ?)".into(),
        ));
    }
    let mut cal = Calendar::default();
    let mut current: Option<Vec<(String, String, String)>> = None;
    for line in unfold(text) {
        let Some((name, params, value)) = split_prop(&line) else {
            continue;
        };
        match (name.as_str(), value.trim()) {
            ("BEGIN", "VEVENT") => current = Some(Vec::new()),
            ("END", "VEVENT") => {
                if let Some(event) = current.take().as_deref().and_then(build_event) {
                    cal.events.push(event);
                }
            }
            ("X-WR-CALNAME", v) if current.is_none() => cal.name = calendar_name(&unescape(v)),
            _ => {
                if let Some(props) = current.as_mut() {
                    props.push((name, params, value.to_string()));
                }
            }
        }
    }
    cal.events.sort_by_key(|e| (e.start, e.end));
    Ok(cal)
}

/// « HYP - <L3 INFO> <TD> G1 - du 29 juin 2026 au … » → « <L3 INFO> <TD> G1 ».
fn calendar_name(raw: &str) -> String {
    let mut name = raw.trim();
    name = name.strip_prefix("HYP - ").unwrap_or(name);
    if let Some(i) = name.find(" - du ") {
        name = &name[..i];
    }
    name.trim().to_string()
}

/// Télécharge (ou lit) un calendrier : lien http(s) ou webcal, `file://` ou chemin d'un .ics.
pub fn fetch_ics(link: &str) -> Result<String> {
    let link = link.trim();
    let local = match url::Url::parse(link) {
        Ok(u) if u.scheme() == "file" => u.to_file_path().ok(),
        _ if Path::new(link).is_file() => Some(PathBuf::from(link)),
        _ => None,
    };
    let text = if let Some(path) = local {
        fs::read_to_string(path)?
    } else {
        let http = match link.strip_prefix("webcal://") {
            Some(rest) => format!("https://{rest}"),
            None => link.to_string(),
        };
        if !http.starts_with("https://") && !http.starts_with("http://") {
            return Err(Error::Timetable(
                "colle un lien http(s) ou webcal, ou le chemin d'un fichier .ics".into(),
            ));
        }
        let agent = ureq::AgentBuilder::new()
            .user_agent(concat!("euapv-archiver/", env!("CARGO_PKG_VERSION")))
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(60))
            .build();
        agent.get(&http).call()?.into_string()?
    };
    if !is_ics(&text) {
        return Err(Error::Timetable(
            "ce lien ne renvoie pas un calendrier iCal (lien expiré ou page d'erreur ?)".into(),
        ));
    }
    Ok(text)
}

/// Un lien d'emploi du temps et ce qu'on en sait.
#[derive(Debug, Clone)]
pub struct Feed {
    pub link: String,
    pub calendar: Option<Calendar>,
    /// Dernière erreur de téléchargement (le calendrier gardé reste affiché).
    pub error: Option<String>,
    /// Date de la version gardée sur le disque, 0 si aucune.
    pub fetched_at: i64,
}

impl Feed {
    /// Nom à afficher : celui du calendrier, sinon un lien raccourci (il contient une clé d'accès).
    pub fn label(&self) -> String {
        match &self.calendar {
            Some(c) if !c.name.is_empty() => c.name.clone(),
            _ => {
                let host = url::Url::parse(&self.link)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string));
                host.unwrap_or_else(|| "Calendrier".into())
            }
        }
    }
}

/// Dossier des calendriers gardés, à côté des réglages.
pub fn cache_dir() -> PathBuf {
    Config::path()
        .parent()
        .map(|p| p.join("emploi-du-temps"))
        .unwrap_or_else(|| PathBuf::from("emploi-du-temps"))
}

fn cache_file(link: &str) -> PathBuf {
    let digest = hex(&Sha256::digest(link.trim().as_bytes()));
    cache_dir().join(format!("{}.ics", &digest[..16]))
}

fn file_time(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Les calendriers gardés sur le disque : affichage immédiat, même hors ligne.
pub fn load_cached(links: &[String]) -> Vec<Feed> {
    links
        .iter()
        .map(|link| {
            let path = cache_file(link);
            let calendar = fs::read_to_string(&path).ok().and_then(|t| parse_ics(&t).ok());
            Feed {
                link: link.clone(),
                fetched_at: if calendar.is_some() { file_time(&path) } else { 0 },
                calendar,
                error: None,
            }
        })
        .collect()
}

/// Télécharge chaque lien et met à jour la version gardée. Un lien en échec garde sa
/// dernière version, avec l'erreur.
pub fn refresh(links: &[String]) -> Vec<Feed> {
    let mut feeds = load_cached(links);
    for feed in &mut feeds {
        let fetched = fetch_ics(&feed.link).and_then(|text| parse_ics(&text).map(|cal| (text, cal)));
        match fetched {
            Ok((text, cal)) => {
                let path = cache_file(&feed.link);
                if let Some(dir) = path.parent() {
                    let _ = fs::create_dir_all(dir);
                }
                let _ = fs::write(&path, text);
                feed.calendar = Some(cal);
                feed.fetched_at = now_unix();
                feed.error = None;
            }
            Err(e) => feed.error = Some(e.to_string()),
        }
    }
    feeds
}

/// Oublie la version gardée d'un lien retiré.
pub fn forget(link: &str) {
    let _ = fs::remove_file(cache_file(link));
}

/// Le créneau tombe-t-il en semaine ? Les cours du samedi et du dimanche ne sont pas montrés.
fn on_weekday(e: &Event) -> bool {
    e.all_day || weekday(to_paris(e.start)) < 5
}

/// Tous les créneaux des calendriers, du lundi au vendredi, sans doublon (même créneau dans deux
/// promos), triés.
pub fn merged_events(feeds: &[Feed]) -> Vec<Event> {
    let mut events: Vec<Event> = Vec::new();
    for cal in feeds.iter().filter_map(|f| f.calendar.as_ref()) {
        for e in cal.events.iter().filter(|e| on_weekday(e)) {
            let duplicate = events.iter().any(|x| {
                (x.start, x.end) == (e.start, e.end)
                    && ((!e.uid.is_empty() && x.uid == e.uid) || x.summary == e.summary)
            });
            if !duplicate {
                events.push(e.clone());
            }
        }
    }
    events.sort_by_key(|e| (e.start, e.end));
    events
}

/// L'export de l'université coupe les noms de matières à 30 caractères (« PROGRAMMATION DES
/// SYSTÈMES D' »). Quand un seul nom de cours connu (ceux de Moodle) commence pareil, le nom est
/// complété, sans le code et le semestre (« … (S-E06-0251) - Semestre 5 »).
pub fn complete_subjects(events: &mut [Event], known: &[String]) {
    const CUT: usize = 28;
    for e in events.iter_mut() {
        if e.subject.chars().count() < CUT {
            continue;
        }
        let start = fold(e.subject.trim_end());
        let mut matches = known.iter().filter(|name| fold(name).starts_with(&start));
        if let (Some(name), None) = (matches.next(), matches.next()) {
            let full = name.split(" (").next().unwrap_or(name).trim();
            if full.chars().count() > e.subject.trim_end().chars().count() {
                e.subject = full.to_string();
            }
        }
    }
}

/// Lundi 0 h (heure murale de Paris) de la semaine qui contient l'instant `utc`.
pub fn week_of(utc: i64) -> i64 {
    let wall = to_paris(utc);
    let midnight = wall - wall.rem_euclid(DAY);
    midnight - i64::from(weekday(midnight)) * DAY
}

/// Les 5 jours (lundi à vendredi) de la semaine qui commence au lundi `monday` (heure murale),
/// avec leurs créneaux visibles (matières masquées retirées).
pub fn week_days(events: &[Event], hidden: &[String], monday: i64) -> Vec<(i64, Vec<Event>)> {
    (0..5)
        .map(|i| {
            let day = monday + i * DAY;
            let list = events
                .iter()
                .filter(|e| !hidden.contains(&e.subject_key()))
                .filter(|e| {
                    let (s, end) = (to_paris(e.start), to_paris(e.end));
                    if e.all_day {
                        s < day + DAY && end > day
                    } else {
                        (day..day + DAY).contains(&s)
                    }
                })
                .cloned()
                .collect();
            (day, list)
        })
        .collect()
}

/// Une matière de l'emploi du temps, pour choisir ce qu'on suit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub key: String,
    pub name: String,
    /// CM, TD, TP… vus pour cette matière.
    pub kinds: Vec<String>,
    /// Créneaux à venir.
    pub upcoming: usize,
    pub hidden: bool,
}

/// Les matières, triées par nom. `now` : pour compter les créneaux à venir.
pub fn subjects(events: &[Event], hidden: &[String], now: i64) -> Vec<Subject> {
    let mut out: Vec<Subject> = Vec::new();
    for e in events.iter().filter(|e| !e.all_day) {
        let key = e.subject_key();
        let i = match out.iter().position(|s| s.key == key) {
            Some(i) => i,
            None => {
                out.push(Subject {
                    hidden: hidden.contains(&key),
                    key,
                    name: e.subject.clone(),
                    kinds: Vec::new(),
                    upcoming: 0,
                });
                out.len() - 1
            }
        };
        let s = &mut out[i];
        if !e.kind.is_empty() && !s.kinds.contains(&e.kind) {
            s.kinds.push(e.kind.clone());
        }
        if e.end > now {
            s.upcoming += 1;
        }
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

/// Place des créneaux d'une journée (triés) qui se chevauchent : pour chacun, (colonne, nombre de
/// colonnes de son groupe). Les créneaux sans chevauchement prennent toute la largeur.
pub fn lanes(events: &[Event]) -> Vec<(usize, usize)> {
    let mut out = vec![(0, 1); events.len()];
    let mut i = 0;
    while i < events.len() {
        // Un groupe : créneaux qui se chevauchent de proche en proche.
        let mut group_end = events[i].end;
        let mut j = i + 1;
        while j < events.len() && events[j].start < group_end {
            group_end = group_end.max(events[j].end);
            j += 1;
        }
        let mut lane_ends: Vec<i64> = Vec::new();
        for k in i..j {
            let lane = match lane_ends.iter().position(|end| *end <= events[k].start) {
                Some(l) => l,
                None => {
                    lane_ends.push(0);
                    lane_ends.len() - 1
                }
            };
            lane_ends[lane] = events[k].end;
            out[k].0 = lane;
        }
        for slot in &mut out[i..j] {
            slot.1 = lane_ends.len();
        }
        i = j;
    }
    out
}

/// Teinte (0 à 1) de la n-ième matière : des couleurs bien distinctes pour les 12 premières.
pub fn palette_hue(index: usize) -> f32 {
    const HUES: [f32; 12] = [
        210.0, 150.0, 30.0, 280.0, 350.0, 185.0, 45.0, 115.0, 250.0, 15.0, 320.0, 85.0,
    ];
    HUES[index % HUES.len()] / 360.0
}

/// Minutes depuis minuit (heure murale).
pub fn minutes_of_day(wall: i64) -> i64 {
    wall.rem_euclid(DAY) / 60
}

/// « Lun. », « Mar. »… d'une heure murale.
pub fn weekday_name(wall: i64) -> &'static str {
    ["Lun.", "Mar.", "Mer.", "Jeu.", "Ven.", "Sam.", "Dim."][weekday(wall) as usize]
}

/// « 14 – 18 décembre 2026 » pour la semaine (lundi à vendredi) du lundi `monday`.
pub fn format_week(monday: i64) -> String {
    const MONTHS: [&str; 12] = [
        "janvier",
        "février",
        "mars",
        "avril",
        "mai",
        "juin",
        "juillet",
        "août",
        "septembre",
        "octobre",
        "novembre",
        "décembre",
    ];
    let (y1, m1, d1) = ymd_from_unix(monday);
    let (y2, m2, d2) = ymd_from_unix(monday + 4 * DAY);
    let month = |m: u32| MONTHS[(m - 1) as usize];
    if (y1, m1) == (y2, m2) {
        format!("{d1} – {d2} {} {y1}", month(m1))
    } else if y1 == y2 {
        format!("{d1} {} – {d2} {} {y1}", month(m1), month(m2))
    } else {
        format!("{d1} {} {y1} – {d2} {} {y2}", month(m1), month(m2))
    }
}

/// « 08:30 » d'une heure murale.
pub fn format_hm(wall: i64) -> String {
    let s = wall.rem_euclid(DAY);
    format!("{:02}:{:02}", s / 3600, (s % 3600) / 60)
}

/// « lun. 14/12 » d'une heure murale.
pub fn format_day(wall: i64) -> String {
    const NAMES: [&str; 7] = ["lun.", "mar.", "mer.", "jeu.", "ven.", "sam.", "dim."];
    let (_, m, d) = ymd_from_unix(wall);
    format!("{} {d:02}/{m:02}", NAMES[weekday(wall) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    // Même forme que l'export HYPERPLANNING de l'université (noms inventés) : fins de ligne CRLF,
    // lignes repliées, échappements, un jour férié sur la journée.
    const FEED: &str = "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:-//Index-Education//HYPERPLANNING//FR\r\n\
X-WR-CALNAME;LANGUAGE=fr:HYP - <L3 INFORMATIQUE> <TD> G2 - du 31 août 2026 au 24 ja\r\n \
nvier 2027\r\n\
BEGIN:VEVENT\r\n\
UID:Cours-1-G2\r\n\
DTSTART:20261214T073000Z\r\n\
DTEND:20261214T093000Z\r\n\
SUMMARY;LANGUAGE=fr:RÉSEAUX\\, BASES - DUPONT Marie - G2 - TD\r\n\
LOCATION;LANGUAGE=fr:S4 = C 101\r\n\
DESCRIPTION;LANGUAGE=fr:Matière : RÉSEAUX\\, BASES\\nEnseignante : DUPONT Mar\r\n \
ie\\nTD : G2\\nSalle : S4 = C 101\\nType : TD\\n\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:Cours-2-G2\r\n\
DTSTART:20261215T100000\r\n\
DTEND:20261215T120000\r\n\
SUMMARY:OPTION ROBOTIQUE - MARTIN Paul - CM\r\n\
DESCRIPTION:Matière : OPTION ROBOTIQUE\\nEnseignant : MARTIN Paul\\nType : Evaluation\\nMémo : ORAL TP6\\n\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:Ferie-1\r\n\
DTSTART;VALUE=DATE:20261225\r\n\
DTEND;VALUE=DATE:20261226\r\n\
SUMMARY;LANGUAGE=fr:Férié\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:casse\r\n\
DTSTART:bientôt\r\n\
SUMMARY:Illisible\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

    #[test]
    fn paris_time() {
        // 2026 : heure d'été du 29 mars au 25 octobre, bascule à 1 h UTC.
        let t = |y, m, d, h: i64| unix_from_ymd(y, m, d) + h * 3600;
        assert_eq!(paris_offset(t(2026, 12, 1, 12)), 3600);
        assert_eq!(paris_offset(t(2026, 7, 1, 12)), 7200);
        assert_eq!(paris_offset(t(2026, 3, 29, 0)), 3600);
        assert_eq!(paris_offset(t(2026, 3, 29, 1)), 7200);
        assert_eq!(paris_offset(t(2026, 10, 25, 0)), 7200);
        assert_eq!(paris_offset(t(2026, 10, 25, 1)), 3600);
        assert_eq!(from_paris(to_paris(t(2026, 7, 1, 12))), t(2026, 7, 1, 12));
        assert_eq!(parse_time("20261214T073000Z"), Some((t(2026, 12, 14, 7) + 1800, false)));
        // Sans « Z » : heure de Paris (10 h en hiver = 9 h UTC).
        assert_eq!(parse_time("20261215T100000"), Some((t(2026, 12, 15, 9), false)));
        assert_eq!(parse_time("20261225"), Some((t(2026, 12, 24, 23), true)));
        assert_eq!(parse_time("bientôt"), None);
        assert_eq!(parse_time("20261340T000000Z"), None);
    }

    #[test]
    fn reads_the_university_export() {
        let cal = parse_ics(FEED).unwrap();
        assert_eq!(cal.name, "<L3 INFORMATIQUE> <TD> G2");
        assert_eq!(cal.events.len(), 3);
        let td = &cal.events[0];
        assert_eq!(td.subject, "RÉSEAUX, BASES");
        assert_eq!(td.kind, "TD");
        assert_eq!(td.group, "G2");
        assert_eq!(td.teacher, "DUPONT Marie");
        assert_eq!(td.room, "S4 = C 101");
        assert_eq!(format_hm(to_paris(td.start)), "08:30");
        assert_eq!(format_hm(to_paris(td.end)), "10:30");
        let cm = &cal.events[1];
        assert_eq!(
            (cm.subject.as_str(), cm.kind.as_str()),
            ("OPTION ROBOTIQUE", "Evaluation")
        );
        assert!(cm.is_evaluation() && !td.is_evaluation());
        assert_eq!(cm.memo, "ORAL TP6");
        assert_eq!(format_hm(to_paris(cm.start)), "10:00");
        let holiday = &cal.events[2];
        assert!(holiday.all_day);
        assert_eq!(holiday.subject, "Férié");
        assert!(parse_ics("<html>404</html>").is_err());
    }

    #[test]
    fn week_and_hidden_subjects() {
        let events = parse_ics(FEED).unwrap().events;
        let monday = week_of(unix_from_ymd(2026, 12, 16) + 12 * 3600);
        assert_eq!(format_day(monday), "lun. 14/12");
        assert_eq!(format_week(monday), "14 – 18 décembre 2026");
        assert_eq!(
            format_week(unix_from_ymd(2026, 12, 28)),
            "28 décembre 2026 – 1 janvier 2027"
        );
        assert_eq!(
            format_week(unix_from_ymd(2026, 11, 30)),
            "30 novembre – 4 décembre 2026"
        );
        let days = week_days(&events, &[], monday);
        assert_eq!(days.len(), 5);
        assert_eq!(weekday_name(days[4].0), "Ven.");
        assert_eq!(days[0].1.len(), 1);
        assert_eq!(days[1].1.len(), 1);
        // L'option masquée disparaît de la semaine.
        let hidden = vec![subject_key("Option Robotique")];
        assert!(week_days(&events, &hidden, monday)[1].1.is_empty());
        // Le férié tombe le vendredi de la semaine suivante.
        let next = week_days(&events, &[], monday + 7 * DAY);
        assert_eq!(next[4].1.len(), 1);
        assert!(next[3].1.is_empty());

        let subjects = subjects(&events, &hidden, 0);
        let names: Vec<(&str, bool)> = subjects.iter().map(|s| (s.name.as_str(), s.hidden)).collect();
        assert_eq!(names, vec![("OPTION ROBOTIQUE", true), ("RÉSEAUX, BASES", false)]);
    }

    #[test]
    fn merges_feeds_without_duplicates() {
        let cal = parse_ics(FEED).unwrap();
        let feed = |link: &str| Feed {
            link: link.into(),
            calendar: Some(cal.clone()),
            error: None,
            fetched_at: 0,
        };
        assert_eq!(merged_events(&[feed("a"), feed("b")]).len(), 3);
    }

    #[test]
    fn completes_cut_subject_names() {
        let mut events = parse_ics(FEED).unwrap().events;
        events[0].subject = "PROGRAMMATION DES SYSTÈMES D'".into();
        events[1].subject = "INTERNET ET LES SERVICES RÉSE".into();
        let known = vec![
            "PROGRAMMATION DES SYSTÈMES D'EXPLOITATION (S-E06-0251) - Semestre 5".to_string(),
            "INTERNET ET LES SERVICES RÉSEAUX (S1)".to_string(),
            "INTERNET ET LES SERVICES RÉSEAUX (S2)".to_string(),
        ];
        complete_subjects(&mut events, &known);
        assert_eq!(events[0].subject, "PROGRAMMATION DES SYSTÈMES D'EXPLOITATION");
        // Deux cours possibles : on ne devine pas.
        assert_eq!(events[1].subject, "INTERNET ET LES SERVICES RÉSE");
        assert_eq!(events[2].subject, "Férié");
    }

    #[test]
    fn no_weekend_classes() {
        let mut cal = parse_ics(FEED).unwrap();
        let mut saturday = cal.events[0].clone();
        saturday.uid = "samedi".into();
        saturday.start = unix_from_ymd(2026, 12, 19) + 9 * 3600;
        saturday.end = saturday.start + 7200;
        cal.events.push(saturday);
        let feed = Feed {
            link: "a".into(),
            calendar: Some(cal),
            error: None,
            fetched_at: 0,
        };
        let events = merged_events(&[feed]);
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(|e| e.uid != "samedi"));
    }

    #[test]
    fn overlapping_slots_share_the_width() {
        let slot = |start: i64, end: i64| Event {
            uid: String::new(),
            start,
            end,
            all_day: false,
            summary: String::new(),
            subject: String::new(),
            kind: String::new(),
            group: String::new(),
            teacher: String::new(),
            room: String::new(),
            memo: String::new(),
        };
        // 8-10 et 9-11 se chevauchent ; 10-12 reprend la colonne libérée ; 14-15 est seul.
        let day = vec![slot(8, 10), slot(9, 11), slot(10, 12), slot(14, 15)];
        assert_eq!(lanes(&day), vec![(0, 2), (1, 2), (0, 2), (0, 1)]);
        assert_ne!(palette_hue(0), palette_hue(1));
        assert_eq!(palette_hue(0), palette_hue(12));
    }
}
