//! Configuración en `~/.config/brasa/config.toml`. Todo campo es opcional.

use std::path::PathBuf;
use std::time::SystemTime;

use alacritty_terminal::vte::ansi::Rgb;
use serde::Deserialize;

pub const DEFAULT_FILE: &str = include_str!("../config.default.toml");

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub font: String,
    pub font_size: f32,
    pub padding: f32,
    pub opacity: f32,
    pub scrollback: usize,
    pub shell: Option<String>,
    pub option_as_alt: bool,
    pub confirm_close: bool,
    pub ai: Ai,
    pub theme: Theme,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Ai {
    pub model: String,
    pub effort: String,
    pub claude_path: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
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
            font: "Menlo".into(),
            font_size: 13.0,
            padding: 10.0,
            opacity: 1.0,
            scrollback: 5000,
            shell: None,
            option_as_alt: false,
            confirm_close: true,
            ai: Ai::default(),
            theme: Theme::default(),
        }
    }
}

impl Default for Ai {
    fn default() -> Self {
        Self { model: "opus".into(), effort: "low".into(), claude_path: None }
    }
}

impl Default for Theme {
    fn default() -> Self {
        let h = |v: u32| Hex(Rgb { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 });
        Self {
            background: h(0x191614),
            foreground: h(0xe6ddd3),
            accent: h(0xf2784b),
            selection: h(0x4a3a31),
            normal: [0x2a2522, 0xe5604d, 0x9dbb6b, 0xe3b25b, 0x7fa6c9, 0xc58ab0, 0x7db8a8, 0xd8cec3].map(h),
            bright: [0x75695f, 0xff8068, 0xb7d684, 0xf7cb78, 0x9dc3e6, 0xdfa6cb, 0x9ad4c4, 0xfaf3ea].map(h),
        }
    }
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
                Ok(Hex(Rgb { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 }))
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
    c.padding = c.padding.clamp(0.0, 80.0);
    c.opacity = c.opacity.clamp(0.2, 1.0);
    c.scrollback = c.scrollback.min(100_000);
    Ok(c)
}

/// Sin archivo se usan los valores por defecto; un archivo con errores se informa.
pub fn load() -> Result<Config, String> {
    match std::fs::read_to_string(path()) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e.to_string()),
    }
}

/// Abre el archivo en el editor por defecto y lo crea antes si no existe.
pub fn open_in_editor() -> std::io::Result<()> {
    let p = path();
    if !p.exists() {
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
    fn default_file_matches_builtin_defaults() {
        let file = parse(DEFAULT_FILE).unwrap();
        assert_eq!(format!("{file:?}"), format!("{:?}", Config::default()));
    }

    #[test]
    fn partial_and_invalid() {
        let c = parse("font_size = 15\n[theme]\naccent = \"#00ff00\"").unwrap();
        assert_eq!(c.font_size, 15.0);
        assert_eq!(c.theme.accent.0, Rgb { r: 0, g: 255, b: 0 });
        assert_eq!(c.font, "Menlo");
        assert!(parse("[theme]\naccent = \"rojo\"").is_err());
        assert!(parse("fuente = \"x\"").is_err());
    }
}
