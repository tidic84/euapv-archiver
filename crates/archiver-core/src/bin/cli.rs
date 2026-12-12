//! `euapv-cli` : l'archiveur en ligne de commande (pratique pour les scripts et pour tester
//! le moteur sans l'interface).

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use archiver_core::moodle::{auth, Client};
use archiver_core::sync::{sync_courses, Progress};
use archiver_core::transfer::{export, import_file, import_plain_folder, Scope};
use archiver_core::updates::{check_courses, sync_news, CourseState};
use archiver_core::util::{fold, format_date, format_size};
use archiver_core::{AcademicYear, Archive, Config, Error, Result};

const HELP: &str = "\
euapv-cli : archive tes cours e-uapv par année universitaire

Commandes :
  login [--url URL] [--password | --paste | --token CLE] [--user ID]
                           Se connecter (CAS par défaut). Le mot de passe n'est jamais gardé.
  courses                  Lister tes cours sur Moodle
  sync [--year 2025-2026] [--course NOM]...
                           Archiver tes cours (tous par défaut) dans l'année choisie
  check [--year 2025-2026] Voir ce qui a changé sur Moodle depuis le dernier archivage
                           (quelques requêtes, rien n'est téléchargé)
  update [--year 2025-2026]
                           Récupérer seulement les fichiers nouveaux ou modifiés des cours
                           déjà archivés dans l'année
  list                    Ce que contient l'archive
  export FICHIER.euapv [--year 2025-2026]
                           Exporter l'archive (ou une année)
  import CHEMIN [--year 2025-2026]
                           Ajouter un .euapv, un dossier d'archive, ou un dossier de cours
                           simple (rangé dans --year). N'écrase et ne supprime jamais rien.

Options générales : --archive DOSSIER (défaut : réglage de l'appli ou ~/Documents/Archive e-uapv)
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(args) {
        eprintln!("Erreur : {e}");
        if e.is_invalid_token() {
            eprintln!("Le jeton a expiré : relance `euapv-cli login`.");
        }
        std::process::exit(1);
    }
}

struct Args {
    rest: Vec<String>,
}

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        if let Some(i) = self.rest.iter().position(|a| a == name) {
            self.rest.remove(i);
            true
        } else {
            false
        }
    }

    fn value(&mut self, name: &str) -> Option<String> {
        let i = self.rest.iter().position(|a| a == name)?;
        if i + 1 >= self.rest.len() {
            return None;
        }
        let v = self.rest.remove(i + 1);
        self.rest.remove(i);
        Some(v)
    }

    fn values(&mut self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        while let Some(v) = self.value(name) {
            out.push(v);
        }
        out
    }
}

fn prompt(label: &str) -> Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut s = String::new();
    io::stdin().lock().read_line(&mut s)?;
    Ok(s.trim().to_string())
}

fn prompt_hidden(label: &str) -> Result<String> {
    if let Ok(p) = std::env::var("MOODLE_PASSWORD") {
        return Ok(p);
    }
    #[cfg(unix)]
    let _ = std::process::Command::new("stty").arg("-echo").status();
    let r = prompt(label);
    #[cfg(unix)]
    let _ = std::process::Command::new("stty").arg("echo").status();
    println!();
    r
}

fn year_arg(a: &mut Args) -> Result<AcademicYear> {
    match a.value("--year") {
        Some(y) => y.parse().map_err(Error::Archive),
        None => Ok(AcademicYear::current()),
    }
}

fn client(cfg: &Config) -> Result<Client> {
    if !cfg.is_logged_in() {
        return Err(Error::Login("pas connecté : lance d'abord `euapv-cli login`".into()));
    }
    Ok(Client::new(&cfg.moodle_url, cfg.token.as_deref().unwrap_or("")))
}

fn run(args: Vec<String>) -> Result<()> {
    let mut a = Args { rest: args };
    let mut cfg = Config::load();
    let archive_dir = a
        .value("--archive")
        .map(PathBuf::from)
        .unwrap_or_else(|| cfg.archive_dir());
    if a.rest.is_empty() || a.flag("--help") || a.flag("-h") {
        print!("{HELP}");
        return Ok(());
    }
    let cmd = a.rest.remove(0);
    match cmd.as_str() {
        "login" => {
            if let Some(url) = a.value("--url") {
                cfg.moodle_url = archiver_core::config::normalize_url(&url);
            }
            if cfg.moodle_url.is_empty() {
                cfg.moodle_url = archiver_core::config::normalize_url(&prompt("Adresse du Moodle : ")?);
            }
            let token = if let Some(t) = a.value("--token") {
                t
            } else if a.flag("--paste") {
                let passport = auth::new_passport();
                println!(
                    "1. Ouvre cette adresse dans ton navigateur et connecte-toi :\n\n   {}\n",
                    auth::launch_url(&cfg.moodle_url, &passport)
                );
                println!("2. À la fin, le navigateur essaie d'ouvrir moodlemobile://token=...");
                println!("   (outils de dév F12 > Réseau > dernière requête launch.php > en-tête Location).\n");
                auth::decode_mobile_url(&prompt("3. Colle l'URL moodlemobile://token=... : ")?)?
            } else {
                let user = match a.value("--user") {
                    Some(u) => u,
                    None => prompt("Identifiant ENT : ")?,
                };
                let pwd = prompt_hidden("Mot de passe (non affiché) : ")?;
                if a.flag("--password") {
                    auth::password_login(&cfg.moodle_url, &user, &pwd)?
                } else {
                    auth::cas_login(&cfg.moodle_url, &user, &pwd)?
                }
            };
            let info = Client::new(&cfg.moodle_url, &token).site_info()?;
            println!("Connecté en tant que {} sur {}.", info.fullname, info.sitename);
            cfg.token = Some(token);
            cfg.account_name = Some(info.fullname);
            cfg.save()?;
            println!(
                "Jeton enregistré dans {} (lisible par toi seul).",
                Config::path().display()
            );
        }
        "courses" => {
            for c in client(&cfg)?.courses()? {
                println!("{:>6}  {}", c.id, c.display_name());
            }
        }
        "sync" => {
            let year = year_arg(&mut a)?;
            let wanted: Vec<String> = a.values("--course").iter().map(|w| fold(w)).collect();
            let cl = client(&cfg)?;
            let courses: Vec<_> = cl
                .courses()?
                .into_iter()
                .filter(|c| {
                    wanted.is_empty()
                        || wanted.iter().any(|w| {
                            c.id.to_string() == *w
                                || fold(&c.display_name()).contains(w.as_str())
                                || fold(&c.shortname).contains(w.as_str())
                        })
                })
                .collect();
            if courses.is_empty() {
                return Err(Error::Archive("aucun cours ne correspond".into()));
            }
            let archive = Archive::open(&archive_dir)?;
            let progress = Mutex::new(Progress::default());
            let cancel = AtomicBool::new(false);
            println!(
                "Archivage de {} cours dans {} ({})",
                courses.len(),
                year,
                archive_dir.display()
            );
            let report = sync_courses(&cl, &archive, year, &courses, &progress, &cancel)?;
            for line in &progress.lock().map(|p| p.log.clone()).unwrap_or_default() {
                println!("{line}");
            }
            println!("\nTerminé : {}", report.summary());
        }
        "check" | "update" => {
            let year = year_arg(&mut a)?;
            let cl = client(&cfg)?;
            let archive = Archive::open(&archive_dir)?;
            let courses = cl.courses()?;
            let report = check_courses(&cl, &archive, year, &courses)?;
            for c in &report.checks {
                let state = match &c.state {
                    CourseState::NotArchived => "pas encore archivé".to_string(),
                    CourseState::UpToDate => "à jour".to_string(),
                    CourseState::News(files) => format!("{} fichier(s) nouveau(x) ou modifié(s)", files.len()),
                    CourseState::Failed(e) => format!("vérification impossible : {e}"),
                };
                println!("{:>6}  {}  →  {state}", c.course.id, c.course.display_name());
                if let CourseState::News(files) = &c.state {
                    for f in files {
                        println!("          + {f}");
                    }
                }
            }
            // site_info + liste des cours, puis la vérification elle-même.
            println!("\n{} ({} requêtes à Moodle)", report.summary(), report.requests + 2);
            if cmd == "update" && report.has_news() {
                let progress = Mutex::new(Progress::default());
                let cancel = AtomicBool::new(false);
                let r = sync_news(&cl, &archive, &report, &progress, &cancel)?;
                for line in &progress.lock().map(|p| p.log.clone()).unwrap_or_default() {
                    println!("{line}");
                }
                println!("\nRécupéré : {}", r.summary());
            }
        }
        "list" => {
            let archive = Archive::open(&archive_dir)?;
            for y in archive.years()? {
                println!("\n{y}");
                for c in archive.courses(y)? {
                    let news = if c.new_files > 0 {
                        format!(", {} nouveau(x)", c.new_files)
                    } else {
                        String::new()
                    };
                    println!(
                        "  {}  ({} fichiers{news}, {}, archivé le {})",
                        c.fullname,
                        c.file_count,
                        format_size(c.total_size),
                        format_date(c.last_sync)
                    );
                }
            }
        }
        "export" => {
            let year = a.value("--year");
            let dest = a
                .rest
                .first()
                .cloned()
                .ok_or_else(|| Error::Archive("indique le fichier de sortie".into()))?;
            let scope = match year {
                Some(y) => Scope::Year(y.parse().map_err(Error::Archive)?),
                None => Scope::All,
            };
            let archive = Archive::open(&archive_dir)?;
            let r = export(&archive, &PathBuf::from(&dest), &scope)?;
            println!(
                "Exporté : {} cours, {} fichiers, {} → {dest}",
                r.courses,
                r.files,
                format_size(r.bytes)
            );
        }
        "import" => {
            let year = year_arg(&mut a)?;
            let src = PathBuf::from(
                a.rest
                    .first()
                    .ok_or_else(|| Error::Archive("indique le fichier ou dossier à importer".into()))?,
            );
            let archive = Archive::open(&archive_dir)?;
            let r = if src.is_dir() {
                import_plain_folder(&archive, year, &src)?
            } else {
                import_file(&archive, &src)?
            };
            println!("Importé : {}", r.summary());
        }
        other => {
            return Err(Error::Archive(format!("commande inconnue « {other} » (voir --help)")));
        }
    }
    Ok(())
}
