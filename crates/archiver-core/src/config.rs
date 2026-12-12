//! Réglages locaux : adresse du Moodle, jeton d'API, dossier de l'archive.
//!
//! Le mot de passe n'est jamais enregistré : seul le jeton d'API (comme celui de l'app
//! mobile Moodle) est gardé, dans un fichier lisible par l'utilisateur seul.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Result;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    /// Racine du Moodle, ex. « https://e-uapv2026.univ-avignon.fr ».
    #[serde(default)]
    pub moodle_url: String,
    /// Jeton d'API Moodle (service moodle_mobile_app).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Identifiant ENT (CAS de l'université) : le même pour Moodle et pour la messagerie.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ent_user: Option<String>,
    /// Nom affiché du compte connecté.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
    /// Dossier de l'archive. Vide : dossier par défaut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_dir: Option<PathBuf>,
    /// Vérifier et récupérer les nouveautés tout seul (au lancement puis toutes les heures).
    /// Absent : oui.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_sync: Option<bool>,
    /// Dernière vérification des nouveautés (Unix), 0 si jamais.
    #[serde(default)]
    pub last_check: i64,
    /// Liens iCal de l'emploi du temps (export de edt.univ-avignon.fr), un par promo suivie.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timetable_links: Vec<String>,
    /// Matières masquées de l'emploi du temps (nom sans accents ni majuscules).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timetable_hidden: Vec<String>,
    /// Serveur MCP (connecteur Claude) piloté depuis l'appli.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<crate::mcp_server::McpSettings>,
    /// Messagerie de la fac (le mot de passe n'est jamais ici).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<crate::mail::MailSettings>,
}

impl Config {
    /// `~/.config/euapv-archiver/config.json` (ou l'équivalent du système).
    /// La variable `EUAPV_ARCHIVER_CONFIG` permet d'en choisir un autre.
    pub fn path() -> PathBuf {
        if let Ok(p) = std::env::var("EUAPV_ARCHIVER_CONFIG") {
            return PathBuf::from(p);
        }
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("euapv-archiver")
            .join("config.json")
    }

    /// Dossier d'archive par défaut : `~/Documents/Archive e-uapv`.
    pub fn default_archive_dir() -> PathBuf {
        dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Archive e-uapv")
    }

    pub fn archive_dir(&self) -> PathBuf {
        self.archive_dir.clone().unwrap_or_else(Self::default_archive_dir)
    }

    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Self {
        let mut cfg: Config = fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // Les variables d'environnement passent devant le fichier (pratique pour les scripts).
        if let Ok(url) = std::env::var("MOODLE_URL") {
            cfg.moodle_url = url;
        }
        if let Ok(token) = std::env::var("MOODLE_TOKEN") {
            cfg.token = Some(token);
        }
        cfg.moodle_url = normalize_url(&cfg.moodle_url);
        cfg
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn is_logged_in(&self) -> bool {
        !self.moodle_url.is_empty() && self.token.as_deref().is_some_and(|t| !t.is_empty())
    }

    pub fn auto_sync(&self) -> bool {
        self.auto_sync.unwrap_or(true)
    }

    /// Une vérification automatique est-elle due (au plus une par heure) ?
    pub fn check_due(&self, now: i64) -> bool {
        self.auto_sync() && self.is_logged_in() && now - self.last_check >= crate::updates::CHECK_INTERVAL_SECS
    }
}

/// Garde la racine du site : « e-uapv.fr/my/ » → « https://e-uapv.fr ».
pub fn normalize_url(url: &str) -> String {
    let mut u = url.trim().to_string();
    if u.is_empty() {
        return u;
    }
    if !u.starts_with("http://") && !u.starts_with("https://") {
        u = format!("https://{u}");
    }
    for marker in ["/my/", "/course/", "/login/", "/mod/", "/admin/", "/user/"] {
        if let Some(i) = u.find(marker) {
            u.truncate(i);
        }
    }
    u.trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(normalize_url("e-uapv.example.fr/my/"), "https://e-uapv.example.fr");
        assert_eq!(
            normalize_url("https://moodle.x.fr/course/view.php?id=3"),
            "https://moodle.x.fr"
        );
        assert_eq!(normalize_url("https://moodle.x.fr/"), "https://moodle.x.fr");
    }
}
