//! Tailscale, pour rendre le serveur MCP joignable par Claude : le nom de la machine sur le
//! tailnet (`tailscale status --json`) et Tailscale Funnel (`tailscale funnel --bg <port>`).
//!
//! Tout passe par la commande `tailscale` installée avec Tailscale (Windows, Linux, macOS).
//! Sous Linux, activer Funnel sans `sudo` demande une fois `sudo tailscale set --operator=$USER`.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::error::{Error, Result};

/// La commande `tailscale` : dans le PATH, sinon à son emplacement habituel.
fn program() -> PathBuf {
    #[cfg(windows)]
    {
        let default = PathBuf::from(r"C:\Program Files\Tailscale\tailscale.exe");
        if default.is_file() {
            return default;
        }
    }
    #[cfg(target_os = "macos")]
    {
        let app = PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
        if app.is_file() {
            return app;
        }
    }
    PathBuf::from("tailscale")
}

fn command() -> Command {
    let mut cmd = Command::new(program());
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // sans fenêtre de console
    }
    cmd
}

fn not_installed() -> Error {
    Error::Mcp("Tailscale n'est pas installé (ou la commande « tailscale » est introuvable)".into())
}

/// Le nom complet de cette machine sur le tailnet, par exemple `mon-pc.tailnet-1234.ts.net`.
pub fn dns_name() -> Result<String> {
    let out = command()
        .args(["status", "--json"])
        .stderr(Stdio::null())
        .output()
        .map_err(|_| not_installed())?;
    let status: serde_json::Value = serde_json::from_slice(&out.stdout)
        .map_err(|_| Error::Mcp("Tailscale ne répond pas : lance-le et connecte-toi (tailscale up)".into()))?;
    if status.get("BackendState").and_then(|s| s.as_str()) != Some("Running") {
        return Err(Error::Mcp(
            "Tailscale n'est pas connecté : connecte-toi d'abord (tailscale up)".into(),
        ));
    }
    status
        .pointer("/Self/DNSName")
        .and_then(|n| n.as_str())
        .map(|n| n.trim_end_matches('.').to_string())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| Error::Mcp("Tailscale n'a pas donné le nom de la machine (MagicDNS désactivé ?)".into()))
}

/// Active Tailscale Funnel vers le serveur local (en arrière-plan, il reste actif après un
/// redémarrage). Renvoie ce qu'a dit Tailscale. Si Funnel n'est pas encore autorisé sur le
/// tailnet, Tailscale affiche un lien pour l'autoriser : on l'attend au plus 20 secondes.
pub fn enable_funnel(port: u16) -> Result<String> {
    let mut child = command()
        .args(["funnel", "--bg", &port.to_string()])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| not_installed())?;
    let started = Instant::now();
    let finished = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if started.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            break None;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let out = child.wait_with_output()?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout).trim(),
        String::from_utf8_lossy(&out.stderr).trim()
    )
    .trim()
    .to_string();
    match finished {
        Some(status) if status.success() => Ok(text),
        Some(_) if text.contains("Access denied") || text.contains("operator") => Err(Error::Mcp(format!(
            "Tailscale refuse sans droits d'administrateur. Sous Linux, autorise ton compte une fois avec \
             « sudo tailscale set --operator=$USER », puis réessaie. ({text})"
        ))),
        _ if text.is_empty() => Err(Error::Mcp("Tailscale n'a pas pu activer Funnel".into())),
        _ => Err(Error::Mcp(format!("Funnel pas encore actif : {text}"))),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn missing_tailscale_is_a_clear_error() {
        // Sur la machine de test, Tailscale est rarement là : l'erreur doit rester lisible.
        if let Err(e) = super::dns_name() {
            assert!(!e.to_string().is_empty());
        }
    }
}
