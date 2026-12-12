use std::io;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Moodle : {0}")]
    Moodle(String),
    #[error("Connexion : {0}")]
    Login(String),
    #[error("Réseau : {0}")]
    Network(String),
    #[error("Fichier : {0}")]
    Io(#[from] io::Error),
    #[error("Format JSON : {0}")]
    Json(#[from] serde_json::Error),
    #[error("Archive : {0}")]
    Archive(String),
    #[error("Emploi du temps : {0}")]
    Timetable(String),
    #[error("Serveur MCP : {0}")]
    Mcp(String),
    #[error("Messagerie : {0}")]
    Mail(String),
    /// Identifiant ou mot de passe refusés par la messagerie (texte du serveur).
    #[error("connexion refusée par la messagerie ({0})")]
    MailLogin(String),
    #[error("Annulé")]
    Cancelled,
}

impl Error {
    /// Le jeton Moodle a expiré ou a été révoqué : il faut se reconnecter.
    pub fn is_invalid_token(&self) -> bool {
        matches!(self, Error::Moodle(m) if m.contains("invalidtoken"))
    }
}

impl From<ureq::Error> for Error {
    fn from(e: ureq::Error) -> Self {
        match e {
            ureq::Error::Status(code, _) => Error::Network(format!("réponse HTTP {code}")),
            ureq::Error::Transport(t) => Error::Network(t.to_string()),
        }
    }
}
