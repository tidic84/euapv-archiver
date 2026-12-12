//! L'archive locale.
//!
//! ```text
//! <dossier de l'archive>/
//!   archive.json                      marqueur de format
//!   2025-2026/                        une année universitaire
//!     PROGRAMMATION SYSTÈME .../      un cours
//!       _archive.json                 manifeste : fichiers, empreintes, plan du cours
//!       _plan_du_cours.md             plan lisible (sections, annonces, liens)
//!       00 - Généralités/cm1.pdf      les fichiers, rangés comme sur Moodle
//!   2026-2027/
//!     ...
//! ```
//!
//! Les fichiers restent des fichiers normaux, lisibles sans l'appli. Le manifeste garde le
//! SHA-256 de chacun : c'est lui qui permet la fusion **additive** (synchronisation et import
//! n'écrasent ni ne suppriment jamais rien ; un fichier dont le contenu existe déjà dans le cours
//! est ignoré, un fichier différent portant le même nom est gardé à côté, « nom (2).pdf »).

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::util::{now_unix, numbered_name, safe_name};
use crate::year::AcademicYear;

pub const ARCHIVE_MARKER: &str = "archive.json";
pub const MANIFEST: &str = "_archive.json";
pub const OUTLINE_MD: &str = "_plan_du_cours.md";
pub const FORMAT: &str = "euapv-archive";
pub const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveMarker {
    pub format: String,
    pub version: u32,
}

impl Default for ArchiveMarker {
    fn default() -> Self {
        Self {
            format: FORMAT.into(),
            version: FORMAT_VERSION,
        }
    }
}

/// Un fichier archivé d'un cours.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Chemin relatif au dossier du cours, avec des « / ».
    pub path: String,
    pub sha256: String,
    pub size: u64,
    /// Section Moodle d'où il vient (pour l'affichage).
    #[serde(default)]
    pub section: String,
    /// Activité Moodle d'où il vient.
    #[serde(default)]
    pub module: String,
    /// Date de modification côté Moodle (Unix), 0 si inconnue.
    #[serde(default)]
    pub timemodified: i64,
    /// Date d'entrée dans l'archive (Unix).
    #[serde(default)]
    pub added_at: i64,
}

/// Une source Moodle déjà vue : évite de retélécharger un fichier inchangé.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenSource {
    /// URL du fichier sur Moodle, sans jeton.
    pub url: String,
    pub timemodified: i64,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineModule {
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineSection {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default)]
    pub modules: Vec<OutlineModule>,
}

/// Le manifeste d'un cours archivé (`_archive.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CourseManifest {
    pub format: String,
    pub version: u32,
    pub year: AcademicYear,
    /// Adresse du Moodle d'origine (vide pour un dossier importé à la main).
    #[serde(default)]
    pub site: String,
    #[serde(default)]
    pub moodle_id: Option<i64>,
    #[serde(default)]
    pub shortname: String,
    pub fullname: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub last_sync: i64,
    /// Dernière vérification des nouveautés sur Moodle (Unix), 0 si jamais.
    #[serde(default)]
    pub checked_at: i64,
    /// Dernière ouverture du cours dans l'appli (Unix). Les fichiers entrés après sont
    /// « nouveaux ». 0 : rien n'est marqué nouveau.
    #[serde(default)]
    pub viewed_at: i64,
    #[serde(default)]
    pub outline: Vec<OutlineSection>,
    #[serde(default)]
    pub files: Vec<FileEntry>,
    #[serde(default)]
    pub seen: Vec<SeenSource>,
}

impl CourseManifest {
    pub fn new(year: AcademicYear, fullname: impl Into<String>) -> Self {
        Self {
            format: FORMAT.into(),
            version: FORMAT_VERSION,
            year,
            site: String::new(),
            moodle_id: None,
            shortname: String::new(),
            fullname: fullname.into(),
            summary: String::new(),
            created_at: now_unix(),
            last_sync: 0,
            checked_at: 0,
            viewed_at: 0,
            outline: Vec::new(),
            files: Vec::new(),
            seen: Vec::new(),
        }
    }

    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Les fichiers entrés dans l'archive après ce moment sont « nouveaux ».
    pub fn new_since(&self) -> i64 {
        if self.viewed_at > 0 {
            self.viewed_at
        } else {
            i64::MAX
        }
    }

    /// Fichiers arrivés depuis la dernière ouverture du cours dans l'appli.
    pub fn new_file_count(&self) -> usize {
        let since = self.new_since();
        self.files.iter().filter(|f| f.added_at > since).count()
    }

    /// Date à donner à Moodle pour savoir ce qui a changé depuis : la dernière lecture du cours
    /// (vérification ou archivage). 0 si le cours n'a jamais été archivé depuis Moodle.
    pub fn changes_since(&self) -> i64 {
        if self.checked_at > 0 {
            self.checked_at
        } else {
            self.last_sync
        }
    }

    pub fn has_hash(&self, sha256: &str) -> bool {
        self.files.iter().any(|f| f.sha256 == sha256)
    }

    pub fn seen_source(&self, url: &str, timemodified: i64, size: u64) -> bool {
        self.seen
            .iter()
            .any(|s| s.url == url && s.timemodified == timemodified && s.size == size)
    }

    pub fn remember_source(&mut self, src: SeenSource) {
        if !self.seen.contains(&src) {
            self.seen.push(src);
        }
    }

    /// Fusionne le plan d'un cours sans rien perdre : les sections et activités inconnues
    /// sont ajoutées, celles qui existent déjà gardent leur texte le plus complet.
    pub fn merge_outline(&mut self, incoming: &[OutlineSection]) {
        for sec in incoming {
            match self.outline.iter_mut().find(|s| s.name == sec.name) {
                None => self.outline.push(sec.clone()),
                Some(mine) => {
                    let new_text = sec.text.trim();
                    if mine.text.trim().is_empty() {
                        mine.text = sec.text.clone();
                    } else if !new_text.is_empty() && !mine.text.contains(new_text) {
                        mine.text = format!("{}\n\n{}", mine.text, sec.text);
                    }
                    for m in &sec.modules {
                        match mine.modules.iter_mut().find(|x| x.name == m.name && x.kind == m.kind) {
                            None => mine.modules.push(m.clone()),
                            Some(x) => {
                                if x.text.trim().is_empty() {
                                    x.text = m.text.clone();
                                }
                                for l in &m.links {
                                    if !x.links.contains(l) {
                                        x.links.push(l.clone());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Le plan en Markdown, pour lire le cours sans l'appli.
    pub fn outline_markdown(&self) -> String {
        let mut out = format!("# {}\n\n", self.fullname);
        out.push_str(&format!("Année universitaire : {}\n", self.year));
        if !self.site.is_empty() {
            out.push_str(&format!("Source : {}", self.site));
            if let Some(id) = self.moodle_id {
                out.push_str(&format!(" (cours n° {id})"));
            }
            out.push('\n');
        }
        if !self.summary.is_empty() {
            out.push_str(&format!("\n{}\n", self.summary));
        }
        for sec in &self.outline {
            out.push_str(&format!("\n## {}\n", sec.name));
            if !sec.text.is_empty() {
                out.push_str(&format!("{}\n", sec.text));
            }
            for m in &sec.modules {
                out.push_str(&format!("- [{}] {}\n", m.kind, m.name));
                if !m.text.is_empty() {
                    out.push_str(&format!("  {}\n", m.text.replace('\n', "\n  ")));
                }
                for l in &m.links {
                    out.push_str(&format!("  lien : {l}\n"));
                }
            }
        }
        out
    }
}

/// Ce que l'appli affiche d'un cours sans relire tous ses fichiers.
#[derive(Debug, Clone)]
pub struct CourseSummary {
    pub year: AcademicYear,
    /// Nom du dossier du cours dans l'année.
    pub dir_name: String,
    pub dir: PathBuf,
    pub fullname: String,
    pub shortname: String,
    pub moodle_id: Option<i64>,
    pub file_count: usize,
    pub total_size: u64,
    pub last_sync: i64,
    /// Fichiers arrivés depuis la dernière ouverture du cours dans l'appli.
    pub new_files: usize,
}

/// Ce qu'a donné l'ajout d'un fichier dans un cours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddOutcome {
    /// Nouveau fichier.
    Added,
    /// Même contenu déjà présent dans le cours : rien n'est écrit.
    Duplicate,
    /// Un autre fichier porte déjà ce nom : gardé à côté, « nom (2).ext ».
    AddedAsVersion,
}

/// Métadonnées d'un fichier à ajouter.
#[derive(Debug, Clone, Default)]
pub struct NewFile {
    pub path: String,
    pub sha256: String,
    pub size: u64,
    pub section: String,
    pub module: String,
    pub timemodified: i64,
}

#[derive(Debug, Clone)]
pub struct Archive {
    pub root: PathBuf,
}

impl Archive {
    /// Ouvre (et crée au besoin) une archive.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        let marker = root.join(ARCHIVE_MARKER);
        if !marker.exists() {
            fs::write(&marker, serde_json::to_string_pretty(&ArchiveMarker::default())?)?;
        }
        Ok(Self { root })
    }

    pub fn year_dir(&self, year: AcademicYear) -> PathBuf {
        self.root.join(year.label())
    }

    /// Années présentes, de la plus récente à la plus ancienne.
    pub fn years(&self) -> Result<Vec<AcademicYear>> {
        let mut years = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                if let Some(y) = entry.file_name().to_str().and_then(|n| n.parse::<AcademicYear>().ok()) {
                    if entry.file_name().to_str() == Some(y.label().as_str()) {
                        years.push(y);
                    }
                }
            }
        }
        years.sort();
        years.reverse();
        Ok(years)
    }

    /// Cours d'une année, triés par nom.
    pub fn courses(&self, year: AcademicYear) -> Result<Vec<CourseSummary>> {
        let dir = self.year_dir(year);
        let mut out = Vec::new();
        if !dir.exists() {
            return Ok(out);
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let path = entry.path();
            let Ok(m) = load_manifest(&path) else { continue };
            out.push(CourseSummary {
                year,
                dir_name: entry.file_name().to_string_lossy().into_owned(),
                dir: path,
                fullname: m.fullname.clone(),
                shortname: m.shortname.clone(),
                moodle_id: m.moodle_id,
                file_count: m.files.len(),
                total_size: m.total_size(),
                last_sync: m.last_sync,
                new_files: m.new_file_count(),
            });
        }
        out.sort_by_key(|c| crate::util::fold(&c.fullname));
        Ok(out)
    }

    /// Tous les cours de toutes les années.
    pub fn all_courses(&self) -> Result<Vec<CourseSummary>> {
        let mut out = Vec::new();
        for y in self.years()? {
            out.extend(self.courses(y)?);
        }
        Ok(out)
    }

    /// Retrouve le dossier d'un cours dans une année : même cours Moodle (site + id),
    /// sinon même nom. `None` s'il n'existe pas encore.
    pub fn find_course(
        &self,
        year: AcademicYear,
        site: &str,
        moodle_id: Option<i64>,
        fullname: &str,
    ) -> Result<Option<PathBuf>> {
        let courses = self.courses(year)?;
        if let Some(id) = moodle_id {
            for c in &courses {
                if c.moodle_id == Some(id) {
                    let m = load_manifest(&c.dir)?;
                    if m.site.is_empty() || site.is_empty() || same_site(&m.site, site) {
                        return Ok(Some(c.dir.clone()));
                    }
                }
            }
        }
        Ok(courses
            .into_iter()
            .find(|c| c.fullname == fullname && (moodle_id.is_none() || c.moodle_id.is_none()))
            .map(|c| c.dir))
    }

    /// Dossier d'un cours, créé avec son manifeste s'il n'existe pas.
    pub fn course_dir_for(&self, template: &CourseManifest) -> Result<PathBuf> {
        if let Some(dir) = self.find_course(template.year, &template.site, template.moodle_id, &template.fullname)? {
            return Ok(dir);
        }
        let ydir = self.year_dir(template.year);
        fs::create_dir_all(&ydir)?;
        let base = safe_name(&template.fullname, 90);
        let mut name = base.clone();
        let mut n = 2;
        while ydir.join(&name).exists() {
            name = format!("{base} ({n})");
            n += 1;
        }
        let dir = ydir.join(name);
        fs::create_dir_all(&dir)?;
        let mut m = template.clone();
        m.files.clear();
        m.seen.clear();
        m.created_at = now_unix();
        save_manifest(&dir, &m)?;
        Ok(dir)
    }
}

fn same_site(a: &str, b: &str) -> bool {
    a.trim_end_matches('/').eq_ignore_ascii_case(b.trim_end_matches('/'))
}

pub fn load_manifest(course_dir: &Path) -> Result<CourseManifest> {
    let text = fs::read_to_string(course_dir.join(MANIFEST))?;
    let m: CourseManifest = serde_json::from_str(&text)?;
    if m.format != FORMAT {
        return Err(Error::Archive(format!("{} : format inconnu", course_dir.display())));
    }
    Ok(m)
}

/// Écrit le manifeste (de façon atomique) et le plan Markdown.
pub fn save_manifest(course_dir: &Path, m: &CourseManifest) -> Result<()> {
    let tmp = course_dir.join(format!("{MANIFEST}.tmp"));
    fs::write(&tmp, serde_json::to_string_pretty(m)?)?;
    fs::rename(&tmp, course_dir.join(MANIFEST))?;
    fs::write(course_dir.join(OUTLINE_MD), m.outline_markdown())?;
    Ok(())
}

/// Note que le cours vient d'être ouvert dans l'appli. Renvoie le manifeste et la date à partir
/// de laquelle les fichiers étaient « nouveaux » avant cette ouverture (pour les montrer encore
/// pendant qu'il est affiché).
pub fn mark_viewed(course_dir: &Path) -> Result<(CourseManifest, i64)> {
    let mut m = load_manifest(course_dir)?;
    let before = m.new_since();
    if m.new_file_count() > 0 || m.viewed_at == 0 {
        m.viewed_at = now_unix();
        save_manifest(course_dir, &m)?;
    }
    Ok((m, before))
}

/// Vérifie qu'un chemin relatif reste dans son dossier (pas de « .. », pas d'absolu).
pub fn is_safe_relative(path: &str) -> bool {
    let p = Path::new(path);
    !path.is_empty() && p.components().all(|c| matches!(c, Component::Normal(_)))
}

/// Ajoute un fichier (déjà écrit dans `src`) au cours, sans jamais rien écraser.
///
/// `src` est déplacé (ou copié si `copy` est vrai) à sa place. S'il est en double, `src` est
/// supprimé quand il n'est pas copié (c'est alors un fichier temporaire à nous).
pub fn add_file(
    course_dir: &Path,
    manifest: &mut CourseManifest,
    src: &Path,
    meta: NewFile,
    copy: bool,
) -> Result<(AddOutcome, String)> {
    if !is_safe_relative(&meta.path) {
        return Err(Error::Archive(format!("chemin refusé : {}", meta.path)));
    }
    if let Some(existing) = manifest.files.iter().find(|f| f.sha256 == meta.sha256) {
        let path = existing.path.clone();
        if !copy {
            let _ = fs::remove_file(src);
        }
        return Ok((AddOutcome::Duplicate, path));
    }

    let taken: HashSet<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    let free = |p: &str| !taken.contains(p) && !course_dir.join(p).exists();
    let (outcome, rel) = if free(&meta.path) {
        (AddOutcome::Added, meta.path.clone())
    } else {
        let (parent, file) = match meta.path.rfind('/') {
            Some(i) => (&meta.path[..=i], &meta.path[i + 1..]),
            None => ("", meta.path.as_str()),
        };
        let mut n = 2;
        loop {
            let candidate = format!("{parent}{}", numbered_name(file, n));
            if free(&candidate) {
                break (AddOutcome::AddedAsVersion, candidate);
            }
            n += 1;
        }
    };

    let dest = course_dir.join(&rel);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if copy {
        fs::copy(src, &dest)?;
    } else if fs::rename(src, &dest).is_err() {
        // Autre disque : copie puis suppression du temporaire.
        fs::copy(src, &dest)?;
        let _ = fs::remove_file(src);
    }
    manifest.files.push(FileEntry {
        path: rel.clone(),
        sha256: meta.sha256,
        size: meta.size,
        section: meta.section,
        module: meta.module,
        timemodified: meta.timemodified,
        added_at: now_unix(),
    });
    Ok((outcome, rel))
}
