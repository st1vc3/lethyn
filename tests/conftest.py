import pytest

from lethyn.theme import Theme, set_theme


@pytest.fixture(autouse=True)
def isolated_settings(tmp_path_factory, monkeypatch):
    """Tests (and the apps they launch) never read the user's own settings file."""
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path_factory.mktemp("config")))
    monkeypatch.delenv("LETHYN_CONFIG", raising=False)
    yield
    set_theme(Theme())
