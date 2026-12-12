//! Année universitaire (« 2025-2026 »), la clé de rangement de l'archive.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::util::{now_unix, ymd_from_unix};

/// Mois (1-12) à partir duquel on passe à l'année universitaire suivante.
/// Août : un cours archivé en juillet appartient encore à l'année qui se termine.
pub const YEAR_START_MONTH: u32 = 8;

/// Une année universitaire, repérée par l'année civile où elle commence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AcademicYear {
    pub start: i32,
}

impl AcademicYear {
    pub fn new(start: i32) -> Self {
        Self { start }
    }

    /// L'année universitaire qui contient cet instant Unix.
    pub fn from_unix(secs: i64) -> Self {
        let (y, m, _) = ymd_from_unix(secs);
        Self::new(if m >= YEAR_START_MONTH { y } else { y - 1 })
    }

    /// L'année universitaire en cours.
    pub fn current() -> Self {
        Self::from_unix(now_unix())
    }

    pub fn previous(self) -> Self {
        Self::new(self.start - 1)
    }

    pub fn next(self) -> Self {
        Self::new(self.start + 1)
    }

    /// Nom du dossier dans l'archive : « 2025-2026 ».
    pub fn label(self) -> String {
        self.to_string()
    }
}

impl fmt::Display for AcademicYear {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.start, self.start + 1)
    }
}

impl FromStr for AcademicYear {
    type Err = String;

    /// Accepte « 2025-2026 », « 2025/2026 », « 2025 - 2026 » ou « 2025 ».
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let parts: Vec<&str> = s
            .split(|c: char| c == '-' || c == '/' || c == '–')
            .map(str::trim)
            .collect();
        let parse = |p: &str| -> Result<i32, String> {
            if p.len() == 4 && p.chars().all(|c| c.is_ascii_digit()) {
                p.parse().map_err(|_| format!("année invalide : {s}"))
            } else {
                Err(format!("année invalide : « {s} » (attendu : 2025-2026)"))
            }
        };
        match parts.as_slice() {
            [a] => Ok(Self::new(parse(a)?)),
            [a, b] => {
                let (a, b) = (parse(a)?, parse(b)?);
                if b == a + 1 {
                    Ok(Self::new(a))
                } else {
                    Err(format!("« {s} » : la deuxième année doit suivre la première"))
                }
            }
            _ => Err(format!("année invalide : « {s} » (attendu : 2025-2026)")),
        }
    }
}

impl Serialize for AcademicYear {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for AcademicYear {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn academic_year() {
        // 12 décembre 2026 -> 2026-2027
        assert_eq!(AcademicYear::from_unix(1_797_086_180).to_string(), "2026-2027");
        // 29 février 2024 -> 2023-2024
        assert_eq!(AcademicYear::from_unix(1_709_164_800).to_string(), "2023-2024");
        assert_eq!("2025-2026".parse::<AcademicYear>().unwrap().start, 2025);
        assert_eq!("2025 / 2026".parse::<AcademicYear>().unwrap().start, 2025);
        assert_eq!("2025".parse::<AcademicYear>().unwrap().start, 2025);
        assert!("2025-2027".parse::<AcademicYear>().is_err());
        assert!("cours".parse::<AcademicYear>().is_err());
    }
}
