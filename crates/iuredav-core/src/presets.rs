//! Perfiles de servidor: lo poco que es especifico de cada tipo de instalacion.
//!
//! El nucleo habla WebDAV puro y deduce todo de lo que la sonda mide, asi que casi
//! nada depende del fabricante. Lo que si depende cabe aqui: donde escribir el
//! fichero de diagnostico, en que carpeta buscar una muestra para probar la lectura
//! por trozos, y como llamar al sitio donde el usuario debe ir cuando la unidad no
//! le deja hacer algo.
//!
//! Tener esto separado permite que la misma aplicacion sirva para un WebDAV
//! cualquiera sin que el codigo se llene de casos particulares.

use iurefficient_connect::lang::pick;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Preset {
    pub id: String,
    pub nombre: String,
    pub descripcion: String,
    /// Sufijo que se anade si el usuario escribe solo el dominio.
    pub sufijo_url: Option<String>,
    /// Donde escribe la sonda de escritura. Fija a proposito: si el servidor no
    /// permite borrar, reutilizarla evita acumular ficheros huerfanos.
    pub ruta_selftest: String,
    /// Carpeta donde buscar un fichero con el que probar GET y Range. Se elige una
    /// comun a proposito, para no tocar documentos de clientes.
    pub carpeta_muestra: Option<String>,
    pub nombre_volumen: String,
    /// Como se llama el sitio al que mandar al usuario cuando la unidad no permite
    /// algo. `None` si no lo sabemos: entonces se habla en generico.
    pub donde_gestionar: Option<String>,
    /// Pista sobre la contrasena, para el formulario.
    pub pista_password: String,
    /// Pagina donde el usuario genera la contrasena de aplicacion, relativa al
    /// dominio de su instancia. `None` si no sabemos donde esta: mandar a alguien
    /// a una URL inventada es peor que no ofrecer el atajo.
    pub ruta_credenciales: Option<String>,
}

impl Preset {
    /// Instalaciones de Iurefficient.
    pub fn iurefficient() -> Self {
        Self {
            id: "iurefficient".into(),
            nombre: "Iurefficient".into(),
            descripcion: pick(
                "Your cases and documents from an Iurefficient instance.",
                "Tus casos y documentos de una instancia de Iurefficient.",
            )
            .into(),
            sufijo_url: Some("webdav/".into()),
            // SIN punto inicial: Iurefficient (>= 4.125.1) rechaza con 400 un nombre
            // que no puede guardar tal cual, y uno que empieza con punto lo es. Con
            // el punto, la fase de escritura concluia «no acepta PUT» y montaba en
            // solo lectura; y antes de 4.125.1 el servidor lo guardaba como
            // `iuredav-selftest.txt`, asi que cada diagnostico creaba un documento
            // nuevo en vez de una version. Este nombre coincide con el que ya quedo
            // en esos servidores: la siguiente sonda escribe una version de el.
            ruta_selftest: "General/iuredav-selftest.txt".into(),
            carpeta_muestra: Some("General/".into()),
            nombre_volumen: "Iurefficient".into(),
            donde_gestionar: Some("Iurefficient".into()),
            pista_password: pick(
                "An app password: it starts with iurdav_ and it isn't the password you use \
                 to sign in to Iurefficient. You generate it —and revoke it— from your \
                 profile, under «Otros» → «Contraseñas de acceso WebDAV» → «Generar».",
                "Una contraseña de aplicación: empieza por iurdav_ y no es la \
                 contraseña con la que entras a Iurefficient. La generas —y la \
                 revocas— desde tu perfil, en «Otros» → «Contraseñas de acceso \
                 WebDAV» → «Generar».",
            )
            .into(),
            ruta_credenciales: Some("dashboard/profile".into()),
        }
    }

    /// Cualquier otro servidor WebDAV sobre HTTPS con autenticacion basica:
    /// Nextcloud, ownCloud, Synology, Seafile, un mod_dav de Apache o nginx.
    pub fn generico() -> Self {
        Self {
            id: "generico".into(),
            nombre: pick("Other WebDAV server", "Otro servidor WebDAV").into(),
            descripcion: pick(
                "Nextcloud, ownCloud, Synology, Seafile or any WebDAV over HTTPS.",
                "Nextcloud, ownCloud, Synology, Seafile o cualquier WebDAV sobre HTTPS.",
            )
            .into(),
            sufijo_url: None,
            ruta_selftest: ".iuredav-selftest.txt".into(),
            // Sin carpeta conocida: se busca en la raiz.
            carpeta_muestra: None,
            nombre_volumen: "WebDAV".into(),
            donde_gestionar: None,
            pista_password: pick(
                "Your password, or better an app password if your server offers them. \
                 It's stored in your system keychain.",
                "Tu contraseña, o mejor una contraseña de aplicación si tu servidor \
                 las ofrece. Se guarda en el llavero de tu sistema.",
            )
            .into(),
            // Cada servidor tiene la suya en otro sitio, y no la sabemos.
            ruta_credenciales: None,
        }
    }

    pub fn todos() -> Vec<Preset> {
        vec![Self::iurefficient(), Self::generico()]
    }

    pub fn por_id(id: &str) -> Preset {
        Self::todos()
            .into_iter()
            .find(|p| p.id == id)
            // Un id desconocido cae en el generico, que no asume nada.
            .unwrap_or_else(Self::generico)
    }

    /// Carpeta donde buscar la muestra de lectura; la raiz si no hay una conocida.
    pub fn carpeta_muestra(&self) -> &str {
        self.carpeta_muestra.as_deref().unwrap_or("")
    }

    /// Completa la URL si el usuario escribio solo el dominio.
    pub fn normalizar_url(&self, entrada: &str) -> String {
        let mut u = entrada.trim().to_string();
        if u.is_empty() {
            return u;
        }
        if !u.contains("://") {
            u = format!("https://{u}");
        }
        if !u.ends_with('/') {
            u.push('/');
        }
        // Solo se anade el sufijo si el usuario no lo escribio ya.
        if let Some(sufijo) = &self.sufijo_url {
            let base = sufijo.trim_end_matches('/');
            if !u.trim_end_matches('/').ends_with(base) {
                u.push_str(sufijo);
            }
        }
        u
    }
}

impl Default for Preset {
    fn default() -> Self {
        Self::iurefficient()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// El archivo de prueba de Iurefficient no puede empezar con punto: el
    /// servidor rechaza los nombres que no guarda tal cual.
    #[test]
    fn el_selftest_de_iurefficient_no_es_oculto() {
        let r = Preset::iurefficient().ruta_selftest;
        let hoja = r.rsplit('/').next().unwrap();
        assert!(!hoja.starts_with('.'), "{r}");
        assert!(!hoja.contains(['\\', ':', '*', '?', '"', '<', '>', '|']));
    }

    #[test]
    fn completa_la_url_de_iurefficient() {
        let p = Preset::iurefficient();
        assert_eq!(
            p.normalizar_url("2.ds.ejemplo.com"),
            "https://2.ds.ejemplo.com/webdav/"
        );
        assert_eq!(
            p.normalizar_url("https://x.ejemplo.com"),
            "https://x.ejemplo.com/webdav/"
        );
    }

    /// Si el usuario ya escribio /webdav/, no se puede duplicar.
    #[test]
    fn no_duplica_el_sufijo() {
        let p = Preset::iurefficient();
        assert_eq!(
            p.normalizar_url("https://x.ejemplo.com/webdav"),
            "https://x.ejemplo.com/webdav/"
        );
        assert_eq!(
            p.normalizar_url("https://x.ejemplo.com/webdav/"),
            "https://x.ejemplo.com/webdav/"
        );
    }

    /// En un servidor ajeno no se puede suponer la ruta: se usa la que den.
    #[test]
    fn el_generico_no_inventa_rutas() {
        let p = Preset::generico();
        assert_eq!(
            p.normalizar_url("https://nube.ejemplo.com/remote.php/dav/files/ana"),
            "https://nube.ejemplo.com/remote.php/dav/files/ana/"
        );
        assert!(
            p.donde_gestionar.is_none(),
            "no sabemos como se llama su aplicación web"
        );
    }

    /// El atajo para generar la contrasena solo puede existir donde sepamos a
    /// donde lleva. En un servidor ajeno, un enlace inventado manda al usuario a
    /// un 404 con cara de ser culpa suya.
    #[test]
    fn solo_hay_atajo_a_las_credenciales_si_sabemos_donde_estan() {
        assert_eq!(
            Preset::iurefficient().ruta_credenciales.as_deref(),
            Some("dashboard/profile")
        );
        assert!(Preset::generico().ruta_credenciales.is_none());
    }

    #[test]
    fn un_id_desconocido_no_asume_nada() {
        assert_eq!(Preset::por_id("lo-que-sea"), Preset::generico());
        assert_eq!(Preset::por_id("iurefficient").id, "iurefficient");
    }
}
