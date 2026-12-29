# Plan: IureFiles, encontrar y ligar archivos locales

Estado: **propuesta** (2026-12-29). No hay código todavía. «IureFiles» es un nombre provisional.

## 1. Qué es

Una app de escritorio que encuentra cualquier archivo de tus carpetas por nombre, tipo, fecha,
contenido, cliente, proyecto, contacto o etiqueta, **sin moverlo ni modificarlo**, y que recuerda
con qué está relacionado.

- **Funciona sola.** Sin cuenta ni red: carpetas, búsqueda, miniaturas, etiquetas, clientes y
  proyectos propios.
- **Con Iurefficient se potencia.** Sugiere ligar cada archivo con clientes, contactos, proyectos,
  tickets, oportunidades y tareas de la instancia.
- **Nada sale del equipo** salvo que el usuario suba un archivo o registre un vínculo a propósito.

### Qué no es

- No es un administrador de archivos completo: no copia, mueve, renombra ni borra. «Mostrar en la
  carpeta» y «Abrir con…» delegan en el sistema.
- No sincroniza ni respalda.
- No edita documentos.

### Por qué existe si ya hay buscadores

[Kensaku](https://github.com/yjid/kensaku) (MIT) ya ofrece búsqueda local por nombre, contenido,
OCR y significado. La búsqueda es el requisito de entrada; **la diferencia son los vínculos** con
clientes, proyectos y tickets. Si la fase 1 no resulta mejor en el uso diario, el producto se
reduce a la capa de vínculos (ver §9).

## 2. Por qué una app hermana y no IureDav

| Motivo | Detalle |
|---|---|
| Estabilidad | IureDav sostiene los montajes desde la bandeja. Un indexador abre archivos dañados u hostiles y no debe compartir proceso con ellos. |
| Tecnología | IureDav es Tauri; la suite converge en Rust + egui 0.37 (IureDesk, IureProject, IureEditor 2.0). |
| Reuso | Lo propio de IureDav es la sonda WebDAV y la supervisión de rclone; casi nada sirve para indexar. |

IureDav participa como **fuente**: sus unidades aparecen en IureFiles (§4.2).

## 3. Arquitectura

Mismas reglas que IureDesk: solo Rust, sin `unwrap` en producción, todo es un comando, la interfaz
nunca bloquea, todo archivo es hostil.

```
iurefiles (egui)        iurefiles-cli        iurefiles --mcp
        └───────────────────┼───────────────────┘
                         engine      comandos, consultas, sugerencias, i18n
          ┌─────────────────┼─────────────────┐
        scan              store              link
   recorrer y vigilar   redb + tantivy    catálogo y coincidencias
          │
       extract  ← proceso aparte, uno o varios trabajadores
```

| Crate | Función |
|---|---|
| `model` | Tipos: archivo, fuente, etiqueta, entidad, vínculo, sugerencia. Sin E/S. |
| `scan` | Recorre fuentes, detecta cambios, calcula identidad. |
| `extract` | Texto, metadatos y miniatura de un archivo. **Corre en otro proceso** con límites de tiempo y memoria: si un PDF lo tumba, se marca el archivo y se sigue. |
| `store` | redb (metadatos, vínculos), tantivy (texto), miniaturas. Cifrado. |
| `link` | Catálogo local de entidades y motor de sugerencias. |
| `engine` | Lo que comparten la ventana, la CLI y el servidor MCP. |

### 3.1 Piezas que se reutilizan

| Necesidad | Pieza | Estado comprobado |
|---|---|---|
| Índice y almacén | redb 4 + tantivy 0.27 | En uso en IureDesk. |
| **Cifrado del índice** | `cipher.rs` y `enc_dir.rs` de `iuredesk-store` | Ya cifran redb, blobs y tantivy (AES-256-XTS, llave en el llavero). Habría que extraerlos a un crate común. |
| Interfaz | `iurefficient-ui` | Compartido por IureDesk e IureProject. |
| Cuentas, entidades | `iurefficient-connect` (`registry`, `EntityRef`, `pim`, `api`) | `EntityRef {instance, kind, id}` ya admite varias instancias. |
| OCR | `IureOCR --mcp`: `ocr_file`, `extract_text`, `render_page`, `pdf_info` | Existe. |
| Word | `craft-docx` | Tiene `plain_text`. |
| Excel | `craft-xlsx` | Entrega hojas fila por fila. |
| PowerPoint | `craft-pptx` | Entrega el modelo; el texto se arma recorriendo las láminas. |
| HEIC | `craft-heif` | Incluye `decode_thumbnail`. |
| PDF | `craft-pdf` | Dibuja páginas (`raster`), pero **no trae extracción de texto lista**: hay que escribirla sobre `interpret` o usar IureOCR. |
| Lista de carpetas y miniaturas | `craft-browse` | Útil sin interfaz. Su parte `ui` usa una **bifurcación propia de egui**; probablemente convenga hacer la cuadrícula con `iurefficient-ui`. |

Los crates `craft-*` vienen de [craft-libs](https://github.com/storytold/craft-libs) (proyecto
ArtCraft, MIT o Apache-2.0). Requieren Rust 1.95 y su `v0.1.0` aún no está publicada: se fijan por
commit, se usan solo dentro de `extract` y se esconden tras un trait propio para poder cambiarlos.

**OnlyOffice** queda fuera del binario: su núcleo es AGPL-3.0. Se ofrece en «Abrir con…» si está
instalado.

## 4. Indexar

### 4.1 Fuentes

- El usuario elige carpetas; se sugieren Documentos, Escritorio y Descargas. Indexar el disco entero
  es posible, pero no es lo predeterminado.
- Se excluyen por omisión: archivos del sistema, cachés, `node_modules`, `target`, `.git`, llaveros,
  perfiles de navegador, llaves (`.ssh`, `.gnupg`, `*.pem`, `*.key`) y lo que diga un
  `.iurefilesignore`.
- No se siguen enlaces simbólicos que salgan de la fuente.
- Los archivos «solo en línea» de OneDrive, iCloud o Drive se registran por nombre: leerlos los
  descargaría.

### 4.2 Unidades de IureDav y otras unidades de red

Leer un archivo de una unidad montada lo **descarga**. Por eso, en esas unidades:

- se indexan nombre, ruta, tamaño y fecha, a ritmo limitado; nunca el contenido;
- el contenido se busca en el servidor (`GET /api/search`) y se muestra en un grupo aparte, con aviso
  de que la consulta sale del equipo. Apagado hasta que el usuario lo active;
- las carpetas «sin conexión» de IureDav podrían indexarse completas, si IureDav informa cuáles son
  (cambio pequeño en este repositorio);
- consultar si están montadas va siempre en un hilo aparte: `iuredav_mounts` lee la carpeta y en red
  tarda segundos (ya congeló IureDesk una vez).

### 4.3 Dos pasadas

1. **Rápida:** nombre, ruta, tipo, tamaño, fecha. La app sirve desde que termina.
2. **Lenta:** texto, metadatos y miniatura, empezando por lo más reciente. Se pausa con batería, con
   el equipo ocupado o a mano, y continúa donde iba.

Después, solo cambios: vigilancia del sistema más un repaso periódico, porque los vigilantes pierden
eventos.

### 4.4 Identidad: que el vínculo sobreviva

Un vínculo no puede depender de la ruta. Cada archivo tiene un id propio y se reconoce, en orden, por:

1. ruta sin cambios;
2. identificador del sistema de archivos (inodo o *file ID*) y tamaño;
3. huella del contenido, si coincide con un archivo que acaba de desaparecer.

Si hay duda, se pregunta; nunca se pasa un vínculo a otro archivo en silencio. Un archivo borrado
conserva sus vínculos marcado como «no encontrado» y se puede relocalizar.

## 5. Buscar

Un solo cuadro, con filtros visibles y operadores al estilo de IureDesk:

```
contrato arrendamiento cliente:acme tipo:pdf despues:2026-01
```

- Operadores: `tipo:`, `nombre:`, `carpeta:`, `cliente:`, `proyecto:`, `contacto:`, `ticket:`,
  `etiqueta:`, `antes:`, `despues:`, `sin:vinculo`.
- Sin distinguir acentos ni mayúsculas.
- Cada resultado muestra el fragmento encontrado y por qué apareció.
- Vistas de lista densa y de cuadrícula con miniaturas; vista previa al lado.
- Búsquedas guardadas como carpetas inteligentes.
- Duplicados exactos agrupados, igual que Polydex agrupa los archivos de un mismo material.

**Por concepto:** al principio, etiquetas y sinónimos del usuario. En la fase 4, búsqueda por
significado con un modelo que corre en el equipo y se descarga solo con permiso.

## 6. Ligar

### 6.1 Sugerir sin enviar nada

1. IureFiles descarga el **catálogo** de la instancia: clientes, contactos, proyectos, tickets
   abiertos, leads y oportunidades. Solo lo que el usuario puede ver.
2. Compara en el equipo ese catálogo con el texto, el nombre y la ruta de cada archivo.
3. Muestra la sugerencia **con su motivo**. El usuario acepta, rechaza o elige otra entidad.

| Señal | Confianza |
|---|---|
| Número de proyecto o de ticket en el nombre o el texto | Alta |
| RFC (`tax_id`) o correo de un cliente o contacto en el texto | Alta |
| Carpeta donde la mayoría ya está ligada a la misma entidad | Alta |
| Razón social completa en el texto | Media |
| Nombre de persona en el texto | Baja: solo suma a otras |

Reglas:

- Nada se liga solo. Se puede aceptar en bloque por carpeta.
- Una regla de carpeta («todo lo de `Clientes/Acme` es de Acme») la crea el usuario.
- Un rechazo se recuerda.
- Se ignora lo que aparece en casi todos los archivos, como los datos del propio despacho.

### 6.2 Tres niveles, siempre distinguibles en pantalla

| Nivel | Qué sale del equipo |
|---|---|
| **Vínculo local** | Nada |
| **Registrar en Iurefficient** | Nombre, tipo, fecha y huella del archivo; no el contenido ni la ruta. Requiere §6.3. |
| **Subir copia** | El archivo completo, con confirmación |

Subir ya es posible con el conector: `upload_document`, `ticket_attach_document`,
`crm_attach_file`.

### 6.3 Lo que se pide al servidor

Según `iuredesk/docs/iurefficient-api.md` (basado en las versiones 4.111 a 4.114; **falta
confirmarlo contra la versión actual**):

1. **Referencias externas.** Hoy solo se ligan documentos subidos. IureDesk ya pidió `email-links`
   para correos; conviene **un solo recurso** para correos y archivos, con `targets` a caso, cliente,
   contacto, lead, oportunidad, ticket o tarea.
2. **Cambios incrementales** (`updated_since` y borrados) en contactos, clientes y leads. Hoy
   `GET /api/contacts` devuelve todo de una vez.
3. **Catálogo completo de proyectos y oportunidades**: en el conector, `cases` y `crm_list` aceptan
   límite pero no página.

Ninguno bloquea las fases 1 y 2. La fase 3 puede empezar solo con vínculos locales.

## 7. Integración con la suite

- **IureDesk:** en el panel de un correo, cliente o ticket, «Archivos en este equipo»; adjuntar desde
  ahí. Por MCP.
- **IureOCR:** los PDF sin texto se ofrecen para OCR. El texto reconocido se guarda en el índice; el
  original no se toca.
- **IureTranscribe:** las transcripciones junto a su audio cuentan como contenido de ese audio.
- **Asistentes de IA:** `iurefiles --mcp`, de solo lectura y **apagado por omisión**. Si el asistente
  es externo, lo que lea sale del equipo, y la pantalla lo dice.
- **Enlaces:** `iurefiles://buscar?q=…` e `iurefiles://entidad?…` solo abren o muestran.
- **Conector:** alta de `iurefiles` en el catálogo de apps (`AppId`).

## 8. Privacidad y seguridad

El índice concentra el texto de todos los documentos: es más delicado que cualquiera de ellos.

- Índice, miniaturas y vínculos **cifrados desde la primera versión**, con la llave en el llavero.
  Protege una copia o un disco robado; no protege de quien ya usa la sesión abierta.
- La carpeta del índice se marca para no entrar en respaldos ni en carpetas sincronizadas.
- «Olvidar esta carpeta» y «Borrar todo el índice», visibles y efectivos.
- Sin telemetría. Conexiones posibles: la instancia, GitHub (versiones) y descarga de modelos con
  permiso.
- Extractores en proceso aparte y sin red. Tamaños, profundidad y tiempo acotados.
- La app nunca abre un archivo del usuario para escribir; una prueba automática lo comprueba con
  huella y fecha antes y después de indexar.

## 9. Fases

### Fase 0 — Prototipo de línea de comandos

`iurefiles-cli indexar <carpeta>` y `buscar <texto>`, sin interfaz ni cifrado. **Solo se usa con una
carpeta de prueba o que no sea confidencial**, y el índice se borra al terminar.

Mide sobre un conjunto real: archivos por segundo en cada pasada, tamaño del índice contra el de los
documentos, porcentaje de archivos leídos por tipo, fallos del extractor y tiempo de respuesta.
Compara además las dos vías para texto de PDF.

**Continúa si:**

- extrae texto de al menos 95 % de los PDF con texto y de los DOCX, XLSX y PPTX sin contraseña;
- responde en menos de 100 ms con 100 000 archivos;
- el índice ocupa menos de 15 % de lo indexado;
- ningún archivo detiene el proceso.

Son objetivos iniciales, no mediciones.

### Fase 1 — Encontrar

Ventana, carpetas, dos pasadas, vigilancia, búsqueda con operadores, vista previa, miniaturas de
imágenes, HEIC y PDF, cifrado, exclusiones. Linux primero.

**Punto de decisión:** dos semanas de uso diario junto a Kensaku. Si no se prefiere IureFiles, se
abandona el buscador propio y se evalúa ofrecer solo los vínculos.

### Fase 2 — Organizar

Etiquetas, clientes, proyectos y contactos propios, vínculos que sobreviven a mover y renombrar,
búsquedas guardadas, duplicados, exportar los vínculos. Windows y macOS.

**Listo cuando:** en una prueba que mueve y renombra 1 000 archivos ligados, ninguno queda ligado a
otro archivo y al menos 99 % conserva su vínculo.

### Fase 3 — Ligar con Iurefficient

Catálogo, sugerencias con motivo, reglas por carpeta, subir copia, panel en IureDesk, MCP. Registrar
referencias si el servidor ya ofrece §6.3.

**Listo cuando:** en una muestra revisada a mano, al menos 90 % de las sugerencias de confianza alta
son correctas.

### Fase 4 — Ampliar

OCR en segundo plano, miniaturas de Office, búsqueda por significado, audio y video.

## 10. Riesgos

| Riesgo | Respuesta |
|---|---|
| Otra app que mantener | Fase 0 barata, punto de decisión tras la fase 1 y máximo reuso. |
| craft-libs cambia o se abandona | Commit fijo, trait propio, uso limitado a `extract`. |
| Texto de PDF deficiente | Se mide en la fase 0; IureOCR es la alternativa. |
| Sugerencias molestas | Solo confianza alta por omisión; el rechazo se recuerda. |
| Primera indexación pesada | Dos pasadas, pausas, recientes primero. |
| Formatos `.doc`, `.xls`, `.ppt` antiguos | Al principio solo por nombre; craft-libs tiene lectores que habría que evaluar. |
| Permisos de macOS y empaquetado en Flatpak o MSIX | Limitan leer carpetas; se validan al inicio de la fase 2. |

## 11. Decisiones del dueño

| # | Decisión | Recomendación |
|---|---|---|
| 1 | Nombre y repositorio | Repositorio propio; confirmar el nombre antes de crearlo |
| 2 | Licencia | Apache-2.0, como IureDesk e IureDav |
| 3 | Dónde vive el cifrado compartido | Crate nuevo extraído de `iuredesk-store` |
| 4 | Texto de PDF: `craft-pdf` (Rust puro) o IureOCR (pdfium) | Decidir con las cifras de la fase 0 |
| 5 | Recurso único de referencias externas en el servidor | Sí, antes de construir `email-links` |
| 6 | Sistema inicial | Linux, como IureDesk |

La fase 0 solo necesita la decisión 1 y una carpeta de prueba.
