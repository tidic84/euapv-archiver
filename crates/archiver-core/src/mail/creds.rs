//! Le mot de passe de la messagerie, gardé chiffré par le système, jamais dans un fichier :
//! - Windows : Gestionnaire d'identification (« informations d'identification génériques »,
//!   cible `Agora/mail`) ;
//! - Linux : le trousseau du bureau (Secret Service : GNOME Keyring, KWallet, KeePassXC…), par
//!   l'outil `secret-tool` de libsecret, attributs `service=Agora/mail` et `username=<adresse>`
//!   (les mêmes que le module Python « keyring »).
//!
//! Le serveur MCP (Python) le relit au même endroit.

use crate::error::Result;

/// Nom de l'entrée dans le Gestionnaire d'identification de Windows (service du trousseau sous
/// Linux).
pub const TARGET: &str = "Agora/mail";

/// Le système sait-il garder le mot de passe chiffré ?
pub fn supported() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        linux::available()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// Où le mot de passe est gardé, pour les textes de l'interface (« chiffré par … »).
pub fn keeper() -> &'static str {
    if cfg!(windows) {
        "Windows"
    } else {
        "le trousseau"
    }
}

/// La même chose, en phrase complète.
pub fn keeper_long() -> &'static str {
    if cfg!(windows) {
        "le Gestionnaire d'identification de Windows"
    } else {
        "le trousseau de ton bureau (GNOME Keyring, KWallet…)"
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::sync::OnceLock;

    use crate::error::{Error, Result};

    const LABEL: &str = "Agora : messagerie de la fac";

    /// `secret-tool` est-il installé (paquet libsecret) ? Vérifié une seule fois.
    pub fn available() -> bool {
        static OK: OnceLock<bool> = OnceLock::new();
        *OK.get_or_init(|| {
            Command::new("secret-tool")
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok()
        })
    }

    fn unavailable() -> Error {
        Error::Mail(
            "trousseau introuvable : installe libsecret (secret-tool) et un trousseau comme \
             gnome-keyring ou KWallet"
                .into(),
        )
    }

    pub fn save(service: &str, user: &str, password: &str) -> Result<()> {
        if !available() {
            return Err(unavailable());
        }
        // Une seule entrée : on retire celle d'un autre compte avant d'écrire.
        delete(service);
        let mut child = Command::new("secret-tool")
            .args(["store", "--label", LABEL, "service", service, "username", user])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| unavailable())?;
        // Le mot de passe passe par l'entrée standard, jamais par la ligne de commande.
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(password.as_bytes())?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(Error::Mail(format!(
                "le trousseau n'a pas pu garder le mot de passe ({})",
                if why.is_empty() {
                    "trousseau verrouillé ou absent ?".to_string()
                } else {
                    why
                }
            )));
        }
        Ok(())
    }

    /// Le compte de l'entrée gardée (lu dans les attributs, sans afficher le secret).
    fn stored_user(service: &str) -> Option<String> {
        let out = Command::new("secret-tool")
            .args(["search", "--unlock", "service", service])
            .stdin(Stdio::null())
            .output()
            .ok()?;
        // Selon la version de libsecret, les attributs sortent sur stdout ou sur stderr.
        [&out.stdout, &out.stderr]
            .iter()
            .flat_map(|o| {
                String::from_utf8_lossy(o)
                    .lines()
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .find_map(|l| l.trim().strip_prefix("attribute.username = ").map(str::to_string))
    }

    pub fn load(service: &str) -> Option<(String, String)> {
        if !available() {
            return None;
        }
        let user = stored_user(service)?;
        let out = Command::new("secret-tool")
            .args(["lookup", "service", service, "username", &user])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() || out.stdout.is_empty() {
            return None;
        }
        Some((user, String::from_utf8(out.stdout).ok()?))
    }

    pub fn delete(service: &str) {
        if !available() {
            return;
        }
        let _ = Command::new("secret-tool")
            .args(["clear", "service", service])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(windows)]
mod imp {
    use std::ptr;

    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    use crate::error::{Error, Result};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn from_wide(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut len = 0;
        // SAFETY : chaîne terminée par zéro, fournie par Windows.
        unsafe {
            while *p.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
        }
    }

    pub fn save(target: &str, user: &str, password: &str) -> Result<()> {
        let mut target = wide(target);
        let mut user_w = wide(user);
        // Comme le module Python « keyring » : le mot de passe en UTF-16LE.
        let mut blob: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
        // SAFETY : la structure ne pointe que vers des tampons vivants pendant l'appel.
        let ok = unsafe {
            let mut cred: CREDENTIALW = std::mem::zeroed();
            cred.Type = CRED_TYPE_GENERIC;
            cred.TargetName = target.as_mut_ptr();
            cred.UserName = user_w.as_mut_ptr();
            cred.CredentialBlobSize = blob.len() as u32;
            cred.CredentialBlob = blob.as_mut_ptr();
            cred.Persist = CRED_PERSIST_LOCAL_MACHINE;
            CredWriteW(&cred, 0)
        };
        blob.iter_mut().for_each(|b| *b = 0);
        if ok == 0 {
            return Err(Error::Mail(format!(
                "Windows n'a pas pu garder le mot de passe ({})",
                std::io::Error::last_os_error()
            )));
        }
        Ok(())
    }

    pub fn load(target: &str) -> Option<(String, String)> {
        let target = wide(target);
        let mut found: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY : CredReadW alloue `found`, libéré par CredFree.
        unsafe {
            if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) == 0 || found.is_null() {
                return None;
            }
            let cred = &*found;
            let bytes = std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize);
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let password = String::from_utf16_lossy(&units);
            let user = from_wide(cred.UserName);
            CredFree(found as *const _);
            Some((user, password))
        }
    }

    pub fn delete(target: &str) {
        let target = wide(target);
        // SAFETY : simple appel avec une chaîne terminée par zéro.
        unsafe {
            CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0);
        }
    }
}

/// Garde le mot de passe (chiffré par Windows ou par le trousseau sous Linux).
pub fn save(user: &str, password: &str) -> Result<()> {
    #[cfg(windows)]
    {
        imp::save(TARGET, user, password)
    }
    #[cfg(target_os = "linux")]
    {
        linux::save(TARGET, user, password)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (user, password);
        Err(crate::error::Error::Mail(
            "garder le mot de passe n'est possible que sous Windows et Linux pour l'instant".into(),
        ))
    }
}

/// Le compte et le mot de passe gardés, s'il y en a.
pub fn load() -> Option<(String, String)> {
    #[cfg(windows)]
    {
        imp::load(TARGET)
    }
    #[cfg(target_os = "linux")]
    {
        linux::load(TARGET)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// Oublie le mot de passe gardé.
pub fn delete() {
    #[cfg(windows)]
    imp::delete(TARGET);
    #[cfg(target_os = "linux")]
    linux::delete(TARGET);
}

#[cfg(all(test, windows))]
mod tests {
    /// Aller-retour avec le Gestionnaire d'identification, sur une entrée de test à part.
    #[test]
    fn windows_credentials_round_trip() {
        const T: &str = "Agora/test-unitaire";
        super::imp::save(T, "etudiant", "mot de passe é€").unwrap();
        assert_eq!(
            super::imp::load(T),
            Some(("etudiant".to_string(), "mot de passe é€".to_string()))
        );
        super::imp::delete(T);
        assert_eq!(super::imp::load(T), None);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    /// Aller-retour avec le trousseau. Demande un Secret Service en marche : lancé seulement si
    /// `AGORA_TEST_KEYRING` est défini (la CI démarre gnome-keyring pour ça).
    #[test]
    fn linux_keyring_round_trip() {
        if std::env::var_os("AGORA_TEST_KEYRING").is_none() {
            return;
        }
        const T: &str = "Agora/test-unitaire";
        assert!(super::linux::available());
        super::linux::save(T, "etudiant@exemple.fr", "mot de passe é€ ; $HOME").unwrap();
        assert_eq!(
            super::linux::load(T),
            Some(("etudiant@exemple.fr".to_string(), "mot de passe é€ ; $HOME".to_string()))
        );
        super::linux::delete(T);
        assert_eq!(super::linux::load(T), None);
    }
}
