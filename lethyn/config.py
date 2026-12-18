"""Settings from ~/.config/lethyn/lethyn.yml (colours, transparency, editor, graph, export).

Every setting is optional. Unknown keys and bad values are reported with their place in the
file, so a typo never silently does nothing."""

from __future__ import annotations

import difflib
import os
import re
from collections.abc import Callable
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Any

import yaml

from .theme import COLOR_NAMES, OPTIONAL_BACKGROUNDS, Rgb, Theme


class ConfigError(Exception):
    pass


@dataclass(frozen=True)
class Config:
    theme: Theme = field(default_factory=Theme)
    max_width: int = 92  # editor text column, in cells
    autosave: float = 1.5  # s after the last keystroke
    vim: bool = False  # vim-style modal editing
    fps: float = 60
    labels: bool = True
    color_folders: bool = True
    export_dir: Path | None = None  # None: ~/Pictures
    gif_fps: int = 30
    gif_max_width: int = 960
    gif_max_seconds: float = 60
    path: Path | None = None  # the file this came from


def xdg_dir(var: str, fallback: str) -> Path:
    """lethyn's folder under an XDG base directory: `$VAR/lethyn`, or `~/<fallback>/lethyn`."""
    return Path(os.environ.get(var) or Path("~") / fallback).expanduser() / "lethyn"


def default_path() -> Path:
    folder = xdg_dir("XDG_CONFIG_HOME", ".config")
    for name in ("lethyn.yml", "lethyn.yaml"):
        if (folder / name).exists():
            return folder / name
    return folder / "lethyn.yml"


def tilde(path: Path) -> str:
    home, p = str(Path.home()), str(path)
    return "~" + p[len(home) :] if p == home or p.startswith(home + "/") else p


def load(path: Path | None = None) -> Config:
    """`path` (or $LETHYN_CONFIG) must exist; the default location may be missing."""
    explicit = path or (Path(os.environ["LETHYN_CONFIG"]) if os.environ.get("LETHYN_CONFIG") else None)
    path = (explicit or default_path()).expanduser()
    name = tilde(path)
    if not path.exists():
        if explicit:
            raise ConfigError(f"{name}: no such file")
        return Config()
    try:
        data = yaml.safe_load(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError) as e:
        raise ConfigError(f"{name}: {e}") from None
    except yaml.YAMLError as e:
        mark = getattr(e, "problem_mark", None)
        where = f" (line {mark.line + 1})" if mark else ""
        raise ConfigError(f"{name}{where}: not valid YAML: {getattr(e, 'problem', e)}") from None
    try:
        return replace(parse(data), path=path)
    except ConfigError as e:
        raise ConfigError(f"{name}: {e}") from None


# --- values ----------------------------------------------------------------------------------

_HEX = re.compile(r"#?([0-9a-fA-F]{3}|[0-9a-fA-F]{6})")


def color(v: Any, allow_none: bool = False) -> Rgb | None:
    if allow_none and isinstance(v, str) and v.strip().lower() == "none":
        return None
    if isinstance(v, str) and (m := _HEX.fullmatch(v.strip())):
        h = m.group(1)
        if len(h) == 3:
            h = "".join(c * 2 for c in h)
        return int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16)
    if isinstance(v, list) and len(v) == 3 and all(type(c) is int and 0 <= c <= 255 for c in v):
        return v[0], v[1], v[2]
    if v is None:  # `accent: #8a5cf5` unquoted: YAML reads the rest of the line as a comment
        raise ValueError('no value; put hex colours in quotes, like "#8a5cf5"')
    hint = ', or "none" for the window background' if allow_none else ""
    raise ValueError(f'expected a colour like "#8a5cf5" or [138, 92, 245]{hint}, got {v!r}')


def hex_color(c: Rgb | None) -> str:
    return "none" if c is None else "#{:02x}{:02x}{:02x}".format(*c)


def _bool(v: Any) -> bool:
    if isinstance(v, bool):
        return v
    raise ValueError(f"expected true or false, got {v!r}")


def _number(lo: float, hi: float, integer: bool = False) -> Callable[[Any], float]:
    def parse(v: Any) -> float:
        ok = type(v) is int if integer else type(v) in (int, float)
        if not ok or not lo <= v <= hi:
            kind = "a whole number" if integer else "a number"
            raise ValueError(f"expected {kind} from {lo:g} to {hi:g}, got {v!r}")
        return v

    return parse


def _folder(v: Any) -> Path:
    if isinstance(v, str) and v.strip():
        return Path(v.strip()).expanduser()
    raise ValueError(f"expected a folder path, got {v!r}")


def _palette(v: Any) -> tuple[Rgb, ...]:
    if not isinstance(v, list) or not v:
        raise ValueError("expected a list of colours")
    out = []
    for i, c in enumerate(v):
        try:
            out.append(color(c))
        except ValueError as e:
            raise ValueError(f"item {i + 1}: {e}") from None
    return tuple(out)  # type: ignore[arg-type]


# Config file key -> (Config field, parser). "colors" and "transparent" go into the Theme.
SECTIONS: dict[str, dict[str, tuple[str, Callable[[Any], Any]]]] = {
    "editor": {
        "max_width": ("max_width", _number(20, 1000, integer=True)),
        "autosave": ("autosave", _number(0.1, 3600)),
        "vim": ("vim", _bool),
    },
    "graph": {
        "fps": ("fps", _number(1, 240)),
        "labels": ("labels", _bool),
        "color_folders": ("color_folders", _bool),
        "folder_colors": ("folder_colors", _palette),
    },
    "export": {
        "folder": ("export_dir", _folder),
        "gif_fps": ("gif_fps", _number(1, 60, integer=True)),
        "gif_max_width": ("gif_max_width", _number(64, 8192, integer=True)),
        "gif_max_seconds": ("gif_max_seconds", _number(1, 3600)),
    },
}
TOP = ("transparent", "colors", *SECTIONS)


def _unknown(key: Any, known: tuple[str, ...] | list[str], where: str) -> str:
    near = difflib.get_close_matches(str(key), known, n=1)
    hint = f" (did you mean {where}{near[0]}?)" if near else f" (known: {', '.join(known)})"
    return f"{where}{key}: unknown setting{hint}"


def _mapping(v: Any, where: str, errors: list[str]) -> dict:
    if v is None:
        return {}
    if not isinstance(v, dict):
        errors.append(f"{where}: expected a section of settings, got {v!r}")
        return {}
    return v


def parse(data: Any) -> Config:
    """Settings from the YAML document; all problems are reported at once."""
    errors: list[str] = []
    data = _mapping(data, "the file", errors)
    cfg: dict[str, Any] = {}
    th: dict[str, Any] = {}

    def check(where: str, fn: Callable[[Any], Any], v: Any) -> Any:
        try:
            return fn(v)
        except ValueError as e:
            errors.append(f"{where}: {e}")
            return None

    for key, value in data.items():
        if key not in TOP:
            errors.append(_unknown(key, TOP, ""))
        elif key == "transparent":
            if (v := check(key, _bool, value)) is not None:
                th["transparent"] = v
        elif key == "colors":
            for name, c in _mapping(value, "colors", errors).items():
                if name not in COLOR_NAMES:
                    errors.append(_unknown(name, COLOR_NAMES, "colors."))
                    continue
                allow_none = name in OPTIONAL_BACKGROUNDS
                try:
                    th[name] = color(c, allow_none)
                except ValueError as e:
                    errors.append(f"colors.{name}: {e}")
        else:
            section = SECTIONS[key]
            for name, v in _mapping(value, key, errors).items():
                if name not in section:
                    errors.append(_unknown(name, list(section), f"{key}."))
                    continue
                attr, fn = section[name]
                parsed = check(f"{key}.{name}", fn, v)
                if parsed is not None:
                    (th if attr == "folder_colors" else cfg)[attr] = parsed
    if errors:
        raise ConfigError("\n  ".join(["invalid settings:", *errors]))
    return Config(theme=Theme(**th), **cfg)


# --- the commented template ------------------------------------------------------------------


def template() -> str:
    """A config file listing every setting at its default, commented out."""
    c, t = Config(), Theme()
    out = [
        "# lethyn settings. Every line is optional: uncomment and change what you want.",
        "# Colours are \"#rrggbb\", \"#rgb\" or [r, g, b]. Restart lethyn to apply changes.",
        "",
        "# Leave the window background unpainted so the terminal's own background shows",
        "# (with kitty's background_opacity the app becomes see-through). Pictures and GIFs",
        "# you export stay opaque, on `colors.background`.",
        f"# transparent: {str(t.transparent).lower()}",
        "",
        "# colors:",
    ]
    for name in COLOR_NAMES:
        note = "  # or none: same as background" if name in OPTIONAL_BACKGROUNDS else ""
        out.append(f'#   {name}: "{hex_color(getattr(t, name))}"{note}')
    out += [
        "",
        "# editor:",
        f"#   max_width: {c.max_width}  # width of the text column, in cells",
        f"#   autosave: {c.autosave:g}  # seconds after you stop typing",
        f"#   vim: {str(c.vim).lower()}  # modal editing: normal, insert and visual modes (hold Esc for the keys)",
        "",
        "# graph:",
        f"#   fps: {c.fps:g}",
        f"#   labels: {str(c.labels).lower()}",
        f"#   color_folders: {str(c.color_folders).lower()}  # colour notes by top-level folder",
        "#   folder_colors:",
        *(f'#     - "{hex_color(rgb)}"' for rgb in t.folder_colors),
        "",
        "# export:",
        "#   folder: ~/Pictures  # where F5 pictures and F6 GIFs go",
        f"#   gif_fps: {c.gif_fps}",
        f"#   gif_max_width: {c.gif_max_width}",
        f"#   gif_max_seconds: {c.gif_max_seconds:g}",
        "",
    ]
    return "\n".join(out)


def write_template(path: Path) -> Path:
    if path.exists():
        raise ConfigError(f"{tilde(path)} already exists; not overwriting it")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(template(), encoding="utf-8")
    return path

