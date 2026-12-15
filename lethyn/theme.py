"""Colours of the whole UI, in one place. The config file overrides them (see config.py)."""

from __future__ import annotations

from dataclasses import dataclass, fields

Rgb = tuple[int, int, int]

# Folder colours, picked to sit well on the dark background (Tokyo Night-ish).
FOLDER_COLORS: tuple[Rgb, ...] = (
    (122, 162, 247), (247, 118, 142), (158, 206, 106), (224, 175, 104), (187, 154, 247),
    (255, 158, 100), (125, 207, 255), (115, 218, 202), (192, 202, 245), (230, 140, 200),
)

# Background colours that may be set to "none": then they are the window background, which
# with `transparent` is the terminal's own (so Kitty's background_opacity shows through).
OPTIONAL_BACKGROUNDS = frozenset({
    "status_bar", "code_background", "tag_background", "selection", "files_active", "files_cursor",
})


@dataclass(frozen=True)
class Theme:
    """Obsidian dark. Field names are the keys under `colors:` in the config file."""

    transparent: bool = False
    background: Rgb = (30, 30, 30)
    foreground: Rgb = (218, 218, 218)
    muted: Rgb = (140, 140, 140)
    faint: Rgb = (84, 84, 84)
    accent: Rgb = (138, 92, 245)
    link: Rgb = (168, 130, 255)
    link_unresolved: Rgb = (130, 110, 175)
    heading_1: Rgb = (240, 240, 240)
    heading_2: Rgb = (204, 188, 255)
    heading_3: Rgb = (160, 196, 255)
    heading_4: Rgb = (150, 220, 200)
    heading_5: Rgb = (200, 200, 200)
    heading_6: Rgb = (170, 170, 170)
    bold: Rgb = (240, 240, 240)
    quote: Rgb = (175, 175, 175)
    code: Rgb = (235, 150, 110)
    code_block: Rgb = (200, 200, 200)
    code_background: Rgb | None = (38, 38, 38)
    highlight: Rgb = (30, 30, 30)  # ==marked text==
    highlight_background: Rgb = (220, 190, 90)
    tag: Rgb = (180, 160, 250)
    tag_background: Rgb | None = (46, 40, 66)
    selection: Rgb | None = (60, 50, 98)
    panel: Rgb = (44, 44, 48)  # popups: switcher, autocomplete, help
    panel_highlight: Rgb = (72, 58, 128)
    status_bar: Rgb | None = (36, 36, 36)
    badge: Rgb = (255, 255, 255)  # text on the accent and recording badges
    recording: Rgb = (200, 50, 60)
    divider: Rgb = (70, 70, 70)
    files_foreground: Rgb = (200, 200, 200)
    files_bright: Rgb = (240, 240, 240)  # open and hovered note
    files_muted: Rgb = (130, 130, 130)
    files_faint: Rgb = (70, 70, 70)
    files_active: Rgb | None = (50, 44, 80)
    files_cursor: Rgb | None = (44, 44, 48)
    graph_edge: Rgb = (72, 72, 72)
    graph_node: Rgb = (168, 168, 168)
    graph_label: Rgb = (165, 165, 165)
    graph_label_focus: Rgb = (245, 245, 245)
    graph_highlight: Rgb = (235, 235, 235)  # neighbourhood lift, peek ring
    graph_hud: Rgb = (110, 110, 110)
    folder_colors: tuple[Rgb, ...] = FOLDER_COLORS

    @property
    def base(self) -> Rgb | None:
        """Background of the window's cells: None leaves them to the terminal (transparent)."""
        return None if self.transparent else self.background

    def bg(self, color: Rgb | None) -> Rgb | None:
        """A background colour; None (configured as "none") means the window background."""
        return self.base if color is None else color


COLOR_NAMES = tuple(f.name for f in fields(Theme) if f.name not in ("transparent", "folder_colors"))

_current = Theme()


def theme() -> Theme:
    return _current


def set_theme(t: Theme) -> None:
    global _current
    _current = t
