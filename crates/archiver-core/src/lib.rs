//! Moteur de l'archiveur e-uapv.
//!
//! - [`moodle`] : client de l'API web de Moodle (la même que l'app mobile) et connexion CAS.
//! - [`archive`] : l'archive locale, rangée par année universitaire, et sa fusion additive.
//! - [`transfer`] : export d'une archive en fichier `.euapv` et import qui *ajoute* sans jamais
//!   remplacer ni supprimer.
//! - [`sync`] : récupération des cours depuis Moodle vers l'archive.
//! - [`updates`] : synchro intelligente, qui repère les nouveautés avec peu de requêtes et ne
//!   récupère que les fichiers nouveaux ou modifiés.
//! - [`timetable`] : emploi du temps depuis un ou plusieurs liens iCal, matières masquables.
//! - [`mcp_server`] : le serveur MCP (connecteur Claude) démarré et arrêté depuis l'appli.
//! - [`mail`] : la messagerie de la fac (Partage), lue en IMAP avec les identifiants ENT.
//!
//! Le cœur ne dépend d'aucune interface : l'appli GPUI et le petit outil en ligne de commande
//! `euapv-cli` s'appuient tous les deux dessus.

pub mod archive;
pub mod config;
pub mod error;
pub mod mail;
pub mod mcp_server;
pub mod moodle;
pub mod sync;
pub mod tailscale;
pub mod timetable;
pub mod transfer;
pub mod updates;
pub mod util;
pub mod year;

pub use archive::{Archive, CourseManifest, CourseSummary};
pub use config::Config;
pub use error::{Error, Result};
pub use year::AcademicYear;
