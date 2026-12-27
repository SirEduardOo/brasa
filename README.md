# Brasa

Terminal para macOS escrita en Rust: ligera, con pestañas, paneles y un
asistente de IA que propone comandos pero nunca los ejecuta.

## Compilar e instalar

```sh
./empaquetar.sh              # crea dist/Brasa.app
./empaquetar.sh --instalar   # además la copia a ~/Applications
cargo test                   # pruebas
```

## Atajos

| Atajo | Acción |
|---|---|
| ⌘I | Pedir un comando a la IA |
| ⌘E | Explicar la selección o, si no hay, el texto visible |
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

## Asistente

Usa el programa `claude` (Claude Code) con tu sesión, sin herramientas ni acceso
a archivos. Lo que se envía:

- **⌘I**: tu petición y la ruta de la carpeta actual.
- **⌘E**: la selección o el texto visible del panel (hasta 12 000 caracteres).
  Revisa que no haya contraseñas o claves a la vista antes de usarlo.

El comando propuesto se inserta en la línea sin pulsar Intro. Los que ocupan
varias líneas solo se pueden copiar.

## Código

| Archivo | Contenido |
|---|---|
| `src/app.rs` | Ventana, pestañas, atajos y ratón |
| `src/pane.rs` | Shell, PTY y estado de cada panel |
| `src/render.rs`, `src/shader.wgsl` | Dibujado en GPU y atlas de glifos |
| `src/view.rs` | Qué se pinta: paneles, cursor y asistente |
| `src/layout.rs` | Árbol de paneles divididos |
| `src/keys.rs` | Traducción del teclado |
| `src/search.rs` | Búsqueda |
| `src/procs.rs` | Programas en ejecución y aviso al cerrar |
| `src/ai.rs` | Asistente |
| `src/config.rs` | Configuración |

La emulación de terminal es de `alacritty_terminal`, el motor de Alacritty.
