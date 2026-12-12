//! Parcours complet sans réseau : ajout de fichiers, export, import additif.

use std::fs;
use std::path::{Path, PathBuf};

use archiver_core::archive::{add_file, load_manifest, save_manifest, AddOutcome, NewFile, OutlineSection};
use archiver_core::moodle::sha256_file;
use archiver_core::transfer::{export, import_file, import_plain_folder, Scope};
use archiver_core::{AcademicYear, Archive, CourseManifest};

struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "euapv-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn put(archive: &Archive, course: &CourseManifest, rel: &str, content: &str, scratch: &Path) -> AddOutcome {
    let dir = archive.course_dir_for(course).unwrap();
    let mut m = load_manifest(&dir).unwrap();
    let src = scratch.join("incoming.bin");
    fs::write(&src, content).unwrap();
    let h = sha256_file(&src).unwrap();
    let meta = NewFile {
        path: rel.into(),
        sha256: h.sha256,
        size: h.size,
        ..Default::default()
    };
    let (outcome, _) = add_file(&dir, &mut m, &src, meta, false).unwrap();
    save_manifest(&dir, &m).unwrap();
    outcome
}

fn course(year: i32, id: i64, name: &str) -> CourseManifest {
    let mut c = CourseManifest::new(AcademicYear::new(year), name);
    c.site = "https://moodle.exemple.fr".into();
    c.moodle_id = Some(id);
    c
}

#[test]
fn add_is_additive() {
    let t = Tmp::new("add");
    let a = Archive::open(t.0.join("archive")).unwrap();
    let c = course(2025, 42, "Réseaux");
    assert_eq!(put(&a, &c, "00 - Cours/cm1.pdf", "v1", &t.0), AddOutcome::Added);
    assert_eq!(put(&a, &c, "00 - Cours/cm1.pdf", "v1", &t.0), AddOutcome::Duplicate);
    assert_eq!(
        put(&a, &c, "00 - Cours/cm1.pdf", "v2", &t.0),
        AddOutcome::AddedAsVersion
    );
    let dir = a
        .find_course(
            AcademicYear::new(2025),
            "https://moodle.exemple.fr",
            Some(42),
            "Réseaux",
        )
        .unwrap()
        .unwrap();
    assert_eq!(fs::read_to_string(dir.join("00 - Cours/cm1.pdf")).unwrap(), "v1");
    assert_eq!(fs::read_to_string(dir.join("00 - Cours/cm1 (2).pdf")).unwrap(), "v2");
    assert_eq!(load_manifest(&dir).unwrap().files.len(), 2);
    assert_eq!(a.years().unwrap(), vec![AcademicYear::new(2025)]);
}

#[test]
fn export_then_import_adds_without_replacing() {
    let t = Tmp::new("roundtrip");
    let a = Archive::open(t.0.join("a")).unwrap();
    let b = Archive::open(t.0.join("b")).unwrap();

    // A : deux années de Réseaux, un cours d'IA.
    put(&a, &course(2024, 42, "Réseaux"), "00/cm1.pdf", "réseaux 2024", &t.0);
    put(&a, &course(2025, 42, "Réseaux"), "00/cm1.pdf", "réseaux 2025", &t.0);
    put(&a, &course(2025, 7, "IA"), "00/tp.pdf", "ia", &t.0);
    let mut m = course(2025, 42, "Réseaux");
    m.outline = vec![OutlineSection {
        name: "Généralités".into(),
        text: "Bienvenue".into(),
        modules: vec![],
    }];
    let dir = a.course_dir_for(&m).unwrap();
    let mut mm = load_manifest(&dir).unwrap();
    mm.merge_outline(&m.outline);
    save_manifest(&dir, &mm).unwrap();

    // B : Réseaux 2025 avec un fichier à lui et un même nom au contenu différent.
    put(&b, &course(2025, 42, "Réseaux"), "00/td.pdf", "td de B", &t.0);
    put(&b, &course(2025, 42, "Réseaux"), "00/cm1.pdf", "autre cm1", &t.0);

    let file = t.0.join("export.euapv");
    let rep = export(&a, &file, &Scope::All).unwrap();
    assert_eq!(rep.courses, 3);
    assert_eq!(rep.files, 3);

    let r = import_file(&b, &file).unwrap();
    assert_eq!(r.courses_new, 2); // Réseaux 2024 et IA 2025
    assert_eq!(r.courses_merged, 1); // Réseaux 2025
    assert_eq!(r.added, 2);
    assert_eq!(r.versions, 1);

    let y25 = AcademicYear::new(2025);
    let rdir = b
        .find_course(y25, "https://moodle.exemple.fr", Some(42), "Réseaux")
        .unwrap()
        .unwrap();
    // Rien de B n'a été remplacé.
    assert_eq!(fs::read_to_string(rdir.join("00/cm1.pdf")).unwrap(), "autre cm1");
    assert_eq!(fs::read_to_string(rdir.join("00/td.pdf")).unwrap(), "td de B");
    assert_eq!(fs::read_to_string(rdir.join("00/cm1 (2).pdf")).unwrap(), "réseaux 2025");
    assert_eq!(load_manifest(&rdir).unwrap().outline[0].text, "Bienvenue");

    // Réimporter ne change rien.
    let again = import_file(&b, &file).unwrap();
    assert_eq!(again.added + again.versions, 0);
    assert_eq!(again.duplicates, 3);
    assert_eq!(
        b.years().unwrap(),
        vec![AcademicYear::new(2025), AcademicYear::new(2024)]
    );
    // Pas de dossier temporaire oublié.
    assert!(fs::read_dir(&b.root)
        .unwrap()
        .all(|e| !e.unwrap().file_name().to_string_lossy().starts_with(".import")));
}

#[test]
fn plain_folder_import() {
    let t = Tmp::new("plain");
    let a = Archive::open(t.0.join("archive")).unwrap();
    let src = t.0.join("cours");
    fs::create_dir_all(src.join("UML/00 - Intro")).unwrap();
    fs::write(src.join("UML/00 - Intro/cm.pdf"), "uml").unwrap();
    fs::write(src.join("UML/_plan_du_cours.md"), "# UML").unwrap();
    fs::write(src.join(".moodle-fetch-state.json"), "{}").unwrap();
    let r = import_plain_folder(&a, AcademicYear::new(2025), &src).unwrap();
    assert_eq!(r.courses_new, 1);
    assert_eq!(r.added, 1);
    let r2 = import_plain_folder(&a, AcademicYear::new(2025), &src).unwrap();
    assert_eq!(r2.courses_merged, 1);
    assert_eq!(r2.duplicates, 1);
}
