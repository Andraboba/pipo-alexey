"""Пути и настройки приложения."""
from __future__ import annotations

import json
import os
import sys
import threading
from pathlib import Path
from typing import Any

FROZEN = bool(getattr(sys, "frozen", False))  # запущены из PipoAlexey.exe (PyInstaller)
PROJECT_DIR = Path(__file__).resolve().parent.parent
# в exe интерфейс лежит внутри сборки, а данные — в папке data рядом с exe
WEB_DIR = Path(getattr(sys, "_MEIPASS", PROJECT_DIR)) / "web"
APP_DIR = Path(sys.executable).resolve().parent if FROZEN else PROJECT_DIR
DATA_DIR = Path(os.environ.get("PIPO_DATA_DIR") or APP_DIR / "data")

DEFAULTS: dict[str, Any] = {
    # основная сборка Flowseal (zapret-discord-youtube 2.x, winws2.exe): списки, игровой фильтр,
    # сплит — всё здесь, общее для всех стратегий
    "zapret_dir": r"C:\Zapret",
    # дополнительный набор стратегий kinlay0 (zapret2-discord-youtube-strats) на том же ядре zapret2:
    # своя папка, потому что у него свои winws2.exe и lua; списки берутся из zapret_dir
    "zapret2_dir": r"C:\Zapret2",
    # None — искать TgWsProxy.exe рядом с запретом
    "tg_exe": None,
    # оформление (копия выбора из «Настроек»): страница держит его в localStorage, но тот привязан
    # к адресу (порт) и к окну — отсюда его берёт новая страница, а тему ещё и заглушка оболочки
    "ui_theme": "system",  # system | dark | light
    "ui_scale": "1",  # 0.9 | 1 | 1.1 | 1.25 | 1.4
    "ui_tour_done": False,  # гайд первого запуска пройден или пропущен
}

_lock = threading.Lock()


def settings_file() -> Path:
    return DATA_DIR / "settings.json"


def load() -> dict[str, Any]:
    data = dict(DEFAULTS)
    try:
        raw = json.loads(settings_file().read_text(encoding="utf-8"))
        if isinstance(raw, dict):
            data.update({k: v for k, v in raw.items() if k in DEFAULTS})
    except (OSError, ValueError):
        pass
    if os.environ.get("PIPO_ZAPRET_DIR"):
        data["zapret_dir"] = os.environ["PIPO_ZAPRET_DIR"]
    return data


def save(patch: dict[str, Any]) -> dict[str, Any]:
    with _lock:
        data = load()
        data.update({k: v for k, v in patch.items() if k in DEFAULTS})
        DATA_DIR.mkdir(parents=True, exist_ok=True)
        write_text_atomic(settings_file(), json.dumps(data, indent=2, ensure_ascii=False))
        return data


def legacy_engine() -> str | None:
    """Движок из старой схемы «работает один из двух» (flowseal | zapret2), если он ещё записан."""
    try:
        raw = json.loads(settings_file().read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return raw.get("engine") if isinstance(raw, dict) else None


def zapret_dir() -> Path:
    """Основная папка запрета: с ней работают служба, сплит, подбор и игры."""
    return Path(load()["zapret_dir"])


def kinlay0_dir() -> Path:
    """Папка набора стратегий kinlay0."""
    return Path(load()["zapret2_dir"])


def write_text_atomic(path: Path, text: str) -> None:
    """UTF-8 без BOM, LF. Пишем во временный файл и подменяем — без полуфайлов."""
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(f"{path.name}.{os.getpid()}-{threading.get_ident()}.pipo-tmp")  # свой у каждого потока
    try:
        with open(tmp, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)
        os.replace(tmp, path)
    finally:
        tmp.unlink(missing_ok=True)
