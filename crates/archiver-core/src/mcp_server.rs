//! Le serveur MCP (`moodle_mcp.py`, le connecteur Claude) piloté depuis l'appli : le démarrer,
//! l'arrêter, savoir s'il tourne et retrouver l'URL du connecteur.
//!
//! Le serveur reste un programme Python à part (un clone du dépôt avec sa venv) ; l'appli le
//! lance détaché, sa sortie va dans `mcp.log` à côté des réglages. Au démarrage, il écrit son
//! numéro de processus dans `mcp.pid` : c'est ce qui permet de l'arrêter, même après avoir
//! fermé et rouvert l'appli.

use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::error::{Error, Result};

pub const DEFAULT_PORT: u16 = 8765;
pub const SCRIPT: &str = "moodle_mcp.py";

/// Où le paquet Linux (Arch : `packaging/arch/PKGBUILD`) installe le serveur et sa venv.
pub const PACKAGED_DIR: &str = "/usr/share/agora/mcp";
pub const PACKAGED_PYTHON: &str = "/usr/lib/agora/venv/bin/python";

/// Le serveur installé avec l'appli (paquet Linux), s'il y en a un.
pub fn packaged_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(PACKAGED_DIR);
    (cfg!(unix) && dir.join(SCRIPT).is_file()).then_some(dir)
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

/// Réglages du serveur MCP, gardés dans la config de l'appli.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSettings {
    /// Dossier qui contient `moodle_mcp.py` (un clone du dépôt, avec sa venv). Vide : celui
    /// installé avec l'appli (paquet Linux).
    #[serde(default)]
    pub server_dir: PathBuf,
    /// Python à utiliser. Vide : celui de la venv du dossier (`.venv`), sinon `python`.
    #[serde(default)]
    pub python: String,
    /// Dossier des cours lu par le serveur (`--dest`).
    #[serde(default)]
    pub dest: PathBuf,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Nom Tailscale du PC (`--public-host`), pour l'URL du connecteur.
    #[serde(default)]
    pub public_host: String,
    /// Démarrer le serveur au lancement de l'appli s'il ne tourne pas.
    #[serde(default)]
    pub autostart: bool,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            server_dir: PathBuf::new(),
            python: String::new(),
            dest: dirs::home_dir().unwrap_or_default().join("cours"),
            port: DEFAULT_PORT,
            public_host: String::new(),
            autostart: false,
        }
    }
}

impl McpSettings {
    /// Le dossier du serveur : celui choisi, sinon celui installé avec l'appli.
    pub fn dir(&self) -> PathBuf {
        if self.server_dir.as_os_str().is_empty() {
            packaged_dir().unwrap_or_default()
        } else {
            self.server_dir.clone()
        }
    }

    /// Le Python qui lancera le serveur.
    pub fn python_path(&self) -> PathBuf {
        if !self.python.trim().is_empty() {
            return PathBuf::from(self.python.trim());
        }
        let dir = self.dir();
        let venv = if cfg!(windows) {
            dir.join(".venv").join("Scripts").join("python.exe")
        } else {
            dir.join(".venv").join("bin").join("python")
        };
        let packaged = PathBuf::from(PACKAGED_PYTHON);
        if venv.is_file() {
            venv
        } else if cfg!(unix) && dir == Path::new(PACKAGED_DIR) && packaged.is_file() {
            // Le serveur du paquet Linux, avec la venv installée par le paquet.
            packaged
        } else if cfg!(windows) {
            PathBuf::from("python")
        } else {
            PathBuf::from("python3")
        }
    }

    pub fn script(&self) -> PathBuf {
        self.dir().join(SCRIPT)
    }
}

/// Le serveur répond-il sur ce port (en local) ?
pub fn is_running(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

fn config_dir() -> PathBuf {
    Config::path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Journal du serveur lancé par l'appli.
pub fn log_path() -> PathBuf {
    config_dir().join("mcp.log")
}

/// Fichier écrit par le serveur à son démarrage : `{"pid": …, "port": …}`.
pub fn pid_path() -> PathBuf {
    config_dir().join("mcp.pid")
}

#[derive(Deserialize)]
struct PidFile {
    pid: u32,
    #[serde(default)]
    port: u16,
}

/// Lance le serveur, détaché de l'appli (il continue si on la ferme).
pub fn start(s: &McpSettings) -> Result<()> {
    if is_running(s.port) {
        return Err(Error::Mcp(format!(
            "le port {} est déjà utilisé : le serveur tourne déjà ?",
            s.port
        )));
    }
    if !s.script().is_file() {
        return Err(Error::Mcp(format!(
            "{} introuvable dans {} (choisis le dossier du dépôt euapv-archiver)",
            SCRIPT,
            s.dir().display()
        )));
    }
    let log = fs::File::create(log_path())?;
    let mut cmd = Command::new(s.python_path());
    cmd.current_dir(s.dir())
        .arg("-u")
        .arg(SCRIPT)
        .arg("--dest")
        .arg(&s.dest)
        .arg("--port")
        .arg(s.port.to_string())
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    if !s.public_host.trim().is_empty() {
        cmd.arg("--public-host").arg(s.public_host.trim());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Sans fenêtre de console, dans son propre groupe : il survit à la fermeture de l'appli.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn()
        .map_err(|e| Error::Mcp(format!("impossible de lancer {} : {e}", s.python_path().display())))?;
    Ok(())
}

/// Le processus `pid` est-il bien un Python (et pas un autre programme qui aurait repris son
/// numéro depuis) ?
fn is_python(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .creation_flags(0x0800_0000)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains("python"))
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        fs::read(format!("/proc/{pid}/cmdline"))
            .map(|c| String::from_utf8_lossy(&c).contains(SCRIPT))
            .or_else(|_| {
                Command::new("ps")
                    .args(["-p", &pid.to_string(), "-o", "command="])
                    .output()
                    .map(|o| String::from_utf8_lossy(&o.stdout).contains(SCRIPT))
            })
            .unwrap_or(false)
    }
}

/// Arrête le serveur grâce au numéro de processus qu'il a laissé dans `mcp.pid`.
pub fn stop(port: u16) -> Result<()> {
    let text = fs::read_to_string(pid_path()).map_err(|_| {
        Error::Mcp(
            "serveur lancé par une ancienne version : arrête-le là où il a été lancé, puis démarre-le d'ici".into(),
        )
    })?;
    let info: PidFile = serde_json::from_str(&text)?;
    if info.port != 0 && info.port != port {
        return Err(Error::Mcp(format!(
            "le serveur en marche écoute sur le port {}",
            info.port
        )));
    }
    if !is_python(info.pid) {
        let _ = fs::remove_file(pid_path());
        return Err(Error::Mcp("le serveur n'est plus en marche".into()));
    }
    #[cfg(windows)]
    let status = {
        use std::os::windows::process::CommandExt;
        Command::new("taskkill")
            .args(["/PID", &info.pid.to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000)
            .status()?
    };
    #[cfg(not(windows))]
    let status = Command::new("kill").arg(info.pid.to_string()).status()?;
    if !status.success() {
        return Err(Error::Mcp(format!("impossible d'arrêter le processus {}", info.pid)));
    }
    let _ = fs::remove_file(pid_path());
    for _ in 0..30 {
        if !is_running(port) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// URL du connecteur à coller dans Claude (elle contient le secret du serveur).
pub fn connector_url(s: &McpSettings) -> Option<String> {
    let path = std::env::var("MOODLE_FETCH_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            dirs::home_dir()
                .unwrap_or_default()
                .join(".config")
                .join("moodle-fetch")
                .join("config.json")
        });
    let cfg: serde_json::Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    let secret = cfg.get("mcp_secret")?.as_str()?;
    Some(if s.public_host.trim().is_empty() {
        format!("http://127.0.0.1:{}/{secret}/mcp", s.port)
    } else {
        format!("https://{}/{secret}/mcp", s.public_host.trim())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_defaults_and_python() {
        let s: McpSettings = serde_json::from_str(r#"{"server_dir": "/nulle/part"}"#).unwrap();
        assert_eq!(s.port, DEFAULT_PORT);
        assert!(!s.autostart);
        // Pas de venv : le Python du système.
        let py = s.python_path();
        assert!(py == Path::new("python") || py == Path::new("python3"));
        let custom = McpSettings {
            python: "C:/py/python.exe".into(),
            ..s
        };
        assert_eq!(custom.python_path(), PathBuf::from("C:/py/python.exe"));
    }

    #[test]
    fn start_refuses_a_missing_script() {
        let s = McpSettings {
            server_dir: std::env::temp_dir().join("euapv-pas-de-serveur"),
            port: 1, // aucun serveur n'écoute sur le port 1
            ..McpSettings::default()
        };
        assert!(start(&s).is_err());
    }
}
