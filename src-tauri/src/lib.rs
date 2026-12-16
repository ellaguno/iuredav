//! Aplicacion de escritorio de IureDav.
//!
//! Esta capa es deliberadamente delgada: toda la logica —sondear, derivar
//! opciones, montar— vive en `iuredav-core` y ya se puede ejercitar desde la
//! linea de ordenes. Aqui solo se expone al frontend y se mantiene vivo el
//! sidecar de rclone mientras la ventana esta abierta.

mod bandeja;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use iuredav_core::actualizaciones::{self, Actualizacion};
use iuredav_core::ajustes;
use iuredav_core::anclajes::{self, Resumen};
use iuredav_core::caps::{opciones_de_montaje, MountOptions, ServerCapabilities};
use iuredav_core::errors::MensajeAmistoso;
use iuredav_core::perfiles::{self, Perfil};
use iuredav_core::plataforma::{self, Requisito};
use iuredav_core::presets::Preset;
use iuredav_core::probe::Probe;
use iuredav_core::rclone::{ruta_binario, Rclone};
use iuredav_core::secretos;
use iurefficient_connect::lang::{self, pick};
use iurefficient_connect::tr;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::Mutex;

/// Argumento con el que la entrada de autoarranque lanza IureDav. Es lo unico que
/// distingue «me arranco la sesion» de «me abrio el usuario»: en el primer caso se
/// puede empezar en la bandeja; en el segundo, quien hizo doble clic quiere ver la
/// ventana.
const FLAG_AUTOARRANQUE: &str = "--autoarranque";

/// Un unico sidecar para todos los montajes, arrancado la primera vez que hace
/// falta y apagado al cerrar la ventana.
#[derive(Default)]
pub struct Estado {
    rclone: Mutex<Option<Rclone>>,
    /// id de perfil -> punto de montaje.
    pub montados: Mutex<HashMap<String, String>>,
    /// Si hay icono de bandeja. Decide que hace cerrar la ventana: si no lo hay,
    /// esconderla dejaria al usuario sin ninguna forma de salir del programa.
    pub hay_bandeja: AtomicBool,
    /// Version mas nueva que la que corre, si se ha encontrado una. Se guarda
    /// para que una ventana que se abra mas tarde —lo normal si se arranco en la
    /// bandeja— pueda preguntarlo, en vez de depender de haber visto el evento.
    pub actualizacion: Mutex<Option<Actualizacion>>,
}

/// Los errores cruzan a JavaScript como texto: el frontend los ensena tal cual,
/// asi que tienen que estar redactados para una persona, no para un log.
type Resp<T> = Result<T, String>;

fn texto(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Serialize)]
pub struct VistaConexion {
    #[serde(flatten)]
    perfil: Perfil,
    montado: bool,
    /// Lo que esta unidad no puede hacer, lo anuncie el servidor o no. Vacio si
    /// nunca se sondeo. No sale de las discrepancias: un servidor honesto sobre
    /// sus limites sigue teniendolos.
    limites: Vec<String>,
}

#[tauri::command]
async fn listar_conexiones(estado: State<'_, Estado>) -> Resp<Vec<VistaConexion>> {
    let montados = estado.montados.lock().await;
    Ok(perfiles::cargar()
        .map_err(texto)?
        .into_iter()
        .map(|p| VistaConexion {
            montado: montados.contains_key(&p.id),
            limites: p
                .capacidades
                .as_ref()
                .map(|c| c.limitaciones().into_iter().map(|l| l.verbo).collect())
                .unwrap_or_default(),
            perfil: p,
        })
        .collect())
}

/// Sonda. `escritura` deja un fichero que en Iurefficient no se puede borrar, asi
/// que el frontend solo la ofrece tras avisar de eso explicitamente.
#[tauri::command]
async fn probar(
    url: String,
    usuario: String,
    password: String,
    escritura: bool,
    preset: String,
) -> Resp<ServerCapabilities> {
    let p = Preset::por_id(&preset);
    Probe::con_preset(&p.normalizar_url(&url), &usuario, &password, p)
        .map_err(texto)?
        .ejecutar(escritura)
        .await
        .map_err(texto)
}

/// Vuelve a medir una conexion ya guardada y actualiza su informe.
///
/// Hace falta por dos motivos, y ninguno es cosmetico. Uno: la medicion se guarda
/// en el perfil y no caduca, asi que sin esto un servidor que manana arregle
/// DELETE seguiria mutilado para siempre. Y dos: el formulario sondea **solo la
/// lectura** a proposito, para no dejar rastro en un servidor que el usuario
/// quiza ni llegue a guardar; pero eso deja `put_crear` en «sin probar», y con
/// eso [`opciones_de_montaje`] fuerza el montaje a solo lectura. Sin esta orden,
/// activar el modo edicion desde la ventana no podria surtir efecto nunca.
///
/// La contrasena sale del llavero: aqui ya no la tiene el frontend.
#[tauri::command]
async fn resondear(id: String, escritura: bool) -> Resp<ServerCapabilities> {
    let mut perfil = perfiles::buscar(&id).map_err(texto)?.ok_or_else(|| {
        tr!(
            "the connection '{id}' doesn't exist",
            "no existe la conexión '{id}'"
        )
    })?;

    let password = secretos::leer(&id, &perfil.usuario)
        .map_err(texto)?
        .ok_or(pick(
            "there's no saved password for this connection",
            "no hay contraseña guardada para esta conexión",
        ))?;

    let caps = Probe::con_preset(&perfil.url, &perfil.usuario, &password, perfil.preset())
        .map_err(texto)?
        .ejecutar(escritura)
        .await
        .map_err(texto)?;

    perfil.capacidades = Some(caps.clone());
    perfiles::upsert(perfil).map_err(texto)?;
    Ok(caps)
}

/// Tipos de servidor entre los que puede elegir el usuario.
#[tauri::command]
fn listar_presets() -> Vec<Preset> {
    Preset::todos()
}

/// Los datos de una conexion, tal y como los manda el formulario.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatosConexion {
    id: String,
    nombre: String,
    url: String,
    usuario: String,
    password: String,
    punto_montaje: String,
    capacidades: Option<ServerCapabilities>,
    preset: String,
}

#[tauri::command]
async fn guardar_conexion(datos: DatosConexion) -> Resp<()> {
    let tipo = Preset::por_id(&datos.preset);
    let url = tipo.normalizar_url(&datos.url);

    // Una conexion nueva con el nombre de otra (dos instancias de Iurefficient se llaman
    // igual por omision) la reemplazaria sin avisar.
    let todos = perfiles::cargar().map_err(texto)?;
    if perfiles::id_ocupado(&todos, &datos.id, &url, &datos.usuario) {
        return Err(tr!(
            "There's already a connection called «{}» to another server or user. Choose another name.",
            "Ya hay una conexion llamada «{}» con otro servidor o usuario. Elige otro nombre.",
            datos.nombre
        ));
    }
    let mut p = todos
        .into_iter()
        .find(|p| p.id == datos.id)
        .unwrap_or_else(|| Perfil::con_preset(&datos.id, &url, &datos.usuario, &tipo));
    p.nombre = datos.nombre;
    p.preset = tipo.id.clone();
    p.url = url;
    p.usuario = datos.usuario.clone();
    p.punto_montaje = datos.punto_montaje.into();
    if datos.capacidades.is_some() {
        p.capacidades = datos.capacidades;
    }
    perfiles::upsert(p).map_err(texto)?;

    // La contrasena nunca entra en el perfil: va al llavero del sistema.
    secretos::guardar(&datos.id, &datos.usuario, &datos.password).map_err(texto)
}

/// Inicio de sesion con la cuenta de Iurefficient: devuelve una contrasena de
/// aplicacion lista para `probar` y `guardar_conexion`, sin que el usuario la vea.
#[tauri::command]
async fn iniciar_sesion(
    dominio: String,
    usuario: String,
    password: String,
    totp_token: Option<String>,
    totp_code: Option<String>,
) -> Resp<iuredav_core::cuenta::ResultadoLogin> {
    let totp = match (totp_token.as_deref(), totp_code.as_deref()) {
        (Some(t), Some(c)) if !t.is_empty() && !c.trim().is_empty() => Some((t, c)),
        _ => None,
    };
    iuredav_core::cuenta::iniciar_sesion(&dominio, &usuario, &password, totp)
        .await
        .map_err(texto)
}

/// Dominio y correo con los que otra app de Iurefficient ya inicio sesion en
/// este equipo, para rellenar el formulario de una conexion nueva.
#[tauri::command]
fn cuenta_activa() -> Option<CuentaActiva> {
    iuredav_core::cuenta::cuenta_activa().map(|(dominio, correo)| CuentaActiva { dominio, correo })
}

/// Acceso WebDAV sin pedir contrasena si alguna app de la suite (IureDesk,
/// IureTranscribe…) ya inicio sesion con esa cuenta en este equipo (sin dominio ni
/// correo: la predeterminada); `None` si hay que pedirla.
#[tauri::command]
async fn sesion_compartida(
    dominio: Option<String>,
    correo: Option<String>,
) -> Resp<Option<iuredav_core::cuenta::SesionCompartida>> {
    let cuenta = dominio.as_deref().zip(correo.as_deref());
    iuredav_core::cuenta::sesion_compartida(cuenta)
        .await
        .map_err(texto)
}

/// Las cuentas de Iurefficient registradas en este equipo (la predeterminada primero),
/// con la conexion de IureDav que ya usa cada una.
#[tauri::command]
fn cuentas_iurefficient() -> Vec<iuredav_core::cuenta::CuentaRegistrada> {
    iuredav_core::cuenta::cuentas_registradas()
}

#[derive(Serialize)]
struct CuentaActiva {
    dominio: String,
    correo: String,
}

#[tauri::command]
async fn olvidar_conexion(id: String) -> Resp<()> {
    if let Some(p) = perfiles::buscar(&id).map_err(texto)? {
        secretos::borrar(&id, &p.usuario).map_err(texto)?;
    }
    perfiles::borrar(&id).map_err(texto)?;
    Ok(())
}

/// Arranca el sidecar si aun no lo esta, y conecta su flujo de avisos a la ventana.
async fn asegurar_sidecar(app: &AppHandle, estado: &State<'_, Estado>) -> Result<(), String> {
    let mut guard = estado.rclone.lock().await;
    if guard.is_some() {
        return Ok(());
    }
    let (rc, mut avisos) = Rclone::arrancar(&ruta_binario()).await.map_err(texto)?;

    let app = app.clone();
    tokio::spawn(async move {
        while let Some(m) = avisos.recv().await {
            // El frontend los ensena como notificaciones. Son la traduccion de los
            // limites del servidor a algo que una persona entiende.
            let _ = app.emit("iuredav://aviso", &m);
        }
    });

    *guard = Some(rc);
    Ok(())
}

/// Monta o desmonta segun el estado actual. Lo usa el menu de la bandeja.
pub async fn alternar_montaje(app: &AppHandle, id: &str) -> Result<(), String> {
    let estado = app.state::<Estado>();
    let montado = estado.montados.lock().await.contains_key(id);
    if montado {
        desmontar_perfil(&estado, id).await?;
        recordar_montado(id, false);
        Ok(())
    } else {
        let escritura = perfiles::buscar(id)
            .map_err(texto)?
            .is_some_and(|p| p.escritura);
        montar_perfil(app, &estado, id.to_string(), escritura)
            .await
            .map(|_| ())
    }
}

/// Desmonta todo y apaga el sidecar. Se llama al salir.
pub async fn apagar_todo(app: &AppHandle) {
    let estado = app.state::<Estado>();
    let rclone = estado.rclone.lock().await.take();
    if let Some(rc) = rclone {
        let _ = rc.apagar().await;
    }
    estado.montados.lock().await.clear();
}

#[tauri::command]
async fn montar(
    app: AppHandle,
    estado: State<'_, Estado>,
    id: String,
    escritura: bool,
) -> Resp<String> {
    let punto = montar_perfil(&app, &estado, id, escritura).await?;
    bandeja::refrescar(&app).await;
    Ok(punto)
}

/// Anota en el perfil si hay que volver a montarlo al arrancar. Un fallo al
/// guardarlo no deshace el montaje: solo se pierde el remontaje.
fn recordar_montado(id: &str, montado: bool) {
    match perfiles::buscar(id) {
        Ok(Some(mut p)) if p.remontar != montado => {
            p.remontar = montado;
            if let Err(e) = perfiles::upsert(p) {
                tracing::warn!(%e, id, "no se pudo anotar el estado del montaje");
            }
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(%e, id, "no se pudo anotar el estado del montaje"),
    }
}

/// Vuelve a montar lo que el usuario dejo montado en la sesion anterior.
///
/// Al encender el equipo IureDav arranca con la sesion, a menudo antes de que
/// haya red (o de que el llavero este abierto), asi que cada conexion se
/// reintenta con esperas crecientes durante unos minutos antes de rendirse.
fn remontar_al_arrancar(app: AppHandle) {
    const ESPERAS: [u64; 8] = [0, 5, 10, 15, 30, 30, 60, 60];
    let pendientes: Vec<Perfil> = perfiles::cargar()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.remontar)
        .collect();
    for perfil in pendientes {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let estado = app.state::<Estado>();
            let mut ultimo_error = String::new();
            for espera in ESPERAS {
                tokio::time::sleep(std::time::Duration::from_secs(espera)).await;
                // Ya montada: adoptada al arrancar o montada a mano mientras tanto.
                if estado.montados.lock().await.contains_key(&perfil.id) {
                    return;
                }
                // Si la desmontaron o la olvidaron entre intentos, no se insiste.
                let escritura = match perfiles::buscar(&perfil.id) {
                    Ok(Some(p)) if p.remontar => p.escritura,
                    _ => return,
                };
                match montar_perfil(&app, &estado, perfil.id.clone(), escritura).await {
                    Ok(punto) => {
                        tracing::info!(conexion = %perfil.nombre, %punto, "vuelta a montar al arrancar");
                        bandeja::refrescar(&app).await;
                        let _ = app.emit("iuredav://montajes", ());
                        return;
                    }
                    Err(e) => {
                        tracing::warn!(conexion = %perfil.nombre, %e, "no se pudo volver a montar; se reintentará");
                        ultimo_error = e;
                    }
                }
            }
            let _ = app.emit(
                "iuredav://aviso",
                MensajeAmistoso {
                    titulo: tr!(
                        "Couldn't mount \"{}\" again",
                        "No se pudo volver a montar «{}»",
                        perfil.nombre
                    ),
                    detalle: ultimo_error,
                    severidad: iuredav_core::errors::Severidad::Aviso,
                    ruta: None,
                },
            );
        });
    }
}

async fn montar_perfil(
    app: &AppHandle,
    estado: &State<'_, Estado>,
    id: String,
    escritura: bool,
) -> Resp<String> {
    let mut perfil = perfiles::buscar(&id).map_err(texto)?.ok_or_else(|| {
        tr!(
            "the connection '{id}' doesn't exist",
            "no existe la conexión '{id}'"
        )
    })?;

    // Ya montada por otra sesion de IureDav (la version anterior sigue abierta
    // tras actualizar, o el montaje sobrevivio al proceso): se adopta tal cual en
    // vez de fallar con «la carpeta no esta vacia».
    if plataforma::montaje_propio(&id, &perfil.punto_montaje) {
        let punto = perfil.punto_montaje.to_string_lossy().to_string();
        tracing::info!(conexion = %perfil.nombre, %punto, "la unidad ya estaba montada; se adopta");
        estado
            .montados
            .lock()
            .await
            .insert(id.clone(), punto.clone());
        recordar_montado(&id, true);
        return Ok(punto);
    }

    let password = secretos::leer(&id, &perfil.usuario)
        .map_err(texto)?
        .ok_or(pick(
            "there's no saved password for this connection",
            "no hay contraseña guardada para esta conexión",
        ))?;

    // Sin medicion no hay montaje: solo la fase de lectura, que no deja rastro.
    let caps = match perfil.capacidades.clone() {
        Some(c) => c,
        None => {
            let c = Probe::con_preset(&perfil.url, &perfil.usuario, &password, perfil.preset())
                .map_err(texto)?
                .ejecutar(false)
                .await
                .map_err(texto)?;
            perfil.capacidades = Some(c.clone());
            perfiles::upsert(perfil.clone()).map_err(texto)?;
            c
        }
    };

    // Antes de nada: si a la maquina le falta la pieza que permite montar, el
    // error de rclone no diria nada util. Mejor explicarlo aqui.
    if let Err(r) = plataforma::comprobar() {
        return Err(tr!(
            "{} is missing. {} {}",
            "Falta {}. {} {}",
            r.que_falta,
            r.por_que,
            r.como_instalar
        ));
    }

    let opts = MountOptions {
        escritura,
        ..Default::default()
    };
    let opciones = opciones_de_montaje(&caps, &opts);
    perfiles::preparar_punto(&perfil.punto_montaje).map_err(texto)?;

    asegurar_sidecar(app, estado).await?;
    let guard = estado.rclone.lock().await;
    let rc = guard.as_ref().ok_or(pick(
        "the rclone sidecar isn't available",
        "el sidecar de rclone no esta disponible",
    ))?;

    rc.fijar_gestor(perfil.preset().donde_gestionar.clone());
    rc.crear_remoto(
        &id,
        &perfil.url,
        &perfil.usuario,
        &password,
        iuredav_core::caps::vendor_rclone(&caps),
    )
    .await
    .map_err(texto)?;

    let punto = perfil.punto_montaje.to_string_lossy().to_string();
    rc.montar(&id, &punto, &opciones).await.map_err(texto)?;

    estado
        .montados
        .lock()
        .await
        .insert(id.clone(), punto.clone());
    recordar_montado(&id, true);

    // Lo anclado se recalienta al montar: la cache caduca y puede haber sido
    // desalojada desde la ultima sesion.
    for carpeta in perfil.anclados.clone() {
        calentar_en_segundo_plano(app.clone(), id.clone(), punto.clone(), carpeta);
    }

    Ok(punto)
}

/// `recordar`: se desmonta pero sin olvidar que estaba montada, para que vuelva
/// al arrancar. Lo usa el actualizador, que desmonta solo para poder instalar.
#[tauri::command]
async fn desmontar(
    app: AppHandle,
    estado: State<'_, Estado>,
    id: String,
    recordar: Option<bool>,
) -> Resp<()> {
    let r = desmontar_perfil(&estado, &id).await;
    if r.is_ok() && !recordar.unwrap_or(false) {
        recordar_montado(&id, false);
    }
    bandeja::refrescar(&app).await;
    r
}

async fn desmontar_perfil(estado: &State<'_, Estado>, id: &str) -> Resp<()> {
    let punto = estado.montados.lock().await.remove(id).ok_or(pick(
        "that connection isn't mounted",
        "esa conexión no esta montada",
    ))?;

    let guard = estado.rclone.lock().await;
    let por_rclone = match guard.as_ref() {
        Some(rc) => rc.desmontar(&punto).await.map_err(texto),
        None => Err(pick(
            "the rclone sidecar isn't available",
            "el sidecar de rclone no esta disponible",
        )
        .to_string()),
    };
    let ruta = std::path::Path::new(&punto);
    if plataforma::montaje_en(ruta).is_none() {
        // Ya no hay nada montado: da igual que rclone se quejara.
        return Ok(());
    }
    // rclone no lo conocia (lo monto otra sesion de IureDav): se suelta desde el sistema.
    match plataforma::soltar_montaje(ruta) {
        Ok(()) => Ok(()),
        Err(e) => Err(match por_rclone {
            Err(e1) => tr!(
                "{e1}; it couldn't be unmounted from the system either: {e}",
                "{e1}; tampoco se pudo desmontar desde el sistema: {e}"
            ),
            Ok(()) => tr!(
                "couldn't unmount {punto}: {e}",
                "no se pudo desmontar {punto}: {e}"
            ),
        }),
    }
}

/// Olvida la caché de directorios: es el botón «Actualizar» de la interfaz.
///
/// Hace falta porque el proveedor no notifica cambios, así que se monta con
/// `--poll-interval 0`: sin esto, un documento subido desde Iurefficient tarda
/// hasta `--dir-cache-time` en aparecer en la unidad.
#[tauri::command]
async fn refrescar(estado: State<'_, Estado>, id: String, ruta: String) -> Resp<()> {
    let guard = estado.rclone.lock().await;
    let rc = guard.as_ref().ok_or(pick(
        "there's no active connection",
        "no hay ninguna conexión activa",
    ))?;
    rc.refrescar(&id, &ruta).await.map_err(texto)
}

/// Abre el punto de montaje en el gestor de archivos.
///
/// Va por Rust y no por el complemento desde JavaScript porque este comprueba la
/// ruta contra un ambito declarado de antemano, y el punto de montaje lo elige
/// el usuario: puede estar en cualquier sitio. Aqui la ruta sale de nuestro
/// propio estado, no de la ventana, asi que no hay nada que acotar.
#[tauri::command]
async fn abrir_carpeta(app: AppHandle, estado: State<'_, Estado>, id: String) -> Resp<()> {
    use tauri_plugin_opener::OpenerExt;
    let punto = estado.montados.lock().await.get(&id).cloned().ok_or(pick(
        "that connection isn't mounted",
        "esa conexión no está montada",
    ))?;
    app.opener().open_path(punto, None::<&str>).map_err(texto)
}

#[tauri::command]
fn comprobar_sistema() -> Option<Requisito> {
    plataforma::comprobar().err()
}

/// Nombre del destino segun la plataforma: en Windows es una unidad, no una carpeta.
#[tauri::command]
fn nombre_destino() -> &'static str {
    plataforma::nombre_del_destino()
}

/// Cambia entre solo lectura y edicion. Se guarda en el perfil porque es una
/// decision del usuario sobre esa conexion, no de una sesion suelta.
#[tauri::command]
async fn cambiar_modo(id: String, escritura: bool) -> Resp<()> {
    let mut p = perfiles::buscar(&id).map_err(texto)?.ok_or_else(|| {
        tr!(
            "the connection '{id}' doesn't exist",
            "no existe la conexión '{id}'"
        )
    })?;
    p.escritura = escritura;
    perfiles::upsert(p).map_err(texto)
}

/// Si IureDav arranca al iniciar sesion. Se expone desde Rust y no desde el
/// complemento en JavaScript para no anadir permisos ni dependencias al frontend.
#[tauri::command]
fn autoarranque(app: AppHandle) -> Resp<bool> {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().map_err(texto)
}

#[tauri::command]
fn fijar_autoarranque(app: AppHandle, activo: bool) -> Resp<()> {
    use tauri_plugin_autostart::ManagerExt;
    let al = app.autolaunch();
    if activo {
        al.enable().map_err(texto)
    } else {
        al.disable().map_err(texto)
    }
}

/// Si, al arrancar con la sesion, IureDav se queda en la bandeja sin abrir la
/// ventana. Es una preferencia del usuario, asi que se guarda en disco.
#[tauri::command]
fn arranque_oculto() -> bool {
    ajustes::cargar().arrancar_oculto
}

#[tauri::command]
fn fijar_arranque_oculto(activo: bool) -> Resp<()> {
    let mut a = ajustes::cargar();
    a.arrancar_oculto = activo;
    ajustes::guardar(&a).map_err(texto)
}

/// Idioma de la interfaz ya resuelto (`"en"` o `"es"`): con el ajuste en
/// automatico es el del sistema. El frontend usa este, nunca el del navegador.
#[tauri::command]
fn ui_language() -> &'static str {
    lang::current().code()
}

/// El ajuste tal cual: `"auto"`, `"en"` o `"es"`.
#[tauri::command]
fn idioma_preferido() -> String {
    ajustes::cargar().ui_language
}

/// Guarda el idioma elegido y lo aplica al momento: mensajes de Rust, menu de la
/// bandeja y, al devolver el idioma resuelto, la ventana.
#[tauri::command]
async fn fijar_idioma(app: AppHandle, idioma: String) -> Resp<&'static str> {
    let idioma = match idioma.as_str() {
        "en" | "es" => idioma,
        _ => "auto".to_string(),
    };
    let mut a = ajustes::cargar();
    a.ui_language = idioma;
    ajustes::guardar(&a).map_err(texto)?;
    lang::set(lang::resolve(&a.ui_language));
    bandeja::refrescar(&app).await;
    Ok(lang::current().code())
}

/// Lo que ensena el pie de la ventana: que version es esta y donde estan todas.
#[derive(Serialize)]
pub struct AcercaDe {
    version: String,
    url_releases: String,
}

// ---------------------------------------------------------------------------
// Apps hermanas (IureTranscribe, iureditor, IureOCR) y enlaces `iuredav://`.
// ---------------------------------------------------------------------------

/// Las apps de escritorio de Iurefficient: instaladas aquí y última versión publicada.
#[tauri::command]
async fn apps_estado(con_red: bool) -> Vec<iurefficient_connect::apps::AppStatus> {
    if con_red {
        iurefficient_connect::apps::status(&iurefficient_connect::user_agent(
            "IureDav",
            env!("CARGO_PKG_VERSION"),
        ))
        .await
    } else {
        iurefficient_connect::apps::installed()
    }
}

#[tauri::command]
fn lanzar_app(app: String) -> Resp<()> {
    let id = iurefficient_connect::apps::AppId::parse(&app)
        .ok_or_else(|| tr!("unknown app: {app}", "app desconocida: {app}"))?;
    iurefficient_connect::apps::launch(id, &[]).map_err(|e| format!("{e:#}"))
}

/// Enlaces `iuredav://…` con los que se abrió la app (p. ej. `iuredav://montar?perfil=<id>`).
#[tauri::command]
fn enlaces_iniciales() -> Vec<String> {
    std::env::args()
        .skip(1)
        .filter(|a| a.to_ascii_lowercase().starts_with("iuredav:"))
        .collect()
}

/// Muestra la ventana principal (segunda instancia o enlace `iuredav://`) y le
/// pasa los enlaces recibidos.
fn atender_argv(app: &AppHandle, argv: &[String]) {
    if let Some(v) = app.get_webview_window("main") {
        let _ = v.show();
        let _ = v.unminimize();
        let _ = v.set_focus();
    }
    let enlaces: Vec<String> = argv
        .iter()
        .filter(|a| a.to_ascii_lowercase().starts_with("iuredav:"))
        .cloned()
        .collect();
    if !enlaces.is_empty() {
        let _ = app.emit("iuredav://enlace", enlaces);
    }
}

#[tauri::command]
fn acerca_de(app: AppHandle) -> AcercaDe {
    AcercaDe {
        version: app.package_info().version.to_string(),
        url_releases: actualizaciones::url_releases(),
    }
}

/// La version nueva que se ha encontrado, si hay alguna. Lo pregunta la ventana
/// al abrirse; mientras esta abierta, le llega ademas por el evento.
#[tauri::command]
async fn actualizacion_disponible(estado: State<'_, Estado>) -> Resp<Option<Actualizacion>> {
    Ok(estado.actualizacion.lock().await.clone())
}

#[tauri::command]
fn avisar_actualizaciones() -> bool {
    ajustes::cargar().avisar_actualizaciones
}

#[tauri::command]
async fn fijar_avisar_actualizaciones(
    app: AppHandle,
    estado: State<'_, Estado>,
    activo: bool,
) -> Resp<()> {
    let mut a = ajustes::cargar();
    a.avisar_actualizaciones = activo;
    ajustes::guardar(&a).map_err(texto)?;
    // Quien lo apaga no quiere seguir viendo el aviso que ya habia.
    if !activo {
        estado.actualizacion.lock().await.take();
        bandeja::refrescar(&app).await;
    }
    Ok(())
}

/// Consulta si hay una version nueva al arrancar y luego una vez al dia.
///
/// La preferencia se relee en cada vuelta, asi que apagarla surte efecto sin
/// reiniciar. Un fallo de red no es un error para el usuario: se anota y se
/// vuelve a intentar al dia siguiente.
fn vigilar_actualizaciones(app: AppHandle) {
    let actual = app.package_info().version.to_string();
    tauri::async_runtime::spawn(async move {
        // Un respiro al arrancar: lo primero es montar, no hablar con GitHub.
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        loop {
            if ajustes::cargar().avisar_actualizaciones {
                match actualizaciones::consultar(&actual).await {
                    Ok(Some(nueva)) => {
                        tracing::info!(version = %nueva.version, "hay una versión nueva");
                        *app.state::<Estado>().actualizacion.lock().await = Some(nueva.clone());
                        let _ = app.emit("iuredav://actualizacion", &nueva);
                        bandeja::refrescar(&app).await;
                    }
                    Ok(None) => tracing::info!(%actual, "no hay versión más nueva"),
                    Err(e) => tracing::info!(%e, "no se pudo comprobar si hay versión nueva"),
                }
            }
            tokio::time::sleep(actualizaciones::CADA).await;
        }
    });
}

/// En Wayland, deja que GTK ponga su barra de titulo en vez de la de tao.
///
/// tao 0.35 —el que trae Tauri 2 estable— dibuja en Wayland una barra de titulo
/// propia envuelta en un `EventBox` con `above_child`, y eso hace que todos los
/// clics se queden en la caja y nunca lleguen a los botones: cerrar, minimizar y
/// maximizar no responden (tauri-apps/tauri#13440). tao 0.36 lo arregla quitando
/// esa barra, pero ninguna Tauri estable lo lleva aun. Aqui se hace lo mismo:
/// retirar la barra antes de que la ventana se realice, que es posible porque
/// nace oculta; GTK crea entonces la suya, que funciona y respeta la disposicion
/// de botones del escritorio. En X11 tao no pone barra y esto no hace nada.
#[cfg(target_os = "linux")]
fn barra_de_titulo_de_gtk(app: &AppHandle) {
    use gtk::prelude::*;
    let Some(ventana) = app.get_webview_window("main") else {
        return;
    };
    let Ok(gtk) = ventana.gtk_window() else {
        return;
    };
    if gtk.titlebar().is_some() {
        gtk.set_titlebar(None::<&gtk::Widget>);
        tracing::info!("retirada la barra de título de tao; en Wayland la pone GTK");

        // Con la barra de GTK los botones funcionan, pero arrastrar la ventana o
        // redimensionarla por los bordes no: tao conecta en la ventana manejadores
        // de `button-press-event`, `button-release-event` y `motion-notify-event`
        // que devuelven Stop, y GTK solo pasa esos eventos a sus gestos de mover y
        // redimensionar la decoracion si ningun manejador se los quedo
        // (`_gtk_window_check_handle_wm_event` en gtkwindow.c). Los botones tienen
        // su propia GdkWindow y no pasan por ahi; la barra y los bordes, si.
        //
        // tao los conecta mas tarde (por su cola de peticiones), asi que no se
        // pueden bloquear ahora. Se hace en el primer evento que llegue: la senal
        // `event` se emite antes que la especifica, y los manejadores bloqueados
        // ya no se ejecutan en esa misma emision. Solo se bloquean los de la
        // ventana; el webview tiene los suyos y no se toca.
        let hecho = std::cell::Cell::new(false);
        gtk.connect_event(move |w, _| {
            if !hecho.get() {
                hecho.set(true);
                bloquear_manejadores_de_raton_de_tao(w);
            }
            gtk::glib::Propagation::Proceed
        });
    }
}

#[cfg(target_os = "linux")]
fn bloquear_manejadores_de_raton_de_tao(w: &gtk::ApplicationWindow) {
    use gtk::glib::object::ObjectType;
    use gtk::glib::translate::IntoGlib;
    use gtk::glib::{gobject_ffi, StaticType};
    let tipo = gtk::Widget::static_type().into_glib();
    let objeto = w.as_ptr() as *mut gobject_ffi::GObject;
    let mut bloqueados = 0;
    for senal in [
        c"button-press-event",
        c"button-release-event",
        c"motion-notify-event",
    ] {
        // SAFETY: `objeto` es un GObject vivo (lo sostiene la ventana de Tauri) y
        // las cadenas son literales C. Bloquear manejadores es una operacion
        // documentada de GObject que no toca memoria ajena.
        unsafe {
            let id = gobject_ffi::g_signal_lookup(senal.as_ptr(), tipo);
            if id != 0 {
                bloqueados += gobject_ffi::g_signal_handlers_block_matched(
                    objeto,
                    gobject_ffi::G_SIGNAL_MATCH_ID,
                    id,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
            }
        }
    }
    tracing::info!(
        bloqueados,
        "manejadores de raton de tao bloqueados; GTK arrastra y redimensiona"
    );
}

#[cfg(not(target_os = "linux"))]
fn barra_de_titulo_de_gtk(_: &AppHandle) {}

/// Decide si la ventana se ensena nada mas arrancar.
///
/// Se queda escondida solo si se dan las tres cosas: nos lanzo la entrada de
/// autoarranque, el usuario no ha desactivado la preferencia, y hay bandeja. Sin
/// bandeja no se esconde nunca: una ventana oculta sin icono desde el que
/// recuperarla es un programa al que no se puede llegar.
fn empezar_oculto(lanzado_por_la_sesion: bool, prefiere_oculto: bool, hay_bandeja: bool) -> bool {
    lanzado_por_la_sesion && prefiere_oculto && hay_bandeja
}

/// Progreso de un calentamiento, para la barra de la interfaz.
#[derive(Clone, Serialize)]
struct AvanceAnclaje {
    conexion: String,
    carpeta: String,
    archivos: usize,
    bytes: u64,
    fallidos: usize,
    terminado: bool,
}

/// Marca una carpeta como disponible sin conexion y empieza a descargarla.
///
/// `carpeta` llega como ruta absoluta desde el selector del sistema; se guarda
/// relativa al punto de montaje, que es lo unico estable entre sesiones.
#[tauri::command]
async fn anclar(
    app: AppHandle,
    estado: State<'_, Estado>,
    id: String,
    carpeta: String,
) -> Resp<()> {
    let punto = estado.montados.lock().await.get(&id).cloned().ok_or(pick(
        "mount the connection before choosing offline folders",
        "monta la conexión antes de elegir carpetas sin conexión",
    ))?;

    let relativa = std::path::Path::new(&carpeta)
        .strip_prefix(&punto)
        .map_err(|_| {
            tr!(
                "that folder isn't inside {punto}",
                "esa carpeta no está dentro de {punto}"
            )
        })?
        .to_string_lossy()
        .replace('\\', "/");

    if relativa.is_empty() {
        return Err(pick(
            "choose a specific folder, not the root of the drive",
            "elige una carpeta concreta, no la raíz de la unidad",
        )
        .into());
    }

    let mut perfil = perfiles::buscar(&id).map_err(texto)?.ok_or(pick(
        "that connection doesn't exist",
        "no existe esa conexión",
    ))?;
    if !perfil.anclados.contains(&relativa) {
        perfil.anclados.push(relativa.clone());
        perfiles::upsert(perfil).map_err(texto)?;
    }

    calentar_en_segundo_plano(app, id, punto, relativa);
    Ok(())
}

#[tauri::command]
async fn desanclar(id: String, ruta: String) -> Resp<()> {
    let mut perfil = perfiles::buscar(&id).map_err(texto)?.ok_or(pick(
        "that connection doesn't exist",
        "no existe esa conexión",
    ))?;
    perfil.anclados.retain(|r| r != &ruta);
    perfiles::upsert(perfil).map_err(texto)
}

/// Descarga una carpeta entera en segundo plano.
///
/// Va en un hilo aparte porque recorre y lee el arbol con llamadas bloqueantes, y
/// en una carpeta grande eso son minutos: bloquear el runtime dejaria la ventana
/// congelada.
fn calentar_en_segundo_plano(app: AppHandle, conexion: String, punto: String, carpeta: String) {
    tauri::async_runtime::spawn_blocking(move || {
        let ruta = std::path::PathBuf::from(&punto);
        if !anclajes::esperar_montaje(&ruta, std::time::Duration::from_secs(20)) {
            tracing::warn!(punto, "el montaje no respondió; no se puede precargar");
            return;
        }

        let emitir = |r: &Resumen, terminado: bool| {
            let _ = app.emit(
                "iuredav://anclaje",
                AvanceAnclaje {
                    conexion: conexion.clone(),
                    carpeta: carpeta.clone(),
                    archivos: r.archivos,
                    bytes: r.bytes,
                    fallidos: r.fallidos,
                    terminado,
                },
            );
        };

        // Se avisa cada 25 archivos: uno por archivo inundaria la ventana de eventos.
        let mut ultimo = 0usize;
        let resultado = anclajes::calentar(&ruta, &carpeta, |r| {
            if r.archivos >= ultimo + 25 {
                ultimo = r.archivos;
                emitir(r, false);
            }
        });

        match resultado {
            Ok(r) => {
                tracing::info!(
                    carpeta,
                    archivos = r.archivos,
                    "carpeta disponible sin conexión"
                );
                emitir(&r, true);
            }
            Err(e) => tracing::warn!(%e, carpeta, "no se pudo precargar la carpeta"),
        }
    });
}

#[tauri::command]
fn punto_sugerido(id: String) -> String {
    perfiles::punto_por_defecto(&id)
        .to_string_lossy()
        .into_owned()
}

/// Se declara para que el tipo del evento llegue a TypeScript por la misma via que
/// el resto; el frontend lo recibe por `listen`, no por `invoke`.
#[allow(dead_code)]
fn _tipo_aviso(_: MensajeAmistoso) {}

pub fn run() {
    // Antes que ningun mensaje: el idioma sale del ajuste o, en automatico, del sistema.
    lang::set(lang::resolve(&ajustes::cargar().ui_language));

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "iuredav_core=info,iuredav_app=info".into()),
        )
        .init();

    tauri::Builder::default()
        // Una sola instancia: un segundo arranque (o un enlace `iuredav://`) enfoca
        // la ventana que ya existe en vez de abrir otra IureDav.
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| atender_argv(app, &argv)))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![FLAG_AUTOARRANQUE]),
        ))
        .manage(Estado::default())
        .setup(|app| {
            // Higiene de arranque: si la sesión anterior murió sin desmontar, esa
            // carpeta no se puede abrir ni volver a montar hasta que se suelte.
            for nombre in perfiles::limpiar_huerfanos() {
                tracing::info!(conexion = %nombre, "soltado un montaje de una sesión anterior");
            }
            // Unidades que siguen vivas de una sesion anterior (tipico tras actualizar
            // con la version vieja abierta): se dan por montadas desde el principio.
            {
                let vivos: Vec<(String, String, String)> = perfiles::cargar()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|p| plataforma::montaje_propio(&p.id, &p.punto_montaje))
                    .map(|p| (p.id, p.nombre, p.punto_montaje.to_string_lossy().to_string()))
                    .collect();
                if !vivos.is_empty() {
                    let estado = app.state::<Estado>();
                    let mut montados = estado.montados.blocking_lock();
                    for (id, nombre, punto) in vivos {
                        tracing::info!(conexion = %nombre, %punto, "la unidad ya estaba montada; se adopta");
                        recordar_montado(&id, true);
                        montados.insert(id, punto);
                    }
                }
            }

            // Si el escritorio no ofrece bandeja, la aplicación sigue siendo
            // perfectamente usable desde su ventana: no es motivo para no arrancar.
            let hay_bandeja = match bandeja::instalar(app.handle()) {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(
                        %e,
                        "sin icono de bandeja; cerrar la ventana terminara el programa"
                    );
                    false
                }
            };
            app.state::<Estado>()
                .hay_bandeja
                .store(hay_bandeja, Ordering::Relaxed);

            // La entrada de autoarranque se rehace en cada arranque si esta activa.
            // Es lo que le pone el argumento a las entradas creadas por versiones
            // anteriores, que no lo llevaban; y de paso la mantiene apuntando al
            // ejecutable actual si el paquete se movio de sitio. Solo en release:
            // la entrada apunta al ejecutable que la escribe, y un `tauri dev`
            // dejaria la sesion del usuario arrancando el binario de depuracion.
            if !cfg!(debug_assertions) {
                use tauri_plugin_autostart::ManagerExt;
                let al = app.autolaunch();
                if al.is_enabled().unwrap_or(false) {
                    if let Err(e) = al.enable() {
                        tracing::warn!(%e, "no se pudo refrescar la entrada de autoarranque");
                    }
                }
            }

            // Antes de que la ventana se realice: despues seria tarde.
            barra_de_titulo_de_gtk(app.handle());

            // La ventana nace oculta (`visible: false` en la configuración) y aquí
            // se decide si se enseña. Un agente que monta unidades no tiene por qué
            // abrirse cada mañana delante del usuario que lo puso a arrancar solo.
            let lanzado_por_la_sesion = std::env::args().any(|a| a == FLAG_AUTOARRANQUE);
            let oculto = empezar_oculto(
                lanzado_por_la_sesion,
                ajustes::cargar().arrancar_oculto,
                hay_bandeja,
            );
            if oculto {
                tracing::info!("arrancado con la sesión: se queda en la bandeja");
            } else if let Some(v) = app.get_webview_window("main") {
                v.show()?;
            }

            // Esquema `iuredav://` (Linux y Windows lo registran en tiempo de ejecución).
            #[cfg(any(windows, target_os = "linux"))]
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                if let Err(e) = app.deep_link().register_all() {
                    tracing::warn!("no se pudo registrar el esquema iuredav://: {e}");
                }
            }
            vigilar_actualizaciones(app.handle().clone());
            remontar_al_arrancar(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            apps_estado,
            lanzar_app,
            enlaces_iniciales,
            listar_conexiones,
            probar,
            resondear,
            guardar_conexion,
            iniciar_sesion,
            cuenta_activa,
            sesion_compartida,
            cuentas_iurefficient,
            olvidar_conexion,
            montar,
            desmontar,
            refrescar,
            abrir_carpeta,
            punto_sugerido,
            comprobar_sistema,
            nombre_destino,
            cambiar_modo,
            listar_presets,
            autoarranque,
            fijar_autoarranque,
            arranque_oculto,
            fijar_arranque_oculto,
            acerca_de,
            actualizacion_disponible,
            avisar_actualizaciones,
            fijar_avisar_actualizaciones,
            ui_language,
            idioma_preferido,
            fijar_idioma,
            anclar,
            desanclar,
        ])
        .on_window_event(|ventana, evento| {
            // Cerrar la ventana esconde, no termina. Lo normal en esta aplicación es
            // montar al arrancar el equipo y no volver a abrir la ventana en semanas;
            // que cerrarla desmontara seria una sorpresa desagradable. Para terminar
            // de verdad esta "Salir" en la bandeja, que si desmonta.
            if let tauri::WindowEvent::CloseRequested { api, .. } = evento {
                let hay_bandeja = ventana
                    .state::<Estado>()
                    .hay_bandeja
                    .load(Ordering::Relaxed);

                if hay_bandeja {
                    api.prevent_close();
                    let _ = ventana.hide();
                } else {
                    // Sin bandeja no hay otra forma de volver, ni de salir: se cierra
                    // de verdad, desmontando antes.
                    api.prevent_close();
                    let app = ventana.app_handle().clone();
                    tauri::async_runtime::spawn(async move {
                        apagar_todo(&app).await;
                        app.exit(0);
                    });
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("no se pudo arrancar IureDav");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lo que pide el usuario: arrancar con la sesion, y quedarse en la bandeja.
    #[test]
    fn con_la_sesion_y_bandeja_se_queda_escondido() {
        assert!(empezar_oculto(true, true, true));
    }

    /// Un doble clic del usuario abre la ventana aunque prefiera arrancar oculto:
    /// la preferencia habla del arranque con la sesion, no de cada arranque.
    #[test]
    fn a_mano_siempre_se_ensena() {
        assert!(!empezar_oculto(false, true, true));
    }

    #[test]
    fn si_el_usuario_lo_desactiva_se_ensena() {
        assert!(!empezar_oculto(true, false, true));
    }

    /// Sin bandeja, esconderse dejaria el programa inalcanzable.
    #[test]
    fn sin_bandeja_nunca_se_esconde() {
        assert!(!empezar_oculto(true, true, false));
    }

    /// El puente con TypeScript no lo comprueba ningun compilador: si un nombre de
    /// campo se desvia, guardar una conexion falla solo en tiempo de ejecucion, y
    /// solo al pulsar el boton. Esta prueba fija la forma exacta del objeto que
    /// manda `src/api.ts`.
    #[test]
    fn el_formulario_encaja_con_lo_que_espera_rust() {
        let del_frontend = serde_json::json!({
            "id": "trabajo",
            "nombre": "Iurefficient",
            "url": "https://x.ejemplo.com",
            "usuario": "ana@despacho.com",
            "password": "iurdav_secreto",
            "puntoMontaje": "/home/ana/Iurefficient",
            "capacidades": null,
            "preset": "iurefficient"
        });

        let d: DatosConexion =
            serde_json::from_value(del_frontend).expect("api.ts y DatosConexion no encajan");
        assert_eq!(d.punto_montaje, "/home/ana/Iurefficient");
        assert_eq!(d.preset, "iurefficient");
        assert!(d.capacidades.is_none());
    }

    /// La estructura que viaja de vuelta tiene que llevar el campo `preset`, o la
    /// interfaz no sabria de que tipo es cada conexion.
    #[test]
    fn la_vista_de_conexion_lleva_el_tipo_de_servidor() {
        let v = VistaConexion {
            perfil: Perfil::nuevo("x", "https://a.test/", "u@e.c"),
            montado: false,
            limites: vec!["DELETE".into()],
        };
        let j = serde_json::to_value(&v).unwrap();
        assert_eq!(
            j["preset"], "iurefficient",
            "el perfil se aplana en la vista"
        );
        assert_eq!(j["montado"], false);
        assert_eq!(j["limites"][0], "DELETE");
        // Y no puede llevar la contrasena, que vive en el llavero.
        assert!(j.get("password").is_none());
    }
}
