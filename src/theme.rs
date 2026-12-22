//! Colours of the whole UI, in one place. The config file overrides them (see config.rs).

pub type Rgb = [u8; 3];

/// Folder colours, picked to sit well on the dark background (Tokyo Night-ish).
pub const FOLDER_COLORS: [Rgb; 10] = [
    [122, 162, 247],
    [247, 118, 142],
    [158, 206, 106],
    [224, 175, 104],
    [187, 154, 247],
    [255, 158, 100],
    [125, 207, 255],
    [115, 218, 202],
    [192, 202, 245],
    [230, 140, 200],
];

/// A theme colour: always set (`Rgb`), or a background that may be "none" (`Option<Rgb>`).
/// "none" means the window background, which with `transparent` is the terminal's own
/// (so Kitty's background_opacity shows through).
pub trait ColorField {
    const OPTIONAL: bool;
    fn get(&self) -> Option<Rgb>;
    fn set(&mut self, c: Option<Rgb>);
}

impl ColorField for Rgb {
    const OPTIONAL: bool = false;
    fn get(&self) -> Option<Rgb> {
        Some(*self)
    }
    fn set(&mut self, c: Option<Rgb>) {
        if let Some(c) = c {
            *self = c;
        }
    }
}

impl ColorField for Option<Rgb> {
    const OPTIONAL: bool = true;
    fn get(&self) -> Option<Rgb> {
        *self
    }
    fn set(&mut self, c: Option<Rgb>) {
        *self = c;
    }
}

macro_rules! theme {
    ($( $(#[$doc:meta])* $name:ident : $ty:ty = $default:expr ),* $(,)?) => {
        /// Obsidian dark. Field names are the keys under `colors:` in the config file.
        #[derive(Clone, Debug, PartialEq)]
        pub struct Theme {
            pub transparent: bool,
            $( $(#[$doc])* pub $name: $ty, )*
            pub folder_colors: Vec<Rgb>,
        }

        impl Default for Theme {
            fn default() -> Self {
                Theme { transparent: false, $( $name: $default, )* folder_colors: FOLDER_COLORS.to_vec() }
            }
        }

        /// Every colour's config name, in file order.
        pub const COLOR_NAMES: &[&str] = &[$( stringify!($name) ),*];

        impl Theme {
            /// The colour called `name` (None: unknown name, Some(None): set to "none").
            pub fn color(&self, name: &str) -> Option<Option<Rgb>> {
                match name {
                    $( stringify!($name) => Some(ColorField::get(&self.$name)), )*
                    _ => None,
                }
            }

            /// Set a colour by name. Returns false for unknown names.
            pub fn set_color(&mut self, name: &str, c: Option<Rgb>) -> bool {
                match name {
                    $( stringify!($name) => { ColorField::set(&mut self.$name, c); true } )*
                    _ => false,
                }
            }

            /// Whether `name` may be "none" (the window background).
            pub fn is_optional_background(name: &str) -> bool {
                match name {
                    $( stringify!($name) => <$ty as ColorField>::OPTIONAL, )*
                    _ => false,
                }
            }
        }
    };
}

theme! {
    background: Rgb = [30, 30, 30],
    foreground: Rgb = [218, 218, 218],
    muted: Rgb = [140, 140, 140],
    faint: Rgb = [84, 84, 84],
    accent: Rgb = [138, 92, 245],
    link: Rgb = [168, 130, 255],
    link_unresolved: Rgb = [130, 110, 175],
    heading_1: Rgb = [240, 240, 240],
    heading_2: Rgb = [204, 188, 255],
    heading_3: Rgb = [160, 196, 255],
    heading_4: Rgb = [150, 220, 200],
    heading_5: Rgb = [200, 200, 200],
    heading_6: Rgb = [170, 170, 170],
    bold: Rgb = [240, 240, 240],
    quote: Rgb = [175, 175, 175],
    code: Rgb = [235, 150, 110],
    code_block: Rgb = [200, 200, 200],
    code_background: Option<Rgb> = Some([38, 38, 38]),
    /// ==marked text==
    highlight: Rgb = [30, 30, 30],
    highlight_background: Rgb = [220, 190, 90],
    tag: Rgb = [180, 160, 250],
    tag_background: Option<Rgb> = Some([46, 40, 66]),
    selection: Option<Rgb> = Some([60, 50, 98]),
    /// the matches of a search (the one the cursor is on is highlight on highlight_background)
    search_match: Option<Rgb> = Some([92, 76, 34]),
    /// popups: switcher, autocomplete, help
    panel: Rgb = [44, 44, 48],
    panel_highlight: Rgb = [72, 58, 128],
    status_bar: Option<Rgb> = Some([36, 36, 36]),
    /// text on the accent and recording badges
    badge: Rgb = [255, 255, 255],
    recording: Rgb = [200, 50, 60],
    divider: Rgb = [70, 70, 70],
    files_foreground: Rgb = [200, 200, 200],
    /// open and hovered note
    files_bright: Rgb = [240, 240, 240],
    files_muted: Rgb = [130, 130, 130],
    files_faint: Rgb = [70, 70, 70],
    files_active: Option<Rgb> = Some([50, 44, 80]),
    files_cursor: Option<Rgb> = Some([44, 44, 48]),
    graph_edge: Rgb = [72, 72, 72],
    graph_node: Rgb = [168, 168, 168],
    graph_label: Rgb = [165, 165, 165],
    graph_label_focus: Rgb = [245, 245, 245],
    /// neighbourhood lift, peek ring
    graph_highlight: Rgb = [235, 235, 235],
    graph_hud: Rgb = [110, 110, 110],
}

impl Theme {
    /// Background of the window's cells: None leaves them to the terminal (transparent).
    pub fn base(&self) -> Option<Rgb> {
        if self.transparent { None } else { Some(self.background) }
    }

    /// A background colour; None (configured as "none") means the window background.
    pub fn bg(&self, color: Option<Rgb>) -> Option<Rgb> {
        color.or(self.base())
    }
}
