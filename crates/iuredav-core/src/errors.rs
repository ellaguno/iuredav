//! Traductor de errores: de la jerga de rclone a lenguaje llano (ingles o espanol).
//!
//! Este modulo es lo que separa "una unidad que falla de forma incomprensible" de
//! "una unidad que explica sus límites". Cuando el usuario arrastra un documento a
//! la papelera, el gestor de archivos ensena un `Error 403` sin contexto; nosotros
//! leemos la misma linea del log y notificamos *por que* no se puede y *donde* si
//! se puede hacer.

use iurefficient_connect::lang::{self, Lang};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severidad {
    /// Limite conocido del servidor. No es una averia: es como funciona.
    Limite,
    /// Algo va mal y el usuario deberia actuar.
    Aviso,
    /// La conexion esta rota.
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MensajeAmistoso {
    pub titulo: String,
    pub detalle: String,
    pub severidad: Severidad,
    /// Ruta afectada, si se pudo extraer de la linea de log.
    pub ruta: Option<String>,
}

/// Junta en una sola linea un error de rclone que trae una pagina HTML dentro.
///
/// Cuando un servidor WebDAV (WsgiDAV, el de Iurefficient) rechaza algo, contesta
/// con una pagina HTML de varias lineas y el motivo en `<p>…</p>`. rclone la copia
/// tal cual en su log, asi que la linea de `ERROR` termina en `<!DOCTYPE …>` y el
/// motivo —«Renómbralo sin : * ?…»— llega cinco lineas despues, sin prefijo. Leido
/// linea a linea se perdia justo lo unico util.
///
/// Esto acumula desde la linea que abre el HTML hasta la que lo cierra
/// (`</html>: 400 Bad Request`) y devuelve una sola linea: el prefijo de rclone,
/// el texto del parrafo y el estado. Lo que no es HTML pasa sin tocar.
#[derive(Debug, Default)]
pub struct AgrupadorDeLog {
    pendiente: Option<String>,
    lineas: usize,
}

/// Tope de lineas de una pagina de error: si nunca llega el cierre, se suelta lo
/// acumulado en vez de tragarse el log.
const MAX_LINEAS_HTML: usize = 40;

impl AgrupadorDeLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Alimenta una linea; devuelve las lineas logicas completas que salen.
    pub fn alimentar(&mut self, linea: &str) -> Vec<String> {
        let baja = linea.to_ascii_lowercase();
        if let Some(acc) = self.pendiente.as_mut() {
            acc.push('\n');
            acc.push_str(linea);
            self.lineas += 1;
            if baja.contains("</html>") || self.lineas >= MAX_LINEAS_HTML {
                let bloque = self.pendiente.take().unwrap_or_default();
                self.lineas = 0;
                return vec![aplanar_html(&bloque)];
            }
            return Vec::new();
        }
        let abre = baja.contains("<!doctype") || baja.contains("<html");
        if abre && !baja.contains("</html>") {
            self.pendiente = Some(linea.to_string());
            self.lineas = 1;
            return Vec::new();
        }
        if abre {
            return vec![aplanar_html(linea)];
        }
        vec![linea.to_string()]
    }

    /// Lo que quede acumulado (p. ej. al cerrarse el log).
    pub fn vaciar(&mut self) -> Option<String> {
        self.lineas = 0;
        self.pendiente.take().map(|b| aplanar_html(&b))
    }
}

/// `prefijo <html>…<p>motivo</p>…</html>: estado` -> `prefijo motivo: estado`.
fn aplanar_html(bloque: &str) -> String {
    let baja = bloque.to_ascii_lowercase();
    let ini = baja
        .find("<!doctype")
        .or_else(|| baja.find("<html"))
        .unwrap_or(0);
    let prefijo = bloque[..ini].trim_end();
    let cola = baja
        .rfind("</html>")
        .map(|i| bloque[i + "</html>".len()..].trim())
        .unwrap_or("");
    let motivo = baja
        .find("<p>")
        .and_then(|a| baja[a..].find("</p>").map(|b| (a + 3, a + b)))
        .map(|(a, b)| desescapar_html(bloque[a..b].trim()))
        .unwrap_or_default();
    let motivo = motivo.replace('\n', " ");
    let mut out = String::from(prefijo);
    if !motivo.is_empty() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(MARCA_MOTIVO);
        out.push_str(&motivo);
        out.push_str(MARCA_MOTIVO);
    }
    if !cola.is_empty() {
        out.push(' ');
        out.push_str(cola);
    }
    out
}

/// Delimita el motivo del servidor dentro de una linea aplanada, para poder
/// sacarlo despues sin confundirlo con el resto del mensaje de rclone.
const MARCA_MOTIVO: &str = "\u{241E}";

fn desescapar_html(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// El motivo que dio el servidor, si la linea lo trae (ver [`AgrupadorDeLog`]).
/// Quita el `400 Bad Request: ` con el que WsgiDAV lo encabeza: el estado ya se
/// lee aparte y repetirlo solo estorba en un aviso.
fn motivo_del_servidor(linea: &str) -> Option<String> {
    let a = linea.find(MARCA_MOTIVO)? + MARCA_MOTIVO.len();
    let b = linea[a..].find(MARCA_MOTIVO)? + a;
    let mut m = linea[a..b].trim();
    if let Some((cabeza, resto)) = m.split_once(": ") {
        let c = cabeza.trim();
        if c.len() >= 3 && c[..3].chars().all(|x| x.is_ascii_digit()) {
            m = resto.trim();
        }
    }
    (!m.is_empty()).then(|| m.to_string())
}

/// Deja pasar un aviso solo si no se ha mostrado el mismo (titulo + archivo) en
/// la ventana indicada. rclone reintenta una subida fallida indefinidamente, y
/// un aviso repetido cada diez segundos se aprende a ignorar.
#[derive(Debug)]
pub struct FiltroDeRepetidos {
    ventana: std::time::Duration,
    vistos: std::collections::HashMap<(String, Option<String>), std::time::Instant>,
}

impl FiltroDeRepetidos {
    pub fn new(ventana: std::time::Duration) -> Self {
        Self {
            ventana,
            vistos: std::collections::HashMap::new(),
        }
    }

    pub fn dejar_pasar(&mut self, m: &MensajeAmistoso) -> bool {
        self.dejar_pasar_en(m, std::time::Instant::now())
    }

    fn dejar_pasar_en(&mut self, m: &MensajeAmistoso, ahora: std::time::Instant) -> bool {
        let ventana = self.ventana;
        self.vistos
            .retain(|_, t| ahora.saturating_duration_since(*t) < ventana);
        let clave = (m.titulo.clone(), m.ruta.clone());
        if self.vistos.contains_key(&clave) {
            return false;
        }
        self.vistos.insert(clave, ahora);
        true
    }
}

/// Verbo WebDAV deducido del texto que escribe rclone.
fn verbo_de(linea: &str) -> Option<&'static str> {
    let l = linea.to_ascii_lowercase();
    // El orden importa: "failed to move" contiene "move", pero tambien queremos
    // cazar el texto que rclone usa para renombrar, que es el mismo verbo.
    if l.contains("failed to remove")
        || l.contains("failed to delete")
        || l.contains("couldn't delete")
    {
        Some("DELETE")
    } else if l.contains("failed to mkdir")
        || l.contains("failed to make directory")
        || l.contains("mkcol")
    {
        Some("MKCOL")
    } else if l.contains("failed to move")
        || l.contains("failed to rename")
        || l.contains("dirmove")
    {
        Some("MOVE")
    } else if l.contains("failed to copy") {
        Some("COPY")
    } else if l.contains("failed to set modification time") || l.contains("proppatch") {
        Some("PROPPATCH")
    } else if l.contains("failed to open")
        || l.contains("failed to upload")
        || l.contains("failed to update")
    {
        Some("PUT")
    } else {
        None
    }
}

/// Primer codigo HTTP de tres cifras que aparezca en la linea.
fn status_de(linea: &str) -> Option<u16> {
    let b = linea.as_bytes();
    for i in 0..b.len().saturating_sub(2) {
        if b[i].is_ascii_digit() && b[i + 1].is_ascii_digit() && b[i + 2].is_ascii_digit() {
            // Debe ir precedido y seguido de algo que no sea digito, para no
            // confundirlo con un tamano de fichero o una marca de tiempo.
            let antes_ok = i == 0 || !b[i - 1].is_ascii_digit();
            let despues_ok = i + 3 >= b.len() || !b[i + 3].is_ascii_digit();
            if antes_ok && despues_ok {
                let n: u16 = linea[i..i + 3].parse().ok()?;
                if (100..=599).contains(&n) {
                    return Some(n);
                }
            }
        }
    }
    None
}

/// Extrae la ruta del formato de log de rclone: `NIVEL : ruta/al/fichero: mensaje`.
fn ruta_de(linea: &str) -> Option<String> {
    let (_, resto) = linea.split_once(" : ")?;
    // Un nombre puede llevar «: » dentro («Plan: 2027.md»), asi que no basta con
    // cortar en el primero: se corta donde empieza el mensaje de rclone, que
    // siempre arranca con una de estas frases. Si no aparece ninguna, el corte de
    // siempre.
    const INICIOS: [&str; 6] = [
        ": failed to",
        ": vfs cache:",
        ": couldn't",
        ": error",
        ": copied",
        ": updated",
    ];
    let bajo = resto.to_ascii_lowercase();
    let fin = INICIOS
        .iter()
        .filter_map(|i| bajo.find(i))
        .min()
        .or_else(|| resto.find(": "))?;
    let ruta = resto[..fin].trim();

    if ruta.is_empty() || ruta.len() > 260 {
        return None;
    }
    // Si lleva espacios y ningun separador, no es una ruta: es prosa del mensaje.
    // Ensenarla como si fuera un archivo confundiria mas que ayudar.
    // Un nombre de archivo con espacios en la raiz («Plan: 2027.md») si es ruta:
    // lo delata la extension.
    let tiene_extension = ruta.rsplit_once('.').is_some_and(|(_, e)| {
        (1..=5).contains(&e.len()) && e.chars().all(|c| c.is_ascii_alphanumeric())
    });
    let parece_prosa =
        ruta.contains(' ') && !ruta.contains('/') && !ruta.contains('\\') && !tiene_extension;
    if parece_prosa {
        return None;
    }
    Some(ruta.to_string())
}

/// Como llamar al sitio donde el usuario si puede hacer lo que la unidad le niega.
///
/// Contra Iurefficient se puede nombrar; contra un WebDAV cualquiera no sabemos
/// como se llama su aplicacion web, y decir un nombre inventado seria peor que
/// hablar en generico.
pub fn donde(gestionar: Option<&str>) -> String {
    donde_en(gestionar, lang::current())
}

fn donde_en(gestionar: Option<&str>, idioma: Lang) -> String {
    match gestionar {
        Some(n) => tr_en!(idioma, "in {n}", "desde {n}"),
        None => tr_en!(
            idioma,
            "in your server's web app",
            "desde la aplicación web de tu servidor"
        ),
    }
}

/// Traduce una linea de log de rclone. Devuelve `None` si no es nada que merezca
/// molestar al usuario: la inmensa mayoria de las lineas no lo son.
///
/// `gestionar` es el nombre de la aplicacion web del servidor, si se conoce. El
/// mensaje sale en el idioma actual de la interfaz.
pub fn traducir(linea: &str, gestionar: Option<&str>) -> Option<MensajeAmistoso> {
    traducir_en(linea, gestionar, lang::current())
}

/// [`traducir`] con el idioma explicito: el global lo comparten todas las pruebas.
fn traducir_en(linea: &str, gestionar: Option<&str>, idioma: Lang) -> Option<MensajeAmistoso> {
    let l = linea.to_ascii_lowercase();
    if !l.contains("error") && !l.contains("failed") && !l.contains("403") && !l.contains("401") {
        return None;
    }

    let ruta = ruta_de(linea);
    let motivo = motivo_del_servidor(linea);
    // El estado se busca fuera del motivo: un texto del servidor puede llevar
    // numeros de tres cifras («quedaría como … 200 caracteres»).
    let sin_motivo = match (linea.find(MARCA_MOTIVO), linea.rfind(MARCA_MOTIVO)) {
        (Some(a), Some(b)) if b > a => format!("{}{}", &linea[..a], &linea[b..]),
        _ => linea.to_string(),
    };
    let status = status_de(&sin_motivo);
    let verbo = verbo_de(linea);

    let sitio = donde_en(gestionar, idioma);
    let cred_nueva = match gestionar {
        Some(n) if n == "Iurefficient" => tr_en!(
            idioma,
            "Generate a new iurdav_… password in {n} and connect again.",
            "Genera una nueva contraseña iurdav_… en {n} y vuelve a conectar."
        ),
        Some(n) => tr_en!(
            idioma,
            "Generate a new password in {n} and connect again.",
            "Genera una contraseña nueva en {n} y vuelve a conectar."
        ),
        None => tr_en!(
            idioma,
            "Generate a new password on your server and connect again.",
            "Genera una contraseña nueva en tu servidor y vuelve a conectar."
        ),
    };
    let t = |en: &'static str, es: &'static str| -> String {
        match idioma {
            Lang::En => en.to_string(),
            Lang::Es => es.to_string(),
        }
    };

    let (titulo, detalle, severidad): (String, String, Severidad) = match (verbo, status) {
        (_, Some(401)) | (_, Some(403)) if l.contains("unauthor") || l.contains("credential") => (
            t(
                "Your app password no longer works",
                "Tu contraseña de aplicación ya no sirve",
            ),
            cred_nueva,
            Severidad::Aviso,
        ),
        // El servidor rechazo un archivo y DIJO POR QUE (nombre no admitido, tipo no
        // permitido, el freno de altas repetidas…). Reintentar no lo va a arreglar,
        // asi que decir «se reintentará» seria mentir: se muestra su motivo, que
        // suele decir que hacer. Los limites conocidos (borrar, mover, carpetas,
        // fecha) conservan su propio mensaje, que explica donde si se puede.
        (v, Some(s))
            if motivo.is_some()
                && (400..=499).contains(&s)
                && !matches!(s, 401 | 423)
                && !matches!(v, Some("DELETE" | "MKCOL" | "MOVE" | "PROPPATCH")) =>
        {
            (
                t(
                    "The server rejected the file",
                    "El servidor rechazó el archivo",
                ),
                motivo.clone().unwrap_or_default(),
                Severidad::Aviso,
            )
        }
        (Some("DELETE"), _) => (
            t(
                "Documents can't be deleted from the drive",
                "Los documentos no se eliminan desde la unidad",
            ),
            tr_en!(
                idioma,
                "This server doesn't allow deleting over WebDAV. Delete the document {sitio}.",
                "Este servidor no permite borrar por WebDAV. Elimina el documento {sitio}."
            ),
            Severidad::Limite,
        ),
        (Some("MKCOL"), _) => (
            t(
                "Folders can't be created from the drive",
                "Las carpetas no se crean desde la unidad",
            ),
            tr_en!(
                idioma,
                "The folder structure is managed {sitio}.",
                "La estructura de carpetas se gestiona {sitio}."
            ),
            Severidad::Limite,
        ),
        (Some("MOVE"), _) => (
            t("Can't move or rename", "No se puede mover ni renombrar"),
            t(
                "This server doesn't support moving files. Upload the document with its final name.",
                "Este servidor no soporta mover archivos. Sube el documento con el nombre definitivo.",
            ),
            Severidad::Limite,
        ),
        (Some("COPY"), _) => (
            t(
                "Can't copy within the drive",
                "No se puede copiar dentro de la unidad",
            ),
            t(
                "Copy the file to your computer and upload it again into the destination folder.",
                "Copia el archivo a tu equipo y vuelve a subirlo en la carpeta de destino.",
            ),
            Severidad::Limite,
        ),
        (Some("PROPPATCH"), _) => (
            t(
                "The file date isn't preserved",
                "La fecha del archivo no se conserva",
            ),
            t(
                "The server doesn't allow setting the modification date. The content isn't affected.",
                "El servidor no permite fijar la fecha de modificación. No afecta al contenido.",
            ),
            Severidad::Limite,
        ),
        (_, Some(423)) => (
            t("The file is in use", "El archivo esta en uso"),
            t(
                "Another person or program has it open. Try again in a few seconds.",
                "Otra persona o programa lo tiene abierto. Vuelve a intentarlo en unos segundos.",
            ),
            Severidad::Aviso,
        ),
        (_, Some(401)) => (
            t(
                "Your app password no longer works",
                "Tu contraseña de aplicación ya no sirve",
            ),
            cred_nueva,
            Severidad::Aviso,
        ),
        (_, Some(507)) => (
            t("The server is out of space", "No hay espacio en el servidor"),
            t(
                "The document couldn't be saved. Contact your instance's administrator.",
                "El documento no se pudo guardar. Contacta con el administrador de tu instancia.",
            ),
            Severidad::Error,
        ),
        (Some("PUT"), _) => (
            t(
                "The document couldn't be saved",
                "No se pudo guardar el documento",
            ),
            t(
                "The change is still in the local cache and will be retried. Don't close the app.",
                "El cambio sigue en la caché local y se reintentará. No cierres la aplicación.",
            ),
            Severidad::Aviso,
        ),
        (_, Some(s)) if (500..=599).contains(&s) => (
            t(
                "The server isn't responding properly",
                "El servidor no responde bien",
            ),
            t(
                "It may be a temporary outage. The drive will retry automatically.",
                "Puede ser una interrupcion temporal. La unidad reintentará automáticamente.",
            ),
            Severidad::Error,
        ),
        _ => return None,
    };

    Some(MensajeAmistoso {
        titulo,
        detalle,
        severidad,
        ruta,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ES: Lang = Lang::Es;

    /// Lineas con la forma exacta que escribe rclone al chocar con los limites de
    /// este servidor.
    /// Las lineas EXACTAS que escribio rclone 1.60 contra Iurefficient 4.125.1 al
    /// subir «Plan: 2027.md» (1-dic-2026): el motivo llega cinco lineas despues.
    const LOG_400: &str = "<3>ERROR : Plan: 2027.md: Failed to copy: <!DOCTYPE HTML PUBLIC '-//W3C//DTD HTML 4.01//EN' 'http://www.w3.org/TR/html4/strict.dtd'>
<html><head>
  <meta http-equiv='Content-Type' content='text/html; charset=utf-8'>
  <title>400 Bad Request</title>
</head><body>
  <h1>400 Bad Request</h1>
  <p>400 Bad Request: El nombre «Plan: 2027.md» no se puede guardar tal cual (quedaría como «Plan 2027.md»). Renómbralo sin : * ? &quot; &lt; &gt; | ni punto al inicio o al final, y súbelo otra vez.</p>
<hr/>
<a href='https://github.com/mar10/wsgidav/'>WsgiDAV/4.3.5</a> - 2026-12-01 18:11:55.762637
</body></html>: 400 Bad Request";

    fn agrupar(log: &str) -> Vec<String> {
        let mut a = AgrupadorDeLog::new();
        log.lines().flat_map(|l| a.alimentar(l)).collect()
    }

    #[test]
    fn el_html_de_varias_lineas_se_junta_en_una() {
        let salida = agrupar(LOG_400);
        assert_eq!(salida.len(), 1, "{salida:?}");
        assert!(salida[0].contains("Renómbralo sin : * ? \" < > |"));
        assert!(salida[0].ends_with(": 400 Bad Request"));
        assert!(!salida[0].contains("<html"));
    }

    #[test]
    fn el_400_con_motivo_muestra_el_motivo_del_servidor() {
        let l = &agrupar(LOG_400)[0];
        let m = traducir_en(l, Some("Iurefficient"), ES).expect("debe avisar");
        assert_eq!(m.titulo, "El servidor rechazó el archivo");
        assert!(
            m.detalle.starts_with("El nombre «Plan: 2027.md»"),
            "{}",
            m.detalle
        );
        assert!(
            !m.detalle.starts_with("400"),
            "sin el encabezado del estado"
        );
        assert!(
            !m.detalle.contains("reintentará"),
            "reintentar no lo arregla"
        );
    }

    /// En el montaje, la cache de escritura lo escribe con otro texto.
    #[test]
    fn la_ruta_con_dos_puntos_sale_entera() {
        let l = &agrupar(LOG_400)[0];
        let m = traducir_en(l, None, ES).unwrap();
        assert_eq!(m.ruta.as_deref(), Some("Plan: 2027.md"));
    }

    #[test]
    fn el_400_tambien_en_la_subida_de_la_cache() {
        let log = LOG_400.replacen(
            "Failed to copy:",
            "vfs cache: failed to upload try #3, will retry in 40s: vfs cache: failed to transfer file from cache to remote:",
            1,
        );
        let m = traducir_en(&agrupar(&log)[0], Some("Iurefficient"), ES).unwrap();
        assert_eq!(m.titulo, "El servidor rechazó el archivo");
    }

    /// Un 409 del freno de altas repetidas llega con el mismo formato.
    #[test]
    fn el_409_del_freno_se_explica() {
        let log = LOG_400
            .replace("400 Bad Request", "409 Conflict")
            .replace(
                "El nombre «Plan: 2027.md» no se puede guardar tal cual (quedaría como «Plan 2027.md»). Renómbralo sin : * ? &quot; &lt; &gt; | ni punto al inicio o al final, y súbelo otra vez.",
                "«Reporte.md» ya se creó 3 veces en los últimos minutos.",
            );
        let m = traducir_en(&agrupar(&log)[0], None, ES).unwrap();
        assert!(m.detalle.contains("ya se creó 3 veces"), "{}", m.detalle);
    }

    /// Los numeros dentro del motivo no se toman por el estado HTTP.
    #[test]
    fn un_numero_del_motivo_no_es_el_estado() {
        let log = LOG_400.replace("(quedaría como", "(más de 200 caracteres; quedaría como");
        let m = traducir_en(&agrupar(&log)[0], None, ES).unwrap();
        assert_eq!(m.titulo, "El servidor rechazó el archivo");
    }

    /// Un 405 con pagina HTML conserva su mensaje propio: dice donde si se puede.
    #[test]
    fn borrar_con_html_conserva_su_mensaje() {
        let log = LOG_400
            .replacen("Failed to copy:", "Failed to remove:", 1)
            .replace("400 Bad Request", "405 Method Not Allowed");
        let m = traducir_en(&agrupar(&log)[0], Some("Iurefficient"), ES).unwrap();
        assert_eq!(m.titulo, "Los documentos no se eliminan desde la unidad");
    }

    #[test]
    fn las_lineas_normales_pasan_sin_tocar() {
        let mut a = AgrupadorDeLog::new();
        assert_eq!(
            a.alimentar("INFO  : x.md: Copied (new)"),
            vec!["INFO  : x.md: Copied (new)"]
        );
        assert!(a.vaciar().is_none());
    }

    #[test]
    fn un_html_sin_cierre_no_se_traga_el_log() {
        let mut a = AgrupadorDeLog::new();
        assert!(a.alimentar("ERROR : x: Failed to copy: <html>").is_empty());
        let mut salida = Vec::new();
        // La que abre cuenta como la primera: con MAX_LINEAS_HTML - 1 mas se suelta.
        for i in 0..MAX_LINEAS_HTML - 1 {
            salida.extend(a.alimentar(&format!("linea {i}")));
        }
        assert_eq!(salida.len(), 1, "se suelta al llegar al tope");
        assert_eq!(
            a.alimentar("despues"),
            vec!["despues"],
            "y lo siguiente pasa normal"
        );
    }

    #[test]
    fn el_mismo_aviso_no_se_repite_en_la_ventana() {
        use std::time::{Duration, Instant};
        let mut f = FiltroDeRepetidos::new(Duration::from_secs(600));
        let m = MensajeAmistoso {
            titulo: "El servidor rechazó el archivo".into(),
            detalle: "x".into(),
            severidad: Severidad::Aviso,
            ruta: Some("Plan.md".into()),
        };
        let t0 = Instant::now();
        assert!(f.dejar_pasar_en(&m, t0));
        assert!(!f.dejar_pasar_en(&m, t0 + Duration::from_secs(40)));
        let otro = MensajeAmistoso {
            ruta: Some("Otro.md".into()),
            ..m.clone()
        };
        assert!(
            f.dejar_pasar_en(&otro, t0 + Duration::from_secs(41)),
            "otro archivo sí avisa"
        );
        assert!(
            f.dejar_pasar_en(&m, t0 + Duration::from_secs(601)),
            "pasada la ventana, vuelve"
        );
    }

    #[test]
    fn traduce_el_403_al_borrar() {
        let l = r#"2026/09/09 19:10:00 ERROR : General/contrato.docx: Failed to remove: Delete "https://x/webdav/General/contrato.docx": 403 Forbidden"#;
        let m = traducir_en(l, Some("Iurefficient"), ES).expect("debería traducirse");
        assert_eq!(m.severidad, Severidad::Limite);
        assert!(m.titulo.contains("no se eliminan"));
        assert_eq!(m.ruta.as_deref(), Some("General/contrato.docx"));
    }

    #[test]
    fn traduce_el_502_al_mover() {
        let l = "2026/09/09 19:10:00 ERROR : Casos/A/x.pdf: Failed to move: 502 Bad Gateway";
        let m = traducir_en(l, Some("Iurefficient"), ES).expect("debería traducirse");
        assert!(m.titulo.contains("mover"));
        assert_eq!(m.severidad, Severidad::Limite);
    }

    #[test]
    fn traduce_el_403_al_crear_carpeta() {
        let l = "2026/09/09 19:10:00 ERROR : General/Nueva: Failed to mkdir: 403 Forbidden";
        let m = traducir_en(l, Some("Iurefficient"), ES).expect("debería traducirse");
        assert!(m.titulo.contains("carpetas"));
    }

    #[test]
    fn el_401_pide_una_contrasena_nueva() {
        let l = "2026/09/09 19:10:00 ERROR : couldn't list files: 401 Unauthorized";
        let m = traducir_en(l, Some("Iurefficient"), ES).expect("debería traducirse");
        assert_eq!(m.severidad, Severidad::Aviso);
        assert!(m.detalle.contains("iurdav_"));
    }

    /// Linea capturada tal cual de rclone 1.60 al chocar contra el servidor falso.
    /// Es la forma real del fallo que motiva todo el diseno, asi que el traductor
    /// tiene que reconocerla sin retoques.
    #[test]
    fn traduce_el_fallo_real_de_dirmove() {
        let l = "2026/09/09 19:26:20 ERROR : webdav root 'General/demo2.txt': Server side directory move failed: DirMove MOVE call failed: puerta de enlace incorrecta: 502 Bad Gateway";
        let m = traducir_en(l, Some("Iurefficient"), ES).expect("debería traducirse");
        assert!(
            m.titulo.contains("mover"),
            "titulo inesperado: {}",
            m.titulo
        );
        assert_eq!(m.severidad, Severidad::Limite);
    }

    #[test]
    fn el_ruido_normal_no_molesta_al_usuario() {
        assert!(traducir_en(
            "2026/09/09 19:10:00 INFO  : General/x.docx: Copied (new)",
            None,
            ES
        )
        .is_none());
        assert!(traducir_en("2026/09/09 19:10:00 DEBUG : vfs caché: cleaned", None, ES).is_none());
        assert!(traducir_en("Transferred: 12.4 MiB / 12.4 MiB, 100%", None, ES).is_none());
    }

    /// Contra un WebDAV cualquiera no sabemos como se llama su aplicacion web, asi
    /// que nombrar Iurefficient seria desconcertante.
    #[test]
    fn en_un_servidor_ajeno_no_se_nombra_iurefficient() {
        let l = r#"2026/09/09 19:10:00 ERROR : doc.pdf: Failed to remove: 403 Forbidden"#;
        let generico = traducir_en(l, None, ES).unwrap();
        assert!(
            !generico.detalle.contains("Iurefficient"),
            "{}",
            generico.detalle
        );
        assert!(
            generico.detalle.contains("tu servidor"),
            "{}",
            generico.detalle
        );

        let propio = traducir_en(l, Some("Iurefficient"), ES).unwrap();
        assert!(
            propio.detalle.contains("Iurefficient"),
            "{}",
            propio.detalle
        );
    }

    #[test]
    fn no_confunde_un_tamano_con_un_codigo_http() {
        // 4096 no debe leerse como "409".
        assert_eq!(status_de("size 4096 bytes"), None);
        assert_eq!(status_de("returned 403 Forbidden"), Some(403));
    }

    /// Por defecto (y con el sistema en otro idioma) los avisos salen en ingles.
    #[test]
    fn en_ingles_se_traduce_igual() {
        let l = r#"2026/09/09 19:10:00 ERROR : doc.pdf: Failed to remove: 403 Forbidden"#;
        let m = traducir_en(l, Some("Iurefficient"), Lang::En).unwrap();
        assert_eq!(m.severidad, Severidad::Limite);
        assert!(m.titulo.contains("can't be deleted"), "{}", m.titulo);
        assert!(m.detalle.contains("in Iurefficient"), "{}", m.detalle);
        let generico = traducir_en(l, None, Lang::En).unwrap();
        assert!(
            generico.detalle.contains("your server"),
            "{}",
            generico.detalle
        );
    }
}
