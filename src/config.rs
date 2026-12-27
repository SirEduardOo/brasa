//! Configuración en `~/.config/brasa/config.toml`. Todo campo es opcional.

use std::path::PathBuf;
use std::time::SystemTime;

use alacritty_terminal::vte::ansi::Rgb;
use serde::Deserialize;

pub const DEFAULT_FILE: &str = include_str!("../config.default.toml");
/// Archivo de fábrica de la versión 0.1, con todos los valores escritos. Si
/// sigue intacto no es una elección del usuario y no debe fijar el aspecto.
const V1_FILE: &str = include_str!("../assets/config.v1.toml");

#[derive(Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Auto,
    Light,
    Dark,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Cursor {
    Beam,
    Block,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub appearance: Appearance,
    pub font: String,
    pub font_size: f32,
    pub line_height: f32,
    pub cursor: Cursor,
    pub padding: f32,
    pub opacity: f32,
    pub scrollback: usize,
    pub shell: Option<String>,
    pub option_as_alt: bool,
    pub confirm_close: bool,
    pub prompt: bool,
    pub suggestions: bool,
    pub ai: Ai,
    #[serde(deserialize_with = "light")]
    pub light: Theme,
    #[serde(deserialize_with = "dark")]
    pub dark: Theme,
    /// El tema en uso, elegido entre los dos anteriores.
    #[serde(skip)]
    pub theme: Theme,
}

impl Config {
    pub fn use_theme(&mut self, system_dark: bool) {
        let dark = match self.appearance {
            Appearance::Auto => system_dark,
            other => other == Appearance::Dark,
        };
        self.theme = if dark { self.dark.clone() } else { self.light.clone() };
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Ai {
    pub model: String,
    pub effort: String,
    pub claude_path: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Theme {
    pub background: Hex,
    pub foreground: Hex,
    pub accent: Hex,
    pub selection: Hex,
    pub normal: [Hex; 8],
    pub bright: [Hex; 8],
}

impl Default for Config {
    fn default() -> Self {
        Self {
            appearance: Appearance::Auto,
            font: "SF Mono".into(),
            font_size: 13.0,
            line_height: 1.25,
            cursor: Cursor::Beam,
            padding: 16.0,
            opacity: 1.0,
            scrollback: 5000,
            shell: None,
            option_as_alt: false,
            confirm_close: true,
            prompt: true,
            suggestions: true,
            ai: Ai::default(),
            light: Theme::light(),
            dark: Theme::dark(),
            theme: Theme::dark(),
        }
    }
}

impl Default for Ai {
    fn default() -> Self {
        Self { model: "opus".into(), effort: "low".into(), claude_path: None }
    }
}

const fn hex(v: u32) -> Hex {
    Hex(Rgb { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 })
}

impl Theme {
    pub fn light() -> Self {
        Self {
            background: hex(0xffffff),
            foreground: hex(0x171717),
            accent: hex(0xe5532d),
            selection: hex(0xdbe4ee),
            normal: [0x171717, 0xc4291c, 0x1a7f4b, 0x8a5a00, 0x0060c7, 0x7a3fc4, 0x0b7480, 0x666666].map(hex),
            bright: [0x737373, 0xd93a2c, 0x15803d, 0x996300, 0x0b6fe0, 0x8f52dd, 0x0a7f8c, 0x3d3d3d].map(hex),
        }
    }

    pub fn dark() -> Self {
        Self {
            background: hex(0x121212),
            foreground: hex(0xededed),
            accent: hex(0xff7a52),
            selection: hex(0x3a4048),
            normal: [0x2a2a2a, 0xff6b61, 0x62c98d, 0xe5b567, 0x6cb0ff, 0xc99bf5, 0x5cc8c8, 0xcfcfcf].map(hex),
            bright: [0x8a8a8a, 0xff8f87, 0x84dca9, 0xf5cd86, 0x95c7ff, 0xdcb9ff, 0x84dede, 0xffffff].map(hex),
        }
    }
}

/// Lo que el usuario cambia de un tema; el resto conserva su valor.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Changes {
    background: Option<Hex>,
    foreground: Option<Hex>,
    accent: Option<Hex>,
    selection: Option<Hex>,
    normal: Option<[Hex; 8]>,
    bright: Option<[Hex; 8]>,
}

fn light<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Theme, D::Error> {
    changed(Theme::light(), d)
}

fn dark<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Theme, D::Error> {
    changed(Theme::dark(), d)
}

fn changed<'de, D: serde::Deserializer<'de>>(base: Theme, d: D) -> Result<Theme, D::Error> {
    let c = Changes::deserialize(d)?;
    Ok(Theme {
        background: c.background.unwrap_or(base.background),
        foreground: c.foreground.unwrap_or(base.foreground),
        accent: c.accent.unwrap_or(base.accent),
        selection: c.selection.unwrap_or(base.selection),
        normal: c.normal.unwrap_or(base.normal),
        bright: c.bright.unwrap_or(base.bright),
    })
}

/// Color escrito como `"#rrggbb"`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hex(pub Rgb);

impl<'de> Deserialize<'de> for Hex {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let digits = s.strip_prefix('#').unwrap_or(&s);
        match u32::from_str_radix(digits, 16) {
            Ok(v) if digits.len() == 6 => {
                Ok(hex(v))
            },
            _ => Err(serde::de::Error::custom(format!("color inválido {s:?}, usa \"#rrggbb\""))),
        }
    }
}

pub fn path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join(".config/brasa/config.toml")
}

pub fn modified() -> Option<SystemTime> {
    std::fs::metadata(path()).and_then(|m| m.modified()).ok()
}

pub fn parse(text: &str) -> Result<Config, String> {
    let mut c: Config = toml::from_str(text).map_err(|e| e.to_string())?;
    c.font_size = c.font_size.clamp(6.0, 72.0);
    c.line_height = c.line_height.clamp(1.0, 2.0);
    c.padding = c.padding.clamp(0.0, 80.0);
    c.opacity = c.opacity.clamp(0.2, 1.0);
    c.scrollback = c.scrollback.min(100_000);
    Ok(c)
}

/// Sin archivo se usan los valores por defecto; un archivo con errores se informa.
pub fn load() -> Result<Config, String> {
    match std::fs::read_to_string(path()) {
        Ok(text) if text == V1_FILE => Ok(Config::default()),
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e.to_string()),
    }
}

/// Abre el archivo en el editor por defecto y lo crea antes si no existe.
pub fn open_in_editor() -> std::io::Result<()> {
    let p = path();
    if std::fs::read_to_string(&p).map_or(!p.exists(), |t| t == V1_FILE) {
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(&p, DEFAULT_FILE)?;
    }
    std::process::Command::new("/usr/bin/open").arg("-t").arg(&p).spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_documents_builtin_defaults() {
        let same = |text: &str| {
            assert_eq!(format!("{:?}", parse(text).unwrap()), format!("{:?}", Config::default()));
        };
        same(DEFAULT_FILE);
        // Los valores comentados tienen que ser los reales.
        let active: Vec<_> = DEFAULT_FILE
            .lines()
            .filter(|l| !l.starts_with("#shell") && !l.starts_with("#claude_path"))
            .map(|l| l.strip_prefix('#').filter(|r| !r.starts_with(' ')).unwrap_or(l))
            .collect();
        assert!(active.iter().any(|l| l.starts_with("font_size")));
        same(&active.join("\n"));
    }

    #[test]
    fn partial_and_invalid() {
        let mut c = parse("font_size = 15\n[light]\naccent = \"#00ff00\"").unwrap();
        assert_eq!(c.font_size, 15.0);
        assert_eq!(c.light.accent, hex(0x00ff00));
        assert_eq!(c.light.background, Theme::light().background);
        assert_eq!(c.dark.accent, Theme::dark().accent);
        c.use_theme(false);
        assert_eq!(c.theme.accent, hex(0x00ff00));
        c.use_theme(true);
        assert_eq!(c.theme.background, Theme::dark().background);
        c.appearance = Appearance::Light;
        c.use_theme(true);
        assert_eq!(c.theme.background, Theme::light().background);
        assert!(parse("[dark]\naccent = \"rojo\"").is_err());
        assert!(parse("fuente = \"x\"").is_err());
    }
}
