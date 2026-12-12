//! Un client IMAP minimal (sur TLS), juste ce qu'il faut pour lire une boîte : connexion,
//! dossiers, liste des messages, lecture d'un message, nombre de non lus.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

use crate::error::{Error, Result};

/// Une réponse non étiquetée (« * … ») : son texte, où chaque littéral est remplacé par
/// « {n} », et les littéraux eux-mêmes, dans l'ordre.
#[derive(Debug, Default)]
pub(crate) struct Untagged {
    pub text: String,
    pub literals: Vec<Vec<u8>>,
}

pub(crate) struct Session {
    stream: BufReader<StreamOwned<ClientConnection, TcpStream>>,
    tag: u32,
}

// Le moteur « ring » est celui qu'utilise déjà ureq ; l'avertissement de rustls ne porte que
// sur les algorithmes post-quantiques, sans objet pour un serveur IMAP.
#[allow(deprecated)]
fn tls_config() -> Result<Arc<ClientConfig>> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Mail(format!("TLS : {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Chaîne IMAP : entre guillemets si elle est simple, sinon littéral (« {n+} », LITERAL+).
pub(crate) fn astring(s: &str) -> String {
    if s.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        format!("{{{}+}}\r\n{s}", s.len())
    }
}

impl Session {
    pub fn connect(host: &str, port: u16) -> Result<Self> {
        let name =
            ServerName::try_from(host.to_string()).map_err(|e| Error::Mail(format!("adresse « {host} » : {e}")))?;
        let conn = ClientConnection::new(tls_config()?, name).map_err(|e| Error::Mail(format!("TLS : {e}")))?;
        let tcp = TcpStream::connect((host, port))
            .map_err(|e| Error::Mail(format!("impossible de joindre {host}:{port} ({e})")))?;
        tcp.set_read_timeout(Some(Duration::from_secs(60)))?;
        tcp.set_write_timeout(Some(Duration::from_secs(60)))?;
        let mut session = Session {
            stream: BufReader::new(StreamOwned::new(conn, tcp)),
            tag: 0,
        };
        let (greeting, _) = session.read_response()?;
        if !greeting.starts_with("* OK") && !greeting.starts_with("* PREAUTH") {
            return Err(Error::Mail(format!(
                "le serveur refuse la connexion : {}",
                greeting.trim()
            )));
        }
        Ok(session)
    }

    fn read_line(&mut self) -> Result<Vec<u8>> {
        let mut buf = Vec::new();
        if self.stream.read_until(b'\n', &mut buf)? == 0 {
            return Err(Error::Mail("le serveur a fermé la connexion".into()));
        }
        Ok(buf)
    }

    /// Une réponse complète : ses lignes, avec les littéraux lus à part.
    fn read_response(&mut self) -> Result<(String, Vec<Vec<u8>>)> {
        let mut text = String::new();
        let mut literals = Vec::new();
        loop {
            let line = self.read_line()?;
            let line = String::from_utf8_lossy(&line).into_owned();
            let trimmed = line.trim_end_matches(['\r', '\n']);
            // Une ligne finie par « {n} » annonce n octets bruts, puis la réponse continue.
            let literal = trimmed.strip_suffix('}').and_then(|head| {
                let open = head.rfind('{')?;
                head[open + 1..]
                    .trim_end_matches('+')
                    .parse::<usize>()
                    .ok()
                    .map(|n| (open, n))
            });
            match literal {
                Some((open, n)) => {
                    text.push_str(&trimmed[..open]);
                    text.push_str(&format!("{{{n}}}"));
                    let mut data = vec![0u8; n];
                    self.stream.read_exact(&mut data)?;
                    literals.push(data);
                }
                None => {
                    text.push_str(trimmed);
                    return Ok((text, literals));
                }
            }
        }
    }

    /// Envoie une commande et rend ses réponses non étiquetées. Une réponse NO ou BAD devient
    /// une erreur, avec le texte du serveur.
    pub fn command(&mut self, cmd: &str) -> Result<Vec<Untagged>> {
        self.tag += 1;
        let tag = format!("A{:04}", self.tag);
        let stream = self.stream.get_mut();
        stream.write_all(format!("{tag} {cmd}\r\n").as_bytes())?;
        stream.flush()?;
        let mut out = Vec::new();
        loop {
            let (text, literals) = self.read_response()?;
            if let Some(rest) = text.strip_prefix(&format!("{tag} ")) {
                return if rest.starts_with("OK") {
                    Ok(out)
                } else {
                    let msg = rest.trim_start_matches("NO").trim_start_matches("BAD").trim();
                    Err(Error::Mail(msg.to_string()))
                };
            }
            if text.starts_with("* BYE") && !cmd.starts_with("LOGOUT") {
                return Err(Error::Mail(format!("le serveur a coupé : {}", text[5..].trim())));
            }
            if text.starts_with('*') {
                out.push(Untagged { text, literals });
            }
        }
    }

    pub fn login(&mut self, user: &str, password: &str) -> Result<()> {
        self.command(&format!("LOGIN {} {}", astring(user), astring(password)))
            .map(|_| ())
            .map_err(|e| match e {
                Error::Mail(msg) => Error::MailLogin(msg),
                other => other,
            })
    }

    pub fn logout(mut self) {
        let _ = self.command("LOGOUT");
    }
}

/// Décode un nom de dossier IMAP (UTF-7 modifié : « &AMk-l&AOk-ments » → « Éléments »).
pub(crate) fn decode_mutf7(name: &str) -> String {
    use base64::Engine;
    let mut out = String::new();
    let mut rest = name;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let Some(end) = after.find('-') else {
            out.push_str(&rest[i..]);
            return out;
        };
        let chunk = &after[..end];
        if chunk.is_empty() {
            out.push('&');
        } else {
            let b64 = chunk.replace(',', "/");
            match base64::engine::general_purpose::STANDARD_NO_PAD.decode(b64.trim_end_matches('=')) {
                Ok(bytes) => {
                    let units: Vec<u16> = bytes
                        .chunks_exact(2)
                        .map(|c| u16::from_be_bytes([c[0], c[1]]))
                        .collect();
                    out.push_str(&String::from_utf16_lossy(&units));
                }
                Err(_) => out.push_str(&rest[i..i + end + 2]),
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vraie connexion TLS au serveur de la fac, sans identifiants : `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn reaches_partage() {
        let mut s = Session::connect(super::super::DEFAULT_HOST, super::super::DEFAULT_PORT).unwrap();
        let caps = s.command("CAPABILITY").unwrap();
        assert!(caps.iter().any(|c| c.text.contains("IMAP4")));
        let refused = s.login("personne-test-agora", "faux");
        assert!(matches!(refused, Err(Error::MailLogin(_))), "{refused:?}");
    }

    #[test]
    fn strings_and_folder_names() {
        assert_eq!(astring("tidic"), "\"tidic\"");
        assert_eq!(astring(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(astring("mot€"), "{6+}\r\nmot€");
        assert_eq!(decode_mutf7("INBOX"), "INBOX");
        assert_eq!(decode_mutf7("&AMk-l&AOk-ments envoy&AOk-s"), "Éléments envoyés");
        assert_eq!(decode_mutf7("A&-B"), "A&B");
    }
}
