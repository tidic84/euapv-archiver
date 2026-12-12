//! Messagerie de la fac : Partage (le Zimbra de Renater), lue en IMAP avec l'identifiant et le
//! mot de passe ENT (le même CAS que le reste de l'université).
//!
//! Le mot de passe n'est jamais écrit dans un fichier. Au choix : il est gardé chiffré par
//! Windows ([`creds`], ce qui permet aussi au serveur MCP de lire les mails), ou il reste en
//! mémoire le temps que l'appli est ouverte et il est redemandé à chaque ouverture.
//!
//! Lecture seule, sauf qu'ouvrir un message dans l'appli le marque comme lu (comme tout
//! logiciel de messagerie).

pub mod creds;
mod imap;

use mail_parser::MessageParser;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::error::Result;
use imap::{astring, decode_mutf7, Session};

pub const DEFAULT_HOST: &str = "partage.univ-avignon.fr";
pub const DEFAULT_PORT: u16 = 993;
/// Pas plus d'une vérification des nouveaux mails toutes les 5 minutes.
pub const CHECK_INTERVAL_SECS: i64 = 300;
/// Au-delà, le texte d'un message est coupé à l'affichage.
const MAX_BODY: usize = 60_000;

fn default_host() -> String {
    DEFAULT_HOST.into()
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

/// Réglages de la messagerie, gardés dans la config (sans le mot de passe).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailSettings {
    /// Identifiant ENT.
    pub user: String,
    /// Mot de passe gardé chiffré par Windows ; sinon, demandé à chaque ouverture.
    #[serde(default)]
    pub remember: bool,
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
}

impl MailSettings {
    pub fn new(user: impl Into<String>, remember: bool) -> Self {
        Self {
            user: user.into(),
            remember,
            host: default_host(),
            port: default_port(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// Nom IMAP (à renvoyer au serveur).
    pub name: String,
    /// Nom affiché.
    pub label: String,
}

/// Un message dans une liste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailSummary {
    pub uid: u32,
    pub from: String,
    pub subject: String,
    /// Date d'envoi (Unix), 0 si inconnue.
    pub date: i64,
    pub seen: bool,
    pub size: u64,
}

/// Un message ouvert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailMessage {
    pub uid: u32,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub date: i64,
    pub body: String,
    pub attachments: Vec<String>,
}

/// Une boîte et son mot de passe. Le mot de passe n'apparaît jamais dans les journaux.
#[derive(Clone)]
pub struct Account {
    pub settings: MailSettings,
    password: String,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("user", &self.settings.user)
            .finish_non_exhaustive()
    }
}

/// Ce que l'appli affiche d'un coup : les dossiers, les derniers messages, les non lus.
#[derive(Debug, Clone)]
pub struct Overview {
    pub folders: Vec<Folder>,
    pub messages: Vec<MailSummary>,
    pub unseen: u32,
}

impl Account {
    pub fn new(settings: MailSettings, password: impl Into<String>) -> Self {
        Self {
            settings,
            password: password.into(),
        }
    }

    pub fn password(&self) -> &str {
        &self.password
    }

    fn session(&self) -> Result<Session> {
        let mut s = Session::connect(&self.settings.host, self.settings.port)?;
        s.login(&self.settings.user, &self.password)?;
        Ok(s)
    }

    /// Se connecte et compte les non lus de la boîte de réception : sert de test de connexion.
    pub fn check(&self) -> Result<u32> {
        let mut s = self.session()?;
        let n = unseen(&mut s)?;
        s.logout();
        Ok(n)
    }

    /// Dossiers, `limit` derniers messages de `folder` et non lus de la boîte de réception.
    pub fn overview(&self, folder: &str, limit: usize) -> Result<Overview> {
        let mut s = self.session()?;
        let folders = list_folders(&mut s)?;
        let messages = list_messages(&mut s, folder, limit)?;
        let unseen = unseen(&mut s)?;
        s.logout();
        Ok(Overview {
            folders,
            messages,
            unseen,
        })
    }

    /// Ouvre un message (il devient « lu »).
    pub fn read(&self, folder: &str, uid: u32) -> Result<MailMessage> {
        let mut s = self.session()?;
        s.command(&format!("SELECT {}", astring(folder)))?;
        let res = s.command(&format!("UID FETCH {uid} (UID BODY[])"))?;
        s.logout();
        let raw = res
            .into_iter()
            .find_map(|r| r.literals.into_iter().next())
            .ok_or_else(|| crate::Error::Mail("message introuvable (supprimé entre-temps ?)".into()))?;
        Ok(parse_message(uid, &raw))
    }
}

fn unseen(s: &mut Session) -> Result<u32> {
    let res = s.command("STATUS \"INBOX\" (UNSEEN)")?;
    let re = Regex::new(r"UNSEEN (\d+)").expect("regex");
    Ok(res
        .iter()
        .find_map(|r| re.captures(&r.text).and_then(|c| c[1].parse().ok()))
        .unwrap_or(0))
}

/// Libellé d'un dossier : les dossiers spéciaux en français, les autres décodés.
fn folder_label(name: &str, flags: &str) -> String {
    let f = flags.to_ascii_lowercase();
    let n = name.to_ascii_lowercase();
    if n == "inbox" {
        "Boîte de réception".into()
    } else if f.contains("\\sent") || n == "sent" {
        "Envoyés".into()
    } else if f.contains("\\drafts") || n == "drafts" {
        "Brouillons".into()
    } else if f.contains("\\trash") || n == "trash" {
        "Corbeille".into()
    } else if f.contains("\\junk") || n == "junk" {
        "Indésirables".into()
    } else {
        decode_mutf7(name)
    }
}

/// `* LIST (\HasNoChildren \Sent) "/" "Sent"` → dossiers lisibles, la boîte de réception en tête.
fn parse_list(res: &[imap::Untagged]) -> Vec<Folder> {
    let re = Regex::new(r#"^\* LIST \(([^)]*)\) (?:"(?:[^"\\]|\\.)*"|NIL) (.+)$"#).expect("regex");
    let mut folders: Vec<Folder> = Vec::new();
    for r in res {
        let Some(c) = re.captures(&r.text) else { continue };
        let flags = &c[1];
        if flags.to_ascii_lowercase().contains("\\noselect") {
            continue;
        }
        let raw = c[2].trim();
        let name = if raw.starts_with('{') {
            r.literals
                .first()
                .map(|l| String::from_utf8_lossy(l).into_owned())
                .unwrap_or_default()
        } else if let Some(q) = raw.strip_prefix('"').and_then(|q| q.strip_suffix('"')) {
            q.replace("\\\"", "\"").replace("\\\\", "\\")
        } else {
            raw.to_string()
        };
        // Zimbra montre aussi ses carnets d'adresses et ses discussions : pas des mails.
        if ["contacts", "emailed contacts", "chats"].contains(&name.to_ascii_lowercase().as_str()) {
            continue;
        }
        folders.push(Folder {
            label: folder_label(&name, flags),
            name,
        });
    }
    folders.sort_by_key(|f| {
        let rank = match f.label.as_str() {
            "Boîte de réception" => 0,
            "Envoyés" => 1,
            "Brouillons" => 2,
            "Indésirables" => 8,
            "Corbeille" => 9,
            _ => 5,
        };
        (rank, crate::util::fold(&f.label))
    });
    folders
}

fn list_folders(s: &mut Session) -> Result<Vec<Folder>> {
    Ok(parse_list(&s.command("LIST \"\" \"*\"")?))
}

fn list_messages(s: &mut Session, folder: &str, limit: usize) -> Result<Vec<MailSummary>> {
    let res = s.command(&format!("EXAMINE {}", astring(folder)))?;
    let re = Regex::new(r"^\* (\d+) EXISTS").expect("regex");
    let exists: usize = res
        .iter()
        .find_map(|r| re.captures(&r.text).and_then(|c| c[1].parse().ok()))
        .unwrap_or(0);
    if exists == 0 {
        return Ok(Vec::new());
    }
    let first = exists.saturating_sub(limit.max(1)) + 1;
    let res = s.command(&format!(
        "FETCH {first}:{exists} (UID FLAGS RFC822.SIZE BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE)])"
    ))?;
    let mut out: Vec<MailSummary> = res.iter().filter_map(parse_summary).collect();
    out.sort_by(|a, b| b.uid.cmp(&a.uid));
    Ok(out)
}

/// `* 12 FETCH (UID 345 FLAGS (\Seen) RFC822.SIZE 1234 BODY[HEADER.FIELDS (…)] {n}` + en-têtes.
fn parse_summary(r: &imap::Untagged) -> Option<MailSummary> {
    if !r.text.contains(" FETCH ") {
        return None;
    }
    let uid = Regex::new(r"UID (\d+)").ok()?.captures(&r.text)?[1].parse().ok()?;
    let flags = Regex::new(r"FLAGS \(([^)]*)\)")
        .ok()?
        .captures(&r.text)
        .map(|c| c[1].to_ascii_lowercase())
        .unwrap_or_default();
    let size = Regex::new(r"RFC822\.SIZE (\d+)")
        .ok()?
        .captures(&r.text)
        .and_then(|c| c[1].parse().ok())
        .unwrap_or(0);
    let headers = r.literals.first().cloned().unwrap_or_default();
    let parsed = MessageParser::default().parse_headers(&headers);
    let (from, subject, date) = match &parsed {
        Some(m) => (
            sender(m.from()),
            m.subject().unwrap_or("").trim().to_string(),
            m.date().map(|d| d.to_timestamp()).unwrap_or(0),
        ),
        None => (String::new(), String::new(), 0),
    };
    Some(MailSummary {
        uid,
        from,
        subject: if subject.is_empty() {
            "(sans objet)".into()
        } else {
            subject
        },
        date,
        seen: flags.contains("\\seen"),
        size,
    })
}

/// « Nom <adresse> » → le nom s'il y en a un, sinon l'adresse.
fn sender(list: Option<mail_parser::AddressList<'_>>) -> String {
    list.and_then(|l| l.first())
        .map(|m| match (m.name(), m.address()) {
            (Some(n), _) if !n.trim().is_empty() => n.trim().to_string(),
            (_, Some(a)) => a.to_string(),
            _ => String::new(),
        })
        .unwrap_or_default()
}

fn addresses(list: Option<mail_parser::AddressList<'_>>) -> String {
    list.map(|l| {
        l.mailboxes()
            .map(|m| match (m.name(), m.address()) {
                (Some(n), Some(a)) if !n.trim().is_empty() => format!("{} <{a}>", n.trim()),
                (_, Some(a)) => a.to_string(),
                (Some(n), None) => n.to_string(),
                _ => String::new(),
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    })
    .unwrap_or_default()
}

/// Message brut (RFC 822) → ce que l'appli affiche : texte (le HTML est converti), pièces jointes.
pub fn parse_message(uid: u32, raw: &[u8]) -> MailMessage {
    let Some(m) = MessageParser::default().parse(raw) else {
        return MailMessage {
            uid,
            from: String::new(),
            to: String::new(),
            subject: "(message illisible)".into(),
            date: 0,
            body: String::from_utf8_lossy(raw).chars().take(MAX_BODY).collect(),
            attachments: Vec::new(),
        };
    };
    let mut body = match (m.body_text(0), m.body_html(0)) {
        (Some(t), _) if !t.trim().is_empty() => t.into_owned(),
        (_, Some(h)) => crate::util::html_to_text(&h),
        (Some(t), None) => t.into_owned(),
        (None, None) => String::new(),
    };
    if body.chars().count() > MAX_BODY {
        body = body.chars().take(MAX_BODY).collect::<String>() + "\n\n[… message coupé]";
    }
    let attachments = m
        .attachments()
        .map(|a| a.attachment_name().unwrap_or("pièce jointe").to_string())
        .collect();
    MailMessage {
        uid,
        from: addresses(m.from()),
        to: addresses(m.to()),
        subject: m.subject().unwrap_or("(sans objet)").trim().to_string(),
        date: m.date().map(|d| d.to_timestamp()).unwrap_or(0),
        body: body.trim().to_string(),
        attachments,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_from_list() {
        let r = |t: &str| imap::Untagged {
            text: t.into(),
            literals: vec![],
        };
        let res = vec![
            r(r#"* LIST (\HasNoChildren \Trash) "/" "Trash""#),
            r(r#"* LIST (\HasNoChildren) "/" "INBOX""#),
            r(r#"* LIST (\HasNoChildren \Sent) "/" "Sent""#),
            r(r#"* LIST (\HasNoChildren) "/" "Contacts""#),
            r(r#"* LIST (\Noselect \HasChildren) "/" "Archives""#),
            r(r#"* LIST (\HasNoChildren) "/" "Cours/L3 &AMk-t&AOk-""#),
        ];
        let labels: Vec<String> = parse_list(&res).into_iter().map(|f| f.label).collect();
        assert_eq!(labels, ["Boîte de réception", "Envoyés", "Cours/L3 Été", "Corbeille"]);
    }

    #[test]
    fn summary_and_message() {
        let headers = b"From: =?UTF-8?Q?Scolarit=C3=A9?= <scol@univ-avignon.fr>\r\n\
Subject: =?utf-8?b?UsOpc3VsdGF0cw==?= du semestre\r\nDate: Mon, 14 Dec 2026 10:00:00 +0100\r\n\r\n"
            .to_vec();
        let r = imap::Untagged {
            text: "* 3 FETCH (UID 42 FLAGS (\\Seen) RFC822.SIZE 2048 BODY[HEADER.FIELDS (FROM SUBJECT DATE)] {120})"
                .into(),
            literals: vec![headers],
        };
        let s = parse_summary(&r).unwrap();
        assert_eq!((s.uid, s.seen, s.size), (42, true, 2048));
        assert_eq!(s.from, "Scolarité");
        assert_eq!(s.subject, "Résultats du semestre");
        assert_eq!(s.date, 1_797_238_800);

        let raw = b"From: Prof <prof@univ-avignon.fr>\r\nTo: moi@alumni.univ-avignon.fr\r\n\
Subject: TP\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\
Content-Type: text/html; charset=utf-8\r\n\r\n<p>Bonjour,<br>le sujet est joint.</p>\r\n--b\r\n\
Content-Type: application/pdf; name=\"tp1.pdf\"\r\nContent-Disposition: attachment; filename=\"tp1.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\nJVBERg==\r\n--b--\r\n";
        let m = parse_message(7, raw);
        assert_eq!(m.from, "Prof <prof@univ-avignon.fr>");
        assert!(m.body.contains("le sujet est joint"), "{}", m.body);
        assert_eq!(m.attachments, ["tp1.pdf"]);
    }
}
