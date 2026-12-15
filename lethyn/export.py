"""Export the graph view: a PNG of the current frame, or a GIF recording of the animation."""

from __future__ import annotations

import threading
import time
from collections.abc import Callable
from pathlib import Path

import numpy as np
from PIL import Image

from .theme import theme


def export_dir(preferred: Path | None = None) -> Path:
    if preferred is not None:
        return preferred.expanduser()
    pictures = Path.home() / "Pictures"
    return pictures if pictures.is_dir() else Path.home()


def stamp_path(folder: Path, suffix: str) -> Path:
    folder.mkdir(parents=True, exist_ok=True)
    base = time.strftime("graph-%Y%m%d-%H%M%S")
    path, n = folder / f"{base}{suffix}", 1
    while path.exists():
        path, n = folder / f"{base}-{n}{suffix}", n + 1
    return path


def _image(rgba: np.ndarray) -> Image.Image:
    """An opaque picture of a graph frame: a transparent one goes onto the theme background."""
    if rgba[0, 0, 3] == 255 and rgba[:, :, 3].min() == 255:
        return Image.fromarray(np.ascontiguousarray(rgba[:, :, :3]), "RGB")
    frame = Image.fromarray(np.ascontiguousarray(rgba), "RGBA")
    back = Image.new("RGBA", frame.size, (*theme().background, 255))
    return Image.alpha_composite(back, frame).convert("RGB")


def save_png(rgba: np.ndarray, path: Path) -> Path:
    _image(rgba).save(path, optimize=True)
    return path


class Recorder:
    """Collects graph frames (throttled and downscaled) and encodes them to a GIF."""

    def __init__(self, now: float, fps: int = 30, max_width: int = 960, max_seconds: float = 60) -> None:
        self.start = now
        self.fps = fps  # frames kept per second
        self.max_width = max_width  # recordings are downscaled to keep files shareable
        self.max_seconds = max_seconds  # recording stops (and saves) on its own after this
        self.frames: list[Image.Image] = []
        self.times: list[float] = []

    @property
    def elapsed(self) -> float:
        return time.monotonic() - self.start

    @property
    def full(self) -> bool:
        return self.elapsed >= self.max_seconds

    def add(self, rgba: np.ndarray, now: float) -> None:
        if self.times and now - self.times[-1] < 1 / self.fps - 1e-3:
            return
        img = _image(rgba)
        if img.width > self.max_width:
            size = (self.max_width, round(img.height * self.max_width / img.width))
            img = img.resize(size, Image.Resampling.BILINEAR)
        if self.frames and img.size != self.frames[0].size:
            img = img.resize(self.frames[0].size, Image.Resampling.BILINEAR)  # pane resized mid-recording
        self.frames.append(img)
        self.times.append(now)

    def durations(self, end: float) -> list[int]:
        """Per-frame display time in ms (frames only arrive while something moves)."""
        ends = [*self.times[1:], max(end, self.times[-1] + 1 / self.fps)]
        return [max(20, round((b - a) * 1000)) for a, b in zip(self.times, ends, strict=True)]

    def save(self, path: Path, end: float) -> Path:
        if not self.frames:
            raise ValueError("nothing was recorded")
        frames = [f.quantize(255, method=Image.Quantize.FASTOCTREE, dither=Image.Dither.NONE) for f in self.frames]
        frames[0].save(path, save_all=True, append_images=frames[1:], duration=self.durations(end),
                       loop=0, disposal=1, optimize=False)
        return path

    def save_async(self, path: Path, end: float, done: Callable[[Path | Exception], None]) -> threading.Thread:
        """Encode in the background so the UI keeps running; done(path or exception)."""

        def run() -> None:
            try:
                done(self.save(path, end))
            except Exception as e:  # reported to the user, not raised
                done(e)

        t = threading.Thread(target=run, daemon=True)
        t.start()
        return t
