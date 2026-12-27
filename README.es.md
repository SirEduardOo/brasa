# Brasa

[English](README.md)

Terminal para macOS escrita en Rust: ligera, con pestañas, paneles, sugerencias
al escribir y un asistente de IA que propone comandos pero nunca los ejecuta.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/oscuro.png">
  <img src="docs/claro.png" alt="Ventana de Brasa: cada comando es un bloque, el que falló aparece en rojo y al escribir cd sale la lista de carpetas">
</picture>

- **Ligera.** Dibuja directamente con Metal. Recién abierta usa unos 47 MB de
  memoria en un Mac M3, y en reposo no gasta procesador.
- **Bloques.** Cada comando va con su salida, lo que tardó y si falló.
- **Sugerencias.** Continúa los comandos según tu historial y lista las carpetas
  tras `cd`.
- **Pestañas, paneles y búsqueda**, con tema claro y oscuro.
- **Asistente opcional** con Claude Code: propone un comando o explica un error.

Es un proyecto personal en sus primeras versiones, probado solo en un Mac con
Apple Silicon. La interfaz está en español.

## Compilar e instalar

No hay descarga ya compilada. Necesitas macOS 12 o posterior,
[Rust](https://rustup.rs) 1.88 o posterior y las herramientas de Xcode
(`xcode-select --install`).

```sh
git clone https://github.com/SirEduardOo/brasa.git
cd brasa
./empaquetar.sh              # crea dist/Brasa.app
./empaquetar.sh --instalar   # además la copia a ~/Applications
cargo test                   # pruebas
```

## Atajos

| Atajo | Acción |
|---|---|
| ⌘I | Pedir un comando a la IA |
| ⌘E | Explicar la selección, el bloque elegido o el último error |
| ⌘↑ / ⌘↓ | Ir al comando anterior / siguiente (⌘C copia su salida, esc lo suelta) |
| →, ⌘→ o ⌃E | Aceptar la sugerencia en gris (⌥→ solo una palabra) |
| Tab | Completar una carpeta o archivo; con lo demás completa zsh |
| ↑↓, ↵ y esc | Elegir en la lista de carpetas, insertar y cerrarla |
| ⌘F | Buscar en la pantalla y el historial (↑↓, ↵ o ⌘G para saltar) |
| ⌘T / ⌘W | Nueva pestaña / cerrar panel |
| ⌘D / ⇧⌘D | Dividir a la derecha / hacia abajo |
| ⌥⌘ + flechas | Cambiar de panel |
| ⌃⌘ + flechas | Cambiar el tamaño del panel |
| ⌘1…9, ⌃Tab, ⇧⌘←/→ | Cambiar de pestaña |
| ⌘C / ⌘V | Copiar / pegar |
| ⌘K | Limpiar pantalla e historial |
| ⌘+ / ⌘- / ⌘0 | Tamaño del texto |
| ⌘, | Abrir la configuración |
| ⌘ + clic | Abrir un enlace |
| ⇧ + arrastrar | Seleccionar cuando el programa usa el ratón |

## Configuración

`~/.config/brasa/config.toml`. Se crea al pulsar ⌘, y se aplica al volver a la
ventana. Las opciones están comentadas en `config.default.toml`.

El aspecto es claro u oscuro según el sistema; `appearance` lo fija y las
secciones `[light]` y `[dark]` cambian los colores de cada uno.

En zsh, Brasa pone su propio prompt (carpeta, rama de git y `❯`) solo si sigues
usando el de fábrica de macOS. No modifica tus archivos: carga `assets/zshenv.zsh` desde `~/Library/Application Support/Brasa`.
Para desactivarlo: `prompt = false`.

## Bloques

Cada comando forma un bloque con su salida. A la derecha aparecen el tiempo que
tardó y, si falló, el motivo y un botón para explicarlo. Al pasar el ratón por
un bloque se puede copiar su salida.

Dependen del prompt de Brasa: con uno propio, en otra shell o con
`prompt = false`, la terminal funciona igual pero sin bloques. Lo que se ejecuta
dentro de `ssh` o `tmux` cuenta como un solo comando.

## Sugerencias

Mientras escribes, Brasa muestra en gris cómo sigue el comando según tu
historial, con preferencia por lo que lanzaste en esa misma carpeta. Tras `cd`
aparece además la lista de carpetas: basta con parte del nombre, sin acentos ni
mayúsculas, y también salen las que ya visitaste en otros sitios. Con otros
comandos la lista se abre con Tab.

Nada se ejecuta solo y nada sale de tu Mac. Las carpetas visitadas se guardan en
`~/Library/Application Support/Brasa/carpetas`; el historial es el de zsh. Se
desactivan con `suggestions = false`, y necesitan zsh con `prompt = true`,
aunque el prompt sea el tuyo. No funcionan dentro de `ssh`.

## Asistente

Usa el programa `claude` (Claude Code) con tu sesión, sin herramientas ni acceso
a archivos. Lo que se envía:

- **⌘I**: tu petición y la ruta de la carpeta actual.
- **⌘E** y **Explicar error**: la selección o, si no hay, un comando con su
  salida y su código (el elegido o el último, si falló); si no, el texto visible.
  Son 12 000 caracteres como máximo.
  Revisa que no haya contraseñas o claves a la vista antes de usarlo.

El comando propuesto se inserta en la línea sin pulsar Intro. Los que ocupan
varias líneas solo se pueden copiar.

## Código

| Archivo | Contenido |
|---|---|
| `src/app.rs` | Ventana, pestañas, atajos y ratón |
| `src/pane.rs` | Shell, PTY y estado de cada panel |
| `src/render.rs` | Letras, formas y atlas de glifos |
| `src/suggest.rs` | Sugerencias del historial y lista de carpetas |
| `src/shape.rs` | Letras de otras escrituras y acentos sueltos, con CoreText |
| `src/gpu.rs`, `src/shader.metal` | Dibujado directo con Metal |
| `src/blocks.rs`, `assets/zshenv.zsh` | Bloques por comando y prompt de zsh |
| `src/view.rs` | Qué se pinta: paneles, cursor y asistente |
| `src/layout.rs` | Árbol de paneles divididos |
| `src/keys.rs` | Traducción del teclado |
| `src/search.rs` | Búsqueda |
| `src/procs.rs` | Programas en ejecución y aviso al cerrar |
| `src/macos.rs` | Botones de la ventana |
| `src/ai.rs` | Asistente |
| `src/config.rs` | Configuración |

La emulación de terminal es de `alacritty_terminal`, el motor de Alacritty.

## Licencia

[MIT](LICENSE).
