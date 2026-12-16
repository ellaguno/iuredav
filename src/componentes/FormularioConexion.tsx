import { useEffect, useRef, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { Capacidades, Conexion, CuentaRegistrada, Preset, api } from "../api";
import PanelCapacidades from "./PanelCapacidades";
import { t, useIdioma } from "../i18n";

interface Props {
  onGuardado: () => void;
  onCancelar: () => void;
}

/** Convierte "Despacho Central" en "despacho-central", que sirve de identificador. */
const aId = (s: string) =>
  s.trim().toLowerCase().normalize("NFD").replace(/[̀-ͯ]/g, "")
    .replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "conexion";

/**
 * Dónde genera este usuario su contraseña de aplicación.
 *
 * Sale del dominio que acaba de escribir, no de una instancia escrita a mano:
 * cada despacho tiene la suya. `null` si todavía no hay dirección, si no se
 * entiende, o si el tipo de servidor no tiene una página conocida.
 */
function urlCredenciales(preset: Preset | undefined, escrito: string): string | null {
  const ruta = preset?.ruta_credenciales;
  const dominio = escrito.trim();
  if (!ruta || !dominio) return null;
  try {
    // Se queda solo con el origen: lo escrito puede llevar ya /webdav/.
    const base = new URL(dominio.includes("://") ? dominio : `https://${dominio}`);
    return new URL(ruta, `${base.origin}/`).toString();
  } catch {
    return null;
  }
}

/** Valor del selector de cuenta para «Otra instancia…». */
const OTRA = "";
const clave = (c: CuentaRegistrada) => `${c.dominio}|${c.correo}`;

/** `5.ds.iurefficient.com` → `5.ds`: lo que distingue a una instancia de otra. */
const corto = (dominio: string) => dominio.replace(/\.iurefficient\.com$/i, "");

/**
 * Nombre de la conexión para una cuenta: con varias instancias, «Iurefficient» a secas
 * no dice cuál es (y dos conexiones con el mismo nombre se pisarían).
 */
function nombreSugerido(c: CuentaRegistrada, todas: CuentaRegistrada[]): string {
  if (c.alias.trim()) return `Iurefficient ${c.alias.trim()}`;
  return todas.length > 1 ? `Iurefficient ${corto(c.dominio)}` : "Iurefficient";
}

/** `base` si ninguna conexión lo usa; si no, `base-2`, `base-3`… */
function idLibre(base: string, existentes: Conexion[]): string {
  const usado = (id: string) => existentes.some((c) => c.id === id);
  if (!usado(base)) return base;
  for (let n = 2; n < 1000; n++) if (!usado(`${base}-${n}`)) return `${base}-${n}`;
  return `${base}-${Date.now()}`;
}

export default function FormularioConexion({ onGuardado, onCancelar }: Props) {
  const idioma = useIdioma();
  const [presets, setPresets] = useState<Preset[]>([]);
  const [presetId, setPresetId] = useState("iurefficient");
  const [nombre, setNombre] = useState("Iurefficient");
  const [url, setUrl] = useState("");
  const [usuario, setUsuario] = useState("");
  const [password, setPassword] = useState("");
  const [punto, setPunto] = useState("");

  // Modo de credencial para Iurefficient: con la cuenta (recomendado) o con una
  // contraseña de aplicación escrita a mano.
  const [modo, setModo] = useState<"cuenta" | "manual">("cuenta");
  const [passCuenta, setPassCuenta] = useState("");
  const [totpToken, setTotpToken] = useState<string | null>(null);
  const [totpCode, setTotpCode] = useState("");
  const [conectando, setConectando] = useState(false);
  const [conectado, setConectado] = useState<string | null>(null);
  const [buscando, setBuscando] = useState(false);
  const [aviso, setAviso] = useState<string | null>(null);

  const [probando, setProbando] = useState(false);
  const [caps, setCaps] = useState<Capacidades | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [guardando, setGuardando] = useState(false);

  // Cuentas de Iurefficient registradas en el equipo y conexiones que ya existen.
  const [cuentas, setCuentas] = useState<CuentaRegistrada[]>([]);
  const [elegida, setElegida] = useState(OTRA);
  const [existentes, setExistentes] = useState<Conexion[]>([]);
  // Cada elección de cuenta invalida la búsqueda de sesión de la anterior.
  const turno = useRef(0);

  const id = idLibre(aId(nombre), existentes);
  useEffect(() => {
    api.puntoSugerido(id).then(setPunto).catch(() => {});
  }, [id]);

  // Descripciones y pistas llegan redactadas desde Rust: se piden en cada idioma.
  useEffect(() => {
    api.listarPresets().then(setPresets).catch(() => {});
  }, [idioma]);

  useEffect(() => {
    // Las cuentas con las que cualquier app de Iurefficient (IureDesk, IureTranscribe,
    // iureditor, IureOCR) ya inició sesión en este equipo. Se propone la primera que aún
    // no tiene conexión (la predeterminada va primero) y, si su sesión sigue viva en el
    // llavero, se obtiene el acceso sin pedir la contraseña.
    api.listar().then(setExistentes).catch(() => {});
    api.cuentasIurefficient().then((cs) => {
      setCuentas(cs);
      const inicial = cs.find((c) => !c.perfil);
      if (inicial) elegir(inicial, cs);
    }).catch(() => {});
    return () => { turno.current++; };
  }, []);

  /** Elige una cuenta registrada (o `null`: otra instancia, a mano). */
  function elegir(c: CuentaRegistrada | null, todas: CuentaRegistrada[] = cuentas) {
    const n = ++turno.current;
    setPassword("");
    setPassCuenta("");
    setTotpToken(null);
    setTotpCode("");
    setConectado(null);
    setAviso(null);
    setCaps(null);
    setError(null);
    setBuscando(false);
    if (!c) {
      setElegida(OTRA);
      setUrl("");
      setUsuario("");
      setNombre("Iurefficient");
      return;
    }
    setElegida(clave(c));
    setUrl(c.dominio);
    setUsuario(c.correo);
    setNombre(nombreSugerido(c, todas));
    setBuscando(true);
    api.sesionCompartida(c.dominio, c.correo).then((s) => {
      if (!s || n !== turno.current) return;
      setPassword(s.passwordApp);
      setConectado(
        (s.app ? t("form.compartida", { app: s.app }) : t("form.compartidaSinApp")) +
          (s.nombre ? t("form.sesionComo", { nombre: s.nombre }) : "") +
          (s.reutilizada ? t("form.reutilizada") : t("form.creada")),
      );
      void probar(s.dominio, s.correo, s.passwordApp);
    }).catch((e) => {
      if (n === turno.current) setAviso(t("form.compartidaError", { error: String(e) }));
    }).finally(() => {
      if (n === turno.current) setBuscando(false);
    });
  }

  const preset = presets.find((p) => p.id === presetId);
  const credenciales = urlCredenciales(preset, url);

  const completo = url.trim() && usuario.trim() && password;
  const conCuenta = presetId === "iurefficient" && modo === "cuenta";

  async function conectarCuenta() {
    setConectando(true);
    setError(null);
    try {
      const r = await api.iniciarSesion(
        url.trim(), usuario.trim(), passCuenta,
        totpToken ?? undefined, totpToken ? totpCode.trim() : undefined,
      );
      if (r.requiereTotp) {
        setTotpToken(r.totpToken);
        return;
      }
      if (r.passwordApp) {
        setPassword(r.passwordApp);
        setPassCuenta("");
        setTotpToken(null);
        setTotpCode("");
        setConectado(
          (r.nombre ? t("form.sesionComo", { nombre: r.nombre }) : t("form.sesion")) +
            (r.reutilizada ? t("form.reutilizada") : t("form.creada")),
        );
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setConectando(false);
    }
  }

  async function probar(u = url.trim(), c = usuario.trim(), p = password) {
    setProbando(true);
    setError(null);
    setCaps(null);
    try {
      // Solo la fase de lectura: no deja rastro en el servidor.
      setCaps(await api.probar(u, c, p, false, presetId));
    } catch (e) {
      setError(String(e));
    } finally {
      setProbando(false);
    }
  }

  async function guardar() {
    setGuardando(true);
    setError(null);
    try {
      await api.guardar({
        id, nombre: nombre.trim(), url: url.trim(), usuario: usuario.trim(),
        password, puntoMontaje: punto, capacidades: caps, preset: presetId,
      });
      onGuardado();
    } catch (e) {
      setError(String(e));
      setGuardando(false);
    }
  }

  return (
    <>
      <div className="tarjeta">
        <h2>{t("form.titulo")}</h2>

        <div style={{ marginTop: 16 }}>
          <div className="campo">
            <label htmlFor="tipo">{t("form.tipo")}</label>
            <select
              id="tipo"
              value={presetId}
              onChange={(e) => {
                setPresetId(e.target.value);
                setCaps(null);
                const p = presets.find((x) => x.id === e.target.value);
                if (p) setNombre(p.nombre_volumen);
              }}
            >
              {presets.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.nombre}
                </option>
              ))}
            </select>
            {preset && <div className="pista">{preset.descripcion}</div>}
          </div>

          {presetId === "iurefficient" && cuentas.length > 0 && (
            <div className="campo">
              <label htmlFor="cuentaIure">{t("form.cuentaIure")}</label>
              <select
                id="cuentaIure"
                value={elegida}
                onChange={(e) => elegir(cuentas.find((c) => clave(c) === e.target.value) ?? null)}
              >
                {cuentas.map((c) => (
                  <option key={clave(c)} value={clave(c)}>
                    {(c.alias || c.dominio) + " — " + c.correo +
                      (c.predeterminada ? t("form.cuentaIure.predeterminada") : "") +
                      (c.perfil ? t("form.cuentaIure.conectada") : "")}
                  </option>
                ))}
                <option value={OTRA}>{t("form.cuentaIure.otra")}</option>
              </select>
              <div className="pista">{t("form.cuentaIure.pista")}</div>
            </div>
          )}

          <div className="campo">
            <label htmlFor="nombre">{t("form.nombre")}</label>
            <input id="nombre" value={nombre} onChange={(e) => setNombre(e.target.value)} />
            <div className="pista">{t("form.nombre.pista")}</div>
          </div>

          <div className="campo">
            <label htmlFor="url">{t("form.url")}</label>
            <input
              id="url" value={url} onChange={(e) => setUrl(e.target.value)}
              placeholder={
                presetId === "iurefficient"
                  ? t("form.url.ejemploIurefficient")
                  : t("form.url.ejemploGenerico")
              }
              spellCheck={false} autoCapitalize="off"
            />
            {presetId === "iurefficient" && (
              <div className="pista">
                {t("form.url.pistaAntes")}<code>/webdav/</code>{t("form.url.pistaDespues")}
              </div>
            )}
          </div>

          <div className="campo">
            <label htmlFor="usuario">{t("form.correo")}</label>
            <input
              id="usuario" type="email" value={usuario} onChange={(e) => setUsuario(e.target.value)}
              placeholder={t("form.correo.ejemplo")} spellCheck={false} autoCapitalize="off"
            />
          </div>

          {presetId === "iurefficient" && (
            <div className="campo">
              <label>{t("form.acceso")}</label>
              <div style={{ display: "flex", gap: 12, flexWrap: "wrap" }}>
                <label style={{ display: "flex", gap: 6, alignItems: "center", cursor: "pointer" }}>
                  <input type="radio" checked={modo === "cuenta"} onChange={() => setModo("cuenta")} />
                  {t("form.acceso.cuenta")}
                </label>
                <label style={{ display: "flex", gap: 6, alignItems: "center", cursor: "pointer" }}>
                  <input type="radio" checked={modo === "manual"} onChange={() => setModo("manual")} />
                  {t("form.acceso.manual")}
                </label>
              </div>
            </div>
          )}

          {conCuenta ? (
            <div className="campo">
              <label htmlFor="passCuenta">{totpToken ? t("form.codigo") : t("form.passCuenta")}</label>
              {totpToken ? (
                <input
                  id="passCuenta" value={totpCode} inputMode="numeric" autoComplete="one-time-code"
                  onChange={(e) => setTotpCode(e.target.value)} placeholder={t("form.codigo.ejemplo")}
                  onKeyDown={(e) => e.key === "Enter" && void conectarCuenta()}
                />
              ) : (
                <input
                  id="passCuenta" type="password" value={passCuenta} autoComplete="current-password"
                  onChange={(e) => setPassCuenta(e.target.value)} placeholder={t("form.passCuenta.ejemplo")}
                  onKeyDown={(e) => e.key === "Enter" && void conectarCuenta()}
                />
              )}
              <div className="pista">
                {t("form.passCuenta.pista")}
              </div>
              <button
                className="btn"
                style={{ marginTop: 8 }}
                disabled={conectando || !url.trim() || !usuario.trim() || (totpToken ? totpCode.trim().length < 6 : !passCuenta)}
                onClick={() => void conectarCuenta()}
              >
                {conectando ? t("form.conectando") : totpToken ? t("form.verificar") : t("form.conectar")}
              </button>
              {buscando && <div className="pista" style={{ marginTop: 6 }}>{t("form.compartidaBuscando")}</div>}
              {aviso && !conectado && <div className="pista" style={{ marginTop: 6 }}>{aviso}</div>}
              {conectado && <div className="pista" style={{ marginTop: 6 }}>✓ {conectado}</div>}
            </div>
          ) : (
            <div className="campo">
              <label htmlFor="pass">{t("form.pass")}</label>
              <input
                id="pass" type="password" value={password}
                onChange={(e) => setPassword(e.target.value)}
                placeholder={presetId === "iurefficient" ? "iurdav_…" : "••••••••"}
                spellCheck={false}
              />
              <div className="pista">{preset?.pista_password ?? ""}</div>
              {preset?.ruta_credenciales && (
                <button
                  className="btn plano"
                  style={{ marginTop: 6, paddingLeft: 0 }}
                  disabled={!credenciales}
                  title={
                    credenciales ?? t("form.perfil.tituloSinUrl")
                  }
                  onClick={() => credenciales && void openUrl(credenciales)}
                >
                  {t("form.perfil.abrir")}
                </button>
              )}
            </div>
          )}

          <div className="campo">
            <label htmlFor="punto">{t("form.punto")}</label>
            <input id="punto" value={punto} onChange={(e) => setPunto(e.target.value)} spellCheck={false} />
          </div>
        </div>

        {error && <div className="error-caja">{error}</div>}

        <div className="acciones">
          <button className="btn" onClick={onCancelar}>{t("form.cancelar")}</button>
          <span className="crece" />
          <button className="btn" onClick={() => void probar()} disabled={!completo || probando}>
            {probando ? t("form.comprobando") : t("form.probar")}
          </button>
          <button className="btn principal" onClick={guardar} disabled={!completo || guardando}>
            {guardando ? t("form.guardando") : t("form.guardar")}
          </button>
        </div>
      </div>

      {caps && (
        <>
          <div className="nota limite" style={{ marginBottom: 14 }}>
            <strong>{t("form.correcta")}</strong>
            <p>{t("form.encontrado", { raiz: caps.real.raiz.join(", ") || t("form.sinCarpetas") })}</p>
          </div>
          <PanelCapacidades caps={caps} gestor={preset?.donde_gestionar ?? null} />
        </>
      )}
    </>
  );
}
