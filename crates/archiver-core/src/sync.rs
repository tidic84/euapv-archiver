//! Récupération des cours depuis Moodle vers l'archive, de façon additive.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::archive::{
    add_file, load_manifest, save_manifest, AddOutcome, Archive, CourseManifest, NewFile, OutlineModule,
    OutlineSection, SeenSource,
};
use crate::error::{Error, Result};
use crate::moodle::{Client, Course, Section};
use crate::util::{html_to_text, html_unescape, now_unix, safe_name};
use crate::year::AcademicYear;

const MAX_LOG: usize = 400;

/// Avancement partagé entre la tâche de fond et l'interface.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub running: bool,
    pub finished: bool,
    pub current_course: String,
    pub course_index: usize,
    pub course_total: usize,
    pub files_done: usize,
    pub files_total: usize,
    pub report: SyncReport,
    pub log: Vec<String>,
    pub error: Option<String>,
}

impl Progress {
    pub fn push_log(&mut self, line: impl Into<String>) {
        self.log.push(line.into());
        if self.log.len() > MAX_LOG {
            let extra = self.log.len() - MAX_LOG;
            self.log.drain(..extra);
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SyncReport {
    pub courses: usize,
    pub added: usize,
    pub versions: usize,
    pub duplicates: usize,
    pub unchanged: usize,
    pub failed: usize,
}

impl SyncReport {
    pub fn summary(&self) -> String {
        let mut s = format!(
            "{} cours : {} fichier(s) ajouté(s), {} déjà à jour",
            self.courses,
            self.added + self.versions,
            self.unchanged + self.duplicates
        );
        if self.versions > 0 {
            s.push_str(&format!(
                ", dont {} nouvelle(s) version(s) gardée(s) à côté",
                self.versions
            ));
        }
        if self.failed > 0 {
            s.push_str(&format!(", {} échec(s)", self.failed));
        }
        s
    }
}

fn update(progress: &Mutex<Progress>, f: impl FnOnce(&mut Progress)) {
    if let Ok(mut p) = progress.lock() {
        f(&mut p);
    }
}

/// Un fichier à récupérer dans un cours.
pub(crate) struct Planned {
    pub(crate) url: String,
    pub(crate) path: String,
    section: String,
    module: String,
    pub(crate) size: u64,
    pub(crate) timemodified: i64,
}

/// Traduit le contenu Moodle d'un cours en plan + liste de fichiers à récupérer.
pub(crate) fn plan_course(sections: &[Section]) -> (Vec<OutlineSection>, Vec<Planned>) {
    let mut outline = Vec::new();
    let mut files = Vec::new();
    for (si, sec) in sections.iter().enumerate() {
        let sname = if sec.name.trim().is_empty() {
            format!("Section {si}")
        } else {
            html_unescape(sec.name.trim())
        };
        let sdir = format!("{si:02} - {}", safe_name(&sname, 80));
        let mut osec = OutlineSection {
            name: sname.clone(),
            text: html_to_text(&sec.summary),
            modules: Vec::new(),
        };
        for m in &sec.modules {
            if !m.uservisible {
                continue;
            }
            let mname = html_unescape(m.name.trim());
            let mut omod = OutlineModule {
                name: mname.clone(),
                kind: m.modname.clone(),
                text: html_to_text(m.description.as_deref().unwrap_or("")),
                links: Vec::new(),
            };
            let file_count = m.contents.iter().filter(|c| c.kind == "file").count();
            for c in &m.contents {
                if c.kind == "url" {
                    if let Some(u) = &c.fileurl {
                        omod.links.push(u.clone());
                    }
                    continue;
                }
                let Some(url) = c.fileurl.clone().filter(|_| c.kind == "file") else {
                    continue;
                };
                // Une ressource seule va dans la section ; dossier, page, devoir ont leur sous-dossier.
                let mut parts = vec![sdir.clone()];
                if !(m.modname == "resource" && file_count == 1) {
                    parts.push(safe_name(&mname, 80));
                }
                for p in c
                    .filepath
                    .as_deref()
                    .unwrap_or("/")
                    .split('/')
                    .filter(|p| !p.is_empty())
                {
                    parts.push(safe_name(p, 120));
                }
                let mut fname = safe_name(&c.filename, 120);
                if m.modname == "page" && fname == "index.html" {
                    fname = format!("{}.html", safe_name(&mname, 80));
                }
                parts.push(fname);
                files.push(Planned {
                    url,
                    path: parts.join("/"),
                    section: sname.clone(),
                    module: mname.clone(),
                    size: c.filesize,
                    timemodified: c.timemodified,
                });
            }
            osec.modules.push(omod);
        }
        outline.push(osec);
    }
    (outline, files)
}

/// Archive un cours Moodle dans l'année donnée.
pub fn sync_course(
    client: &Client,
    archive: &Archive,
    year: AcademicYear,
    course: &Course,
    progress: &Mutex<Progress>,
    cancel: &AtomicBool,
) -> Result<SyncReport> {
    let sections = client.course_contents(course.id)?;
    sync_course_with(client, archive, year, course, &sections, progress, cancel)
}

/// Comme [`sync_course`], avec le contenu du cours déjà lu sur Moodle (par la vérification des
/// nouveautés) : évite de le redemander.
pub fn sync_course_with(
    client: &Client,
    archive: &Archive,
    year: AcademicYear,
    course: &Course,
    sections: &[Section],
    progress: &Mutex<Progress>,
    cancel: &AtomicBool,
) -> Result<SyncReport> {
    let started = now_unix();
    let mut report = SyncReport {
        courses: 1,
        ..Default::default()
    };
    let (outline, planned) = plan_course(sections);

    let mut template = CourseManifest::new(year, course.display_name());
    template.site = client.url.clone();
    template.moodle_id = Some(course.id);
    template.shortname = html_unescape(course.shortname.trim());
    template.summary = html_to_text(&course.summary);
    let dir = archive.course_dir_for(&template)?;
    let mut manifest = load_manifest(&dir)?;
    // Garde les infos à jour du cours sans perdre ce qui était déjà là.
    manifest.site = template.site.clone();
    manifest.moodle_id = template.moodle_id;
    if manifest.shortname.is_empty() {
        manifest.shortname = template.shortname.clone();
    }
    if manifest.summary.is_empty() {
        manifest.summary = template.summary.clone();
    }
    manifest.merge_outline(&outline);
    save_manifest(&dir, &manifest)?;

    update(progress, |p| {
        p.files_done = 0;
        p.files_total = planned.len();
    });

    let tmp = dir.join(".telechargement.part");
    for file in planned {
        if cancel.load(Ordering::Relaxed) {
            let _ = std::fs::remove_file(&tmp);
            save_manifest(&dir, &manifest)?;
            return Err(Error::Cancelled);
        }
        if manifest.seen_source(&file.url, file.timemodified, file.size) {
            report.unchanged += 1;
            update(progress, |p| p.files_done += 1);
            continue;
        }
        match client.download(&file.url, &tmp) {
            Ok(dl) => {
                manifest.remember_source(SeenSource {
                    url: file.url.clone(),
                    timemodified: file.timemodified,
                    size: file.size,
                    sha256: dl.sha256.clone(),
                });
                let meta = NewFile {
                    path: file.path.clone(),
                    sha256: dl.sha256,
                    size: dl.size,
                    section: file.section,
                    module: file.module,
                    timemodified: file.timemodified,
                };
                match add_file(&dir, &mut manifest, &tmp, meta, false) {
                    Ok((outcome, rel)) => {
                        match outcome {
                            AddOutcome::Added => report.added += 1,
                            AddOutcome::AddedAsVersion => report.versions += 1,
                            AddOutcome::Duplicate => report.duplicates += 1,
                        }
                        if outcome != AddOutcome::Duplicate {
                            update(progress, |p| p.push_log(format!("+ {rel}")));
                        }
                        // Le fichier garde sa date Moodle : pratique dans l'explorateur.
                        if file.timemodified > 0 {
                            if let Ok(f) = std::fs::File::options().write(true).open(dir.join(&rel)) {
                                let t =
                                    std::time::UNIX_EPOCH + std::time::Duration::from_secs(file.timemodified as u64);
                                let _ = f.set_modified(t);
                            }
                        }
                        save_manifest(&dir, &manifest)?;
                    }
                    Err(e) => {
                        report.failed += 1;
                        update(progress, |p| p.push_log(format!("! {} : {e}", file.path)));
                    }
                }
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                if e.is_invalid_token() {
                    return Err(e);
                }
                report.failed += 1;
                update(progress, |p| p.push_log(format!("! {} : {e}", file.path)));
            }
        }
        update(progress, |p| p.files_done += 1);
    }
    let now = now_unix();
    // Premier archivage : rien n'est « nouveau ». Cours archivé avant cette version : ce qui
    // arrive depuis le dernier archivage l'est.
    if manifest.viewed_at == 0 {
        manifest.viewed_at = if manifest.last_sync > 0 {
            manifest.last_sync
        } else {
            now
        };
    }
    manifest.last_sync = now;
    // Le contenu a été lu juste avant `started` : c'est de là que repart la prochaine vérification.
    manifest.checked_at = started;
    save_manifest(&dir, &manifest)?;
    Ok(report)
}

/// Archive plusieurs cours à la suite. S'arrête seulement sur un jeton expiré ou une annulation.
pub fn sync_courses(
    client: &Client,
    archive: &Archive,
    year: AcademicYear,
    courses: &[Course],
    progress: &Mutex<Progress>,
    cancel: &AtomicBool,
) -> Result<SyncReport> {
    let items: Vec<(&Course, Option<&[Section]>)> = courses.iter().map(|c| (c, None)).collect();
    sync_many(client, archive, year, &items, progress, cancel)
}

/// Archive plusieurs cours ; le contenu de certains peut avoir déjà été lu sur Moodle.
pub(crate) fn sync_many(
    client: &Client,
    archive: &Archive,
    year: AcademicYear,
    items: &[(&Course, Option<&[Section]>)],
    progress: &Mutex<Progress>,
    cancel: &AtomicBool,
) -> Result<SyncReport> {
    let mut total = SyncReport::default();
    update(progress, |p| {
        p.running = true;
        p.finished = false;
        p.course_total = items.len();
        p.report = SyncReport::default();
        p.error = None;
    });
    for (i, (course, sections)) in items.iter().enumerate() {
        let name = course.display_name();
        update(progress, |p| {
            p.course_index = i + 1;
            p.current_course = name.clone();
            p.push_log(format!("== {name}"));
        });
        let result = match sections {
            Some(s) => sync_course_with(client, archive, year, course, s, progress, cancel),
            None => sync_course(client, archive, year, course, progress, cancel),
        };
        match result {
            Ok(r) => {
                total.courses += 1;
                total.added += r.added;
                total.versions += r.versions;
                total.duplicates += r.duplicates;
                total.unchanged += r.unchanged;
                total.failed += r.failed;
            }
            Err(e @ Error::Cancelled) => return Err(e),
            Err(e) if e.is_invalid_token() => return Err(e),
            Err(e) => {
                total.failed += 1;
                update(progress, |p| p.push_log(format!("! {name} : {e}")));
            }
        }
        let snapshot = total.clone();
        update(progress, |p| p.report = snapshot);
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moodle::{Content, Module};

    fn content(name: &str, path: &str) -> Content {
        Content {
            kind: "file".into(),
            filename: name.into(),
            filepath: Some(path.into()),
            filesize: 10,
            fileurl: Some(format!("https://m.fr/webservice/pluginfile.php/1/{name}")),
            timemodified: 5,
            mimetype: None,
        }
    }

    #[test]
    fn plan_paths() {
        let sections = vec![Section {
            id: 1,
            name: "Généralités".into(),
            summary: "<p>Bienvenue</p>".into(),
            modules: vec![
                Module {
                    id: 1,
                    name: "CM 1".into(),
                    modname: "resource".into(),
                    uservisible: true,
                    description: None,
                    contents: vec![content("cm1.pdf", "/")],
                },
                Module {
                    id: 2,
                    name: "TP".into(),
                    modname: "folder".into(),
                    uservisible: true,
                    description: None,
                    contents: vec![content("tp1.pdf", "/sujets/")],
                },
                Module {
                    id: 3,
                    name: "Caché".into(),
                    modname: "resource".into(),
                    uservisible: false,
                    description: None,
                    contents: vec![content("x.pdf", "/")],
                },
                Module {
                    id: 4,
                    name: "Consignes".into(),
                    modname: "page".into(),
                    uservisible: true,
                    description: None,
                    contents: vec![content("index.html", "/")],
                },
            ],
        }];
        let (outline, files) = plan_course(&sections);
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "00 - Généralités/cm1.pdf",
                "00 - Généralités/TP/sujets/tp1.pdf",
                "00 - Généralités/Consignes/Consignes.html"
            ]
        );
        assert_eq!(outline[0].text, "Bienvenue");
        assert_eq!(outline[0].modules.len(), 3);
    }
}
