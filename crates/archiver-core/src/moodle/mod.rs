//! Client de l'API web de Moodle (`webservice/rest/server.php`), la même que celle de
//! l'application mobile officielle. Rien n'est jamais écrit sur Moodle : lecture seule.

pub mod auth;

use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

pub const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) MoodleMobile euapv-archiver/0.1";
pub const MOBILE_SERVICE: &str = "moodle_mobile_app";

/// Un agent HTTP avec cookies. `follow_redirects = false` sert au parcours CAS.
pub fn agent(follow_redirects: bool) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .user_agent(USER_AGENT)
        .redirects(if follow_redirects { 8 } else { 0 })
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(120))
        .build()
}

#[derive(Debug, Clone, Deserialize)]
pub struct SiteInfo {
    #[serde(default)]
    pub sitename: String,
    #[serde(default)]
    pub fullname: String,
    #[serde(default)]
    pub username: String,
    pub userid: i64,
    #[serde(default)]
    pub release: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Course {
    pub id: i64,
    #[serde(default)]
    pub shortname: String,
    #[serde(default)]
    pub fullname: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub startdate: i64,
    #[serde(default)]
    pub enddate: i64,
}

impl Course {
    pub fn display_name(&self) -> String {
        let n = if self.fullname.trim().is_empty() {
            &self.shortname
        } else {
            &self.fullname
        };
        crate::util::html_unescape(n.trim())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Section {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub modules: Vec<Module>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Module {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub modname: String,
    #[serde(default = "yes")]
    pub uservisible: bool,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub contents: Vec<Content>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct Content {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub filepath: Option<String>,
    #[serde(default)]
    pub filesize: u64,
    #[serde(default)]
    pub fileurl: Option<String>,
    #[serde(default)]
    pub timemodified: i64,
    #[serde(default)]
    pub mimetype: Option<String>,
}

/// Réponse de `core_course_get_updates_since` : les activités qui ont bougé depuis une date.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CourseUpdates {
    #[serde(default)]
    pub instances: Vec<UpdatedInstance>,
    #[serde(default)]
    pub warnings: Vec<UpdateWarning>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdatedInstance {
    /// « module » pour une activité.
    #[serde(default)]
    pub contextlevel: String,
    /// Identifiant de l'activité (cmid).
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub updates: Vec<UpdateItem>,
}

/// Ce qui a changé dans une activité : « configuration », « contentfiles », « discussions »…
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateItem {
    #[serde(default)]
    pub name: String,
    /// Absent pour certains changements (nouvelles discussions d'un forum par exemple).
    #[serde(default)]
    pub timeupdated: Option<i64>,
    #[serde(default)]
    pub itemids: Option<Vec<i64>>,
}

/// Avertissement : « missingcallback » veut dire que ce type d'activité ne sait pas dire s'il a
/// changé. Il faut alors comparer ses fichiers soi-même.
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateWarning {
    #[serde(default)]
    pub item: String,
    #[serde(default)]
    pub itemid: i64,
    #[serde(default)]
    pub warningcode: String,
    #[serde(default)]
    pub message: String,
}

/// Résultat d'un téléchargement : empreinte SHA-256 (hexadécimal) et taille.
#[derive(Debug, Clone)]
pub struct Downloaded {
    pub sha256: String,
    pub size: u64,
}

#[derive(Clone)]
pub struct Client {
    pub url: String,
    token: String,
    agent: ureq::Agent,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Le jeton n'apparaît jamais dans les journaux.
        f.debug_struct("Client").field("url", &self.url).finish_non_exhaustive()
    }
}

impl Client {
    pub fn new(url: &str, token: &str) -> Self {
        Self {
            url: url.trim_end_matches('/').to_string(),
            token: token.trim().to_string(),
            agent: agent(true),
        }
    }

    /// Appelle une fonction de l'API. `params` est déjà au format REST de Moodle
    /// (`options[0][name]=...`).
    pub fn call(&self, function: &str, params: &[(&str, String)]) -> Result<Value> {
        let mut form: Vec<(&str, &str)> = vec![
            ("wstoken", self.token.as_str()),
            ("wsfunction", function),
            ("moodlewsrestformat", "json"),
        ];
        for (k, v) in params {
            form.push((*k, v.as_str()));
        }
        let endpoint = format!("{}/webservice/rest/server.php", self.url);
        let body = match self.agent.post(&endpoint).send_form(&form) {
            Ok(resp) => resp.into_string()?,
            Err(ureq::Error::Status(code, resp)) => {
                let text = resp.into_string().unwrap_or_default();
                if text.trim_start().starts_with('{') {
                    text
                } else {
                    return Err(Error::Network(format!("HTTP {code} pour {function}")));
                }
            }
            Err(e) => return Err(e.into()),
        };
        let value: Value =
            serde_json::from_str(&body).map_err(|_| Error::Moodle(format!("réponse inattendue pour {function}")))?;
        if let Some(obj) = value.as_object() {
            if obj.contains_key("exception") || obj.contains_key("errorcode") {
                let code = obj.get("errorcode").and_then(Value::as_str).unwrap_or("?");
                let msg = obj.get("message").and_then(Value::as_str).unwrap_or("");
                return Err(Error::Moodle(format!("{function} : {code} - {msg}")));
            }
        }
        Ok(value)
    }

    pub fn site_info(&self) -> Result<SiteInfo> {
        Ok(serde_json::from_value(
            self.call("core_webservice_get_site_info", &[])?,
        )?)
    }

    /// Les cours où l'étudiant est inscrit, triés par nom.
    pub fn courses(&self) -> Result<Vec<Course>> {
        let info = self.site_info()?;
        let v = self.call("core_enrol_get_users_courses", &[("userid", info.userid.to_string())])?;
        let mut courses: Vec<Course> = serde_json::from_value(v)?;
        courses.sort_by_key(|c| crate::util::fold(&c.display_name()));
        Ok(courses)
    }

    pub fn course_contents(&self, course_id: i64) -> Result<Vec<Section>> {
        let v = self.call("core_course_get_contents", &[("courseid", course_id.to_string())])?;
        Ok(serde_json::from_value(v)?)
    }

    /// Ce qui a changé dans un cours depuis `since` (Unix), sans rien télécharger.
    /// C'est la fonction qu'utilise l'app mobile pour sa synchronisation.
    pub fn updates_since(&self, course_id: i64, since: i64) -> Result<CourseUpdates> {
        let v = self.call(
            "core_course_get_updates_since",
            &[("courseid", course_id.to_string()), ("since", since.to_string())],
        )?;
        Ok(serde_json::from_value(v)?)
    }

    /// Télécharge un fichier (`pluginfile.php`) vers `dest`, en calculant son SHA-256.
    pub fn download(&self, fileurl: &str, dest: &Path) -> Result<Downloaded> {
        let sep = if fileurl.contains('?') { '&' } else { '?' };
        let url = format!("{fileurl}{sep}token={}", urlencode(&self.token));
        let resp = self.agent.get(&url).call()?;
        let is_json = resp.header("Content-Type").unwrap_or("").contains("json");
        let mut reader = resp.into_reader();

        let mut first = vec![0u8; 64 * 1024];
        let mut n = 0;
        while n < first.len() {
            let r = reader.read(&mut first[n..])?;
            if r == 0 {
                break;
            }
            n += r;
        }
        first.truncate(n);
        // Moodle renvoie parfois une erreur JSON avec un code 200.
        if is_json {
            let head = String::from_utf8_lossy(&first);
            if head.trim_start().starts_with('{') && head.contains("\"error") {
                return Err(Error::Moodle(head.chars().take(300).collect()));
            }
        }

        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut hasher = Sha256::new();
        let mut out = BufWriter::new(File::create(dest)?);
        hasher.update(&first);
        out.write_all(&first)?;
        let mut size = first.len() as u64;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let r = reader.read(&mut buf)?;
            if r == 0 {
                break;
            }
            hasher.update(&buf[..r]);
            out.write_all(&buf[..r])?;
            size += r as u64;
        }
        out.flush()?;
        Ok(Downloaded {
            sha256: hex(&hasher.finalize()),
            size,
        })
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 d'un fichier déjà sur le disque.
pub fn sha256_file(path: &Path) -> Result<Downloaded> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0u64;
    loop {
        let r = f.read(&mut buf)?;
        if r == 0 {
            break;
        }
        hasher.update(&buf[..r]);
        size += r as u64;
    }
    Ok(Downloaded {
        sha256: hex(&hasher.finalize()),
        size,
    })
}

pub fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}
