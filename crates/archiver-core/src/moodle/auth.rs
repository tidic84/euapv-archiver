//! Obtenir un jeton d'API Moodle.
//!
//! Trois façons, comme l'outil Python d'origine :
//! 1. **CAS** : on rejoue le parcours de l'app mobile (`admin/tool/mobile/launch.php` →
//!    CAS de la fac → `moodlemobile://token=...`) avec l'identifiant et le mot de passe ENT ;
//! 2. **URL collée** : l'utilisateur se connecte dans son navigateur et colle l'URL
//!    `moodlemobile://token=...` (utile avec la double authentification) ;
//! 3. **Clé** : une clé de sécurité copiée depuis Moodle (Préférences > Clés de sécurité).
//!
//! Le mot de passe ne sert qu'à la requête de connexion : il n'est ni gardé ni écrit.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use super::{agent, MOBILE_SERVICE};
use crate::error::{Error, Result};
use crate::util::html_unescape;

/// Ce que Moodle dit de lui sans être connecté.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PublicConfig {
    #[serde(default)]
    pub sitename: String,
    #[serde(default)]
    pub release: String,
    /// 1 : dans l'app ; 2 et 3 : par le navigateur (SSO / CAS).
    #[serde(default)]
    pub typeoflogin: i64,
    #[serde(default)]
    pub launchurl: Option<String>,
}

impl PublicConfig {
    pub fn uses_sso(&self) -> bool {
        matches!(self.typeoflogin, 2 | 3)
    }
}

/// `tool_mobile_get_public_config` : vérifie l'adresse et l'accès « application mobile ».
pub fn public_config(base: &str) -> Result<PublicConfig> {
    let url = format!(
        "{}/lib/ajax/service-nologin.php?info=tool_mobile_get_public_config",
        base.trim_end_matches('/')
    );
    let payload = serde_json::json!([{ "index": 0, "methodname": "tool_mobile_get_public_config", "args": {} }]);
    let resp = agent(true)
        .post(&url)
        .set("Content-Type", "application/json")
        .send_string(&payload.to_string())
        .map_err(|e| Error::Network(format!("{base} injoignable ({e})")))?;
    let v: Value = resp
        .into_json()
        .map_err(|_| Error::Login("ce n'est pas un Moodle, ou l'accès mobile est fermé".into()))?;
    let first = v.get(0).cloned().unwrap_or(Value::Null);
    if first.get("error").and_then(Value::as_bool).unwrap_or(false) {
        return Err(Error::Login(
            "l'accès « application mobile » de ce Moodle est fermé".into(),
        ));
    }
    Ok(serde_json::from_value(first.get("data").cloned().unwrap_or(Value::Null)).unwrap_or_default())
}

/// Un identifiant de session de connexion (« passport ») pour launch.php.
pub fn new_passport() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mixed = nanos ^ ((std::process::id() as u128) << 64) ^ 0x9e37_79b9_7f4a_7c15;
    format!("{:016x}", (mixed as u64) ^ ((mixed >> 64) as u64))
}

/// L'adresse à ouvrir dans le navigateur pour la connexion par URL collée.
pub fn launch_url(base: &str, passport: &str) -> String {
    format!(
        "{}/admin/tool/mobile/launch.php?service={}&passport={}&urlscheme=moodlemobile",
        base.trim_end_matches('/'),
        MOBILE_SERVICE,
        passport
    )
}

/// `moodlemobile://token=BASE64(signature:::jeton[:::jeton_privé])` → jeton.
pub fn decode_mobile_url(murl: &str) -> Result<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"token=([A-Za-z0-9+/=_-]+)").unwrap());
    let b64 = re
        .captures(murl.trim())
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .ok_or_else(|| Error::Login("pas de « token= » dans l'URL collée".into()))?;
    let mut b64 = b64.replace('-', "+").replace('_', "/");
    while b64.len() % 4 != 0 {
        b64.push('=');
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64.as_bytes())
        .map_err(|_| Error::Login("jeton illisible dans l'URL collée".into()))?;
    let text = String::from_utf8(raw).map_err(|_| Error::Login("jeton illisible".into()))?;
    let parts: Vec<&str> = text.split(":::").collect();
    match parts.as_slice() {
        [_signature, token, ..] if !token.is_empty() => Ok(token.to_string()),
        _ => Err(Error::Login("contenu du jeton inattendu".into())),
    }
}

/// Connexion directe (comptes locaux, sans CAS) par `login/token.php`.
pub fn password_login(base: &str, username: &str, password: &str) -> Result<String> {
    let url = format!("{}/login/token.php", base.trim_end_matches('/'));
    let resp = match agent(true).post(&url).send_form(&[
        ("username", username),
        ("password", password),
        ("service", MOBILE_SERVICE),
    ]) {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(e) => return Err(e.into()),
    };
    let v: Value = resp
        .into_json()
        .map_err(|_| Error::Login("réponse inattendue".into()))?;
    if let Some(t) = v.get("token").and_then(Value::as_str) {
        return Ok(t.to_string());
    }
    let msg = v.get("error").and_then(Value::as_str).unwrap_or("identifiants refusés");
    Err(Error::Login(msg.to_string()))
}

struct Page {
    status: u16,
    location: Option<String>,
    body: String,
}

fn fetch(agent: &ureq::Agent, url: &str, form: Option<&[(String, String)]>) -> Result<Page> {
    let result = match form {
        Some(fields) => {
            let pairs: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            agent.post(url).send_form(&pairs)
        }
        None => agent.get(url).call(),
    };
    let resp = match result {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(e) => return Err(e.into()),
    };
    let status = resp.status();
    let location = resp.header("Location").map(str::to_string);
    let body = resp.into_string().unwrap_or_default();
    Ok(Page { status, location, body })
}

fn join(base: &str, rel: &str) -> Result<String> {
    let b = url::Url::parse(base).map_err(|e| Error::Login(format!("adresse invalide : {e}")))?;
    Ok(b.join(rel)
        .map_err(|e| Error::Login(format!("redirection invalide : {e}")))?
        .to_string())
}

#[derive(Debug, Default)]
struct Form {
    action: String,
    names: Vec<String>,
    fields: Vec<(String, String)>,
}

fn attrs(tag: &str) -> Vec<(String, String)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r#"([A-Za-z_:][-A-Za-z0-9_:.]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#).unwrap()
    });
    re.captures_iter(tag)
        .map(|c| {
            let v = c.get(2).or(c.get(3)).or(c.get(4)).map(|m| m.as_str()).unwrap_or("");
            (c[1].to_ascii_lowercase(), html_unescape(v))
        })
        .collect()
}

fn parse_forms(html: &str) -> Vec<Form> {
    static FORM: OnceLock<Regex> = OnceLock::new();
    static INPUT: OnceLock<Regex> = OnceLock::new();
    let form_re = FORM.get_or_init(|| Regex::new(r"(?is)<form\b([^>]*)>(.*?)</form>").unwrap());
    let input_re = INPUT.get_or_init(|| Regex::new(r"(?is)<input\b([^>]*)>").unwrap());
    form_re
        .captures_iter(html)
        .map(|fc| {
            let fattrs = attrs(&fc[1]);
            let action = fattrs
                .iter()
                .find(|(k, _)| k == "action")
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            let mut form = Form {
                action,
                ..Default::default()
            };
            for ic in input_re.captures_iter(&fc[2]) {
                let a = attrs(&ic[1]);
                let get = |k: &str| a.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
                let Some(name) = get("name") else { continue };
                let kind = get("type").unwrap_or_else(|| "text".into()).to_ascii_lowercase();
                let value = get("value");
                form.names.push(name.clone());
                if kind == "hidden" || kind == "submit" || value.as_deref().is_some_and(|v| !v.is_empty()) {
                    form.fields.push((name, value.unwrap_or_default()));
                }
            }
            form
        })
        .collect()
}

fn page_error(html: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"(?is)class="[^"]*(?:alert|errors?)[^"]*"[^>]*>(.*?)<"#).unwrap());
    re.captures(html)
        .map(|c| html_unescape(c[1].trim()))
        .filter(|s| !s.is_empty())
        .map(|s| format!(" : {s}"))
        .unwrap_or_default()
}

fn mobile_token_in(text: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"moodlemobile://token=[A-Za-z0-9+/=_-]+").unwrap());
    re.find(text).map(|m| m.as_str().to_string())
}

/// Connexion par le CAS de la fac : rejoue le parcours de l'app mobile.
pub fn cas_login(base: &str, username: &str, password: &str) -> Result<String> {
    let agent = agent(false);
    let mut url = launch_url(base, &new_passport());
    let mut posted = false;
    let mut followed_cas_button = false;

    for _ in 0..25 {
        let page = fetch(&agent, &url, None)?;
        if (300..400).contains(&page.status) {
            let loc = page.location.unwrap_or_default();
            if loc.starts_with("moodlemobile://") {
                return decode_mobile_url(&loc);
            }
            url = join(&url, &loc)?;
            continue;
        }
        // Certains Moodle renvoient une page avec un lien plutôt qu'une redirection.
        if let Some(m) = mobile_token_in(&page.body) {
            return decode_mobile_url(&m);
        }
        if posted {
            return Err(Error::Login(format!(
                "le CAS n'a pas accepté la connexion{} (identifiants, double authentification ou \
                 formulaire inhabituel : essaie « Coller l'URL »)",
                page_error(&page.body)
            )));
        }
        // Page de login Moodle avec un bouton « CAS » : on le suit.
        if !followed_cas_button {
            static CAS: OnceLock<Regex> = OnceLock::new();
            let cas = CAS.get_or_init(|| Regex::new(r#"href="([^"]*authCAS=CAS[^"]*)""#).unwrap());
            if let Some(c) = cas.captures(&page.body) {
                followed_cas_button = true;
                url = join(&url, &html_unescape(&c[1]))?;
                continue;
            }
        }
        let forms = parse_forms(&page.body);
        let form = forms
            .into_iter()
            .find(|f| f.names.iter().any(|n| n == "password"))
            .ok_or_else(|| Error::Login("formulaire de connexion introuvable (essaie « Coller l'URL »)".into()))?;
        let mut fields: Vec<(String, String)> = form
            .fields
            .into_iter()
            .filter(|(k, _)| k != "username" && k != "password")
            .collect();
        fields.push(("username".into(), username.to_string()));
        fields.push(("password".into(), password.to_string()));
        if !fields.iter().any(|(k, _)| k == "_eventId") {
            fields.push(("_eventId".into(), "submit".into()));
        }
        let action = if form.action.is_empty() {
            url.clone()
        } else {
            join(&url, &form.action)?
        };
        let page = fetch(&agent, &action, Some(&fields))?;
        posted = true;
        if (300..400).contains(&page.status) {
            let loc = page.location.unwrap_or_default();
            if loc.starts_with("moodlemobile://") {
                return decode_mobile_url(&loc);
            }
            url = join(&action, &loc)?;
            continue;
        }
        if let Some(m) = mobile_token_in(&page.body) {
            return decode_mobile_url(&m);
        }
        return Err(Error::Login(format!(
            "le CAS a refusé la connexion{} (mauvais identifiants ou double authentification : \
             essaie « Coller l'URL »)",
            page_error(&page.body)
        )));
    }
    Err(Error::Login("trop de redirections".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode() {
        let payload = base64::engine::general_purpose::STANDARD.encode("abc123:::montoken42:::prive");
        let tok = decode_mobile_url(&format!("moodlemobile://token={payload}")).unwrap();
        assert_eq!(tok, "montoken42");
        assert!(decode_mobile_url("moodlemobile://rien").is_err());
    }

    #[test]
    fn forms() {
        let html = r#"<html><form id="fm1" action="/cas/login?service=x" method="post">
            <input id="username" name="username" type="text" value="">
            <input type="password" name='password'>
            <input type="hidden" name="execution" value="e1s1&amp;x">
            <input type="submit" name="submit" value="SE CONNECTER">
        </form></html>"#;
        let forms = parse_forms(html);
        assert_eq!(forms.len(), 1);
        assert_eq!(forms[0].action, "/cas/login?service=x");
        assert!(forms[0].names.contains(&"password".to_string()));
        assert!(forms[0].fields.contains(&("execution".into(), "e1s1&x".into())));
        assert!(!forms[0].fields.iter().any(|(k, _)| k == "username"));
    }

    #[test]
    fn launch() {
        let u = launch_url("https://m.fr/", "abcd");
        assert_eq!(
            u,
            "https://m.fr/admin/tool/mobile/launch.php?service=moodle_mobile_app&passport=abcd&urlscheme=moodlemobile"
        );
    }
}
