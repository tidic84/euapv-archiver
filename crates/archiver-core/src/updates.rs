//! Synchro intelligente : savoir ce qui a changé sur Moodle avec très peu de requêtes, puis
//! récupérer seulement les fichiers nouveaux ou modifiés.
//!
//! Pour chaque cours déjà archivé dans l'année :
//! 1. `core_course_get_updates_since` (une requête, celle de l'app mobile) dit quelles activités
//!    ont bougé depuis la dernière lecture du cours ;
//! 2. si rien d'utile n'a bougé, le cours est à jour : on s'arrête là ;
//! 3. sinon, ou si certaines activités ne savent pas le dire (avertissement « missingcallback »),
//!    on lit le contenu du cours (`core_course_get_contents`) et on compare chaque fichier
//!    (adresse, date de modification, taille) à ce que l'archive a déjà vu.
//!
//! La récupération qui suit réutilise ce contenu et ne télécharge que les fichiers manquants,
//! toujours en ajout : rien n'est remplacé ni supprimé.

use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use crate::archive::{load_manifest, save_manifest, Archive, CourseManifest};
use crate::error::Result;
use crate::moodle::{Client, Course, CourseUpdates, Section};
use crate::sync::{plan_course, sync_many, Progress, SyncReport};
use crate::util::now_unix;
use crate::year::AcademicYear;

/// Pas plus d'une vérification automatique par heure.
pub const CHECK_INTERVAL_SECS: i64 = 3600;

/// Marge prise sur la date de la dernière lecture : couvre un décalage d'horloge entre le PC et
/// le serveur. Revoir un changement déjà traité ne coûte rien, la comparaison des fichiers tranche.
const CLOCK_MARGIN_SECS: i64 = 15 * 60;

/// Changements qui ne concernent que l'étudiant (achèvement, notes) : aucun fichier à la clé.
const PERSONAL_UPDATES: &[&str] = &["completion", "gradeitems", "outcomes"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CourseState {
    /// Pas encore dans l'archive de cette année : c'est à l'utilisateur de choisir de l'archiver.
    NotArchived,
    UpToDate,
    /// Fichiers nouveaux ou modifiés sur Moodle (chemins prévus dans l'archive).
    News(Vec<String>),
    /// La vérification a échoué pour ce cours (les autres continuent).
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct CourseCheck {
    pub course: Course,
    pub state: CourseState,
    /// Contenu lu pendant la vérification, réutilisé par la récupération.
    sections: Option<Vec<Section>>,
}

#[derive(Debug, Clone)]
pub struct CheckReport {
    pub year: AcademicYear,
    pub checks: Vec<CourseCheck>,
    /// Requêtes faites à Moodle pendant la vérification.
    pub requests: usize,
    pub checked_at: i64,
}

impl CheckReport {
    pub fn state_of(&self, course_id: i64) -> Option<&CourseState> {
        self.checks.iter().find(|c| c.course.id == course_id).map(|c| &c.state)
    }

    /// Nombre de fichiers nouveaux ou modifiés qui attendent, tous cours confondus.
    pub fn pending_files(&self) -> usize {
        self.checks
            .iter()
            .map(|c| match &c.state {
                CourseState::News(f) => f.len(),
                _ => 0,
            })
            .sum()
    }

    pub fn has_news(&self) -> bool {
        self.pending_files() > 0
    }

    pub fn summary(&self) -> String {
        let count = |pred: fn(&CourseState) -> bool| self.checks.iter().filter(|c| pred(&c.state)).count();
        let news = count(|s| matches!(s, CourseState::News(_)));
        let fresh = count(|s| *s == CourseState::NotArchived);
        let failed = count(|s| matches!(s, CourseState::Failed(_)));
        let mut s = if news == 0 {
            "tout est à jour".to_string()
        } else {
            format!(
                "{} fichier(s) nouveau(x) ou modifié(s) dans {news} cours",
                self.pending_files()
            )
        };
        if fresh > 0 {
            s.push_str(&format!(", {fresh} cours pas encore archivé(s)"));
        }
        if failed > 0 {
            s.push_str(&format!(", {failed} vérification(s) en échec"));
        }
        s
    }
}

/// Faut-il lire le contenu du cours pour savoir s'il y a des fichiers nouveaux ?
pub fn needs_contents(updates: &CourseUpdates) -> bool {
    let changed = updates
        .instances
        .iter()
        .any(|i| i.updates.iter().any(|u| !PERSONAL_UPDATES.contains(&u.name.as_str())));
    let blind = updates.warnings.iter().any(|w| w.warningcode == "missingcallback");
    changed || blind
}

/// Fichiers du contenu Moodle pas encore dans l'archive, ou modifiés depuis (date ou taille).
pub fn pending_files(manifest: &CourseManifest, sections: &[Section]) -> Vec<String> {
    let (_, planned) = plan_course(sections);
    planned
        .into_iter()
        .filter(|f| !manifest.seen_source(&f.url, f.timemodified, f.size))
        .map(|f| f.path)
        .collect()
}

/// Vérifie un cours. `requests` compte les appels à Moodle.
pub fn check_course(
    client: &Client,
    archive: &Archive,
    year: AcademicYear,
    course: &Course,
    requests: &mut usize,
) -> Result<CourseCheck> {
    let started = now_unix();
    let found = |state| CourseCheck {
        course: course.clone(),
        state,
        sections: None,
    };
    let Some(dir) = archive.find_course(year, &client.url, Some(course.id), &course.display_name())? else {
        return Ok(found(CourseState::NotArchived));
    };
    let mut manifest = load_manifest(&dir)?;
    let since = manifest.changes_since();
    if since > 0 {
        let updates = client.updates_since(course.id, (since - CLOCK_MARGIN_SECS).max(1))?;
        *requests += 1;
        if !needs_contents(&updates) {
            manifest.checked_at = started;
            save_manifest(&dir, &manifest)?;
            return Ok(found(CourseState::UpToDate));
        }
    }
    let sections = client.course_contents(course.id)?;
    *requests += 1;
    let pending = pending_files(&manifest, &sections);
    if pending.is_empty() {
        // Rien de neuf côté fichiers : la prochaine vérification repartira d'ici.
        manifest.checked_at = started;
        save_manifest(&dir, &manifest)?;
        return Ok(found(CourseState::UpToDate));
    }
    Ok(CourseCheck {
        course: course.clone(),
        state: CourseState::News(pending),
        sections: Some(sections),
    })
}

/// Vérifie plusieurs cours. S'arrête seulement si le jeton a expiré.
pub fn check_courses(
    client: &Client,
    archive: &Archive,
    year: AcademicYear,
    courses: &[Course],
) -> Result<CheckReport> {
    let mut report = CheckReport {
        year,
        checks: Vec::new(),
        requests: 0,
        checked_at: now_unix(),
    };
    for course in courses {
        match check_course(client, archive, year, course, &mut report.requests) {
            Ok(check) => report.checks.push(check),
            Err(e) if e.is_invalid_token() => return Err(e),
            Err(e) => report.checks.push(CourseCheck {
                course: course.clone(),
                state: CourseState::Failed(e.to_string()),
                sections: None,
            }),
        }
    }
    Ok(report)
}

/// Récupère les fichiers nouveaux ou modifiés trouvés par [`check_courses`], dans les cours déjà
/// archivés seulement. Ne télécharge que ce qui manque, toujours en ajout.
pub fn sync_news(
    client: &Client,
    archive: &Archive,
    report: &CheckReport,
    progress: &Mutex<Progress>,
    cancel: &AtomicBool,
) -> Result<SyncReport> {
    let items: Vec<(&Course, Option<&[Section]>)> = report
        .checks
        .iter()
        .filter(|c| matches!(c.state, CourseState::News(_)))
        .map(|c| (&c.course, c.sections.as_deref()))
        .collect();
    sync_many(client, archive, report.year, &items, progress, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::SeenSource;
    use crate::moodle::{Content, Module};

    fn updates(json: &str) -> CourseUpdates {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn parse_and_decide() {
        // Formes vues sur l'e-uapv (Moodle 4.5) : forum sans date, avertissements « missingcallback ».
        let forum = updates(
            r#"{"instances":[{"contextlevel":"module","id":16764,"updates":[{"name":"discussions","itemids":[5]}]}],
                "warnings":[{"item":"module","itemid":3,"warningcode":"missingcallback","message":"x"}]}"#,
        );
        assert_eq!(forum.instances[0].updates[0].timeupdated, None);
        assert!(needs_contents(&forum));

        let config = updates(
            r#"{"instances":[{"contextlevel":"module","id":33003,"updates":[{"name":"configuration","timeupdated":1796637512,"itemids":null}]}],"warnings":[]}"#,
        );
        assert_eq!(config.instances[0].updates[0].timeupdated, Some(1796637512));
        assert!(needs_contents(&config));

        // Seulement l'achèvement de l'étudiant : rien à lire.
        let personal = updates(
            r#"{"instances":[{"contextlevel":"module","id":1,"updates":[{"name":"completion","timeupdated":5}]}],"warnings":[]}"#,
        );
        assert!(!needs_contents(&personal));
        assert!(!needs_contents(&updates(r#"{"instances":[],"warnings":[]}"#)));
    }

    #[test]
    fn pending_compares_date_and_size() {
        let file = |name: &str, t: i64, size: u64| Content {
            kind: "file".into(),
            filename: name.into(),
            filepath: Some("/".into()),
            filesize: size,
            fileurl: Some(format!("https://m.fr/webservice/pluginfile.php/1/{name}")),
            timemodified: t,
            mimetype: None,
        };
        let module = |id: i64, name: &str, c: Content| Module {
            id,
            name: name.into(),
            modname: "resource".into(),
            uservisible: true,
            description: None,
            contents: vec![c],
        };
        let sections = vec![Section {
            id: 1,
            name: "Cours".into(),
            summary: String::new(),
            modules: vec![
                module(1, "CM 1", file("cm1.pdf", 10, 100)),
                module(2, "CM 2", file("cm2.pdf", 20, 200)),
                module(3, "CM 3", file("cm3.pdf", 30, 300)),
            ],
        }];
        let mut m = CourseManifest::new(AcademicYear::new(2026), "Cours");
        let seen = |name: &str, t: i64, size: u64| SeenSource {
            url: format!("https://m.fr/webservice/pluginfile.php/1/{name}"),
            timemodified: t,
            size,
            sha256: "x".into(),
        };
        m.remember_source(seen("cm1.pdf", 10, 100)); // inchangé
        m.remember_source(seen("cm2.pdf", 15, 200)); // modifié depuis
        assert_eq!(
            pending_files(&m, &sections),
            vec!["00 - Cours/cm2.pdf", "00 - Cours/cm3.pdf"]
        );
    }

    #[test]
    fn new_files_since_last_view() {
        use crate::archive::FileEntry;
        let entry = |path: &str, added_at: i64| FileEntry {
            path: path.into(),
            sha256: path.into(),
            size: 1,
            section: String::new(),
            module: String::new(),
            timemodified: 0,
            added_at,
        };
        let mut m = CourseManifest::new(AcademicYear::new(2026), "Cours");
        m.files = vec![entry("a.pdf", 100), entry("b.pdf", 200)];
        // Jamais ouvert ni repassé par la synchro : rien n'est marqué nouveau.
        assert_eq!(m.new_file_count(), 0);
        m.viewed_at = 150;
        assert_eq!(m.new_file_count(), 1);
        m.viewed_at = 200;
        assert_eq!(m.new_file_count(), 0);
        // La prochaine vérification repart de la dernière lecture du cours.
        m.last_sync = 300;
        assert_eq!(m.changes_since(), 300);
        m.checked_at = 400;
        assert_eq!(m.changes_since(), 400);
    }
}
