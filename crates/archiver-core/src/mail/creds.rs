//! Le mot de passe de la messagerie, gardé chiffré par Windows (Gestionnaire d'identification,
//! « informations d'identification génériques », cible `Agora/mail`). Jamais dans un fichier.
//! Le serveur MCP (Python) le relit au même endroit.

use crate::error::Result;

/// Nom de l'entrée dans le Gestionnaire d'identification de Windows.
pub const TARGET: &str = "Agora/mail";

/// Le système sait-il garder le mot de passe chiffré ?
pub fn supported() -> bool {
    cfg!(windows)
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

/// Garde le mot de passe (chiffré par Windows).
pub fn save(user: &str, password: &str) -> Result<()> {
    #[cfg(windows)]
    {
        imp::save(TARGET, user, password)
    }
    #[cfg(not(windows))]
    {
        let _ = (user, password);
        Err(crate::error::Error::Mail(
            "garder le mot de passe n'est possible que sous Windows pour l'instant".into(),
        ))
    }
}

/// Le compte et le mot de passe gardés, s'il y en a.
pub fn load() -> Option<(String, String)> {
    #[cfg(windows)]
    {
        imp::load(TARGET)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Oublie le mot de passe gardé.
pub fn delete() {
    #[cfg(windows)]
    imp::delete(TARGET);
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
