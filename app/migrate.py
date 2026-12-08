"""Переезд со старой схемы «работает один из двух движков» (Flowseal ⇄ zapret2).

Теперь ядро одно — zapret2, а стратегии Flowseal и kinlay0 лежат в общем списке. Списки,
игровой фильтр и сплит у всех стратегий общие — из основной папки (Flowseal). Кто работал на
zapret2 (kinlay0), у того свежие настройки в папке kinlay0: переносим их в основную, а службу —
на ту же стратегию под новым именем «… [kinlay0]». Делается один раз при старте.
"""
from __future__ import annotations

import shutil
import time
import zipfile
from pathlib import Path
from typing import Callable

from . import settings, split, zapret
from .settings import DATA_DIR

Log = Callable[..., None]

# что принадлежит пользователю, а не сборке
_CARRY = ["utils/game_filter.enabled", "utils/youtube_ws.enabled"]


def _user_files(src: Path) -> list[str]:
    rels = [r for r in _CARRY if (src / r).is_file()]
    for f in sorted((src / "lists").glob("*.txt")):
        stem = f.stem
        # *-user.txt и ручные подсети игровых профилей (ipset-<игра>.txt); ipset-all и exclude — от сборки/сплита
        if stem.endswith("-user") or (stem.startswith("ipset-") and not stem[len("ipset-"):].startswith(("all", "exclude"))):
            rels.append(f"lists/{f.name}")
    return rels


def carry_user_files(src: Path, dst: Path, log: Log) -> list[str]:
    """Копируем настройки пользователя из src в dst; то, что в dst заменяется, — в бэкап."""
    rels = _user_files(src)
    replaced = [r for r in rels if (dst / r).is_file()]
    if replaced:
        backup = DATA_DIR / "backups" / f"before-merge-{time.strftime('%Y%m%d-%H%M%S')}.zip"
        backup.parent.mkdir(parents=True, exist_ok=True)
        with zipfile.ZipFile(backup, "w", zipfile.ZIP_DEFLATED) as bz:
            for r in replaced:
                bz.write(dst / r, r)
        log(f"Прежние файлы основной папки сохранены в {backup}")
    for r in rels:
        (dst / r).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src / r, dst / r)
    return rels


def run(log: Log) -> bool:
    """True — переезд был. Ошибки шагов пишутся в log: старт приложения они не ломают."""
    engine = settings.legacy_engine()
    if engine is None:
        return False
    zdir, kdir = settings.zapret_dir(), settings.kinlay0_dir()
    settings.save({})  # перезапись без старых ключей engine/strategies — второй раз не повторится
    if engine != "zapret2" or zapret.kinlay0_dir(zdir) is None or not kdir.is_dir():
        return True

    log("Запрет теперь на одном ядре zapret2: переношу ваши настройки из папки kinlay0 в основную")
    try:
        ipset = zapret.ipset_mode(kdir)
        carried = carry_user_files(kdir, zdir, log)
        if carried:
            log("Перенесено: " + ", ".join(carried))
        split.apply(zdir, ipset_mode=ipset, adopt=False)
    except Exception as e:  # noqa: BLE001
        log(f"Не удалось перенести настройки: {e}", "warn")

    strategy = zapret.installed_strategy() if zapret.service_state() is not None else None
    if strategy and not strategy.endswith(zapret.KINLAY_TAG):
        new = strategy + zapret.KINLAY_TAG
        if new in zapret.list_strategies(zdir):
            running = zapret.service_state() == "running"
            try:
                if running:
                    zapret.stop_all()
                zapret.install_service(zdir, new, start=running)
                log(f"Служба перенастроена: «{strategy}» → «{new}»")
            except Exception as e:  # noqa: BLE001
                log(f"Не удалось перенастроить службу на «{new}»: {e}. Выберите стратегию на «Пульте»", "error")
    return True
