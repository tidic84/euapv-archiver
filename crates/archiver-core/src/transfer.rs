//! Export et import d'archives.
//!
//! - **Export** : un fichier `.euapv` (une archive tar, sans compression : les PDF et diapos
//!   sont déjà compressés) qui reprend exactement l'arborescence de l'archive.
//! - **Import** : toujours un **ajout**. Rien n'est remplacé ni supprimé. Un cours déjà présent
//!   (même année, même cours Moodle ou même nom) reçoit seulement les fichiers qui lui manquent ;
//!   un fichier identique (même SHA-256) est ignoré ; un fichier différent au même nom est gardé
//!   à côté, « nom (2).pdf ».
//!
//! On peut aussi importer un dossier d'archive (copié d'une clé USB, par exemple) ou un dossier
//! de cours « simple » comme celui que produit `moodle_fetch.py sync`.

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::archive::{
    add_file, is_safe_relative, load_manifest, save_manifest, AddOutcome, Archive, CourseManifest, NewFile,
    ARCHIVE_MARKER, FORMAT, FORMAT_VERSION, MANIFEST, OUTLINE_MD,
};
use crate::error::{Error, Result};
use crate::moodle::sha256_file;
use crate::util::now_unix;
use crate::year::AcademicYear;

pub const EXTENSION: &str = "euapv";

/// Ce qu'on exporte.
#[derive(Debug, Clone)]
pub enum Scope {
    All,
    Year(AcademicYear),
    /// Dossiers de cours précis.
    Courses(Vec<PathBuf>),
}

#[derive(Debug, Clone, Default)]
pub struct ExportReport {
    pub courses: usize,
    pub files: usize,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ImportReport {
    pub courses_new: usize,
    pub courses_merged: usize,
    pub added: usize,
    pub versions: usize,
    pub duplicates: usize,
    pub missing: usize,
}

impl ImportReport {
    pub fn summary(&self) -> String {
        let mut s = format!(
            "{} cours ajouté(s), {} complété(s) : {} fichier(s) ajouté(s), {} déjà présent(s)",
            self.courses_new,
            self.courses_merged,
            self.added + self.versions,
            self.duplicates
        );
        if self.versions > 0 {
            s.push_str(&format!(
                ", dont {} version(s) différente(s) gardée(s) à côté",
                self.versions
            ));
        }
        if self.missing > 0 {
            s.push_str(&format!(", {} fichier(s) manquant(s) dans la source", self.missing));
        }
        s
    }

    fn absorb(&mut self, o: AddOutcome) {
        match o {
            AddOutcome::Added => self.added += 1,
            AddOutcome::AddedAsVersion => self.versions += 1,
            AddOutcome::Duplicate => self.duplicates += 1,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct ExportMarker {
    format: String,
    version: u32,
    #[serde(default)]
    exported_at: i64,
}

/// Tous les fichiers d'un dossier, en chemins relatifs avec « / », sans les temporaires.
fn walk(dir: &Path) -> Result<Vec<String>> {
    fn rec(base: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let ft = entry.file_type()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if ft.is_dir() {
                rec(base, &entry.path(), out)?;
            } else if ft.is_file() && !name.ends_with(".part") && !name.ends_with(".tmp") {
                let rel = entry
                    .path()
                    .strip_prefix(base)
                    .map_err(|_| Error::Archive("chemin".into()))?
                    .to_path_buf();
                let parts: Vec<String> = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                out.push(parts.join("/"));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    rec(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// Exporte vers un fichier `.euapv`.
pub fn export(archive: &Archive, dest: &Path, scope: &Scope) -> Result<ExportReport> {
    let courses: Vec<(AcademicYear, String, PathBuf)> = match scope {
        Scope::All => archive
            .all_courses()?
            .into_iter()
            .map(|c| (c.year, c.dir_name, c.dir))
            .collect(),
        Scope::Year(y) => archive
            .courses(*y)?
            .into_iter()
            .map(|c| (c.year, c.dir_name, c.dir))
            .collect(),
        Scope::Courses(dirs) => {
            let mut v = Vec::new();
            for d in dirs {
                let m = load_manifest(d)?;
                let name = d
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                v.push((m.year, name, d.clone()));
            }
            v
        }
    };
    if courses.is_empty() {
        return Err(Error::Archive("rien à exporter".into()));
    }

    let tmp = dest.with_extension(format!("{EXTENSION}.part"));
    let mut builder = tar::Builder::new(BufWriter::new(File::create(&tmp)?));
    let marker = serde_json::to_vec_pretty(&ExportMarker {
        format: FORMAT.into(),
        version: FORMAT_VERSION,
        exported_at: now_unix(),
    })?;
    let mut header = tar::Header::new_gnu();
    header.set_size(marker.len() as u64);
    header.set_mode(0o644);
    header.set_mtime(now_unix().max(0) as u64);
    header.set_cksum();
    builder.append_data(&mut header, ARCHIVE_MARKER, marker.as_slice())?;

    let mut report = ExportReport::default();
    for (year, dir_name, dir) in courses {
        report.courses += 1;
        for rel in walk(&dir)? {
            let path = dir.join(&rel);
            builder.append_path_with_name(&path, format!("{}/{}/{}", year.label(), dir_name, rel))?;
            if rel != MANIFEST && rel != OUTLINE_MD {
                report.files += 1;
                report.bytes += fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    builder
        .into_inner()?
        .into_inner()
        .map_err(|e| e.into_error())?
        .sync_all()?;
    fs::rename(&tmp, dest)?;
    Ok(report)
}

/// Supprime le dossier temporaire d'import, même en cas d'erreur.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Importe un fichier `.euapv` en **ajoutant** son contenu à l'archive.
pub fn import_file(archive: &Archive, src: &Path) -> Result<ImportReport> {
    let tmp = TempDir(
        archive
            .root
            .join(format!(".import-{}-{}", now_unix(), std::process::id())),
    );
    fs::create_dir_all(&tmp.0)?;
    let mut tar = tar::Archive::new(File::open(src)?);
    for entry in tar.entries()? {
        let mut entry = entry?;
        // unpack_in refuse les chemins qui sortiraient du dossier (« .. », absolus).
        if !entry.unpack_in(&tmp.0)? {
            return Err(Error::Archive(
                "fichier .euapv suspect : chemin hors de l'archive".into(),
            ));
        }
    }
    import_dir(archive, &tmp.0)
}

/// Importe un dossier d'archive (même structure qu'une archive) en **ajoutant**.
pub fn import_dir(archive: &Archive, src_root: &Path) -> Result<ImportReport> {
    let marker = fs::read_to_string(src_root.join(ARCHIVE_MARKER))
        .map_err(|_| Error::Archive("ce n'est pas une archive e-uapv (archive.json absent)".into()))?;
    let marker: ExportMarker = serde_json::from_str(&marker)?;
    if marker.format != FORMAT {
        return Err(Error::Archive("format d'archive inconnu".into()));
    }
    if marker.version > FORMAT_VERSION {
        return Err(Error::Archive(
            "archive créée par une version plus récente de l'appli".into(),
        ));
    }
    if same_dir(src_root, &archive.root) {
        return Err(Error::Archive("c'est déjà cette archive".into()));
    }

    let mut report = ImportReport::default();
    let mut years: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(src_root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir() && name.parse::<AcademicYear>().is_ok() {
            years.push(entry.path());
        }
    }
    years.sort();
    for ydir in years {
        for entry in fs::read_dir(&ydir)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let cdir = entry.path();
            let Ok(incoming) = load_manifest(&cdir) else { continue };
            merge_course(archive, &cdir, &incoming, &mut report)?;
        }
    }
    Ok(report)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Ajoute à l'archive le contenu d'un cours venu d'ailleurs.
fn merge_course(archive: &Archive, src_dir: &Path, incoming: &CourseManifest, report: &mut ImportReport) -> Result<()> {
    let existed = archive
        .find_course(incoming.year, &incoming.site, incoming.moodle_id, &incoming.fullname)?
        .is_some();
    let dir = archive.course_dir_for(incoming)?;
    if same_dir(&dir, src_dir) {
        return Ok(());
    }
    if existed {
        report.courses_merged += 1;
    } else {
        report.courses_new += 1;
    }
    let mut manifest = load_manifest(&dir)?;
    for f in &incoming.files {
        let src = src_dir.join(&f.path);
        if !is_safe_relative(&f.path) || !src.is_file() {
            report.missing += 1;
            continue;
        }
        // On recalcule l'empreinte : on ne fait pas confiance aveuglément au manifeste reçu.
        let real = sha256_file(&src)?;
        let meta = NewFile {
            path: f.path.clone(),
            sha256: real.sha256,
            size: real.size,
            section: f.section.clone(),
            module: f.module.clone(),
            timemodified: f.timemodified,
        };
        let (outcome, _) = add_file(&dir, &mut manifest, &src, meta, true)?;
        report.absorb(outcome);
    }
    for s in &incoming.seen {
        manifest.remember_source(s.clone());
    }
    manifest.merge_outline(&incoming.outline);
    if manifest.site.is_empty() {
        manifest.site = incoming.site.clone();
    }
    if manifest.moodle_id.is_none() {
        manifest.moodle_id = incoming.moodle_id;
    }
    if manifest.shortname.is_empty() {
        manifest.shortname = incoming.shortname.clone();
    }
    if manifest.summary.is_empty() {
        manifest.summary = incoming.summary.clone();
    }
    manifest.last_sync = manifest.last_sync.max(incoming.last_sync);
    save_manifest(&dir, &manifest)?;
    Ok(())
}

/// Importe un dossier de cours « simple » (un sous-dossier par cours, comme
/// `moodle_fetch.py sync --dest ~/cours`) dans l'année choisie, en **ajoutant**.
pub fn import_plain_folder(archive: &Archive, year: AcademicYear, folder: &Path) -> Result<ImportReport> {
    if folder.join(ARCHIVE_MARKER).exists() {
        return import_dir(archive, folder);
    }
    let mut report = ImportReport::default();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir() && !name.starts_with('.') {
            dirs.push(entry.path());
        }
    }
    dirs.sort();
    if dirs.is_empty() {
        return Err(Error::Archive("aucun dossier de cours dans ce dossier".into()));
    }
    for cdir in dirs {
        let name = cdir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let template = CourseManifest::new(year, name.clone());
        let existed = archive.find_course(year, "", None, &name)?.is_some();
        let dir = archive.course_dir_for(&template)?;
        if same_dir(&dir, &cdir) {
            continue;
        }
        if existed {
            report.courses_merged += 1;
        } else {
            report.courses_new += 1;
        }
        let mut manifest = load_manifest(&dir)?;
        for rel in walk(&cdir)? {
            let file_name = rel.rsplit('/').next().unwrap_or("");
            if rel == MANIFEST || file_name == OUTLINE_MD || file_name.starts_with(".moodle-fetch") {
                continue;
            }
            let src = cdir.join(&rel);
            let real = sha256_file(&src)?;
            let section = if rel.contains('/') {
                rel.split('/').next().unwrap_or("").to_string()
            } else {
                String::new()
            };
            let mtime = fs::metadata(&src)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let meta = NewFile {
                path: rel.clone(),
                sha256: real.sha256,
                size: real.size,
                section,
                module: String::new(),
                timemodified: mtime,
            };
            let (outcome, _) = add_file(&dir, &mut manifest, &src, meta, true)?;
            report.absorb(outcome);
        }
        save_manifest(&dir, &manifest)?;
    }
    Ok(report)
}
