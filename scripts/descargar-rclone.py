#!/usr/bin/env python3
"""Descarga los binarios de rclone que se empaquetan con la aplicacion.

Se fija una version concreta a proposito: el comportamiento de los flags del VFS
cambia entre versiones, y no queremos que la unidad se comporte distinto segun lo
que el usuario tenga instalado.

Tauri espera los binarios externos nombrados con el triple del objetivo, asi que
se guardan como `src-tauri/binaries/iuredav-rclone-<triple>[.exe]`.

El nombre no es "rclone" a proposito: el .deb instala los binarios externos en
/usr/bin, y ahi chocaria con el paquete `rclone` de la distribucion. dpkg se
niega a sobrescribir un fichero de otro paquete, asi que la instalacion fallaria
en cualquier maquina que ya tenga rclone.

    python3 scripts/descargar-rclone.py              # solo el de esta maquina
    python3 scripts/descargar-rclone.py --todos      # los de las tres plataformas
"""
import argparse
import io
import os
import platform
import stat
import sys
import urllib.request
import zipfile
from pathlib import Path

VERSION = "1.75.1"
# Nombre propio para no colisionar con el rclone del sistema al instalar.
NOMBRE = "iuredav-rclone"
# Dos origenes del MISMO zip. El primero es el oficial; el segundo, las releases
# de GitHub de rclone, que publican los mismos archivos. Hacen falta los dos: el
# 1-dic-2026 downloads.rclone.org empezo a contestar 403 al User-Agent por
# omision de Python, y todos los builds de la release se cayeron en este paso.
ORIGENES = [
    f"https://downloads.rclone.org/v{VERSION}",
    f"https://github.com/rclone/rclone/releases/download/v{VERSION}",
]
# Nombre propio y no el de urllib, que es el que el sitio de rclone bloquea.
USER_AGENT = "iuredav-build (+https://github.com/ellaguno/iuredav)"
DESTINO = Path(__file__).resolve().parent.parent / "src-tauri" / "binaries"

# triple de Rust -> (nombre del zip de rclone, sufijo del ejecutable)
OBJETIVOS = {
    "x86_64-unknown-linux-gnu":  (f"rclone-v{VERSION}-linux-amd64",   ""),
    "aarch64-unknown-linux-gnu": (f"rclone-v{VERSION}-linux-arm64",   ""),
    "x86_64-apple-darwin":       (f"rclone-v{VERSION}-osx-amd64",     ""),
    "aarch64-apple-darwin":      (f"rclone-v{VERSION}-osx-arm64",     ""),
    "x86_64-pc-windows-msvc":    (f"rclone-v{VERSION}-windows-amd64", ".exe"),
}


def triple_local() -> str:
    m = platform.machine().lower()
    arch = "aarch64" if m in ("arm64", "aarch64") else "x86_64"
    if sys.platform.startswith("linux"):
        return f"{arch}-unknown-linux-gnu"
    if sys.platform == "darwin":
        return f"{arch}-apple-darwin"
    if sys.platform.startswith("win"):
        return "x86_64-pc-windows-msvc"
    raise SystemExit(f"plataforma no contemplada: {sys.platform}")


def universal(destino: Path) -> Path:
    """Une los dos rclone de macOS en un binario universal con `lipo`.

    Tauri, al construir para `universal-apple-darwin`, espera el binario externo
    ya unido: no combina el de Intel y el de Apple Silicon por su cuenta. Se hace
    asi —y no dos .dmg— porque los runners Intel de GitHub estan siendo retirados
    y llevan horas sin arrancar, y ademas un solo instalador para cualquier Mac es
    mejor para quien lo descarga.
    """
    salida = destino / f"{NOMBRE}-universal-apple-darwin"
    if salida.exists():
        print(f"  ya estaba: {salida.name}")
        return salida

    partes = [descargar("x86_64-apple-darwin"), descargar("aarch64-apple-darwin")]
    import shutil
    import subprocess

    if not shutil.which("lipo"):
        raise SystemExit("hace falta `lipo`, que solo existe en macOS")

    subprocess.run(["lipo", "-create", "-output", str(salida), *map(str, partes)], check=True)
    salida.chmod(salida.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    print(f"  unido: {salida.name} ({salida.stat().st_size // 1024 // 1024} MB)")
    return salida


def descargar(triple: str) -> Path:
    carpeta, sufijo = OBJETIVOS[triple]
    salida = DESTINO / f"{NOMBRE}-{triple}{sufijo}"
    if salida.exists():
        print(f"  ya estaba: {salida.name}")
        return salida

    datos = None
    for base in ORIGENES:
        url = f"{base}/{carpeta}.zip"
        print(f"  descargando {url}")
        try:
            peticion = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
            with urllib.request.urlopen(peticion, timeout=180) as r:
                datos = r.read()
            break
        except Exception as e:  # el siguiente origen tiene el mismo archivo
            print(f"  fallo ({e}); se prueba el siguiente origen")
    if datos is None:
        raise SystemExit(f"no se pudo descargar {carpeta}.zip de ningun origen")

    with zipfile.ZipFile(io.BytesIO(datos)) as z:
        nombre = f"{carpeta}/rclone{sufijo}"
        salida.write_bytes(z.read(nombre))

    if not sufijo:  # en Unix hay que devolverle el bit de ejecucion
        salida.chmod(salida.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    print(f"  escrito: {salida.name} ({salida.stat().st_size // 1024 // 1024} MB)")
    return salida


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--todos", action="store_true", help="descarga los de todas las plataformas")
    ap.add_argument("--objetivo", help="un triple concreto")
    args = ap.parse_args()

    DESTINO.mkdir(parents=True, exist_ok=True)
    if args.todos:
        objetivos = list(OBJETIVOS)
    elif args.objetivo:
        objetivos = [args.objetivo]
    else:
        objetivos = [triple_local()]

    print(f"rclone v{VERSION} -> {DESTINO}")
    for t in objetivos:
        if t == "universal-apple-darwin":
            universal(DESTINO)
        elif t in OBJETIVOS:
            descargar(t)
        else:
            raise SystemExit(f"objetivo desconocido: {t}")


if __name__ == "__main__":
    main()
