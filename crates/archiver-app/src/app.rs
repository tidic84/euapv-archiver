//! La fenêtre principale : barre latérale, archive par année, synchronisation, réglages.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use archiver_core::archive::{load_manifest, mark_viewed, CourseManifest, FileEntry};
use archiver_core::config::normalize_url;
use archiver_core::mail::{self, creds, Account, Folder, MailMessage, MailSettings, MailSummary};
use archiver_core::mcp_server::{self, McpSettings};
use archiver_core::moodle::{auth, Client, Course};
use archiver_core::sync::{sync_courses, Progress, SyncReport};
use archiver_core::timetable::{self, Event, Feed};
use archiver_core::transfer::{self, Scope};
use archiver_core::updates::{check_courses, sync_news, CheckReport, CourseState};
use archiver_core::util::{fold, format_date, format_size, now_unix};
use archiver_core::{AcademicYear, Archive, Config, CourseSummary};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, FontWeight, SharedString, Subscription, Window,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{h_flex, v_flex, Disableable, Selectable, Sizable, Theme, ThemeMode};

use crate::ui::{self, Pal};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Archive,
    Timetable,
    Mail,
    Sync,
    Settings,
}

/// À la connexion ENT : que faire du mot de passe pour la messagerie (même compte CAS).
#[derive(Clone, Copy, PartialEq, Eq)]
enum MailLink {
    /// Gardé chiffré par Windows.
    Remember,
    /// Gardé en mémoire jusqu'à la fermeture d'Agora.
    Session,
    /// Pas de mails.
    Off,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoginMode {
    /// Identifiant + mot de passe ENT, via le CAS de la fac.
    Cas,
    /// URL moodlemobile://token=... copiée depuis le navigateur.
    Paste,
    /// Clé de sécurité Moodle.
    Key,
    /// Compte local Moodle (sans CAS).
    Direct,
}

pub struct ArchiverApp {
    config: Config,
    archive: Option<Archive>,
    page: Page,
    toast: Option<(String, bool)>,

    // Archive
    years: Vec<AcademicYear>,
    year: Option<AcademicYear>,
    courses: Vec<CourseSummary>,
    open_course: Option<(PathBuf, CourseManifest)>,
    /// Les fichiers du cours ouvert entrés après ce moment sont marqués « nouveau ».
    open_course_new_since: i64,
    search: Entity<InputState>,

    // Connexion
    login_mode: LoginMode,
    passport: String,
    url_input: Entity<InputState>,
    user_input: Entity<InputState>,
    password_input: Entity<InputState>,
    paste_input: Entity<InputState>,
    login_busy: bool,
    login_error: Option<String>,
    login_mail: MailLink,

    // Synchronisation
    remote: Vec<Course>,
    remote_selected: HashSet<i64>,
    remote_loading: bool,
    remote_error: Option<String>,
    year_input: Entity<InputState>,
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
    syncing: bool,
    /// L'archivage en cours ne récupère que les nouveautés.
    syncing_news: bool,

    // Nouveautés
    checking: bool,
    check: Option<CheckReport>,
    check_error: Option<String>,

    // Emploi du temps
    tt_feeds: Vec<Feed>,
    tt_events: Vec<Event>,
    /// Lundi affiché (heure de Paris).
    tt_week: i64,
    tt_loading: bool,
    /// Dernière mise à jour des calendriers (la plus ancienne), 0 si jamais.
    tt_refreshed: i64,
    tt_link_input: Entity<InputState>,
    /// Panneau « Personnaliser » ouvert (matières, calendriers).
    tt_customize: bool,

    // Serveur MCP
    mcp_running: bool,
    mcp_busy: bool,
    /// Paramètres du serveur dépliés dans les Réglages.
    mcp_edit: bool,
    mcp_dir_input: Entity<InputState>,
    mcp_python_input: Entity<InputState>,
    mcp_dest_input: Entity<InputState>,
    mcp_port_input: Entity<InputState>,
    mcp_host_input: Entity<InputState>,

    // Messagerie
    /// Mot de passe de la messagerie (gardé par Windows ou tapé à l'ouverture), en mémoire.
    mail_password: Option<String>,
    mail_folders: Vec<Folder>,
    mail_folder: String,
    mail_list: Vec<MailSummary>,
    mail_open: Option<MailMessage>,
    mail_loading: bool,
    mail_error: Option<String>,
    mail_unseen: u32,
    mail_checked: i64,
    /// Choix du formulaire de connexion : garder le mot de passe (chiffré par Windows).
    mail_remember: bool,
    /// Utiliser un autre identifiant que celui de Moodle pour la messagerie.
    mail_custom_user: bool,
    mail_user_input: Entity<InputState>,
    mail_pass_input: Entity<InputState>,

    // Réglages
    import_year_input: Entity<InputState>,
    busy: bool,

    _subscriptions: Vec<Subscription>,
}

impl ArchiverApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = Config::load();
        let current = AcademicYear::current().label();

        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Rechercher un cours…"));
        let url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://adresse-du-moodle.univ-avignon.fr")
                .default_value(config.moodle_url.clone())
        });
        let user_input = cx.new(|cx| InputState::new(window, cx).placeholder("Identifiant ENT"));
        let password_input = cx.new(|cx| InputState::new(window, cx).placeholder("Mot de passe").masked(true));
        let paste_input = cx.new(|cx| InputState::new(window, cx).placeholder("moodlemobile://token=…"));
        let year_input = cx.new(|cx| InputState::new(window, cx).default_value(current.clone()));
        let import_year_input = cx.new(|cx| InputState::new(window, cx).default_value(current));
        let tt_link_input = cx.new(|cx| InputState::new(window, cx).placeholder("Lien iCal (.ics ou webcal://)"));
        let mcp = config.mcp.clone().unwrap_or_default();
        let mcp_input = |window: &mut Window, cx: &mut Context<Self>, value: String, hint: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(value))
        };
        let mcp_dir_input = mcp_input(
            window,
            cx,
            mcp.server_dir.display().to_string(),
            "Dossier du dépôt euapv-archiver (avec moodle_mcp.py)",
        );
        let mcp_python_input = mcp_input(window, cx, mcp.python.clone(), "Vide : la venv du dossier (.venv)");
        let mcp_dest_input = mcp_input(window, cx, mcp.dest.display().to_string(), "Dossier des cours");
        let mcp_port_input = mcp_input(window, cx, mcp.port.to_string(), "8765");
        let mcp_host_input = mcp_input(window, cx, mcp.public_host.clone(), "mon-pc.mon-reseau.ts.net");
        let mail_user_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Identifiant ENT")
                .default_value(config.mail.as_ref().map(|m| m.user.clone()).unwrap_or_default())
        });
        let mail_pass_input = cx.new(|cx| InputState::new(window, cx).placeholder("Mot de passe ENT").masked(true));
        // Mot de passe gardé par Windows : la messagerie est prête dès le lancement.
        let mail_password = config
            .mail
            .as_ref()
            .filter(|m| m.remember)
            .and_then(|m| creds::load().filter(|(user, _)| *user == m.user))
            .map(|(_, password)| password);
        let mail_remember = config.mail.as_ref().map_or(creds::supported(), |m| m.remember);
        // Les calendriers gardés s'affichent tout de suite, même hors ligne.
        let tt_feeds = timetable::load_cached(&config.timetable_links);
        let tt_events = timetable::merged_events(&tt_feeds);
        let tt_refreshed = tt_feeds.iter().map(|f| f.fetched_at).min().unwrap_or(0);

        // La liste des cours se filtre pendant la frappe.
        let subscriptions = vec![cx.subscribe(&search, |_this, _input, _event: &InputEvent, cx| cx.notify())];

        let mut app = Self {
            config,
            archive: None,
            page: Page::Archive,
            toast: None,
            years: Vec::new(),
            year: None,
            courses: Vec::new(),
            open_course: None,
            open_course_new_since: i64::MAX,
            search,
            login_mode: LoginMode::Cas,
            passport: auth::new_passport(),
            url_input,
            user_input,
            password_input,
            paste_input,
            login_busy: false,
            login_error: None,
            login_mail: if creds::supported() {
                MailLink::Remember
            } else {
                MailLink::Session
            },
            remote: Vec::new(),
            remote_selected: HashSet::new(),
            remote_loading: false,
            remote_error: None,
            year_input,
            progress: Arc::new(Mutex::new(Progress::default())),
            cancel: Arc::new(AtomicBool::new(false)),
            syncing: false,
            syncing_news: false,
            checking: false,
            check: None,
            check_error: None,
            tt_feeds,
            tt_events,
            tt_week: timetable::week_of(now_unix()),
            tt_loading: false,
            tt_refreshed,
            tt_link_input,
            tt_customize: false,
            mcp_running: mcp_server::is_running(mcp.port),
            mcp_busy: false,
            mcp_edit: false,
            mcp_dir_input,
            mcp_python_input,
            mcp_dest_input,
            mcp_port_input,
            mcp_host_input,
            mail_password,
            mail_folders: Vec::new(),
            mail_folder: "INBOX".into(),
            mail_list: Vec::new(),
            mail_open: None,
            mail_loading: false,
            mail_error: None,
            mail_unseen: 0,
            mail_checked: 0,
            mail_remember,
            mail_custom_user: false,
            mail_user_input,
            mail_pass_input,
            import_year_input,
            busy: false,
            _subscriptions: subscriptions,
        };
        app.reload_archive();
        // Les noms de matières coupés par l'export se complètent avec ceux de l'archive.
        app.tt_events = app.timetable_events(&app.tt_feeds);
        if app.years.is_empty() {
            app.page = Page::Sync;
        }
        if app.config.is_logged_in() && app.config.ent_user.is_none() {
            app.fetch_ent_user(cx);
        }
        // Une vérification due va de toute façon relire la liste des cours.
        if app.config.is_logged_in() && !app.config.check_due(now_unix()) {
            app.load_remote_courses(cx);
        }
        if app.config.mcp.as_ref().is_some_and(|m| m.autostart) && !app.mcp_running {
            app.mcp_start(cx);
        }
        app.watch_for_news(cx);
        app
    }

    /// Vérifie les nouveautés et met à jour l'emploi du temps au lancement puis toutes les heures
    /// (au plus), tant que la fenêtre est ouverte. Rafraîchit aussi chaque minute les « il y a … ».
    fn watch_for_news(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            let alive = this
                .update(cx, |this, cx| {
                    let now = now_unix();
                    if this.config.check_due(now) && !this.checking && !this.syncing && !this.login_busy {
                        this.check_news(false, cx);
                    }
                    if this.mail_password.is_some()
                        && !this.mail_loading
                        && now - this.mail_checked >= mail::CHECK_INTERVAL_SECS
                    {
                        this.mail_check_new(cx);
                    }
                    if !this.mcp_busy {
                        this.mcp_running = mcp_server::is_running(this.mcp_port());
                    }
                    if now - this.tt_refreshed >= timetable::REFRESH_INTERVAL_SECS {
                        this.refresh_timetable(cx);
                    }
                    cx.notify();
                })
                .is_ok();
            if !alive {
                break;
            }
            cx.background_executor().timer(Duration::from_secs(60)).await;
        })
        .detach();
    }

    // ------------------------------------------------------------------ outils

    /// Lance un travail bloquant (réseau, disque) en arrière-plan, puis revient sur l'interface.
    fn run_bg<T, W, D>(&mut self, cx: &mut Context<Self>, work: W, done: D)
    where
        T: Send + 'static,
        W: FnOnce() -> T + Send + 'static,
        D: FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    {
        let task = cx.background_executor().spawn(async move { work() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                done(this, result, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn notify_ok(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), false));
    }

    fn notify_err(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), true));
    }

    fn input_text(input: &Entity<InputState>, cx: &Context<Self>) -> String {
        input.read(cx).value().to_string().trim().to_string()
    }

    fn reload_archive(&mut self) {
        match Archive::open(self.config.archive_dir()) {
            Ok(a) => {
                self.years = a.years().unwrap_or_default();
                if self.year.map_or(true, |y| !self.years.contains(&y)) {
                    self.year = self.years.first().copied();
                }
                self.courses = self.year.map(|y| a.courses(y).unwrap_or_default()).unwrap_or_default();
                if let Some((dir, _)) = &self.open_course {
                    self.open_course = load_manifest(dir).ok().map(|m| (dir.clone(), m));
                }
                self.archive = Some(a);
            }
            Err(e) => {
                self.archive = None;
                self.years.clear();
                self.courses.clear();
                self.notify_err(format!("Impossible d'ouvrir le dossier de l'archive : {e}"));
            }
        }
    }

    fn select_year(&mut self, year: AcademicYear) {
        self.year = Some(year);
        self.open_course = None;
        self.page = Page::Archive;
        self.reload_archive();
    }

    fn client(&self) -> Option<Client> {
        if self.config.is_logged_in() {
            Some(Client::new(
                &self.config.moodle_url,
                self.config.token.as_deref().unwrap_or(""),
            ))
        } else {
            None
        }
    }

    // ------------------------------------------------------------------ connexion

    fn login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = normalize_url(&Self::input_text(&self.url_input, cx));
        if url.is_empty() {
            self.login_error = Some("Indique l'adresse de ton Moodle.".into());
            return;
        }
        let mode = self.login_mode;
        let user = Self::input_text(&self.user_input, cx);
        let password = self.password_input.read(cx).value().to_string();
        let pasted = Self::input_text(&self.paste_input, cx);
        let link = if matches!(mode, LoginMode::Cas | LoginMode::Direct) {
            self.login_mail
        } else {
            MailLink::Off
        };
        if matches!(mode, LoginMode::Cas | LoginMode::Direct) && (user.is_empty() || password.is_empty()) {
            self.login_error = Some("Indique ton identifiant et ton mot de passe.".into());
            return;
        }
        if matches!(mode, LoginMode::Paste | LoginMode::Key) && pasted.is_empty() {
            self.login_error = Some("Colle d'abord l'URL ou la clé.".into());
            return;
        }
        // Le mot de passe ne reste pas dans le champ.
        self.password_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.login_busy = true;
        self.login_error = None;

        self.run_bg(
            cx,
            move || -> archiver_core::Result<(String, String, String, String, Option<String>)> {
                let token = match mode {
                    LoginMode::Cas => auth::cas_login(&url, &user, &password)?,
                    LoginMode::Direct => auth::password_login(&url, &user, &password)?,
                    LoginMode::Paste => auth::decode_mobile_url(&pasted)?,
                    LoginMode::Key => pasted,
                };
                let info = Client::new(&url, &token).site_info()?;
                let ent_user = if user.is_empty() { info.username.clone() } else { user };
                // Le mot de passe ne sert ensuite qu'à la messagerie, si elle est demandée.
                let mail_password = (link != MailLink::Off).then_some(password);
                Ok((url, token, info.fullname, ent_user, mail_password))
            },
            move |this, result, cx| {
                this.login_busy = false;
                match result {
                    Ok((url, token, name, ent_user, mail_password)) => {
                        this.config.moodle_url = url;
                        this.config.token = Some(token);
                        this.config.account_name = Some(name.clone());
                        this.config.ent_user = Some(ent_user.clone());
                        if let Some(password) = mail_password {
                            let settings =
                                MailSettings::new(ent_user, link == MailLink::Remember && creds::supported());
                            this.mail_connect(settings, password, true, cx);
                        }
                        if let Err(e) = this.config.save() {
                            this.notify_err(format!("Connecté, mais le jeton n'a pas pu être enregistré : {e}"));
                        } else {
                            this.notify_ok(format!("Connecté en tant que {name}."));
                        }
                        this.load_remote_courses(cx);
                    }
                    Err(e) => this.login_error = Some(e.to_string()),
                }
            },
        );
    }

    fn logout(&mut self) {
        self.config.token = None;
        self.config.account_name = None;
        let _ = self.config.save();
        self.remote.clear();
        self.remote_selected.clear();
        self.check = None;
        self.check_error = None;
        self.passport = auth::new_passport();
        self.notify_ok("Déconnecté. Le jeton a été effacé de cet ordinateur.");
    }

    fn load_remote_courses(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client() else { return };
        self.remote_loading = true;
        self.remote_error = None;
        self.run_bg(
            cx,
            move || client.courses(),
            |this, result, _cx| {
                this.remote_loading = false;
                match result {
                    Ok(courses) => {
                        this.remote_selected = courses.iter().map(|c| c.id).collect();
                        this.remote = courses;
                    }
                    Err(e) => {
                        this.remote_error = Some(if e.is_invalid_token() {
                            "Ta session Moodle a expiré : reconnecte-toi.".to_string()
                        } else {
                            e.to_string()
                        });
                    }
                }
            },
        );
    }

    // ------------------------------------------------------------------ synchronisation

    fn start_sync(&mut self, cx: &mut Context<Self>) {
        let year: AcademicYear = match Self::input_text(&self.year_input, cx).parse() {
            Ok(y) => y,
            Err(e) => {
                self.notify_err(e);
                return;
            }
        };
        let Some(client) = self.client() else { return };
        let Some(archive) = self.archive.clone() else {
            self.notify_err("Le dossier de l'archive n'est pas accessible (voir Réglages).");
            return;
        };
        let courses: Vec<Course> = self
            .remote
            .iter()
            .filter(|c| self.remote_selected.contains(&c.id))
            .cloned()
            .collect();
        if courses.is_empty() {
            self.notify_err("Coche au moins un cours.");
            return;
        }
        let ids: Vec<i64> = courses.iter().map(|c| c.id).collect();
        self.launch_sync(year, ids, false, cx, move |progress, cancel| {
            sync_courses(&client, &archive, year, &courses, progress, cancel)
        });
    }

    /// L'année où ranger ce qui vient de Moodle : celle du champ, sinon l'année en cours.
    fn sync_year(&self, cx: &Context<Self>) -> AcademicYear {
        Self::input_text(&self.year_input, cx)
            .parse()
            .unwrap_or_else(|_| AcademicYear::current())
    }

    /// Demande à Moodle ce qui a changé (quelques requêtes), puis récupère tout seul les
    /// fichiers nouveaux ou modifiés des cours déjà archivés. `manual` : lancé par le bouton,
    /// on dit aussi quand tout est à jour.
    fn check_news(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.checking || self.syncing {
            return;
        }
        let Some(client) = self.client() else { return };
        let Some(archive) = self.archive.clone() else { return };
        let year = self.sync_year(cx);
        self.checking = true;
        self.check_error = None;
        if self.remote.is_empty() {
            self.remote_loading = true;
        }
        self.run_bg(
            cx,
            move || -> archiver_core::Result<(Vec<Course>, CheckReport)> {
                let courses = client.courses()?;
                let report = check_courses(&client, &archive, year, &courses)?;
                Ok((courses, report))
            },
            move |this, result, cx| {
                this.checking = false;
                this.remote_loading = false;
                // Même en cas d'échec : on réessaie dans une heure, pas à chaque minute.
                this.config.last_check = now_unix();
                let _ = this.config.save();
                match result {
                    Ok((courses, report)) => {
                        if this.remote.is_empty() {
                            this.remote_selected = courses.iter().map(|c| c.id).collect();
                        }
                        this.remote = courses;
                        this.remote_error = None;
                        let has_news = report.has_news();
                        if manual && !has_news {
                            this.notify_ok(format!("Nouveautés : {}.", report.summary()));
                        }
                        this.check = Some(report.clone());
                        this.reload_archive();
                        // Un archivage lancé à la main entre-temps récupère déjà tout.
                        if has_news && !this.syncing {
                            this.start_news_sync(report, cx);
                        }
                    }
                    Err(e) => {
                        let text = if e.is_invalid_token() {
                            "Ta session Moodle a expiré : reconnecte-toi.".to_string()
                        } else {
                            e.to_string()
                        };
                        if manual {
                            this.notify_err(format!("Vérification impossible : {text}"));
                        }
                        if e.is_invalid_token() {
                            this.remote_error = Some(text.clone());
                        }
                        this.check_error = Some(text);
                    }
                }
            },
        );
    }

    /// Récupère les nouveautés trouvées par la vérification (fichiers manquants seulement).
    fn start_news_sync(&mut self, report: CheckReport, cx: &mut Context<Self>) {
        let Some(client) = self.client() else { return };
        let Some(archive) = self.archive.clone() else { return };
        let year = report.year;
        let ids: Vec<i64> = report
            .checks
            .iter()
            .filter(|c| matches!(c.state, CourseState::News(_)))
            .map(|c| c.course.id)
            .collect();
        self.launch_sync(year, ids, true, cx, move |progress, cancel| {
            sync_news(&client, &archive, &report, progress, cancel)
        });
    }

    /// Après un archivage réussi, ces cours ne sont plus « nouveaux » ni en attente.
    fn mark_synced(&mut self, ids: &[i64]) {
        if let Some(report) = &mut self.check {
            for c in &mut report.checks {
                if ids.contains(&c.course.id) {
                    c.state = CourseState::UpToDate;
                }
            }
        }
    }

    /// Lance un archivage en arrière-plan et suit son avancement à l'écran.
    fn launch_sync<W>(&mut self, year: AcademicYear, ids: Vec<i64>, news: bool, cx: &mut Context<Self>, work: W)
    where
        W: FnOnce(&Mutex<Progress>, &AtomicBool) -> archiver_core::Result<SyncReport> + Send + 'static,
    {
        self.syncing = true;
        self.syncing_news = news;
        if !news {
            self.toast = None;
        }
        self.cancel.store(false, Ordering::Relaxed);
        if let Ok(mut p) = self.progress.lock() {
            *p = Progress::default();
            p.running = true;
            p.course_total = ids.len();
        }
        let progress = self.progress.clone();
        let progress_bg = self.progress.clone();
        let cancel = self.cancel.clone();

        let task = cx.background_executor().spawn(async move {
            let result = work(&progress_bg, &cancel);
            if let Ok(mut p) = progress_bg.lock() {
                p.running = false;
                p.finished = true;
            }
            result
        });

        cx.spawn(async move |this, cx| {
            // Rafraîchit l'avancement à l'écran pendant que le travail avance.
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let finished = progress.lock().map(|p| p.finished).unwrap_or(true);
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
                if finished {
                    break;
                }
            }
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.syncing = false;
                this.syncing_news = false;
                if result.is_ok() {
                    this.mark_synced(&ids);
                }
                match result {
                    Ok(report) if news => this.notify_ok(format!("Nouveautés récupérées : {}.", report.summary())),
                    Ok(report) => this.notify_ok(format!("Archivage terminé : {}.", report.summary())),
                    Err(archiver_core::Error::Cancelled) => {
                        this.notify_ok("Archivage arrêté. Ce qui était déjà récupéré est gardé.")
                    }
                    Err(e) if e.is_invalid_token() => {
                        this.notify_err("Ta session Moodle a expiré : reconnecte-toi, puis relance l'archivage.")
                    }
                    Err(e) => this.notify_err(format!("L'archivage s'est arrêté : {e}")),
                }
                this.year = Some(year);
                this.reload_archive();
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------ emploi du temps

    /// Les créneaux de tous les calendriers, noms de matières complétés grâce aux cours de
    /// l'archive (l'export de l'université les coupe à 30 caractères).
    fn timetable_events(&self, feeds: &[Feed]) -> Vec<Event> {
        let mut events = timetable::merged_events(feeds);
        let known: Vec<String> = self
            .archive
            .as_ref()
            .and_then(|a| a.all_courses().ok())
            .unwrap_or_default()
            .into_iter()
            .map(|c| c.fullname)
            .collect();
        timetable::complete_subjects(&mut events, &known);
        events
    }

    /// Retélécharge les calendriers (en arrière-plan) ; ceux en échec gardent leur version.
    fn refresh_timetable(&mut self, cx: &mut Context<Self>) {
        if self.tt_loading || self.config.timetable_links.is_empty() {
            return;
        }
        let links = self.config.timetable_links.clone();
        self.tt_loading = true;
        self.run_bg(
            cx,
            move || timetable::refresh(&links),
            |this, feeds, _cx| {
                this.tt_loading = false;
                this.tt_refreshed = now_unix();
                // Un lien retiré pendant le téléchargement ne revient pas.
                this.tt_feeds = feeds
                    .into_iter()
                    .filter(|f| this.config.timetable_links.contains(&f.link))
                    .collect();
                this.tt_events = this.timetable_events(&this.tt_feeds);
            },
        );
    }

    /// Ajoute le lien collé, après avoir vérifié qu'il renvoie bien un calendrier.
    fn add_timetable_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let link = Self::input_text(&self.tt_link_input, cx);
        if link.is_empty() {
            self.notify_err("Colle d'abord le lien iCal de ton emploi du temps.");
            return;
        }
        if self.config.timetable_links.contains(&link) {
            self.notify_err("Ce calendrier est déjà ajouté.");
            return;
        }
        self.tt_link_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.tt_loading = true;
        self.run_bg(
            cx,
            move || {
                let cal = timetable::parse_ics(&timetable::fetch_ics(&link)?)?;
                Ok::<_, archiver_core::Error>((link, cal))
            },
            |this, result, cx| {
                this.tt_loading = false;
                match result {
                    Ok((link, cal)) => {
                        this.config.timetable_links.push(link);
                        if let Err(e) = this.config.save() {
                            this.notify_err(format!("Réglage non enregistré : {e}"));
                        } else {
                            let name = if cal.name.is_empty() {
                                "Emploi du temps".to_string()
                            } else {
                                cal.name.clone()
                            };
                            this.notify_ok(format!("{name} ajouté ({} créneaux).", cal.events.len()));
                        }
                        this.tt_week = timetable::week_of(now_unix());
                        this.refresh_timetable(cx);
                    }
                    Err(e) => this.notify_err(format!("Lien refusé : {e}")),
                }
            },
        );
    }

    fn remove_timetable_link(&mut self, link: &str) {
        self.config.timetable_links.retain(|l| l != link);
        if let Err(e) = self.config.save() {
            self.notify_err(format!("Réglage non enregistré : {e}"));
        }
        timetable::forget(link);
        self.tt_feeds.retain(|f| f.link != link);
        self.tt_events = self.timetable_events(&self.tt_feeds);
    }

    /// Masque ou réaffiche une matière (option non suivie, cours déjà validé…).
    fn toggle_subject(&mut self, key: &str) {
        let hidden = &mut self.config.timetable_hidden;
        if hidden.iter().any(|k| k == key) {
            hidden.retain(|k| k != key);
        } else {
            hidden.push(key.to_string());
        }
        if let Err(e) = self.config.save() {
            self.notify_err(format!("Réglage non enregistré : {e}"));
        }
    }

    // ------------------------------------------------------------------ messagerie

    fn mail_account(&self) -> Option<Account> {
        Some(Account::new(self.config.mail.clone()?, self.mail_password.clone()?))
    }

    /// Texte d'une erreur de la messagerie ; un mot de passe refusé l'oublie (il a changé ?).
    fn mail_failed(&mut self, e: archiver_core::Error) {
        self.mail_error = Some(match e {
            archiver_core::Error::MailLogin(msg) => {
                self.mail_password = None;
                format!(
                    "Connexion refusée par la messagerie de la fac ({msg}). Vérifie ton identifiant ENT et ton \
                     mot de passe ; s'ils sont bons, l'accès IMAP de ta boîte est peut-être fermé (à demander \
                     à la DSI)."
                )
            }
            other => format!("Messagerie injoignable : {other}"),
        });
    }

    /// L'identifiant ENT d'un compte Moodle déjà connecté (Moodle le connaît : c'est le même CAS).
    fn fetch_ent_user(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client() else { return };
        self.run_bg(
            cx,
            move || client.site_info(),
            |this, result, _cx| {
                if let Ok(info) = result {
                    if !info.username.is_empty() && this.config.ent_user.is_none() {
                        this.config.ent_user = Some(info.username);
                        let _ = this.config.save();
                    }
                }
            },
        );
    }

    /// L'identifiant ENT connu (celui de la messagerie, sinon celui de Moodle).
    fn known_ent_user(&self) -> Option<String> {
        self.config
            .mail
            .as_ref()
            .map(|m| m.user.clone())
            .or_else(|| self.config.ent_user.clone())
            .filter(|u| !u.is_empty())
    }

    /// Formulaire de la page Mails : identifiant repris de Moodle (sauf « autre identifiant »),
    /// mot de passe tapé, mode choisi (ou celui déjà réglé, pour déverrouiller).
    fn mail_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let user = match (&self.config.mail, self.known_ent_user()) {
            (Some(m), _) => m.user.clone(),
            (None, Some(u)) if !self.mail_custom_user => u,
            _ => Self::input_text(&self.mail_user_input, cx),
        };
        let password = self.mail_pass_input.read(cx).value().to_string();
        if user.is_empty() || password.is_empty() {
            self.mail_error = Some("Indique ton identifiant ENT et ton mot de passe.".into());
            return;
        }
        // Le mot de passe ne reste pas dans le champ.
        self.mail_pass_input.update(cx, |s, cx| s.set_value("", window, cx));
        let remember = match &self.config.mail {
            Some(m) => m.remember,
            None => self.mail_remember && creds::supported(),
        };
        let mut settings = MailSettings::new(user, remember);
        if let Some(old) = &self.config.mail {
            settings.host = old.host.clone();
            settings.port = old.port;
        }
        self.mail_connect(settings, password, false, cx);
    }

    /// Teste le compte sur la messagerie ; s'il est bon, garde le mot de passe selon le mode.
    /// `from_moodle` : lancé par la connexion Moodle (les messages le disent).
    fn mail_connect(&mut self, settings: MailSettings, password: String, from_moodle: bool, cx: &mut Context<Self>) {
        let remember = settings.remember;
        self.mail_loading = true;
        self.mail_error = None;
        self.run_bg(
            cx,
            move || -> archiver_core::Result<(Account, u32)> {
                let account = Account::new(settings, password);
                let unseen = account.check()?;
                if remember {
                    creds::save(&account.settings.user, account.password())?;
                } else {
                    creds::delete();
                }
                Ok((account, unseen))
            },
            move |this, result, cx| {
                this.mail_loading = false;
                match result {
                    Ok((account, unseen)) => {
                        this.config.mail = Some(account.settings.clone());
                        if let Err(e) = this.config.save() {
                            this.notify_err(format!("Réglage non enregistré : {e}"));
                        }
                        this.mail_password = Some(account.password().to_string());
                        this.mail_unseen = unseen;
                        this.mail_checked = now_unix();
                        this.notify_ok(format!(
                            "{}onnecté à ta messagerie : {}.",
                            if from_moodle { "Moodle et mails c" } else { "C" },
                            plural(unseen as usize, "mail non lu", "mails non lus")
                        ));
                        this.mail_refresh(cx);
                    }
                    Err(e) => {
                        this.mail_failed(e);
                        if from_moodle {
                            this.notify_err(
                                "Moodle est connecté, mais la messagerie refuse ce compte : détails dans la page Mails.",
                            );
                        }
                    }
                }
            },
        );
    }

    /// Recharge les dossiers et les derniers messages du dossier affiché.
    fn mail_refresh(&mut self, cx: &mut Context<Self>) {
        let Some(account) = self.mail_account() else { return };
        if self.mail_loading {
            return;
        }
        let folder = self.mail_folder.clone();
        self.mail_loading = true;
        self.run_bg(
            cx,
            move || account.overview(&folder, 60),
            |this, result, _cx| {
                this.mail_loading = false;
                this.mail_checked = now_unix();
                match result {
                    Ok(o) => {
                        this.mail_folders = o.folders;
                        this.mail_list = o.messages;
                        this.mail_unseen = o.unseen;
                        this.mail_error = None;
                    }
                    Err(e) => this.mail_failed(e),
                }
            },
        );
    }

    /// Toutes les 5 minutes : de nouveaux mails non lus ? On le dit, et la liste se met à jour.
    fn mail_check_new(&mut self, cx: &mut Context<Self>) {
        let Some(account) = self.mail_account() else { return };
        self.mail_checked = now_unix();
        self.mail_loading = true;
        let before = self.mail_unseen;
        self.run_bg(
            cx,
            move || account.check(),
            move |this, result, cx| {
                this.mail_loading = false;
                match result {
                    Ok(unseen) => {
                        this.mail_unseen = unseen;
                        if unseen > before {
                            let n = (unseen - before) as usize;
                            this.notify_ok(format!(
                                "{} dans ta boîte de la fac.",
                                plural(n, "nouveau mail", "nouveaux mails")
                            ));
                            if this.page == Page::Mail {
                                this.mail_refresh(cx);
                            }
                        }
                    }
                    Err(e) => this.mail_failed(e),
                }
            },
        );
    }

    fn mail_open_message(&mut self, uid: u32, cx: &mut Context<Self>) {
        let Some(account) = self.mail_account() else { return };
        let folder = self.mail_folder.clone();
        self.mail_loading = true;
        self.run_bg(
            cx,
            move || account.read(&folder, uid),
            move |this, result, _cx| {
                this.mail_loading = false;
                match result {
                    Ok(message) => {
                        if let Some(m) = this.mail_list.iter_mut().find(|m| m.uid == uid) {
                            if !m.seen && this.mail_folder == "INBOX" {
                                this.mail_unseen = this.mail_unseen.saturating_sub(1);
                            }
                            m.seen = true;
                        }
                        this.mail_open = Some(message);
                    }
                    Err(e) => this.mail_failed(e),
                }
            },
        );
    }

    /// Oublie la messagerie : mot de passe effacé de Windows et de la mémoire.
    fn mail_logout(&mut self) {
        creds::delete();
        self.config.mail = None;
        if let Err(e) = self.config.save() {
            self.notify_err(format!("Réglage non enregistré : {e}"));
        }
        self.mail_password = None;
        self.mail_folders.clear();
        self.mail_list.clear();
        self.mail_open = None;
        self.mail_unseen = 0;
        self.mail_error = None;
        self.notify_ok("Déconnecté de la messagerie : le mot de passe est oublié.");
    }

    // ------------------------------------------------------------------ serveur MCP

    fn mcp_port(&self) -> u16 {
        self.config.mcp.as_ref().map_or(mcp_server::DEFAULT_PORT, |m| m.port)
    }

    /// Lit les champs des Réglages et les enregistre ; `None` (avec un message) s'ils sont faux.
    fn mcp_save(&mut self, cx: &mut Context<Self>) -> Option<McpSettings> {
        let port = match Self::input_text(&self.mcp_port_input, cx).parse::<u16>() {
            Ok(p) if p > 0 => p,
            _ => {
                self.notify_err("Port du serveur MCP invalide (un nombre, par exemple 8765).");
                return None;
            }
        };
        let server_dir = PathBuf::from(Self::input_text(&self.mcp_dir_input, cx));
        if server_dir.as_os_str().is_empty() {
            self.mcp_edit = true;
            self.notify_err("Indique le dossier du serveur MCP (celui qui contient moodle_mcp.py).");
            return None;
        }
        let dest = Self::input_text(&self.mcp_dest_input, cx);
        let settings = McpSettings {
            server_dir,
            python: Self::input_text(&self.mcp_python_input, cx),
            dest: if dest.is_empty() {
                McpSettings::default().dest
            } else {
                PathBuf::from(dest)
            },
            port,
            public_host: Self::input_text(&self.mcp_host_input, cx),
            autostart: self.config.mcp.as_ref().is_some_and(|m| m.autostart),
        };
        if self.config.mcp.as_ref() != Some(&settings) {
            self.config.mcp = Some(settings.clone());
            if let Err(e) = self.config.save() {
                self.notify_err(format!("Réglage non enregistré : {e}"));
            }
        }
        Some(settings)
    }

    /// Démarre le serveur (ou le redémarre s'il tourne déjà), puis attend qu'il réponde.
    fn mcp_start(&mut self, cx: &mut Context<Self>) {
        let settings = if self.config.mcp.is_some() && !self.mcp_edit {
            self.config.mcp.clone()
        } else {
            self.mcp_save(cx)
        };
        let Some(settings) = settings else { return };
        let restart = self.mcp_running;
        self.mcp_busy = true;
        self.run_bg(
            cx,
            move || -> archiver_core::Result<bool> {
                if restart {
                    mcp_server::stop(settings.port)?;
                }
                mcp_server::start(&settings)?;
                for _ in 0..60 {
                    if mcp_server::is_running(settings.port) {
                        return Ok(true);
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                Ok(false)
            },
            move |this, result, _cx| {
                this.mcp_busy = false;
                this.mcp_running = mcp_server::is_running(this.mcp_port());
                match result {
                    Ok(true) => this.notify_ok(format!(
                        "Serveur MCP {} sur le port {}.",
                        if restart { "redémarré" } else { "démarré" },
                        this.mcp_port()
                    )),
                    Ok(false) => this.notify_err("Le serveur MCP ne répond pas : regarde son journal."),
                    Err(e) => this.notify_err(e.to_string()),
                }
            },
        );
    }

    fn mcp_stop(&mut self, cx: &mut Context<Self>) {
        let port = self.mcp_port();
        self.mcp_busy = true;
        self.run_bg(
            cx,
            move || mcp_server::stop(port),
            |this, result, _cx| {
                this.mcp_busy = false;
                this.mcp_running = mcp_server::is_running(this.mcp_port());
                match result {
                    Ok(()) => this.notify_ok("Serveur MCP arrêté."),
                    Err(e) => this.notify_err(e.to_string()),
                }
            },
        );
    }

    // ------------------------------------------------------------------ import / export

    fn export(&mut self, scope: Scope, suggested: String, cx: &mut Context<Self>) {
        let Some(archive) = self.archive.clone() else { return };
        let Some(dest) = rfd::FileDialog::new()
            .set_title("Exporter l'archive")
            .add_filter("Archive e-uapv", &[transfer::EXTENSION])
            .set_file_name(format!("{suggested}.{}", transfer::EXTENSION))
            .save_file()
        else {
            return;
        };
        let dest = with_extension(dest);
        self.busy = true;
        self.run_bg(
            cx,
            move || transfer::export(&archive, &dest, &scope).map(|r| (r, dest)),
            |this, result, _cx| {
                this.busy = false;
                match result {
                    Ok((r, dest)) => this.notify_ok(format!(
                        "Exporté : {} cours, {} fichiers ({}) dans {}.",
                        r.courses,
                        r.files,
                        format_size(r.bytes),
                        dest.display()
                    )),
                    Err(e) => this.notify_err(format!("Export impossible : {e}")),
                }
            },
        );
    }

    fn import_file(&mut self, cx: &mut Context<Self>) {
        let Some(archive) = self.archive.clone() else { return };
        let Some(src) = rfd::FileDialog::new()
            .set_title("Importer une archive (ajout, rien n'est remplacé)")
            .add_filter("Archive e-uapv", &[transfer::EXTENSION])
            .pick_file()
        else {
            return;
        };
        self.busy = true;
        self.run_bg(cx, move || transfer::import_file(&archive, &src), Self::after_import);
    }

    fn import_folder(&mut self, cx: &mut Context<Self>) {
        let Some(archive) = self.archive.clone() else { return };
        let year: AcademicYear = match Self::input_text(&self.import_year_input, cx).parse() {
            Ok(y) => y,
            Err(e) => {
                self.notify_err(e);
                return;
            }
        };
        let Some(src) = rfd::FileDialog::new()
            .set_title("Choisir un dossier de cours ou d'archive à ajouter")
            .pick_folder()
        else {
            return;
        };
        self.busy = true;
        self.run_bg(
            cx,
            move || transfer::import_plain_folder(&archive, year, &src),
            Self::after_import,
        );
    }

    fn after_import(&mut self, result: archiver_core::Result<transfer::ImportReport>, _cx: &mut Context<Self>) {
        self.busy = false;
        match result {
            Ok(r) => self.notify_ok(format!("Import terminé : {}.", r.summary())),
            Err(e) => self.notify_err(format!("Import impossible : {e}")),
        }
        self.reload_archive();
    }

    fn choose_archive_dir(&mut self) {
        let Some(dir) = rfd::FileDialog::new().set_title("Dossier de l'archive").pick_folder() else {
            return;
        };
        self.config.archive_dir = Some(dir);
        if let Err(e) = self.config.save() {
            self.notify_err(format!("Réglage non enregistré : {e}"));
        }
        self.open_course = None;
        self.year = None;
        self.reload_archive();
        self.notify_ok(format!("Archive : {}", self.config.archive_dir().display()));
    }

    // ------------------------------------------------------------------ rendu

    fn render_sidebar(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        let mail_nav = self.render_mail_nav(p, cx);
        let nav = |id: &'static str, text: &'static str, page: Page, active: bool| {
            div()
                .id(id)
                .px_3()
                .py_2()
                .rounded(p.radius)
                .text_sm()
                .cursor_pointer()
                .text_color(p.sidebar_fg)
                .when(active, |d| d.bg(p.sidebar_accent).font_weight(FontWeight::MEDIUM))
                .hover(|s| s.bg(p.sidebar_accent))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.page = page;
                    if page == Page::Archive {
                        this.open_course = None;
                    }
                    cx.notify();
                }))
                .child(text)
        };

        let years = self.years.iter().enumerate().map(|(ix, y)| {
            let y = *y;
            let active = self.page == Page::Archive && self.year == Some(y);
            div()
                .id(("side-year", ix))
                .px_3()
                .py_1p5()
                .rounded(p.radius)
                .text_sm()
                .cursor_pointer()
                .text_color(if active { p.sidebar_fg } else { p.muted_fg })
                .when(active, |d| d.bg(p.sidebar_accent))
                .hover(|s| s.bg(p.sidebar_accent))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.select_year(y);
                    cx.notify();
                }))
                .child(y.label())
        });

        let account = match &self.config.account_name {
            Some(name) if self.config.is_logged_in() => format!("Connecté : {name}"),
            _ => "Non connecté".to_string(),
        };
        let news_status = self.news_status();

        v_flex()
            .w(px(236.))
            .h_full()
            .flex_none()
            .bg(p.sidebar)
            .border_r_1()
            .border_color(p.sidebar_border)
            .p_3()
            .gap_1()
            .child(
                h_flex()
                    .px_3()
                    .pt_2()
                    .pb_4()
                    .gap_2p5()
                    .child(ui::logo(30., cx.theme_mode_is_dark()))
                    .child(
                        v_flex()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.sidebar_fg)
                                    .child("Agora"),
                            )
                            .child(div().text_xs().text_color(p.muted_fg).child("Tes cours à l'UAPV")),
                    ),
            )
            .child(nav("nav-archive", "Archive", Page::Archive, self.page == Page::Archive))
            .child(nav(
                "nav-timetable",
                "Emploi du temps",
                Page::Timetable,
                self.page == Page::Timetable,
            ))
            .child(mail_nav)
            .child(nav("nav-sync", "Synchroniser", Page::Sync, self.page == Page::Sync))
            .child(nav(
                "nav-settings",
                "Réglages",
                Page::Settings,
                self.page == Page::Settings,
            ))
            .child(
                div()
                    .px_3()
                    .pt_5()
                    .pb_1()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.muted_fg)
                    .child("Années"),
            )
            .when(self.years.is_empty(), |d| {
                d.child(
                    div()
                        .px_3()
                        .text_xs()
                        .text_color(p.muted_fg)
                        .child("Aucune pour l'instant"),
                )
            })
            .children(years)
            .child(div().flex_1())
            .child(
                v_flex()
                    .px_3()
                    .py_2()
                    .gap_0p5()
                    .border_t_1()
                    .border_color(p.sidebar_border)
                    .text_xs()
                    .text_color(p.muted_fg)
                    .child(account)
                    .when_some(news_status, |d, s| d.child(s)),
            )
            .into_any_element()
    }

    /// Une ligne sur la recherche de nouveautés, pour le bas de la barre latérale.
    fn news_status(&self) -> Option<String> {
        if !self.config.is_logged_in() {
            return None;
        }
        if self.checking {
            return Some("Recherche de nouveautés…".into());
        }
        if self.syncing_news {
            return Some("Récupération des nouveautés…".into());
        }
        if self.check_error.is_some() {
            return Some(format!("Vérification impossible ({})", ago(self.config.last_check)));
        }
        if self.config.last_check > 0 {
            return Some(format!("Nouveautés vérifiées {}", ago(self.config.last_check)));
        }
        None
    }

    /// Ouvre un cours ; ses fichiers arrivés depuis la dernière ouverture restent marqués
    /// « nouveau » tant qu'il est affiché.
    fn open_course_dir(&mut self, dir: PathBuf) {
        match mark_viewed(&dir) {
            Ok((m, new_since)) => {
                self.open_course = Some((dir, m));
                self.open_course_new_since = new_since;
                self.reload_archive();
            }
            Err(e) => self.notify_err(format!("Cours illisible : {e}")),
        }
    }

    fn render_header(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        let title = match self.page {
            Page::Archive => match (&self.open_course, self.year) {
                (Some((_, m)), _) => m.fullname.clone(),
                (None, Some(y)) => format!("Archive {y}"),
                (None, None) => "Archive".into(),
            },
            Page::Sync => "Synchroniser depuis Moodle".into(),
            Page::Timetable => "Emploi du temps".into(),
            Page::Mail => "Mails".into(),
            Page::Settings => "Réglages".into(),
        };
        let busy = self.busy || self.syncing;
        h_flex()
            .w_full()
            .h(px(56.))
            .flex_none()
            .px_6()
            .gap_2()
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg)
                    .child(title),
            )
            .child(
                Button::new("hdr-import")
                    .label("Importer")
                    .outline()
                    .small()
                    .disabled(busy)
                    .tooltip("Ajoute le contenu d'un fichier .euapv. Rien n'est remplacé.")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.import_file(cx);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("hdr-export")
                    .label("Exporter tout")
                    .primary()
                    .small()
                    .disabled(busy || self.years.is_empty())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let name = format!(
                            "archive-e-uapv-{}",
                            archiver_core::util::format_date(archiver_core::util::now_unix()).replace('/', "-")
                        );
                        this.export(Scope::All, name, cx);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn render_toast(&self, p: Pal, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (text, error) = self.toast.clone()?;
        Some(
            h_flex()
                .px_6()
                .pt_4()
                .gap_2()
                .child(ui::banner(p, text, error))
                .child(
                    Button::new("toast-close")
                        .label("Fermer")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.toast = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_archive(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        if let Some((dir, manifest)) = &self.open_course {
            return self.render_course(p, dir.clone(), manifest, cx);
        }
        if self.years.is_empty() {
            return v_flex()
                .gap_4()
                .child(ui::empty_state(
                    p,
                    "Ton archive est vide",
                    "Synchronise tes cours depuis Moodle, ou importe une archive existante.",
                ))
                .child(
                    h_flex()
                        .justify_center()
                        .gap_2()
                        .child(
                            Button::new("empty-sync")
                                .label("Synchroniser mes cours")
                                .primary()
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.page = Page::Sync;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("empty-import")
                                .label("Importer une archive")
                                .outline()
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.import_file(cx);
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element();
        }

        let query = fold(self.search.read(cx).value().as_ref());
        let courses: Vec<&CourseSummary> = self
            .courses
            .iter()
            .filter(|c| query.is_empty() || fold(&c.fullname).contains(&query) || fold(&c.shortname).contains(&query))
            .collect();
        let total_files: usize = self.courses.iter().map(|c| c.file_count).sum();
        let total_size: u64 = self.courses.iter().map(|c| c.total_size).sum();

        let year_tabs = self.years.iter().enumerate().map(|(ix, y)| {
            let y = *y;
            let active = self.year == Some(y);
            div()
                .id(("tab-year", ix))
                .px_3()
                .py_1()
                .rounded(p.radius)
                .text_sm()
                .cursor_pointer()
                .text_color(if active { p.fg } else { p.muted_fg })
                .when(active, |d| d.bg(p.bg).shadow_sm().font_weight(FontWeight::MEDIUM))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.select_year(y);
                    cx.notify();
                }))
                .child(y.label())
        });

        let cards = courses.iter().map(|c| {
            let dir = c.dir.clone();
            let id = SharedString::from(format!("course-{}", c.dir.display()));
            v_flex()
                .id(id)
                .w(px(300.))
                .gap_2()
                .p_4()
                .bg(p.bg)
                .border_1()
                .border_color(p.border)
                .rounded(p.radius_lg)
                .cursor_pointer()
                .hover(|s| s.border_color(p.muted_fg.opacity(0.5)).shadow_sm())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_course_dir(dir.clone());
                    cx.notify();
                }))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.fg)
                        .child(c.fullname.clone()),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .when(c.new_files > 0, |d| {
                            d.child(ui::badge_new(p, plural(c.new_files, "nouveau", "nouveaux")))
                        })
                        .child(ui::badge(p, format!("{} fichiers", c.file_count)))
                        .child(ui::badge(p, format_size(c.total_size))),
                )
                .child(ui::muted(p, format!("Archivé le {}", format_date(c.last_sync))).text_xs())
        });

        v_flex()
            .gap_5()
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .p_1()
                            .gap_1()
                            .rounded(p.radius_lg)
                            .bg(p.muted)
                            .children(year_tabs),
                    )
                    .child(div().flex_1())
                    .child(div().w(px(260.)).child(Input::new(&self.search))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(ui::muted(
                        p,
                        format!(
                            "{} cours · {} fichiers · {}",
                            self.courses.len(),
                            total_files,
                            format_size(total_size)
                        ),
                    ))
                    .child(div().flex_1())
                    .when_some(self.year, |d, y| {
                        d.child(
                            Button::new("export-year")
                                .label(format!("Exporter {y}"))
                                .outline()
                                .small()
                                .disabled(self.busy || self.syncing)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.export(Scope::Year(y), format!("archive-e-uapv-{y}"), cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(if courses.is_empty() {
                ui::empty_state(p, "Aucun cours", "Rien ne correspond à ta recherche.").into_any_element()
            } else {
                h_flex()
                    .flex_wrap()
                    .items_start()
                    .gap_4()
                    .children(cards)
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_course(&self, p: Pal, dir: PathBuf, m: &CourseManifest, cx: &mut Context<Self>) -> AnyElement {
        // Fichiers groupés par section, dans l'ordre du plan du cours.
        let mut groups: Vec<(String, Vec<&FileEntry>)> = Vec::new();
        for f in &m.files {
            let key = if f.section.is_empty() {
                f.path
                    .split('/')
                    .next()
                    .filter(|_| f.path.contains('/'))
                    .unwrap_or("Fichiers")
                    .to_string()
            } else {
                f.section.clone()
            };
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => v.push(f),
                None => groups.push((key, vec![f])),
            }
        }
        let order: Vec<&str> = m.outline.iter().map(|s| s.name.as_str()).collect();
        groups.sort_by_key(|(k, _)| order.iter().position(|o| *o == k.as_str()).unwrap_or(usize::MAX));

        let new_since = self.open_course_new_since;
        let new_count = m.files.iter().filter(|f| f.added_at > new_since).count();
        let mut row_ix = 0usize;
        let sections =
            groups.into_iter().map(|(name, files)| {
                let rows: Vec<AnyElement> =
                    files
                        .into_iter()
                        .map(|f| {
                            row_ix += 1;
                            let path = dir.join(&f.path);
                            let file_name = f.path.rsplit('/').next().unwrap_or(&f.path).to_string();
                            let sub = f.path.rsplit_once('/').map(|(a, _)| a.to_string()).unwrap_or_default();
                            let is_new = f.added_at > new_since;
                            h_flex()
                                .id(("file", row_ix))
                                .w_full()
                                .gap_3()
                                .px_3()
                                .py_2()
                                .rounded(p.radius)
                                .cursor_pointer()
                                .hover(|s| s.bg(p.accent))
                                .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
                                    cx.open_with_system(&path);
                                }))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(div().text_sm().text_color(p.fg).truncate().child(file_name))
                                        .when(!sub.is_empty(), |d| {
                                            d.child(div().text_xs().text_color(p.muted_fg).truncate().child(sub))
                                        }),
                                )
                                .when(is_new, |d| d.child(ui::badge_new(p, "nouveau")))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(p.muted_fg)
                                        .child(format_size(f.size)),
                                )
                                .child(div().flex_none().w(px(84.)).text_xs().text_color(p.muted_fg).child(
                                    format_date(if f.timemodified > 0 { f.timemodified } else { f.added_at }),
                                ))
                                .into_any_element()
                        })
                        .collect();
                ui::card(p)
                    .gap_1()
                    .p_3()
                    .child(ui::label(p, name).px_3().py_1())
                    .children(rows)
            });

        let open_dir = dir.clone();
        let plan = dir.join(archiver_core::archive::OUTLINE_MD);
        let export_dir = dir.clone();
        let export_name = format!("{} {}", m.fullname, m.year);
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("back")
                            .label("← Tous les cours")
                            .ghost()
                            .small()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.open_course = None;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("open-plan")
                            .label("Plan du cours")
                            .outline()
                            .small()
                            .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
                                cx.open_with_system(&plan);
                            })),
                    )
                    .child(
                        Button::new("open-dir")
                            .label("Ouvrir le dossier")
                            .outline()
                            .small()
                            .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
                                cx.open_with_system(&open_dir);
                            })),
                    )
                    .child(
                        Button::new("export-course")
                            .label("Exporter ce cours")
                            .outline()
                            .small()
                            .disabled(self.busy || self.syncing)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let name = archiver_core::util::safe_name(&export_name, 80);
                                this.export(Scope::Courses(vec![export_dir.clone()]), name, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(ui::badge(p, m.year.label()))
                    .when(!m.shortname.is_empty() && m.shortname != m.fullname, |d| {
                        d.child(ui::badge(p, m.shortname.clone()))
                    })
                    .when(new_count > 0, |d| {
                        d.child(ui::badge_new(p, plural(new_count, "nouveau", "nouveaux")))
                    })
                    .child(ui::badge(p, format!("{} fichiers", m.files.len())))
                    .child(ui::badge(p, format_size(m.total_size())))
                    .child(ui::muted(p, format!("Dernier archivage : {}", format_date(m.last_sync))).text_xs()),
            )
            .when(m.files.is_empty(), |d| {
                d.child(ui::empty_state(
                    p,
                    "Aucun fichier",
                    "Ce cours n'avait pas de support téléchargeable.",
                ))
            })
            .children(sections)
            .into_any_element()
    }

    /// Dans la connexion Moodle : utiliser aussi ce compte ENT pour les mails de la fac.
    fn render_login_mail_choice(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        let choice = |id: &'static str, label: &'static str, value: MailLink| {
            Button::new(id)
                .label(label)
                .xsmall()
                .outline()
                .selected(self.login_mail == value)
                .disabled(value == MailLink::Remember && !creds::supported())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.login_mail = value;
                    cx.notify();
                }))
        };
        v_flex()
            .gap_1p5()
            .pt_1()
            .child(ui::label(p, "Mails de la fac avec ce compte"))
            .child(
                h_flex()
                    .gap_2()
                    .child(choice(
                        "link-remember",
                        "Garder le mot de passe (chiffré par Windows)",
                        MailLink::Remember,
                    ))
                    .child(choice(
                        "link-session",
                        "Le demander à chaque ouverture",
                        MailLink::Session,
                    ))
                    .child(choice("link-off", "Pas de mails", MailLink::Off)),
            )
            .child(
                ui::muted(
                    p,
                    match self.login_mail {
                        MailLink::Remember => {
                            "La messagerie (Partage) utilise le même compte : le mot de passe est gardé chiffré par \
                             Windows pour elle, jamais dans un fichier."
                        }
                        MailLink::Session => {
                            "La messagerie utilise le même compte ; le mot de passe reste en mémoire jusqu'à la \
                             fermeture d'Agora, puis il sera redemandé (lui seul)."
                        }
                        MailLink::Off => "Seulement Moodle. Tu pourras activer les mails plus tard (page Mails).",
                    },
                )
                .text_xs(),
            )
            .into_any_element()
    }

    fn render_login(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        if self.config.is_logged_in() {
            return ui::card(p)
                .child(ui::card_header(
                    p,
                    "Compte Moodle",
                    format!(
                        "Connecté en tant que {} sur {}",
                        self.config.account_name.clone().unwrap_or_else(|| "?".into()),
                        self.config.moodle_url
                    ),
                ))
                .child(
                    h_flex().gap_2().child(
                        Button::new("logout")
                            .label("Se déconnecter")
                            .outline()
                            .small()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.logout();
                                cx.notify();
                            })),
                    ),
                )
                .into_any_element();
        }

        let mail_choice = self.render_login_mail_choice(p, cx);
        let mode_tab = |id: &'static str, text: &'static str, mode: LoginMode| {
            let active = self.login_mode == mode;
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded(p.radius)
                .text_sm()
                .cursor_pointer()
                .text_color(if active { p.fg } else { p.muted_fg })
                .when(active, |d| d.bg(p.bg).shadow_sm().font_weight(FontWeight::MEDIUM))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.login_mode = mode;
                    this.login_error = None;
                    cx.notify();
                }))
                .child(text)
        };

        let fields = match self.login_mode {
            LoginMode::Cas | LoginMode::Direct => v_flex()
                .gap_3()
                .child(
                    v_flex()
                        .gap_1p5()
                        .child(ui::label(p, "Identifiant"))
                        .child(Input::new(&self.user_input)),
                )
                .child(
                    v_flex()
                        .gap_1p5()
                        .child(ui::label(p, "Mot de passe"))
                        .child(Input::new(&self.password_input)),
                )
                .child(ui::muted(
                    p,
                    if self.login_mode == LoginMode::Cas {
                        "Pour Moodle, le mot de passe sert seulement à te connecter au CAS : seul un jeton est gardé."
                    } else {
                        "Pour un compte Moodle local (sans CAS). Le mot de passe n'est jamais enregistré."
                    },
                ))
                .child(mail_choice)
                .into_any_element(),
            LoginMode::Paste => {
                let url = normalize_url(&Self::input_text(&self.url_input, cx));
                let launch = if url.is_empty() {
                    None
                } else {
                    Some(auth::launch_url(&url, &self.passport))
                };
                v_flex()
                    .gap_3()
                    .child(ui::muted(
                        p,
                        "Utile si le CAS demande une double authentification. 1. Ouvre la page de connexion \
                         dans ton navigateur et connecte-toi. 2. À la fin, le navigateur essaie d'ouvrir \
                         « moodlemobile://token=… » : copie cette adresse (outils de dév F12 > Réseau > \
                         dernière requête launch.php > en-tête Location). 3. Colle-la ci-dessous.",
                    ))
                    .child(
                        Button::new("open-launch")
                            .label("Ouvrir la page de connexion")
                            .outline()
                            .small()
                            .disabled(launch.is_none())
                            .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
                                if let Some(u) = &launch {
                                    cx.open_url(u);
                                }
                            })),
                    )
                    .child(Input::new(&self.paste_input))
                    .into_any_element()
            }
            LoginMode::Key => v_flex()
                .gap_3()
                .child(ui::muted(
                    p,
                    "Colle une clé copiée depuis Moodle : Préférences > Clés de sécurité (si la page existe).",
                ))
                .child(Input::new(&self.paste_input))
                .into_any_element(),
        };

        ui::card(p)
            .child(ui::card_header(
                p,
                "Connexion à Moodle",
                "Une seule fois : l'appli garde ensuite un jeton d'accès en lecture, comme l'app mobile Moodle.",
            ))
            .child(
                v_flex()
                    .gap_1p5()
                    .child(ui::label(p, "Adresse du Moodle"))
                    .child(Input::new(&self.url_input)),
            )
            .child(
                h_flex()
                    .p_1()
                    .gap_1()
                    .rounded(p.radius_lg)
                    .bg(p.muted)
                    .child(mode_tab("mode-cas", "ENT (CAS)", LoginMode::Cas))
                    .child(mode_tab("mode-paste", "Coller l'URL", LoginMode::Paste))
                    .child(mode_tab("mode-key", "Clé", LoginMode::Key))
                    .child(mode_tab("mode-direct", "Compte local", LoginMode::Direct)),
            )
            .child(fields)
            .when_some(self.login_error.clone(), |d, e| d.child(ui::banner(p, e, true)))
            .child(
                h_flex().child(
                    Button::new("login")
                        .label(if self.login_busy {
                            "Connexion…"
                        } else {
                            "Se connecter"
                        })
                        .primary()
                        .loading(self.login_busy)
                        .disabled(self.login_busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.login(window, cx);
                            cx.notify();
                        })),
                ),
            )
            .into_any_element()
    }

    fn render_remote(&self, p: Pal, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.config.is_logged_in() {
            return None;
        }
        let rows = self.remote.iter().enumerate().map(|(ix, c)| {
            let id = c.id;
            let checked = self.remote_selected.contains(&id);
            h_flex()
                .id(("remote", ix))
                .w_full()
                .gap_3()
                .px_3()
                .py_2()
                .rounded(p.radius)
                .cursor_pointer()
                .hover(|s| s.bg(p.accent))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if !this.remote_selected.remove(&id) {
                        this.remote_selected.insert(id);
                    }
                    cx.notify();
                }))
                .child(ui::checkbox(p, checked))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_sm()
                        .text_color(p.fg)
                        .truncate()
                        .child(c.display_name()),
                )
                .children(
                    self.check
                        .as_ref()
                        .and_then(|r| r.state_of(id))
                        .map(|state| match state {
                            CourseState::NotArchived => ui::badge_new(p, "nouveau cours"),
                            CourseState::News(files) => ui::badge_new(p, plural(files.len(), "nouveau", "nouveaux")),
                            CourseState::UpToDate => ui::badge(p, "à jour"),
                            CourseState::Failed(_) => ui::badge(p, "non vérifié"),
                        }),
                )
        });

        let selected = self.remote_selected.len();
        let all_selected = selected == self.remote.len() && !self.remote.is_empty();
        Some(
            ui::card(p)
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().min_w(px(0.)).child(ui::card_header(
                            p,
                            "Tes cours sur Moodle",
                            "Coche les cours à archiver. Tout est rangé dans l'année choisie, sans jamais rien écraser.",
                        )))
                        .child(
                            Button::new("reload-remote")
                                .label("Actualiser")
                                .ghost()
                                .small()
                                .loading(self.remote_loading)
                                .disabled(self.remote_loading || self.syncing)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.load_remote_courses(cx);
                                    cx.notify();
                                })),
                        ),
                )
                .when_some(self.remote_error.clone(), |d, e| d.child(ui::banner(p, e, true)))
                .when(self.remote_loading && self.remote.is_empty(), |d| d.child(ui::muted(p, "Chargement de tes cours…")))
                .when(!self.remote.is_empty(), |d| {
                    d.child(
                        h_flex()
                            .px_3()
                            .gap_2()
                            .child(
                                Button::new("toggle-all")
                                    .label(if all_selected { "Tout décocher" } else { "Tout cocher" })
                                    .ghost()
                                    .xsmall()
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        if all_selected {
                                            this.remote_selected.clear();
                                        } else {
                                            this.remote_selected = this.remote.iter().map(|c| c.id).collect();
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(ui::muted(p, format!("{selected} sur {}", self.remote.len())).text_xs()),
                    )
                    .child(v_flex().gap_0p5().children(rows))
                })
                .child(
                    h_flex()
                        .pt_2()
                        .gap_3()
                        .items_end()
                        .child(
                            v_flex()
                                .gap_1p5()
                                .w(px(160.))
                                .child(ui::label(p, "Année universitaire"))
                                .child(Input::new(&self.year_input)),
                        )
                        .child(
                            Button::new("start-sync")
                                .label(format!("Archiver {selected} cours"))
                                .primary()
                                .disabled(self.syncing || selected == 0)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.start_sync(cx);
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_progress(&self, p: Pal, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.syncing {
            return None;
        }
        let snap = self.progress.lock().ok()?.clone();
        let fraction = if snap.course_total == 0 {
            0.0
        } else {
            let within = if snap.files_total == 0 {
                0.0
            } else {
                snap.files_done as f32 / snap.files_total as f32
            };
            ((snap.course_index.saturating_sub(1)) as f32 + within) / snap.course_total as f32
        };
        let log: Vec<AnyElement> = snap
            .log
            .iter()
            .rev()
            .take(10)
            .rev()
            .map(|l| {
                div()
                    .text_xs()
                    .text_color(p.muted_fg)
                    .truncate()
                    .child(l.clone())
                    .into_any_element()
            })
            .collect();
        Some(
            ui::card(p)
                .child(ui::card_header(
                    p,
                    format!(
                        "{} ({}/{})",
                        if self.syncing_news {
                            "Récupération des nouveautés"
                        } else {
                            "Archivage en cours"
                        },
                        snap.course_index.max(1),
                        snap.course_total
                    ),
                    snap.current_course.clone(),
                ))
                .child(ui::progress_bar(p, fraction))
                .child(
                    ui::muted(
                        p,
                        format!("Fichiers du cours : {}/{}", snap.files_done, snap.files_total),
                    )
                    .text_xs(),
                )
                .child(v_flex().gap_0p5().p_3().rounded(p.radius).bg(p.muted).children(log))
                .child(
                    h_flex().child(Button::new("cancel-sync").label("Arrêter").outline().small().on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.cancel.store(true, Ordering::Relaxed);
                            cx.notify();
                        }),
                    )),
                )
                .into_any_element(),
        )
    }

    fn render_news(&self, p: Pal, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.config.is_logged_in() {
            return None;
        }
        let description = if self.config.auto_sync() {
            "L'appli regarde toute seule au lancement puis toutes les heures, et récupère les fichiers \
             nouveaux ou modifiés des cours déjà archivés. Rien n'est jamais remplacé."
        } else {
            "Vérification automatique désactivée (voir Réglages) : utilise le bouton pour regarder."
        };
        let status = if self.checking {
            "Recherche en cours…".to_string()
        } else if let Some(e) = &self.check_error {
            format!("Dernière vérification impossible : {e}")
        } else {
            match (&self.check, self.config.last_check) {
                (Some(r), t) => format!("Vérifié {} : {}.", ago(t), r.summary()),
                (None, t) if t > 0 => format!("Dernière vérification {}.", ago(t)),
                _ => "Pas encore vérifié.".to_string(),
            }
        };
        Some(
            ui::card(p)
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().min_w(px(0.)).child(ui::card_header(
                            p,
                            "Nouveautés sur Moodle",
                            description,
                        )))
                        .child(
                            Button::new("check-news")
                                .label("Vérifier maintenant")
                                .outline()
                                .small()
                                .loading(self.checking)
                                .disabled(self.checking || self.syncing || self.archive.is_none())
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.check_news(true, cx);
                                    cx.notify();
                                })),
                        ),
                )
                .child(ui::muted(p, status))
                .into_any_element(),
        )
    }

    fn render_sync(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .gap_5()
            .max_w(px(760.))
            .children(self.render_progress(p, cx))
            .children(self.render_news(p, cx))
            .child(self.render_login(p, cx))
            .children(self.render_remote(p, cx))
            .into_any_element()
    }

    fn render_timetable(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        if self.config.timetable_links.is_empty() {
            return v_flex()
                .gap_5()
                .max_w(px(760.))
                .child(ui::empty_state(
                    p,
                    "Ton emploi du temps, ici",
                    "Colle ci-dessous le lien iCal de ton emploi du temps, copié depuis edt.univ-avignon.fr.",
                ))
                .child(self.render_tt_links(p, cx))
                .into_any_element();
        }
        const WEEK: i64 = 7 * 86_400;
        let now = now_unix();
        let this_week = timetable::week_of(now);
        let week = self.tt_week;
        let hidden = self.config.timetable_hidden.len();
        let evaluations = timetable::week_days(&self.tt_events, &self.config.timetable_hidden, week)
            .iter()
            .flat_map(|(_, list)| list.iter())
            .filter(|e| e.is_evaluation())
            .count();
        let feeds_error = self.tt_feeds.iter().any(|f| f.error.is_some());
        let status = if self.tt_loading {
            "Mise à jour…".to_string()
        } else {
            format!("Mis à jour {}", ago(self.tt_refreshed))
        };
        let customize_label = match (self.tt_customize, hidden) {
            (true, _) => "Terminé".to_string(),
            (false, 0) => "Personnaliser".to_string(),
            (false, n) => format!("Personnaliser · {n} masquée{}", if n > 1 { "s" } else { "" }),
        };
        let customize = Button::new("tt-customize")
            .label(customize_label)
            .small()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.tt_customize = !this.tt_customize;
                cx.notify();
            }));
        let customize = if self.tt_customize {
            customize.primary()
        } else {
            customize.outline()
        };

        let toolbar = h_flex()
            .gap_2()
            .child(
                Button::new("tt-prev")
                    .label("‹")
                    .outline()
                    .small()
                    .tooltip("Semaine précédente")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.tt_week -= WEEK;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("tt-next")
                    .label("›")
                    .outline()
                    .small()
                    .tooltip("Semaine suivante")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.tt_week += WEEK;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("tt-today")
                    .label("Aujourd'hui")
                    .outline()
                    .small()
                    .disabled(week == this_week)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.tt_week = this_week;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .pl_2()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg)
                    .child(timetable::format_week(week)),
            )
            .when(evaluations > 0 && !self.tt_customize, |d| {
                d.child(ui::badge_alert(
                    p,
                    format!(
                        "{evaluations} évaluation{} cette semaine",
                        if evaluations > 1 { "s" } else { "" }
                    ),
                ))
            })
            .child(div().flex_1())
            .child(ui::muted(p, status).text_xs())
            .child(
                Button::new("tt-refresh")
                    .label("Actualiser")
                    .ghost()
                    .small()
                    .loading(self.tt_loading)
                    .disabled(self.tt_loading)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.refresh_timetable(cx);
                        cx.notify();
                    })),
            )
            .child(customize);

        let body = if self.tt_customize {
            v_flex()
                .gap_5()
                .max_w(px(760.))
                .child(self.render_tt_subjects(p, now, cx))
                .child(self.render_tt_links(p, cx))
                .into_any_element()
        } else {
            self.render_tt_grid(p, now)
        };
        v_flex()
            .gap_4()
            .child(toolbar)
            .when(feeds_error && !self.tt_customize, |d| {
                d.child(ui::banner(
                    p,
                    "Un calendrier n'a pas pu être mis à jour : sa dernière version reste affichée \
                     (détails dans Personnaliser).",
                    true,
                ))
            })
            .child(body)
            .into_any_element()
    }

    /// La semaine en grille : une colonne par jour (lundi à vendredi), les créneaux placés selon
    /// leur heure, une couleur par matière, la ligne de l'heure actuelle.
    fn render_tt_grid(&self, p: Pal, now: i64) -> AnyElement {
        const HOUR_PX: f32 = 68.0;
        const HEADER_PX: f32 = 58.0;
        let days = timetable::week_days(&self.tt_events, &self.config.timetable_hidden, self.tt_week);
        let span = |e: &Event| {
            let start = timetable::minutes_of_day(timetable::to_paris(e.start));
            let end = timetable::minutes_of_day(timetable::to_paris(e.end));
            (start, if end <= start { 24 * 60 } else { end })
        };
        // Les heures affichées : 8 h à 18 h au moins, élargies aux cours de la semaine.
        let (mut first, mut last) = (8, 18);
        for e in days.iter().flat_map(|(_, list)| list.iter()).filter(|e| !e.all_day) {
            let (start, end) = span(e);
            first = first.min(start / 60);
            last = last.max((end + 59) / 60);
        }
        let first = first.max(6);
        let last = last.clamp(first + 1, 24);
        let height = (last - first) as f32 * HOUR_PX;
        let y = move |minutes: i64| ((minutes - first * 60) as f32 / 60.0 * HOUR_PX).clamp(0.0, height);
        let wall_now = timetable::to_paris(now);
        let today = wall_now - wall_now.rem_euclid(86_400);
        let now_minutes = timetable::minutes_of_day(wall_now);
        let empty = days.iter().all(|(_, list)| list.is_empty());
        // Une couleur par matière, dans l'ordre alphabétique : stable d'une semaine à l'autre.
        let color_keys: Vec<String> = timetable::subjects(&self.tt_events, &[], 0)
            .into_iter()
            .map(|s| s.key)
            .collect();

        let gutter = v_flex().w(px(48.)).flex_none().child(div().h(px(HEADER_PX))).child(
            div().relative().h(px(height)).children((first..last).map(|h| {
                div()
                    .absolute()
                    .top(px((h - first) as f32 * HOUR_PX - 7.0))
                    .right(px(8.))
                    .text_xs()
                    .text_color(p.muted_fg)
                    .child(format!("{h:02}:00"))
            })),
        );

        let columns = days.into_iter().enumerate().map(|(day_ix, (day, list))| {
            let is_today = day == today;
            let (all_day, timed): (Vec<Event>, Vec<Event>) = list.into_iter().partition(|e| e.all_day);
            let lanes = timetable::lanes(&timed);
            let (_, _, day_number) = archiver_core::util::ymd_from_unix(day);
            let header = v_flex()
                .h(px(HEADER_PX))
                .items_center()
                .justify_center()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if is_today { p.fg } else { p.muted_fg })
                        .child(timetable::weekday_name(day).to_uppercase()),
                )
                .child(
                    div()
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(is_today, |d| d.bg(p.primary).text_color(p.primary_fg))
                        .when(!is_today, |d| d.text_color(p.fg))
                        .child(day_number.to_string()),
                );
            let body = div()
                .relative()
                .h(px(height))
                .border_l_1()
                .border_color(p.border)
                .when(is_today, |d| d.bg(p.muted.opacity(0.35)))
                .children((1..last - first).map(|i| {
                    div()
                        .absolute()
                        .top(px(i as f32 * HOUR_PX))
                        .left_0()
                        .right_0()
                        .h(px(1.))
                        .bg(p.border.opacity(0.6))
                }))
                // Jour férié, vacances : toute la colonne, en grisé.
                .children(all_day.iter().map(|e| {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(p.muted.opacity(0.8))
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.muted_fg)
                        .child(e.subject.clone())
                }))
                .children(timed.iter().zip(lanes).enumerate().map(|(k, (e, (lane, lanes)))| {
                    let (start, end) = span(e);
                    let hue =
                        timetable::palette_hue(color_keys.iter().position(|k| *k == e.subject_key()).unwrap_or(0));
                    event_block(
                        p,
                        e,
                        day_ix * 100 + k,
                        hue,
                        y(start),
                        y(end) - y(start),
                        lane,
                        lanes,
                        e.end <= now,
                    )
                }))
                .when(is_today && (first * 60..=last * 60).contains(&now_minutes), |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(y(now_minutes) - 1.0))
                            .left_0()
                            .right_0()
                            .h(px(2.))
                            .bg(p.danger)
                            .child(
                                div()
                                    .absolute()
                                    .left(px(-4.))
                                    .top(px(-3.))
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(p.danger),
                            ),
                    )
                });
            v_flex().flex_1().min_w(px(0.)).child(header).child(body)
        });

        v_flex()
            .gap_2()
            .when(empty, |d| {
                d.child(ui::muted(
                    p,
                    "Aucun cours cette semaine : vacances, ou matières masquées dans Personnaliser.",
                ))
            })
            .child(
                div()
                    .w_full()
                    .pt_1()
                    .pb_3()
                    .pr_3()
                    .rounded(p.radius_lg)
                    .border_1()
                    .border_color(p.border)
                    .bg(p.bg)
                    .child(h_flex().w_full().items_start().child(gutter).children(columns)),
            )
            .into_any_element()
    }

    /// « Mes cours » : une case par matière, décochée = masquée de l'emploi du temps.
    fn render_tt_subjects(&self, p: Pal, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let subjects = timetable::subjects(&self.tt_events, &self.config.timetable_hidden, now);
        let any_hidden = subjects.iter().any(|s| s.hidden);
        let rows = subjects.into_iter().enumerate().map(|(ix, s)| {
            let key = s.key.clone();
            let detail = match (s.kinds.is_empty(), s.upcoming) {
                (true, 0) => "plus de créneau à venir".to_string(),
                (true, n) => format!("{n} à venir"),
                (false, 0) => format!("{} · plus de créneau à venir", s.kinds.join(", ")),
                (false, n) => format!("{} · {n} à venir", s.kinds.join(", ")),
            };
            h_flex()
                .id(("tt-subject", ix))
                .w_full()
                .gap_3()
                .px_3()
                .py_2()
                .rounded(p.radius)
                .cursor_pointer()
                .hover(|st| st.bg(p.accent))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.toggle_subject(&key);
                    cx.notify();
                }))
                .child(ui::checkbox(p, !s.hidden))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_sm()
                        .text_color(if s.hidden { p.muted_fg } else { p.fg })
                        .truncate()
                        .child(s.name),
                )
                .child(div().flex_none().text_xs().text_color(p.muted_fg).child(detail))
        });
        ui::card(p)
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w(px(0.)).child(ui::card_header(
                        p,
                        "Mes cours",
                        "Décoche ce que tu ne suis pas (options non choisies, cours déjà validés…) : \
                         ces matières disparaissent de ton emploi du temps.",
                    )))
                    .when(any_hidden, |d| {
                        d.child(
                            Button::new("tt-show-all")
                                .label("Tout réafficher")
                                .ghost()
                                .small()
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.config.timetable_hidden.clear();
                                    if let Err(e) = this.config.save() {
                                        this.notify_err(format!("Réglage non enregistré : {e}"));
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(v_flex().gap_0p5().children(rows))
            .into_any_element()
    }

    /// « Calendriers » : les liens iCal suivis, et le champ pour en coller un.
    fn render_tt_links(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        let feeds = self.tt_feeds.iter().enumerate().map(|(ix, f)| {
            let link = f.link.clone();
            let events = f.calendar.as_ref().map_or(0, |c| c.events.len());
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_3()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .child(div().text_sm().text_color(p.fg).truncate().child(f.label()))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.muted_fg)
                                        .child(format!("{events} créneaux · mis à jour {}", ago(f.fetched_at))),
                                ),
                        )
                        .child(
                            Button::new(("tt-remove", ix))
                                .label("Retirer")
                                .ghost()
                                .xsmall()
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.remove_timetable_link(&link);
                                    cx.notify();
                                })),
                        ),
                )
                .when_some(f.error.clone(), |d, e| d.child(ui::banner(p, e, true)))
        });
        ui::card(p)
            .child(ui::card_header(
                p,
                "Calendriers",
                "Colle le lien iCal (.ics) de ton emploi du temps, copié depuis edt.univ-avignon.fr. \
                 Tu peux en ajouter plusieurs (celui d'une autre promo si tu redoubles, par exemple), \
                 puis décocher dans « Mes cours » ce que tu ne suis pas.",
            ))
            .children(feeds)
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.tt_link_input)))
                    .child(
                        Button::new("tt-add")
                            .label("Ajouter")
                            .primary()
                            .small()
                            .loading(self.tt_loading)
                            .disabled(self.tt_loading)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.add_timetable_link(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    /// « Mails » dans la barre latérale, avec le nombre de non lus.
    fn render_mail_nav(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        let active = self.page == Page::Mail;
        h_flex()
            .id("nav-mail")
            .px_3()
            .py_2()
            .gap_2()
            .rounded(p.radius)
            .text_sm()
            .cursor_pointer()
            .text_color(p.sidebar_fg)
            .when(active, |d| d.bg(p.sidebar_accent).font_weight(FontWeight::MEDIUM))
            .hover(|s| s.bg(p.sidebar_accent))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.page = Page::Mail;
                if this.mail_list.is_empty() && this.mail_error.is_none() {
                    this.mail_refresh(cx);
                }
                cx.notify();
            }))
            .child(div().flex_1().child("Mails"))
            .when(self.mail_unseen > 0, |d| {
                d.child(ui::badge_new(p, self.mail_unseen.to_string()))
            })
            .into_any_element()
    }

    fn render_mail(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        if self.mail_account().is_none() {
            return self.render_mail_login(p, cx);
        }
        if let Some(m) = &self.mail_open {
            return self.render_mail_message(p, m, cx);
        }
        let folder_label = |name: &str| {
            self.mail_folders
                .iter()
                .find(|f| f.name == name)
                .map(|f| f.label.clone())
                .unwrap_or_else(|| "Boîte de réception".into())
        };
        let chips = self.mail_folders.iter().enumerate().map(|(ix, f)| {
            let active = f.name == self.mail_folder;
            let name = f.name.clone();
            div()
                .id(("mail-folder", ix))
                .px_3()
                .py_1()
                .rounded(p.radius)
                .text_sm()
                .cursor_pointer()
                .text_color(if active { p.fg } else { p.muted_fg })
                .when(active, |d| d.bg(p.bg).shadow_sm().font_weight(FontWeight::MEDIUM))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mail_folder = name.clone();
                    this.mail_list.clear();
                    this.mail_refresh(cx);
                    cx.notify();
                }))
                .child(f.label.clone())
        });
        let rows = self.mail_list.iter().enumerate().map(|(ix, m)| {
            let uid = m.uid;
            let unread = !m.seen;
            h_flex()
                .id(("mail", ix))
                .w_full()
                .gap_3()
                .px_3()
                .py_2()
                .rounded(p.radius)
                .cursor_pointer()
                .hover(|s| s.bg(p.accent))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mail_open_message(uid, cx);
                    cx.notify();
                }))
                .child(
                    div()
                        .flex_none()
                        .size(px(7.))
                        .rounded_full()
                        .when(unread, |d| d.bg(p.primary)),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(190.))
                        .text_sm()
                        .truncate()
                        .text_color(p.fg)
                        .when(unread, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(if m.from.is_empty() {
                            "—".to_string()
                        } else {
                            m.from.clone()
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_sm()
                        .truncate()
                        .text_color(if unread { p.fg } else { p.muted_fg })
                        .child(m.subject.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(p.muted_fg)
                        .child(mail_date(m.date)),
                )
        });
        let status = if self.mail_loading {
            "Chargement…".to_string()
        } else {
            format!("Vérifié {}", ago(self.mail_checked))
        };
        let user = self.config.mail.as_ref().map(|m| m.user.clone()).unwrap_or_default();
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .flex_wrap()
                            .p_1()
                            .gap_1()
                            .rounded(p.radius_lg)
                            .bg(p.muted)
                            .children(chips),
                    )
                    .child(div().flex_1())
                    .child(ui::muted(p, status).text_xs())
                    .child(
                        Button::new("mail-refresh")
                            .label("Actualiser")
                            .ghost()
                            .small()
                            .loading(self.mail_loading)
                            .disabled(self.mail_loading)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.mail_refresh(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("mail-logout")
                            .label("Se déconnecter")
                            .ghost()
                            .small()
                            .tooltip(format!("{user} : oublie le mot de passe sur ce PC"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.mail_logout();
                                cx.notify();
                            })),
                    ),
            )
            .when_some(self.mail_error.clone(), |d, e| d.child(ui::banner(p, e, true)))
            .child(
                ui::card(p)
                    .gap_0p5()
                    .p_2()
                    .child(
                        ui::label(
                            p,
                            format!(
                                "{} · {}",
                                folder_label(&self.mail_folder),
                                plural(self.mail_list.len(), "message", "messages")
                            ),
                        )
                        .px_3()
                        .py_1(),
                    )
                    .when(self.mail_list.is_empty() && !self.mail_loading, |d| {
                        d.child(ui::muted(p, "Aucun mail dans ce dossier.").px_3().py_2())
                    })
                    .children(rows),
            )
            .into_any_element()
    }

    fn render_mail_message(&self, p: Pal, m: &MailMessage, cx: &mut Context<Self>) -> AnyElement {
        let back = self
            .mail_folders
            .iter()
            .find(|f| f.name == self.mail_folder)
            .map(|f| f.label.clone())
            .unwrap_or_else(|| "Boîte de réception".into());
        v_flex()
            .gap_4()
            .max_w(px(860.))
            .child(
                h_flex().child(
                    Button::new("mail-back")
                        .label(format!("← {back}"))
                        .ghost()
                        .small()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.mail_open = None;
                            cx.notify();
                        })),
                ),
            )
            .child(
                ui::card(p)
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg)
                            .child(m.subject.clone()),
                    )
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(ui::muted(p, format!("De : {}", m.from)).text_xs())
                            .when(!m.to.is_empty(), |d| {
                                d.child(ui::muted(p, format!("À : {}", m.to)).text_xs())
                            })
                            .child(ui::muted(p, format!("Le {}", mail_date_long(m.date))).text_xs()),
                    )
                    .when(!m.attachments.is_empty(), |d| {
                        d.child(
                            h_flex()
                                .flex_wrap()
                                .gap_1()
                                .children(m.attachments.iter().map(|a| ui::badge(p, format!("📎 {a}")))),
                        )
                    })
                    .child(div().h(px(1.)).w_full().bg(p.border))
                    .child(div().text_sm().text_color(p.fg).child(if m.body.is_empty() {
                        "(message vide)".to_string()
                    } else {
                        m.body.clone()
                    })),
            )
            .into_any_element()
    }

    /// Connexion à la messagerie : identifiant et mot de passe ENT, et ce qu'on fait du mot de
    /// passe (gardé chiffré par Windows, ou redemandé à chaque ouverture).
    fn render_mail_login(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        let locked = self.config.mail.is_some();
        let remember = self.mail_remember && creds::supported();
        let known_user = self.known_ent_user().filter(|_| locked || !self.mail_custom_user);
        let mode = |id: &'static str, label: &'static str, on: bool, selected: bool| {
            Button::new(id)
                .label(label)
                .small()
                .outline()
                .selected(selected)
                .disabled(on && !creds::supported())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mail_remember = on;
                    cx.notify();
                }))
        };
        v_flex()
            .gap_5()
            .max_w(px(760.))
            .child(
                ui::card(p)
                    .child(ui::card_header(
                        p,
                        if locked { "Déverrouiller ta messagerie" } else { "Messagerie de la fac" },
                        "Ta boîte Partage de l'université, avec ton identifiant et ton mot de passe ENT (les mêmes \
                         que pour Moodle). Agora ne fait que lire : ouvrir un mail le marque comme lu.",
                    ))
                    .child(match &known_user {
                        Some(user) => h_flex()
                            .gap_2()
                            .child(ui::muted(
                                p,
                                if self.config.ent_user.as_deref() == Some(user.as_str()) {
                                    format!("Compte ENT : {user} (le même que pour Moodle)")
                                } else {
                                    format!("Compte ENT : {user}")
                                },
                            ))
                            .when(!locked, |d| {
                                d.child(
                                    Button::new("mail-other-user")
                                        .label("Autre identifiant")
                                        .ghost()
                                        .xsmall()
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.mail_custom_user = true;
                                            cx.notify();
                                        })),
                                )
                            })
                            .into_any_element(),
                        None => v_flex()
                            .gap_1p5()
                            .child(ui::label(p, "Identifiant ENT"))
                            .child(Input::new(&self.mail_user_input))
                            .into_any_element(),
                    })
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(ui::label(p, "Mot de passe ENT"))
                            .child(Input::new(&self.mail_pass_input)),
                    )
                    .when(!locked, |d| d.child(
                        v_flex()
                            .gap_1p5()
                            .child(ui::label(p, "Le mot de passe"))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(mode("mail-remember", "Le garder (chiffré par Windows)", true, remember))
                                    .child(mode("mail-session", "Le demander à chaque ouverture", false, !remember)),
                            )
                            .child(
                                ui::muted(
                                    p,
                                    if remember {
                                        "Gardé chiffré dans le Gestionnaire d'identification de Windows, jamais dans un \
                                         fichier. Les nouveaux mails sont signalés dès le lancement, et Claude peut les \
                                         lire par le serveur MCP."
                                    } else {
                                        "Gardé en mémoire tant qu'Agora est ouvert, puis oublié : à retaper à la \
                                         prochaine ouverture. Pas d'accès par Claude (MCP)."
                                    },
                                )
                                .text_xs(),
                            ),
                    ))
                    .when_some(self.mail_error.clone(), |d, e| d.child(ui::banner(p, e, true)))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("mail-login")
                                    .label(if self.mail_loading { "Connexion…" } else { "Se connecter" })
                                    .primary()
                                    .loading(self.mail_loading)
                                    .disabled(self.mail_loading)
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.mail_login(window, cx);
                                        cx.notify();
                                    })),
                            )
                            .when(locked, |d| {
                                d.child(
                                    Button::new("mail-forget")
                                        .label("Oublier ce compte")
                                        .ghost()
                                        .small()
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.mail_logout();
                                            cx.notify();
                                        })),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    /// Carte « Compte ENT » des Réglages : le même compte pour Moodle et pour les mails.
    fn render_ent_account(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        let user = self.known_ent_user().unwrap_or_else(|| "—".into());
        let moodle = if self.config.is_logged_in() {
            "connecté (jeton gardé)"
        } else {
            "non connecté"
        };
        let mails = match &self.config.mail {
            Some(m) if m.remember => "mot de passe gardé chiffré par Windows",
            Some(_) if self.mail_password.is_some() => "mot de passe demandé à chaque ouverture (déverrouillé)",
            Some(_) => "mot de passe demandé à chaque ouverture (à taper dans la page Mails)",
            None => "pas encore activés",
        };
        ui::card(p)
            .child(ui::card_header(
                p,
                "Compte ENT",
                "Le même identifiant (CAS de l'université) sert pour Moodle et pour la messagerie de la fac.",
            ))
            .child(
                v_flex()
                    .gap_0p5()
                    .child(ui::muted(p, format!("Identifiant : {user}")).text_xs())
                    .child(ui::muted(p, format!("Moodle : {moodle}")).text_xs())
                    .child(ui::muted(p, format!("Mails : {mails}")).text_xs()),
            )
            .child(
                h_flex().gap_2().child(
                    Button::new("ent-mails")
                        .label(if self.config.mail.is_none() {
                            "Activer les mails"
                        } else {
                            "Ouvrir les mails"
                        })
                        .small()
                        .outline()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.page = Page::Mail;
                            if this.mail_password.is_some() && this.mail_list.is_empty() {
                                this.mail_refresh(cx);
                            }
                            cx.notify();
                        })),
                ),
            )
            .into_any_element()
    }

    /// Carte « Serveur MCP » des Réglages : état, démarrer/arrêter, URL du connecteur ; les
    /// paramètres se déplient à la demande.
    fn render_mcp_settings(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        let settings = self.config.mcp.clone();
        let port = self.mcp_port();
        let running = self.mcp_running;
        let autostart = settings.as_ref().is_some_and(|m| m.autostart);
        let status = if self.mcp_busy {
            "…".to_string()
        } else if running {
            format!("En marche sur le port {port}")
        } else {
            "Arrêté".to_string()
        };
        let url = settings.as_ref().and_then(mcp_server::connector_url);
        let field = |label: &'static str, input: &Entity<InputState>| {
            v_flex().gap_1p5().child(ui::label(p, label)).child(Input::new(input))
        };
        let pick = |id: &'static str, input: Entity<InputState>, title: &'static str| {
            Button::new(id).label("Choisir…").ghost().xsmall().on_click(cx.listener(
                move |_this, _: &ClickEvent, window, cx| {
                    if let Some(dir) = rfd::FileDialog::new().set_title(title).pick_folder() {
                        input.update(cx, |s, cx| s.set_value(dir.display().to_string(), window, cx));
                    }
                },
            ))
        };
        let set_autostart = |on: bool| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                if this.mcp_save(cx).is_some() {
                    if let Some(m) = this.config.mcp.as_mut() {
                        m.autostart = on;
                    }
                    if let Err(e) = this.config.save() {
                        this.notify_err(format!("Réglage non enregistré : {e}"));
                    }
                }
                cx.notify();
            })
        };
        let start_label = if running { "Redémarrer" } else { "Démarrer" };
        ui::card(p)
            .child(ui::card_header(
                p,
                "Serveur MCP (Claude)",
                "Le connecteur qui donne à Claude tes cours et ton emploi du temps. Il tourne sur ce PC \
                 (Tailscale Funnel le rend joignable) et continue si tu fermes l'appli.",
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .size(px(8.))
                            .rounded_full()
                            .bg(if running { p.success } else { p.muted_fg }),
                    )
                    .child(div().text_sm().text_color(p.fg).child(status))
                    .child(div().flex_1())
                    .child(
                        Button::new("mcp-start")
                            .label(start_label)
                            .small()
                            .outline()
                            .loading(self.mcp_busy)
                            .disabled(self.mcp_busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.mcp_start(cx);
                                cx.notify();
                            })),
                    )
                    .when(running, |d| {
                        d.child(
                            Button::new("mcp-stop")
                                .label("Arrêter")
                                .small()
                                .outline()
                                .disabled(self.mcp_busy)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.mcp_stop(cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(ui::muted(p, "Démarrer avec l'appli").text_xs())
                    .child(
                        Button::new("mcp-auto-on")
                            .label("Oui")
                            .xsmall()
                            .outline()
                            .selected(autostart)
                            .on_click(set_autostart(true)),
                    )
                    .child(
                        Button::new("mcp-auto-off")
                            .label("Non")
                            .xsmall()
                            .outline()
                            .selected(!autostart)
                            .on_click(set_autostart(false)),
                    )
                    .child(div().flex_1())
                    .when_some(url, |d, url| {
                        d.child(
                            Button::new("mcp-copy-url")
                                .label("Copier l'URL du connecteur")
                                .ghost()
                                .xsmall()
                                .tooltip("Elle contient le secret du serveur : ne la partage pas.")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(url.clone()));
                                    this.notify_ok("URL du connecteur copiée (garde-la pour toi).");
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("mcp-log")
                            .label("Journal")
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|_this, _: &ClickEvent, _, cx| {
                                cx.open_with_system(&mcp_server::log_path());
                            })),
                    )
                    .child(
                        Button::new("mcp-edit")
                            .label(if self.mcp_edit {
                                "Masquer les paramètres"
                            } else {
                                "Paramètres"
                            })
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.mcp_edit = !this.mcp_edit;
                                cx.notify();
                            })),
                    ),
            )
            .when(self.mcp_edit, |d| {
                d.child(
                    v_flex()
                        .gap_3()
                        .pt_2()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_end()
                                .child(div().flex_1().child(field("Dossier du serveur", &self.mcp_dir_input)))
                                .child(pick(
                                    "mcp-pick-dir",
                                    self.mcp_dir_input.clone(),
                                    "Dossier du serveur MCP",
                                )),
                        )
                        .child(field("Python", &self.mcp_python_input))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_end()
                                .child(div().flex_1().child(field("Dossier des cours", &self.mcp_dest_input)))
                                .child(pick("mcp-pick-dest", self.mcp_dest_input.clone(), "Dossier des cours")),
                        )
                        .child(
                            h_flex()
                                .gap_3()
                                .child(div().w(px(120.)).child(field("Port", &self.mcp_port_input)))
                                .child(div().flex_1().child(field("Adresse Tailscale", &self.mcp_host_input))),
                        )
                        .child(
                            h_flex().gap_2().child(
                                Button::new("mcp-save")
                                    .label("Enregistrer")
                                    .small()
                                    .primary()
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        if this.mcp_save(cx).is_some() {
                                            this.mcp_edit = false;
                                            this.notify_ok(
                                            "Paramètres du serveur MCP enregistrés (redémarre-le pour les appliquer).",
                                        );
                                        }
                                        cx.notify();
                                    })),
                            ),
                        ),
                )
            })
            .into_any_element()
    }

    fn render_settings(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        let dir = self.config.archive_dir();
        let dir_label = dir.display().to_string();
        let dark = cx.theme_mode_is_dark();
        v_flex()
            .gap_5()
            .max_w(px(760.))
            .child(
                ui::card(p)
                    .child(ui::card_header(p, "Dossier de l'archive", "Les cours y sont rangés par année, en fichiers normaux : tu peux aussi les ouvrir sans l'appli."))
                    .child(div().text_sm().text_color(p.fg).px_3().py_2().rounded(p.radius).bg(p.muted).child(dir_label))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Button::new("choose-dir").label("Changer…").outline().small().disabled(self.syncing || self.busy).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.choose_archive_dir();
                                    cx.notify();
                                }),
                            ))
                            .child(Button::new("open-archive-dir").label("Ouvrir").ghost().small().on_click(cx.listener(
                                move |_this, _: &ClickEvent, _, cx| {
                                    let _ = std::fs::create_dir_all(&dir);
                                    cx.open_with_system(&dir);
                                },
                            ))),
                    ),
            )
            .child(
                ui::card(p)
                    .child(ui::card_header(
                        p,
                        "Ajouter un dossier",
                        "Un dossier d'archive (copié d'une clé USB par exemple) ou un dossier de cours simple, \
                         comme celui de moodle_fetch.py. Un dossier simple est rangé dans l'année indiquée. \
                         Rien n'est remplacé : les fichiers déjà présents sont ignorés.",
                    ))
                    .child(
                        h_flex()
                            .gap_3()
                            .items_end()
                            .child(
                                v_flex()
                                    .gap_1p5()
                                    .w(px(160.))
                                    .child(ui::label(p, "Année"))
                                    .child(Input::new(&self.import_year_input)),
                            )
                            .child(
                                Button::new("import-folder")
                                    .label("Choisir un dossier…")
                                    .outline()
                                    .disabled(self.syncing || self.busy)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.import_folder(cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child({
                let auto = self.config.auto_sync();
                let set_auto = |on: bool| {
                    cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                        this.config.auto_sync = Some(on);
                        if let Err(e) = this.config.save() {
                            this.notify_err(format!("Réglage non enregistré : {e}"));
                        }
                        cx.notify();
                    })
                };
                ui::card(p)
                    .child(ui::card_header(
                        p,
                        "Synchro automatique",
                        "Au lancement puis au plus une fois par heure, l'appli demande à Moodle ce qui a \
                         changé (quelques requêtes) et récupère seulement les fichiers nouveaux ou modifiés \
                         des cours déjà archivés.",
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("auto-on")
                                    .label("Activée")
                                    .small()
                                    .outline()
                                    .selected(auto)
                                    .on_click(set_auto(true)),
                            )
                            .child(
                                Button::new("auto-off")
                                    .label("Désactivée")
                                    .small()
                                    .outline()
                                    .selected(!auto)
                                    .on_click(set_auto(false)),
                            ),
                    )
            })
            .child(self.render_mcp_settings(p, cx))
            .child(self.render_ent_account(p, cx))
            .child(
                ui::card(p)
                    .child(ui::card_header(p, "Apparence", "Clair ou sombre."))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Button::new("theme-light").label("Clair").small().selected(!dark).outline().on_click(
                                cx.listener(|_this, _: &ClickEvent, window, cx| {
                                    Theme::change(ThemeMode::Light, Some(window), cx);
                                    ui::apply_text_size(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(Button::new("theme-dark").label("Sombre").small().selected(dark).outline().on_click(
                                cx.listener(|_this, _: &ClickEvent, window, cx| {
                                    Theme::change(ThemeMode::Dark, Some(window), cx);
                                    ui::apply_text_size(cx);
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .child(
                ui::card(p)
                    .child(ui::card_header(p, "Format", "Les exports sont des fichiers .euapv (archive tar) qui reprennent l'arborescence de l'archive. Importer ajoute toujours : un fichier identique est ignoré, un fichier différent au même nom est gardé à côté, « nom (2).pdf »."))
                    .child(ui::muted(p, format!("Réglages : {}", Config::path().display())).text_xs()),
            )
            .into_any_element()
    }
}

/// Un créneau dans la grille : placé à son heure, coloré selon sa matière ; côte à côte s'il en
/// chevauche d'autres (`lane` sur `lanes`), estompé une fois passé. Une évaluation ressort : cadre
/// et fond rouges, badge « ÉVALUATION », la couleur de sa matière gardée en pastille.
#[allow(clippy::too_many_arguments)]
fn event_block(
    p: Pal,
    e: &Event,
    ix: usize,
    hue: f32,
    top: f32,
    height: f32,
    lane: usize,
    lanes: usize,
    past: bool,
) -> gpui::Stateful<gpui::Div> {
    let accent = gpui::hsla(hue, 0.65, 0.55, 1.0);
    let eval = e.is_evaluation();
    let time = format!(
        "{} – {}",
        timetable::format_hm(timetable::to_paris(e.start)),
        timetable::format_hm(timetable::to_paris(e.end))
    );
    // Le badge dit déjà que c'est une évaluation : inutile de répéter le type.
    let kind = if eval { "" } else { e.kind.as_str() };
    let detail: Vec<&str> = [kind, e.room.as_str(), e.memo.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    let who: Vec<&str> = [e.group.as_str(), e.teacher.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    let width = 1.0 / lanes.max(1) as f32;
    let card = v_flex()
        .size_full()
        .overflow_hidden()
        .gap_0p5()
        .px_2()
        .py_1()
        .rounded(px(6.));
    let card = if eval {
        card.border_2().border_color(p.danger).bg(p.danger.opacity(0.18))
    } else {
        card.border_l_4()
            .border_color(accent)
            .bg(gpui::hsla(hue, 0.6, 0.5, 0.16))
    };
    let subject = div()
        .text_sm()
        .font_weight(if eval { FontWeight::BOLD } else { FontWeight::MEDIUM })
        .text_color(p.fg)
        .line_clamp(3)
        .child(e.subject.clone());
    let tooltip = {
        let mut lines = vec![
            e.subject.clone(),
            format!("{time} · {}", if e.kind.is_empty() { "—" } else { &e.kind }),
        ];
        lines.extend(
            [&e.room, &e.group, &e.teacher, &e.memo]
                .into_iter()
                .filter(|s| !s.is_empty())
                .cloned(),
        );
        SharedString::from(lines.join("\n"))
    };
    div()
        .id(("tt-event", ix))
        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx))
        .absolute()
        .top(px(top + 1.0))
        .h(px((height - 2.0).max(20.0)))
        .left(gpui::relative(lane as f32 * width))
        .w(gpui::relative(width))
        .px_1()
        .child(
            card.when(past, |d| d.opacity(0.5))
                .child(
                    h_flex()
                        .flex_none()
                        .flex_wrap()
                        .gap_1()
                        .when(eval, |d| d.child(ui::badge_alert(p, "ÉVALUATION")))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if eval { p.danger } else { accent })
                                .child(time),
                        ),
                )
                .child(if eval {
                    h_flex()
                        .flex_none()
                        .w_full()
                        .gap_1p5()
                        .child(div().flex_none().size(px(8.)).rounded_full().bg(accent))
                        .child(subject.flex_1().min_w(px(0.)))
                        .into_any_element()
                } else {
                    subject.flex_none().into_any_element()
                })
                .when(!detail.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .w_full()
                            .text_xs()
                            .text_color(p.muted_fg)
                            .line_clamp(1)
                            .child(detail.join(" · ")),
                    )
                })
                .when(!who.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .w_full()
                            .text_xs()
                            .text_color(p.muted_fg)
                            .line_clamp(1)
                            .child(who.join(" · ")),
                    )
                }),
        )
}

/// Date d'un mail dans une liste : l'heure si c'est aujourd'hui, sinon la date.
fn mail_date(t: i64) -> String {
    if t <= 0 {
        return String::new();
    }
    let wall = timetable::to_paris(t);
    let today = timetable::to_paris(now_unix());
    if wall.div_euclid(86_400) == today.div_euclid(86_400) {
        timetable::format_hm(wall)
    } else {
        format_date(wall)
    }
}

/// « 14/12/2026 à 10:00 ».
fn mail_date_long(t: i64) -> String {
    if t <= 0 {
        return "—".into();
    }
    let wall = timetable::to_paris(t);
    format!("{} à {}", format_date(wall), timetable::format_hm(wall))
}

/// « 1 nouveau », « 3 nouveaux ».
fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n > 1 { many } else { one })
}

/// « à l'instant », « il y a 5 min », « il y a 2 h », sinon la date.
fn ago(t: i64) -> String {
    let d = now_unix() - t;
    if t <= 0 {
        "jamais".into()
    } else if d < 60 {
        "à l'instant".into()
    } else if d < 3600 {
        format!("il y a {} min", d / 60)
    } else if d < 86_400 {
        format!("il y a {} h", d / 3600)
    } else {
        format!("le {}", format_date(t))
    }
}

/// Ajoute « .euapv » si l'utilisateur ne l'a pas tapé.
fn with_extension(path: PathBuf) -> PathBuf {
    let has = Path::new(&path).extension().and_then(|e| e.to_str()) == Some(transfer::EXTENSION);
    if has {
        path
    } else {
        let mut s = path.into_os_string();
        s.push(format!(".{}", transfer::EXTENSION));
        PathBuf::from(s)
    }
}

/// Petit raccourci pour savoir si le thème est sombre.
trait ThemeModeExt {
    fn theme_mode_is_dark(&self) -> bool;
}

impl ThemeModeExt for gpui::App {
    fn theme_mode_is_dark(&self) -> bool {
        matches!(Theme::global(self).mode, ThemeMode::Dark)
    }
}

impl Render for ArchiverApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let sidebar = self.render_sidebar(p, cx);
        let header = self.render_header(p, cx);
        let toast = self.render_toast(p, cx);
        let content = match self.page {
            Page::Archive => self.render_archive(p, cx),
            Page::Sync => self.render_sync(p, cx),
            Page::Timetable => self.render_timetable(p, cx),
            Page::Mail => self.render_mail(p, cx),
            Page::Settings => self.render_settings(p, cx),
        };

        h_flex().size_full().bg(p.bg).text_color(p.fg).child(sidebar).child(
            v_flex()
                .flex_1()
                .h_full()
                .min_w(px(0.))
                .child(header)
                .children(toast)
                .child(
                    div()
                        .id("content")
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .child(div().p_6().child(content)),
                ),
        )
    }
}
