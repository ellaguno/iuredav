//! Inicio de sesion con la cuenta de Iurefficient.
//!
//! En vez de pedir al usuario que genere una contrasena de aplicacion `iurdav_...`
//! en su perfil web, IureDav inicia sesion con su correo y contrasena (y el codigo
//! de dos pasos si lo tiene), le pide a la instancia una contrasena de aplicacion
//! a nombre de este equipo y la guarda en el llavero compartido con las demas
//! aplicaciones de escritorio. El usuario nunca ve el `iurdav_...`.
//!
//! La contrasena de la cuenta no se guarda nunca: solo la sesion (cookies) y la
//! contrasena de aplicacion resultante.

use anyhow::{Context, Result};
use iurefficient_connect::lang::pick;
use iurefficient_connect::rest::{Login, Session};
use iurefficient_connect::tr;
use iurefficient_connect::{api, secrets, user_agent, Account};

/// Resultado de un intento de inicio de sesion.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultadoLogin {
    /// La cuenta tiene verificacion en dos pasos: repite la llamada con `totp_token` y el codigo.
    pub requiere_totp: bool,
    pub totp_token: Option<String>,
    /// Contrasena de aplicacion WebDAV lista para usar (creada o reutilizada del llavero).
    pub password_app: Option<String>,
    /// Nombre de la persona segun la instancia.
    pub nombre: Option<String>,
    /// `true` si la contrasena de aplicacion ya existia en el llavero compartido.
    pub reutilizada: bool,
}

fn agente() -> String {
    user_agent("IureDav", env!("CARGO_PKG_VERSION"))
}

/// Nombre con el que se etiqueta la contrasena de aplicacion en la instancia.
pub fn etiqueta_equipo() -> String {
    let equipo = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|h| h.trim().to_string())
        })
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| pick("this computer", "este equipo").to_string());
    tr!("IureDav on {equipo}", "IureDav en {equipo}")
}

/// Inicia sesion y devuelve una contrasena de aplicacion WebDAV.
///
/// `dominio` acepta lo mismo que el formulario (`2.ds.ejemplo.com`, con o sin
/// `https://` o `/webdav/`). Con `totp = Some((token, codigo))` completa el segundo
/// paso de una cuenta con verificacion en dos pasos.
pub async fn iniciar_sesion(
    dominio: &str,
    correo: &str,
    password: &str,
    totp: Option<(&str, &str)>,
) -> Result<ResultadoLogin> {
    let cuenta = Account::new(dominio, correo)?;
    let sesion = Session::new(cuenta.clone(), &agente())?;
    let usuario = match totp {
        Some((token, codigo)) if !token.is_empty() => sesion
            .verify_totp(token, codigo)
            .await
            .with_context(|| pick("couldn't verify the code", "no se pudo verificar el codigo"))?,
        _ => match sesion.login(password).await? {
            Login::Ok(u) => u,
            Login::TotpRequired { totp_token } => {
                return Ok(ResultadoLogin {
                    requiere_totp: true,
                    totp_token: Some(totp_token),
                    password_app: None,
                    nombre: None,
                    reutilizada: false,
                });
            }
        },
    };

    // La sesion (cookies de acceso, refresco y CSRF) ya la guardo el conector en el
    // llavero compartido con las demas apps al iniciar sesion (`Session::login` /
    // `verify_totp` llaman a `push_shared`). Aqui solo se registra la cuenta para que
    // las demas la ofrezcan sin volver a pedir dominio ni correo. No cambia la
    // predeterminada: conectar una unidad de otra instancia no mueve a IureDesk ni a
    // IureTranscribe de la suya (la primera cuenta si queda como predeterminada).
    let _ = iurefficient_connect::registry::add(&cuenta, "IureDav");

    // Si otra app ya creo una contrasena de aplicacion para esta cuenta, se reutiliza.
    if let Ok(Some(existente)) = secrets::leer(&cuenta, secrets::Kind::WebDav) {
        if !existente.trim().is_empty() {
            return Ok(ResultadoLogin {
                requiere_totp: false,
                totp_token: None,
                password_app: Some(existente),
                nombre: nombre_de(&usuario),
                reutilizada: true,
            });
        }
    }

    let creada = api::create_webdav_token(&sesion, &etiqueta_equipo(), None)
        .await
        .with_context(|| {
            pick(
                "couldn't create the app password",
                "no se pudo crear la contrasena de aplicacion",
            )
        })?;
    let _ = secrets::guardar(&cuenta, secrets::Kind::WebDav, &creada.secret);
    Ok(ResultadoLogin {
        requiere_totp: false,
        totp_token: None,
        password_app: Some(creada.secret),
        nombre: nombre_de(&usuario),
        reutilizada: false,
    })
}

/// Cuenta con la que otra app de Iurefficient inicio sesion en este equipo, para
/// rellenar el formulario de conexion: (dominio, correo).
pub fn cuenta_activa() -> Option<(String, String)> {
    iurefficient_connect::account::active().map(|a| (a.domain, a.email))
}

/// Una cuenta de Iurefficient registrada en este equipo (por cualquier app de la suite).
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CuentaRegistrada {
    /// `host[:puerto]` de la instancia.
    pub dominio: String,
    pub correo: String,
    /// Alias que eligio el usuario; vacio = se muestra el dominio.
    pub alias: String,
    /// `#rrggbb`.
    pub color: Option<String>,
    pub predeterminada: bool,
    /// Id de la conexion de IureDav que ya la usa, si hay una.
    pub perfil: Option<String>,
}

/// Las cuentas del registro de la suite, la predeterminada primero, con la conexion de
/// IureDav que ya usa cada una.
pub fn cuentas_registradas() -> Vec<CuentaRegistrada> {
    let perfiles = crate::perfiles::cargar().unwrap_or_default();
    cuentas_de(&iurefficient_connect::registry::load(), &perfiles)
}

fn cuentas_de(
    reg: &iurefficient_connect::registry::Registry,
    perfiles: &[crate::perfiles::Perfil],
) -> Vec<CuentaRegistrada> {
    let mut v: Vec<CuentaRegistrada> = reg
        .accounts
        .iter()
        .filter_map(|e| {
            let acc = e.account().ok()?;
            Some(CuentaRegistrada {
                dominio: e.domain.clone(),
                correo: e.email.clone(),
                alias: e.alias.clone(),
                color: e.color.clone(),
                predeterminada: reg.is_default(&acc),
                perfil: perfiles
                    .iter()
                    .find(|p| p.es_de(&e.domain, &e.email))
                    .map(|p| p.id.clone()),
            })
        })
        .collect();
    // Orden estable: la predeterminada primero, el resto como se registraron.
    v.sort_by_key(|c| !c.predeterminada);
    v
}

/// Acceso obtenido de la sesion que otra app de la suite (IureDesk, IureTranscribe,
/// iureditor, IureOCR) dejo en este equipo, sin pedir la contrasena de la cuenta.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SesionCompartida {
    pub dominio: String,
    pub correo: String,
    /// App que inicio sesion (vacio si la cuenta activa la escribio una version antigua).
    pub app: String,
    pub password_app: String,
    pub nombre: Option<String>,
    /// `true` si la contrasena de aplicacion ya estaba en el llavero.
    pub reutilizada: bool,
}

/// Tiempo maximo para retomar la sesion compartida (renovar + `me`).
const ESPERA_SESION: std::time::Duration = std::time::Duration::from_secs(20);

/// Contrasena de aplicacion WebDAV a partir de una cuenta registrada de la suite:
/// `cuenta = Some((dominio, correo))`, o la predeterminada con `None`.
///
/// Si el llavero ya tiene una para esa cuenta, se usa. Si no, se retoma la sesion
/// compartida (cookies del llavero) y se crea una a nombre de este equipo. `Ok(None)`
/// si ninguna app inicio sesion con ella o su sesion ya no vale: hay que pedir la
/// contrasena.
pub async fn sesion_compartida(cuenta: Option<(&str, &str)>) -> Result<Option<SesionCompartida>> {
    let reg = iurefficient_connect::registry::load();
    let cuenta = match cuenta {
        Some((dominio, correo)) => Account::new(dominio, correo)?,
        None => match reg.default_account() {
            Some(a) => a,
            None => return Ok(None),
        },
    };
    let app = reg
        .get(&cuenta)
        .map(|e| e.added_by.clone())
        .unwrap_or_default();
    let guardada = secrets::leer(&cuenta, secrets::Kind::WebDav)
        .ok()
        .flatten()
        .filter(|p| !p.trim().is_empty());
    // Una sesion caducada o sin red no es un error aqui: se cae al formulario.
    let restaurada = match tokio::time::timeout(
        ESPERA_SESION,
        Session::restore_shared(cuenta.clone(), &agente()),
    )
    .await
    {
        Ok(Ok(r)) => r,
        _ => None,
    };
    let nombre = restaurada.as_ref().and_then(|(_, u)| nombre_de(u));
    let (password_app, reutilizada) = match (guardada, restaurada) {
        (Some(p), _) => (p, true),
        (None, Some((sesion, _))) => {
            let creada = api::create_webdav_token(&sesion, &etiqueta_equipo(), None)
                .await
                .with_context(|| {
                    pick(
                        "couldn't create the app password",
                        "no se pudo crear la contrasena de aplicacion",
                    )
                })?;
            let _ = secrets::guardar(&cuenta, secrets::Kind::WebDav, &creada.secret);
            (creada.secret, false)
        }
        (None, None) => return Ok(None),
    };
    Ok(Some(SesionCompartida {
        dominio: cuenta.host(),
        correo: cuenta.email.clone(),
        app,
        password_app,
        nombre,
        reutilizada,
    }))
}

fn nombre_de(u: &iurefficient_connect::rest::User) -> Option<String> {
    u.name
        .clone()
        .or_else(|| {
            u.extra
                .get("full_name")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .filter(|n| !n.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuentas_con_su_conexion() {
        use iurefficient_connect::registry::{DefaultKey, Entry, Registry};
        let e = |d: &str| Entry {
            domain: d.into(),
            email: "ana@d.mx".into(),
            alias: String::new(),
            color: None,
            added_by: "IureDesk".into(),
            added_at: 0,
        };
        let reg = Registry {
            version: 1,
            default: Some(DefaultKey {
                domain: "5.ds.iurefficient.com".into(),
                email: "ana@d.mx".into(),
            }),
            accounts: vec![
                e("2.ds.iurefficient.com"),
                e("5.ds.iurefficient.com"),
                e("7.ds.iurefficient.com"),
            ],
            updated_at: 1,
        };
        let perfiles = vec![crate::perfiles::Perfil::nuevo(
            "iurefficient",
            "https://2.ds.iurefficient.com/webdav/",
            "ana@d.mx",
        )];
        let v = cuentas_de(&reg, &perfiles);
        let dominios: Vec<_> = v.iter().map(|c| c.dominio.as_str()).collect();
        assert_eq!(
            dominios,
            [
                "5.ds.iurefficient.com",
                "2.ds.iurefficient.com",
                "7.ds.iurefficient.com"
            ]
        );
        assert!(v[0].predeterminada && !v[1].predeterminada);
        assert_eq!(v[1].perfil.as_deref(), Some("iurefficient"));
        assert_eq!(v[0].perfil, None);
    }

    #[test]
    fn la_etiqueta_nombra_a_iuredav() {
        assert!(etiqueta_equipo().starts_with("IureDav "));
    }
}
