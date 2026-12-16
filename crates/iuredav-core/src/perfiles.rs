//! Perfiles de conexion.
//!
//! Se guardan en el directorio de configuracion del usuario, **sin secretos**: la
//! contrasena vive en el llavero ([`crate::secretos`]) y aqui solo queda el usuario
//! con el que buscarla.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use iurefficient_connect::lang::pick;
use iurefficient_connect::tr;
use serde::{Deserialize, Serialize};

use crate::caps::ServerCapabilities;
use crate::plataforma;
use crate::presets::Preset;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Perfil {
    pub id: String,
    pub nombre: String,
    /// URL base del WebDAV, con barra final.
    pub url: String,
    pub usuario: String,
    /// Tipo de servidor: decide donde escribe la sonda y como se redactan los
    /// avisos. Los perfiles anteriores a este campo son de Iurefficient.
    #[serde(default = "preset_por_defecto")]
    pub preset: String,
    pub punto_montaje: PathBuf,
    /// Modo edicion. Por defecto `false`.
    #[serde(default)]
    pub escritura: bool,
    /// Carpetas marcadas como disponibles sin conexion.
    #[serde(default)]
    pub anclados: Vec<String>,
    /// Si el usuario la dejo montada. Se vuelve a montar al arrancar IureDav (lo
    /// normal: al encender el equipo). Solo lo apaga desmontar a mano; salir,
    /// apagar el equipo o actualizar no cuentan como «ya no la quiero».
    #[serde(default)]
    pub remontar: bool,
    /// Ultima medicion de la sonda. Es lo que determina como se monta.
    #[serde(default)]
    pub capacidades: Option<ServerCapabilities>,
}

impl Perfil {
    pub fn preset(&self) -> Preset {
        Preset::por_id(&self.preset)
    }

    /// ¿Es una conexion con la cuenta `correo` de la instancia `dominio` (`host[:puerto]`)?
    pub fn es_de(&self, dominio: &str, correo: &str) -> bool {
        iurefficient_connect::account::normalize_host(&self.url).is_ok_and(|h| h == dominio)
            && self.usuario.trim().eq_ignore_ascii_case(correo.trim())
    }
}

/// `true` si ya hay otro perfil con este `id` que apunta a otro servidor o usuario: guardar
/// la conexion nueva lo reemplazaria sin avisar (dos instancias de Iurefficient se llaman
/// igual por omision).
pub fn id_ocupado(perfiles: &[Perfil], id: &str, url: &str, usuario: &str) -> bool {
    perfiles.iter().any(|p| {
        p.id == id
            && (p.url.trim_end_matches('/') != url.trim_end_matches('/') || p.usuario != usuario)
    })
}

/// `base` si nadie lo usa; si no, `base-2`, `base-3`… (con tope).
pub fn id_libre(perfiles: &[Perfil], base: &str) -> String {
    let libre = |id: &str| !perfiles.iter().any(|p| p.id == id);
    if libre(base) {
        return base.to_string();
    }
    (2..1000)
        .map(|n| format!("{base}-{n}"))
        .find(|id| libre(id))
        .unwrap_or_else(|| format!("{base}-{}", std::process::id()))
}

fn preset_por_defecto() -> String {
    "iurefficient".to_string()
}

impl Perfil {
    pub fn nuevo(id: &str, url: &str, usuario: &str) -> Self {
        Self::con_preset(id, url, usuario, &Preset::iurefficient())
    }

    pub fn con_preset(id: &str, url: &str, usuario: &str, preset: &Preset) -> Self {
        let url = preset.normalizar_url(url);
        Self {
            preset: preset.id.clone(),
            id: id.to_string(),
            nombre: id.to_string(),
            url,
            usuario: usuario.to_string(),
            punto_montaje: punto_por_defecto(id),
            escritura: false,
            anclados: Vec::new(),
            remontar: false,
            capacidades: None,
        }
    }
}

/// `~/Iurefficient` en Linux y macOS. En Windows, una letra de unidad: montar en una
/// carpeta funciona, pero los usuarios esperan ver una unidad en el Explorador.
pub fn punto_por_defecto(id: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from("I:")
    } else {
        directories::UserDirs::new()
            .map(|d| d.home_dir().join(nombre_bonito(id)))
            .unwrap_or_else(|| PathBuf::from("/tmp").join(id))
    }
}

fn nombre_bonito(id: &str) -> String {
    let mut c = id.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => "IureDav".into(),
    }
}

pub fn directorio_config() -> Result<PathBuf> {
    let d =
        directories::ProjectDirs::from("com", "Iurefficient", "IureDav").with_context(|| {
            pick(
                "couldn't determine the configuration folder",
                "no se pudo determinar el directorio de configuración",
            )
        })?;
    let d = d.config_dir().to_path_buf();
    fs::create_dir_all(&d)
        .with_context(|| tr!("couldn't create {}", "no se pudo crear {}", d.display()))?;
    Ok(d)
}

fn fichero() -> Result<PathBuf> {
    Ok(directorio_config()?.join("perfiles.json"))
}

pub fn cargar() -> Result<Vec<Perfil>> {
    let f = fichero()?;
    if !f.exists() {
        return Ok(Vec::new());
    }
    let texto = fs::read_to_string(&f)
        .with_context(|| tr!("couldn't read {}", "no se pudo leer {}", f.display()))?;
    serde_json::from_str(&texto)
        .with_context(|| tr!("{} is corrupt", "{} esta corrupto", f.display()))
}

pub fn guardar(perfiles: &[Perfil]) -> Result<()> {
    let f = fichero()?;
    // Escritura atomica: si la aplicacion muere a media escritura, el fichero viejo
    // sigue intacto en vez de quedarse truncado.
    let tmp = f.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(perfiles)?)
        .with_context(|| tr!("couldn't write {}", "no se pudo escribir {}", tmp.display()))?;
    fs::rename(&tmp, &f).with_context(|| {
        tr!(
            "couldn't replace {}",
            "no se pudo reemplazar {}",
            f.display()
        )
    })?;
    Ok(())
}

pub fn buscar(id: &str) -> Result<Option<Perfil>> {
    Ok(cargar()?.into_iter().find(|p| p.id == id))
}

/// Anade o reemplaza un perfil conservando el resto.
pub fn upsert(perfil: Perfil) -> Result<()> {
    let mut todos = cargar()?;
    match todos.iter_mut().find(|p| p.id == perfil.id) {
        Some(existente) => *existente = perfil,
        None => todos.push(perfil),
    }
    guardar(&todos)
}

/// Elimina un perfil. Devuelve `false` si no existia.
pub fn borrar(id: &str) -> Result<bool> {
    let mut todos = cargar()?;
    let antes = todos.len();
    todos.retain(|p| p.id != id);
    if todos.len() == antes {
        return Ok(false);
    }
    guardar(&todos)?;
    Ok(true)
}

/// Crea el punto de montaje si hace falta y comprueba que se puede usar.
///
/// Montar sobre una carpeta con contenido lo oculta mientras dure el montaje, que
/// es una forma bastante desagradable de "perder" archivos. Mejor negarse.
pub fn preparar_punto(p: &Path) -> Result<()> {
    if cfg!(windows) {
        return Ok(()); // Una letra de unidad no se crea.
    }

    // Antes que nada, porque envenena todo lo que viene despues: si ahi quedo un
    // montaje huerfano, `exists()` responde `false` —el `stat` falla con ENOTCONN—
    // y sin esto acabariamos diciendo «no se pudo crear» sobre una carpeta que
    // existe. El diagnostico equivocado, justo cuando mas desorienta.
    if plataforma::montaje_muerto(p) {
        plataforma::soltar_montaje_muerto(p).map_err(|e| {
            anyhow::anyhow!(tr!(
                "There's a previous mount left open at {} and it couldn't be released ({e}). \
                 Close any programs or terminals that have that folder open and \
                 try again.",
                "En {} hay un montaje anterior sin cerrar y no se ha podido soltar ({e}). \
                 Cierra los programas o terminales que tengan abierta esa carpeta y \
                 vuelve a intentarlo.",
                p.display()
            ))
        })?;
        tracing::info!(punto = %p.display(), "soltado un montaje que quedó huérfano");
    }

    if !p.exists() {
        fs::create_dir_all(p)
            .with_context(|| tr!("couldn't create {}", "no se pudo crear {}", p.display()))?;
        return Ok(());
    }
    if !p.is_dir() {
        anyhow::bail!(tr!(
            "{} exists and isn't a folder",
            "{} existe y no es una carpeta",
            p.display()
        ));
    }
    // Una unidad viva de otro programa (o de otra IureDav abierta que no es la
    // nuestra): decir «no esta vacia» apuntaria al sitio equivocado.
    if let Some((origen, tipo)) = plataforma::montaje_en(p) {
        anyhow::bail!(tr!(
            "There's already a drive mounted at {} ({origen}, {tipo}). If it belongs to another \
             IureDav that is still open, quit it from its tray icon (\"Quit\") and try \
             again; otherwise, unmount it or choose another folder",
            "En {} ya hay una unidad montada ({origen}, {tipo}). Si es de otra IureDav que \
             sigue abierta, ciérrala desde su icono de la bandeja («Salir») y vuelve a \
             intentarlo; si no, desmóntala o elige otra carpeta",
            p.display()
        ));
    }
    let vacia = fs::read_dir(p)
        .with_context(|| tr!("couldn't read {}", "no se pudo leer {}", p.display()))?
        .next()
        .is_none();
    if !vacia {
        anyhow::bail!(tr!(
            "{} isn't empty. Mounting there would hide what it already contains; choose another folder",
            "{} no esta vacia. Montar ahi ocultaria lo que ya contiene; elige otra carpeta",
            p.display()
        ));
    }
    Ok(())
}

/// Suelta los montajes que quedaron huerfanos de una sesion anterior.
///
/// Se llama al arrancar. Si la aplicacion murio sin desmontar —y morir sin pasar
/// por «Salir» no es un caso raro: un cierre de sesion basta— el usuario se
/// encuentra con que su carpeta no se abre y no puede volver a montar. Esperar a
/// que lo descubra fallando es hacerselo descubrir a el.
///
/// Devuelve los nombres de las conexiones que se limpiaron. No falla nunca: esto
/// es higiene de arranque, y no poder hacerla no es motivo para no arrancar.
pub fn limpiar_huerfanos() -> Vec<String> {
    let mut limpiados = Vec::new();
    for perfil in cargar().unwrap_or_default() {
        if plataforma::montaje_muerto(&perfil.punto_montaje) {
            match plataforma::soltar_montaje_muerto(&perfil.punto_montaje) {
                Ok(()) => limpiados.push(perfil.nombre),
                Err(e) => tracing::warn!(
                    punto = %perfil.punto_montaje.display(),
                    %e,
                    "quedo un montaje huerfano y no se pudo soltar"
                ),
            }
        }
    }
    limpiados
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_url_siempre_acaba_en_barra() {
        // Sin la barra, `join` se come el ultimo segmento y las peticiones acaban
        // fuera de /webdav/.
        let p = Perfil::nuevo("x", "https://a.test/webdav", "u@e.c");
        assert_eq!(p.url, "https://a.test/webdav/");
        let p = Perfil::nuevo("x", "https://a.test/webdav/", "u@e.c");
        assert_eq!(p.url, "https://a.test/webdav/");
    }

    #[test]
    fn dos_instancias_no_comparten_id() {
        let a = Perfil::nuevo(
            "iurefficient",
            "https://2.ds.iurefficient.com/webdav/",
            "ana@d.mx",
        );
        let todos = vec![a];
        // La misma conexion vuelve a guardarse: no choca.
        assert!(!id_ocupado(
            &todos,
            "iurefficient",
            "https://2.ds.iurefficient.com/webdav",
            "ana@d.mx"
        ));
        // Otra instancia con el mismo nombre: choca.
        assert!(id_ocupado(
            &todos,
            "iurefficient",
            "https://5.ds.iurefficient.com/webdav/",
            "ana@d.mx"
        ));
        assert!(id_ocupado(
            &todos,
            "iurefficient",
            "https://2.ds.iurefficient.com/webdav/",
            "otro@d.mx"
        ));
        assert!(!id_ocupado(
            &todos,
            "otra",
            "https://5.ds.iurefficient.com/webdav/",
            "ana@d.mx"
        ));
        assert_eq!(id_libre(&todos, "iurefficient"), "iurefficient-2");
        assert_eq!(id_libre(&todos, "nueva"), "nueva");
    }

    #[test]
    fn un_perfil_sabe_de_que_cuenta_es() {
        let p = Perfil::nuevo("x", "https://5.DS.iurefficient.com/webdav/", " Ana@d.mx ");
        assert!(p.es_de("5.ds.iurefficient.com", "ana@d.mx"));
        assert!(!p.es_de("2.ds.iurefficient.com", "ana@d.mx"));
        assert!(!p.es_de("5.ds.iurefficient.com", "otro@d.mx"));
    }

    #[test]
    fn un_perfil_nuevo_no_escribe() {
        assert!(!Perfil::nuevo("x", "https://a.test/", "u@e.c").escritura);
    }

    #[test]
    fn se_niega_a_montar_sobre_una_carpeta_con_contenido() {
        let d = std::env::temp_dir().join(format!("iuredav-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);

        preparar_punto(&d).expect("debería crearla");
        assert!(d.is_dir());
        preparar_punto(&d).expect("vacia: vale");

        fs::write(d.join("algo.txt"), b"x").unwrap();
        let e = preparar_punto(&d).expect_err("con contenido: no");
        let e = e.to_string();
        assert!(
            e.contains("no esta vacia") || e.contains("isn't empty"),
            "{e}"
        );

        let _ = fs::remove_dir_all(&d);
    }

    /// Un perfil guardado antes de que existiera el campo `preset` tiene que
    /// seguir cargando, y ser de Iurefficient.
    #[test]
    fn los_perfiles_antiguos_siguen_abriendo() {
        let json = r#"{"id":"x","nombre":"x","url":"https://a.test/webdav/","usuario":"u@e.c",
                       "punto_montaje":"/home/u/X"}"#;
        let p: Perfil = serde_json::from_str(json).expect("debería cargar sin el campo preset");
        assert_eq!(p.preset, "iurefficient");
    }

    #[test]
    fn el_perfil_no_guarda_la_contrasena() {
        let p = Perfil::nuevo("x", "https://a.test/", "u@e.c");
        let json = serde_json::to_string(&p).unwrap();
        for prohibido in ["pass", "password", "contraseña", "secret"] {
            assert!(
                !json.to_lowercase().contains(prohibido),
                "el perfil filtra '{prohibido}': {json}"
            );
        }
    }
}
