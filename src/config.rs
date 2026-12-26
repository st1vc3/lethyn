//! Settings from $XDG_CONFIG_HOME/lethyn/lethyn.yml, ~/.config/lethyn/lethyn.yml when that isn't
//! set (colours, transparency, editor, graph, export).
//!
//! Every setting is optional. Unknown keys and bad values are reported with their place in the
//! file, so a typo never silently does nothing.
//!
//! `theme:` names a second file holding only colours (`colors:` and `graph.folder_colors`), such
//! as one a theming tool writes. Its colours come first and the settings file's own go on top.
//! [`Watch`] tells when either file changes, so a running lethyn can take the new colours.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use yaml_rust2::{Yaml, YamlLoader};

use crate::theme::{COLOR_NAMES, Rgb, Theme};

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

/// How the editor shows Markdown. F3 goes to the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    /// the Markdown as it is written, highlighted
    Raw,
    /// rendered as you type, except on the line being edited (Obsidian's live preview)
    Live,
    /// raw on the left, rendered on the right
    Split,
}

impl ViewMode {
    pub const ALL: [ViewMode; 3] = [ViewMode::Raw, ViewMode::Live, ViewMode::Split];

    /// As written in the settings file.
    pub fn name(self) -> &'static str {
        match self {
            ViewMode::Raw => "raw",
            ViewMode::Live => "live",
            ViewMode::Split => "split",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ViewMode::Raw => "raw Markdown",
            ViewMode::Live => "live preview",
            ViewMode::Split => "side by side",
        }
    }

    /// For the F3 picker.
    pub fn title(self) -> &'static str {
        match self {
            ViewMode::Raw => "Raw",
            ViewMode::Live => "Live preview",
            ViewMode::Split => "Side by side",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            ViewMode::Raw => "Markdown as written",
            ViewMode::Live => "renders as you type",
            ViewMode::Split => "raw | rendered",
        }
    }

    /// "raw, live or split"
    pub fn names() -> String {
        let names: Vec<_> = ViewMode::ALL.iter().map(|m| m.name()).collect();
        format!("{} or {}", names[..names.len() - 1].join(", "), names[names.len() - 1])
    }

    pub fn from_name(name: &str) -> Option<ViewMode> {
        ViewMode::ALL.into_iter().find(|m| m.name() == name)
    }

    pub fn next(self) -> ViewMode {
        let i = ViewMode::ALL.iter().position(|&m| m == self).unwrap();
        ViewMode::ALL[(i + 1) % ViewMode::ALL.len()]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub theme: Theme,
    /// editor text column, in cells
    pub max_width: usize,
    /// s after the last keystroke
    pub autosave: f64,
    /// vim-style modal editing
    pub vim: bool,
    /// how Markdown is shown
    pub view: ViewMode,
    pub fps: f64,
    pub labels: bool,
    pub color_folders: bool,
    /// the graph's dots, times their usual size
    pub dot_size: f64,
    /// None: ~/Pictures
    pub export_dir: Option<PathBuf>,
    pub gif_fps: u32,
    pub gif_max_width: u32,
    pub gif_max_seconds: f64,
    /// the file this came from
    pub path: Option<PathBuf>,
    /// the colours file named by `theme:`, read under the settings file's own colours
    pub theme_file: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            theme: Theme::default(),
            max_width: 92,
            autosave: 1.5,
            vim: true,
            view: ViewMode::Raw,
            fps: 60.0,
            labels: true,
            color_folders: true,
            dot_size: 1.0,
            export_dir: None,
            gif_fps: 30,
            gif_max_width: 960,
            gif_max_seconds: 60.0,
            path: None,
            theme_file: None,
        }
    }
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// `~/x` -> `$HOME/x`, like Python's `Path.expanduser`.
pub fn expand_user(path: &Path) -> PathBuf {
    match path.to_str() {
        Some("~") => home(),
        Some(s) if s.starts_with("~/") => home().join(&s[2..]),
        _ => path.to_path_buf(),
    }
}

/// lethyn's folder under an XDG base directory: `$VAR/lethyn`, or `~/<fallback>/lethyn` when the
/// variable is unset, empty or relative (the XDG spec says to ignore a relative one).
pub fn xdg_dir(var: &str, fallback: &str) -> PathBuf {
    xdg_base(std::env::var(var).ok().as_deref(), fallback).join("lethyn")
}

fn xdg_base(value: Option<&str>, fallback: &str) -> PathBuf {
    match value.map(|s| expand_user(Path::new(s))) {
        Some(p) if p.is_absolute() => p,
        _ => home().join(fallback),
    }
}

pub fn default_path() -> PathBuf {
    let folder = xdg_dir("XDG_CONFIG_HOME", ".config");
    for name in ["lethyn.yml", "lethyn.yaml"] {
        if folder.join(name).exists() {
            return folder.join(name);
        }
    }
    folder.join("lethyn.yml")
}

/// The path with the home folder written as `~`.
pub fn tilde(path: &Path) -> String {
    let home = home();
    let (h, p) = (home.to_string_lossy(), path.to_string_lossy());
    if p == h || p.starts_with(&format!("{h}/")) { format!("~{}", &p[h.len()..]) } else { p.into_owned() }
}

/// The settings file `load` reads: `path`, else $LETHYN_CONFIG, else the default location; and
/// whether it was asked for (and so must exist).
pub fn settings_path(path: Option<&Path>) -> (PathBuf, bool) {
    let explicit = path.map(Path::to_path_buf).or_else(|| match std::env::var("LETHYN_CONFIG") {
        Ok(s) if !s.is_empty() => Some(PathBuf::from(s)),
        _ => None,
    });
    (expand_user(&explicit.clone().unwrap_or_else(default_path)), explicit.is_some())
}

/// `path` (or $LETHYN_CONFIG) must exist; the default location may be missing, and so may the
/// file `theme:` names (a theming tool may not have written it yet).
pub fn load(path: Option<&Path>) -> Result<Config, ConfigError> {
    let (path, explicit) = settings_path(path);
    let name = tilde(&path);
    if !path.exists() {
        if explicit {
            return Err(ConfigError(format!("{name}: no such file")));
        }
        return Ok(Config::default());
    }
    let data = read_yaml(&path)?;
    let theme_file = file(&data["theme"]).ok();
    let base = match &theme_file {
        Some(file) if file.exists() => theme_from(file)?,
        _ => Theme::default(),
    };
    let cfg = parse_onto(&data, base).map_err(|e| ConfigError(format!("{name}: {e}")))?;
    Ok(Config { path: Some(path), theme_file, ..cfg })
}

fn read_yaml(path: &Path) -> Result<Yaml, ConfigError> {
    let name = tilde(path);
    let bytes = std::fs::read(path).map_err(|e| ConfigError(format!("{name}: {e}")))?;
    let text = String::from_utf8(bytes).map_err(|e| ConfigError(format!("{name}: {e}")))?;
    let docs = YamlLoader::load_from_str(&text)
        .map_err(|e| ConfigError(format!("{name} (line {}): not valid YAML: {}", e.marker().line(), e.info())))?;
    Ok(docs.into_iter().next().unwrap_or(Yaml::Null))
}

/// The colours of a theme file: the settings file's `colors:` and `graph.folder_colors`, and
/// nothing else.
fn theme_from(path: &Path) -> Result<Theme, ConfigError> {
    let name = tilde(path);
    let data = read_yaml(path)?;
    let mut errors = Vec::new();
    for (key, value) in mapping(&data, "the file", &mut errors) {
        match key_str(key).as_str() {
            "colors" => {}
            "graph" => {
                for (name, _) in mapping(value, "graph", &mut errors) {
                    let name = key_str(name);
                    if name != "folder_colors" {
                        errors.push(format!(
                            "graph.{name}: a theme file holds only colours (colors, graph.folder_colors)"
                        ));
                    }
                }
            }
            other => errors.push(format!("{other}: a theme file holds only colours (colors, graph.folder_colors)")),
        }
    }
    if !errors.is_empty() {
        return Err(ConfigError(format!("{name}: invalid theme:\n  {}", errors.join("\n  "))));
    }
    let cfg = parse(&data).map_err(|e| ConfigError(format!("{name}: {e}")))?;
    Ok(cfg.theme)
}

/// Tells when files change: their modification time and size, checked on demand. A file that
/// appears or goes counts as a change.
#[derive(Debug, Default)]
pub struct Watch {
    files: Vec<(PathBuf, Option<(SystemTime, u64)>)>,
}

impl Watch {
    pub fn new(paths: impl IntoIterator<Item = PathBuf>) -> Watch {
        Watch { files: paths.into_iter().map(|p| (p.clone(), stamp(&p))).collect() }
    }

    /// Whether any file changed since the last call (or since `new`).
    pub fn changed(&mut self) -> bool {
        let mut changed = false;
        for (path, seen) in &mut self.files {
            let now = stamp(path);
            if now != *seen {
                *seen = now;
                changed = true;
            }
        }
        changed
    }
}

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// A value as Python would print it in an error message.
fn repr(v: &Yaml) -> String {
    match v {
        Yaml::String(s) => {
            if s.contains('\'') && !s.contains('"') {
                format!("\"{s}\"")
            } else {
                format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
            }
        }
        Yaml::Integer(i) => i.to_string(),
        Yaml::Real(s) => match s.parse::<f64>() {
            Ok(f) if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e16 => format!("{f:.1}"),
            Ok(f) if f.is_finite() => f.to_string(),
            Ok(f) if f.is_nan() => "nan".into(),
            Ok(f) => (if f > 0.0 { "inf" } else { "-inf" }).into(),
            Err(_) => s.clone(),
        },
        Yaml::Boolean(b) => (if *b { "True" } else { "False" }).into(),
        Yaml::Null | Yaml::BadValue | Yaml::Alias(_) => "None".into(),
        Yaml::Array(a) => format!("[{}]", a.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Yaml::Hash(h) => {
            let items: Vec<String> = h.iter().map(|(k, v)| format!("{}: {}", repr(k), repr(v))).collect();
            format!("{{{}}}", items.join(", "))
        }
    }
}

/// A mapping key as text (Python's `str(key)`).
fn key_str(k: &Yaml) -> String {
    match k {
        Yaml::String(s) => s.clone(),
        other => repr(other),
    }
}

fn parse_hex(s: &str) -> Option<Rgb> {
    let h = s.strip_prefix('#').unwrap_or(s);
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let h: String = match h.len() {
        3 => h.chars().flat_map(|c| [c, c]).collect(),
        6 => h.to_string(),
        _ => return None,
    };
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// A colour: "#rrggbb", "#rgb" or [r, g, b]; "none" (None) only where `allow_none`.
pub fn color(v: &Yaml, allow_none: bool) -> Result<Option<Rgb>, String> {
    if let Yaml::String(s) = v {
        let s = s.trim();
        if allow_none && s.eq_ignore_ascii_case("none") {
            return Ok(None);
        }
        if let Some(c) = parse_hex(s) {
            return Ok(Some(c));
        }
    }
    if let Yaml::Array(a) = v
        && a.len() == 3
    {
        let parts: Vec<u8> = a
            .iter()
            .filter_map(|c| match c {
                Yaml::Integer(i) if (0..=255).contains(i) => Some(*i as u8),
                _ => None,
            })
            .collect();
        if parts.len() == 3 {
            return Ok(Some([parts[0], parts[1], parts[2]]));
        }
    }
    if matches!(v, Yaml::Null) {
        return Err("no value; put hex colours in quotes, like \"#8a5cf5\"".into());
    }
    let hint = if allow_none { ", or \"none\" for the window background" } else { "" };
    Err(format!("expected a colour like \"#8a5cf5\" or [138, 92, 245]{hint}, got {}", repr(v)))
}

pub fn hex_color(c: Option<Rgb>) -> String {
    match c {
        None => "none".into(),
        Some([r, g, b]) => format!("#{r:02x}{g:02x}{b:02x}"),
    }
}

fn boolean(v: &Yaml) -> Result<bool, String> {
    match v {
        Yaml::Boolean(b) => Ok(*b),
        _ => Err(format!("expected true or false, got {}", repr(v))),
    }
}

fn view_mode(v: &Yaml) -> Result<ViewMode, String> {
    match v {
        Yaml::String(s) if ViewMode::from_name(s.trim()).is_some() => Ok(ViewMode::from_name(s.trim()).unwrap()),
        _ => Err(format!("expected {}, got {}", ViewMode::names(), repr(v))),
    }
}

fn number(v: &Yaml, lo: f64, hi: f64, integer: bool) -> Result<f64, String> {
    let x = match v {
        Yaml::Integer(i) => Some(*i as f64),
        Yaml::Real(s) if !integer => s.parse::<f64>().ok(),
        _ => None,
    };
    match x {
        Some(x) if lo <= x && x <= hi => Ok(x),
        _ => {
            let kind = if integer { "a whole number" } else { "a number" };
            Err(format!("expected {kind} from {lo} to {hi}, got {}", repr(v)))
        }
    }
}

fn file(v: &Yaml) -> Result<PathBuf, String> {
    match v {
        Yaml::String(s) if !s.trim().is_empty() => Ok(expand_user(Path::new(s.trim()))),
        _ => Err(format!("expected a file path, got {}", repr(v))),
    }
}

fn folder(v: &Yaml) -> Result<PathBuf, String> {
    match v {
        Yaml::String(s) if !s.trim().is_empty() => Ok(expand_user(Path::new(s.trim()))),
        _ => Err(format!("expected a folder path, got {}", repr(v))),
    }
}

fn palette(v: &Yaml) -> Result<Vec<Rgb>, String> {
    let Yaml::Array(items) = v else { return Err("expected a list of colours".into()) };
    if items.is_empty() {
        return Err("expected a list of colours".into());
    }
    items
        .iter()
        .enumerate()
        .map(|(i, c)| match color(c, false) {
            Ok(c) => Ok(c.expect("not optional")),
            Err(e) => Err(format!("item {}: {e}", i + 1)),
        })
        .collect()
}

type Setter = fn(&Yaml, &mut Config) -> Result<(), String>;

/// Config file sections: key -> how to read it into the Config.
const SECTIONS: &[(&str, &[(&str, Setter)])] = &[
    (
        "editor",
        &[
            ("max_width", |v, c| {
                c.max_width = number(v, 20.0, 1000.0, true)? as usize;
                Ok(())
            }),
            ("autosave", |v, c| {
                c.autosave = number(v, 0.1, 3600.0, false)?;
                Ok(())
            }),
            ("vim", |v, c| {
                c.vim = boolean(v)?;
                Ok(())
            }),
            ("view", |v, c| {
                c.view = view_mode(v)?;
                Ok(())
            }),
        ],
    ),
    (
        "graph",
        &[
            ("fps", |v, c| {
                c.fps = number(v, 1.0, 240.0, false)?;
                Ok(())
            }),
            ("labels", |v, c| {
                c.labels = boolean(v)?;
                Ok(())
            }),
            ("color_folders", |v, c| {
                c.color_folders = boolean(v)?;
                Ok(())
            }),
            ("dot_size", |v, c| {
                c.dot_size = number(v, 0.25, 4.0, false)?;
                Ok(())
            }),
            ("folder_colors", |v, c| {
                c.theme.folder_colors = palette(v)?;
                Ok(())
            }),
        ],
    ),
    (
        "export",
        &[
            ("folder", |v, c| {
                c.export_dir = Some(folder(v)?);
                Ok(())
            }),
            ("gif_fps", |v, c| {
                c.gif_fps = number(v, 1.0, 60.0, true)? as u32;
                Ok(())
            }),
            ("gif_max_width", |v, c| {
                c.gif_max_width = number(v, 64.0, 8192.0, true)? as u32;
                Ok(())
            }),
            ("gif_max_seconds", |v, c| {
                c.gif_max_seconds = number(v, 1.0, 3600.0, false)?;
                Ok(())
            }),
        ],
    ),
];

fn top_keys() -> Vec<&'static str> {
    let mut keys = vec!["theme", "transparent", "colors"];
    keys.extend(SECTIONS.iter().map(|(name, _)| *name));
    keys
}

fn unknown(key: &str, known: &[&str], prefix: &str) -> String {
    let hint = match close_match(key, known) {
        Some(near) => format!(" (did you mean {prefix}{near}?)"),
        None => format!(" (known: {})", known.join(", ")),
    };
    format!("{prefix}{key}: unknown setting{hint}")
}

fn mapping<'a>(v: &'a Yaml, place: &str, errors: &mut Vec<String>) -> Vec<(&'a Yaml, &'a Yaml)> {
    match v {
        Yaml::Null => vec![],
        Yaml::Hash(h) => h.iter().collect(),
        other => {
            errors.push(format!("{place}: expected a section of settings, got {}", repr(other)));
            vec![]
        }
    }
}

/// Settings from the YAML document; all problems are reported at once.
pub fn parse(data: &Yaml) -> Result<Config, ConfigError> {
    parse_onto(data, Theme::default())
}

/// Settings from the YAML document, its colours over `base`.
fn parse_onto(data: &Yaml, base: Theme) -> Result<Config, ConfigError> {
    let mut errors = Vec::new();
    let mut cfg = Config { theme: base, ..Config::default() };
    let top = top_keys();
    for (key, value) in mapping(data, "the file", &mut errors) {
        let key = key_str(key);
        match key.as_str() {
            "theme" => {
                if let Err(e) = file(value) {
                    errors.push(format!("theme: {e}"));
                }
            }
            "transparent" => match boolean(value) {
                Ok(b) => cfg.theme.transparent = b,
                Err(e) => errors.push(format!("transparent: {e}")),
            },
            "colors" => {
                for (name, c) in mapping(value, "colors", &mut errors) {
                    let name = key_str(name);
                    if !COLOR_NAMES.contains(&name.as_str()) {
                        errors.push(unknown(&name, COLOR_NAMES, "colors."));
                        continue;
                    }
                    match color(c, Theme::is_optional_background(&name)) {
                        Ok(c) => {
                            cfg.theme.set_color(&name, c);
                        }
                        Err(e) => errors.push(format!("colors.{name}: {e}")),
                    }
                }
            }
            _ => {
                let Some((_, section)) = SECTIONS.iter().find(|(name, _)| *name == key) else {
                    errors.push(unknown(&key, &top, ""));
                    continue;
                };
                let known: Vec<&str> = section.iter().map(|(n, _)| *n).collect();
                for (name, v) in mapping(value, &key, &mut errors) {
                    let name = key_str(name);
                    match section.iter().find(|(n, _)| *n == name) {
                        None => errors.push(unknown(&name, &known, &format!("{key}."))),
                        Some((_, set)) => {
                            if let Err(e) = set(v, &mut cfg) {
                                errors.push(format!("{key}.{name}: {e}"));
                            }
                        }
                    }
                }
            }
        }
    }
    if errors.is_empty() { Ok(cfg) } else { Err(ConfigError(format!("invalid settings:\n  {}", errors.join("\n  ")))) }
}

/// Python's `difflib.get_close_matches(word, possibilities, n=1, cutoff=0.6)`.
fn close_match<'a>(word: &str, possibilities: &[&'a str]) -> Option<&'a str> {
    let w: Vec<char> = word.chars().collect();
    let mut best: Option<(f64, &str)> = None;
    for &p in possibilities {
        let x: Vec<char> = p.chars().collect();
        let total = w.len() + x.len();
        if total == 0 {
            continue;
        }
        let ratio = 2.0 * matching_chars(&x, &w) as f64 / total as f64;
        if ratio >= 0.6 && best.is_none_or(|(r, b)| (ratio, p) > (r, b)) {
            best = Some((ratio, p));
        }
    }
    best.map(|(_, p)| p)
}

/// Characters in the matching blocks of difflib.SequenceMatcher(None, a, b).
fn matching_chars(a: &[char], b: &[char]) -> usize {
    let mut queue = vec![(0, a.len(), 0, b.len())];
    let mut total = 0;
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (mut besti, mut bestj, mut size) = (alo, blo, 0);
        let mut prev = vec![0usize; b.len() + 1];
        for (i, ca) in a.iter().enumerate().take(ahi).skip(alo) {
            let mut cur = vec![0usize; b.len() + 1];
            for j in blo..bhi {
                if *ca == b[j] {
                    let k = if j > blo { prev[j] } else { 0 } + 1;
                    cur[j + 1] = k;
                    if k > size {
                        (besti, bestj, size) = (i + 1 - k, j + 1 - k, k);
                    }
                }
            }
            prev = cur;
        }
        if size > 0 {
            total += size;
            if alo < besti && blo < bestj {
                queue.push((alo, besti, blo, bestj));
            }
            if besti + size < ahi && bestj + size < bhi {
                queue.push((besti + size, ahi, bestj + size, bhi));
            }
        }
    }
    total
}

/// A config file listing every setting at its default, commented out.
pub fn template() -> String {
    let (c, t) = (Config::default(), Theme::default());
    let mut out: Vec<String> = vec![
        "# lethyn settings. Every line is optional: uncomment and change what you want.".into(),
        "# Colours are \"#rrggbb\", \"#rgb\" or [r, g, b]. A running lethyn takes new colours as".into(),
        "# soon as the file is saved; the other settings on its next start.".into(),
        String::new(),
        "# A file of colours only (colors: and graph: folder_colors:), such as one a theming tool".into(),
        "# like obojeno writes. Its colours come first; the ones below go on top of them.".into(),
        "# theme: ~/.cache/obojeno/lethyn.yml".into(),
        String::new(),
        "# Leave the window background unpainted so the terminal's own background shows".into(),
        "# (with kitty's background_opacity the app becomes see-through). Pictures and GIFs".into(),
        "# you export stay opaque, on `colors.background`.".into(),
        format!("# transparent: {}", t.transparent),
        String::new(),
        "# colors:".into(),
    ];
    for name in COLOR_NAMES {
        let note = if Theme::is_optional_background(name) { "  # or none: same as background" } else { "" };
        out.push(format!("#   {name}: \"{}\"{note}", hex_color(t.color(name).unwrap())));
    }
    out.extend([
        String::new(),
        "# editor:".into(),
        format!("#   max_width: {}  # width of the text column, in cells", c.max_width),
        format!("#   autosave: {}  # seconds after you stop typing", c.autosave),
        format!("#   vim: {}  # vim's modal editing (hold Esc for the keys); false: a plain editor", c.vim),
        format!("#   view: {}  # raw, live (renders except on the edited line) or split (F3 picks)", c.view.name()),
        String::new(),
        "# graph:".into(),
        format!("#   fps: {}", c.fps),
        format!("#   labels: {}", c.labels),
        format!("#   color_folders: {}  # colour notes by top-level folder", c.color_folders),
        format!("#   dot_size: {}  # how big the dots are: 2 twice as big, 0.5 half (0.25 to 4)", c.dot_size),
        "#   folder_colors:".into(),
    ]);
    out.extend(t.folder_colors.iter().map(|rgb| format!("#     - \"{}\"", hex_color(Some(*rgb)))));
    out.extend([
        String::new(),
        "# export:".into(),
        "#   folder: ~/Pictures  # where F5 pictures and F6 GIFs go".into(),
        format!("#   gif_fps: {}", c.gif_fps),
        format!("#   gif_max_width: {}", c.gif_max_width),
        format!("#   gif_max_seconds: {}", c.gif_max_seconds),
        String::new(),
    ]);
    out.join("\n")
}

pub fn write_template(path: &Path) -> Result<(), ConfigError> {
    if path.exists() {
        return Err(ConfigError(format!("{} already exists; not overwriting it", tilde(path))));
    }
    let io = |e: std::io::Error| ConfigError(format!("{}: {e}", tilde(path)));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
    }
    std::fs::write(path, template()).map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaml(s: &str) -> Yaml {
        YamlLoader::load_from_str(s).unwrap().into_iter().next().unwrap_or(Yaml::Null)
    }

    #[test]
    fn xdg_folders_follow_the_spec() {
        assert_eq!(xdg_base(Some("/x/conf"), ".config"), PathBuf::from("/x/conf"));
        assert_eq!(xdg_base(Some("~/conf"), ".config"), home().join("conf"));
        for value in [None, Some(""), Some("conf"), Some("./conf")] {
            assert_eq!(xdg_base(value, ".config"), home().join(".config"), "{value:?}");
        }
        assert_eq!(xdg_base(None, ".local/state"), home().join(".local/state"));
    }

    #[test]
    fn full_example_is_parsed() {
        let cfg = parse(&yaml(
            r##"
transparent: true
colors: {accent: "#ff0000", link: "#0f0", status_bar: none, foreground: [1, 2, 3]}
editor: {max_width: 120, autosave: 0.5, vim: false, view: live}
graph: {fps: 30, labels: false, color_folders: false, dot_size: 1.5, folder_colors: ["#000000", [9, 9, 9]]}
export: {folder: ~/Desktop, gif_fps: 15, gif_max_width: 640, gif_max_seconds: 10}
"##,
        ))
        .unwrap();
        let t = &cfg.theme;
        assert!(t.transparent && t.accent == [255, 0, 0] && t.link == [0, 255, 0] && t.foreground == [1, 2, 3]);
        assert_eq!(t.status_bar, None);
        assert_eq!(t.folder_colors, vec![[0, 0, 0], [9, 9, 9]]);
        assert_eq!(
            (cfg.max_width, cfg.autosave, cfg.fps, cfg.labels, cfg.color_folders, cfg.dot_size),
            (120, 0.5, 30.0, false, false, 1.5)
        );
        assert!(!cfg.vim && cfg.view == ViewMode::Live);
        assert_eq!(cfg.export_dir, Some(home().join("Desktop")));
        assert_eq!((cfg.gif_fps, cfg.gif_max_width, cfg.gif_max_seconds), (15, 640, 10.0));
    }

    #[test]
    fn every_problem_is_reported_with_its_place() {
        let err = parse(&yaml(
            r##"
transparnt: true
colors: {acent: "#fff", link: blue, background: none, accent: null}
graph: {fps: 0, labels: "yes", dot_size: 10, folder_colors: ["#fff", nope]}
editor: {max_width: 40.5, wrap: 1, view: side}
export: 3
"##,
        ))
        .unwrap_err()
        .0;
        for expected in [
            "transparnt: unknown setting (did you mean transparent?)",
            "colors.acent: unknown setting (did you mean colors.accent?)",
            "colors.link: expected a colour",
            "colors.background: expected a colour like \"#8a5cf5\" or [138, 92, 245], got 'none'",
            "colors.accent: no value; put hex colours in quotes, like \"#8a5cf5\"",
            "graph.fps: expected a number from 1 to 240, got 0",
            "graph.labels: expected true or false",
            "graph.dot_size: expected a number from 0.25 to 4, got 10",
            "graph.folder_colors: item 2: expected a colour",
            "editor.max_width: expected a whole number",
            "editor.wrap: unknown setting (known: max_width, autosave, vim, view)",
            "editor.view: expected raw, live or split, got 'side'",
            "export: expected a section of settings, got 3",
        ] {
            assert!(err.contains(expected), "{expected:?} not in\n{err}");
        }
    }

    #[test]
    fn close_matches_follow_difflib() {
        assert_eq!(close_match("acent", COLOR_NAMES), Some("accent"));
        assert_eq!(close_match("colours", &top_keys()), Some("colors"));
        assert_eq!(close_match("wrap", &["max_width", "autosave"]), None);
    }

    #[test]
    fn template_lists_every_setting_and_uncommented_gives_the_defaults() {
        let text = template();
        assert_eq!(parse(&yaml(&text)).unwrap(), Config::default());
        assert!(Config::default().vim && text.contains("#   vim: true  # vim's modal editing"));
        let uncommented: Vec<String> = text
            .lines()
            .map(|l| l.strip_prefix("# ").or_else(|| l.strip_prefix('#')).unwrap_or(l).to_string())
            .filter(|l| {
                !["lethyn", "Colours", "soon as", "A file of", "like obojeno", "Leave", "(with", "you export"]
                    .iter()
                    .any(|p| l.starts_with(p))
            })
            .collect();
        let data = yaml(&uncommented.join("\n"));
        let cfg = parse(&data).unwrap();
        assert_eq!(cfg.theme, Theme::default());
        assert_eq!(cfg, Config { export_dir: Some(home().join("Pictures")), ..Config::default() });
        let colors = data["colors"].as_hash().unwrap();
        assert_eq!(colors.len(), COLOR_NAMES.len());
    }

    #[test]
    fn file_errors_name_the_file_and_line() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.yml");
        std::fs::write(&bad, "colors:\n  accent: [1, 2\n").unwrap();
        let e = load(Some(&bad)).unwrap_err().0;
        assert!(e.contains("bad.yml (line ") && e.contains("): not valid YAML"), "{e}");
        let e = load(Some(&dir.path().join("missing.yml"))).unwrap_err().0;
        assert!(e.ends_with("no such file"));
        let good = dir.path().join("good.yaml");
        std::fs::write(&good, "# only a comment\n").unwrap();
        assert_eq!(load(Some(&good)).unwrap(), Config { path: Some(good), ..Config::default() });
    }

    #[test]
    fn unquoted_hex_in_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lethyn.yaml");
        std::fs::write(&path, "colors:\n  accent: #ff0000\n").unwrap();
        let e = load(Some(&path)).unwrap_err().0;
        assert!(
            e.ends_with(
                "lethyn.yaml: invalid settings:\n  colors.accent: no value; put hex colours in quotes, like \"#8a5cf5\""
            ),
            "{e}"
        );
    }

    fn files(settings: &str, theme: Option<&str>) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let (cfg, thm) = (dir.path().join("lethyn.yml"), dir.path().join("theme.yml"));
        std::fs::write(&cfg, settings.replace("THEME", &thm.display().to_string())).unwrap();
        if let Some(t) = theme {
            std::fs::write(&thm, t).unwrap();
        }
        (dir, cfg, thm)
    }

    #[test]
    fn theme_colours_come_first_and_own_colours_go_on_top() {
        let (_dir, cfg, thm) = files(
            "theme: THEME\ncolors:\n  accent: \"#010203\"\n",
            Some("colors:\n  accent: \"#aaaaaa\"\n  link: \"#bbbbbb\"\ngraph:\n  folder_colors: [\"#123456\"]\n"),
        );
        let c = load(Some(&cfg)).unwrap();
        assert_eq!(c.theme_file, Some(thm));
        assert_eq!(c.theme.accent, [1, 2, 3], "the settings file wins");
        assert_eq!(c.theme.link, [0xbb; 3], "from the theme");
        assert_eq!(c.theme.folder_colors, vec![[0x12, 0x34, 0x56]]);
        assert_eq!(c.theme.foreground, Theme::default().foreground, "neither: the default");
    }

    #[test]
    fn a_missing_theme_file_is_no_error() {
        let (_dir, cfg, thm) = files("theme: THEME\n", None);
        let c = load(Some(&cfg)).unwrap();
        assert_eq!((c.theme_file, c.theme), (Some(thm), Theme::default()));
    }

    #[test]
    fn a_theme_file_holds_only_colours() {
        let (_dir, cfg, _) =
            files("theme: THEME\n", Some("colors: {accent: \"#fff\"}\neditor: {vim: false}\ngraph: {fps: 30}\n"));
        let e = load(Some(&cfg)).unwrap_err().to_string();
        assert!(e.contains("theme.yml: invalid theme"), "{e}");
        assert!(e.contains("editor: a theme file holds only colours"), "{e}");
        assert!(e.contains("graph.fps: a theme file holds only colours"), "{e}");
    }

    #[test]
    fn bad_theme_setting_and_bad_theme_colours_are_reported() {
        let e = parse(&yaml("theme: 3\n")).unwrap_err().to_string();
        assert!(e.contains("theme: expected a file path, got 3"), "{e}");
        let (_dir, cfg, _) = files("theme: THEME\n", Some("colors: {accent: nope}\n"));
        let e = load(Some(&cfg)).unwrap_err().to_string();
        assert!(e.contains("theme.yml") && e.contains("colors.accent"), "{e}");
    }

    #[test]
    fn watch_sees_files_change_appear_and_go() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::write(&a, "1").unwrap();
        let mut w = Watch::new([a.clone(), b.clone()]);
        assert!(!w.changed());
        std::fs::write(&a, "22").unwrap();
        assert!(w.changed());
        assert!(!w.changed(), "only once");
        std::fs::write(&b, "x").unwrap();
        assert!(w.changed(), "appeared");
        std::fs::remove_file(&a).unwrap();
        assert!(w.changed(), "went");
    }
}
