"""Работа с установленным запретом. Ядро одно — zapret2 от bol-van (winws2.exe).

Стратегии берутся из двух наборов, и в интерфейсе это один общий список:
  * Flowseal (zapret-discord-youtube 2.x) — основная папка: в ней списки, игровой фильтр,
    YouTube WS, сплит; её .bat показываются как есть («general (ALT)»);
  * kinlay0 (zapret2-discord-youtube-strats) — своя папка со своими winws2.exe и lua
    (сборки zapret2 у наборов разные, смешивать их файлы нельзя); её .bat показываются
    с пометкой « [kinlay0]», а списки и настройки берут из основной папки.
Служба `zapret` совместима с service.bat Flowseal: тот же ключ реестра со стратегией,
те же utils/game_filter.enabled, utils/youtube_ws.enabled и режимы ipset-all.txt.
"""
from __future__ import annotations

import re
import time
from dataclasses import dataclass, asdict
from pathlib import Path

from . import settings, winutil
from .settings import write_text_atomic

SERVICE = "zapret"
STRATEGY_REG_KEY = r"SYSTEM\CurrentControlSet\Services\zapret"
STRATEGY_REG_VALUE = "zapret-discord-youtube"
WINWS_EXE = "winws2.exe"
# winws.exe — zapret 1 из Flowseal до 2.0: пока папку не обновили, его ещё можно встретить запущенным
LEGACY_EXE = "winws.exe"

FLOWSEAL_REPO = "Flowseal/zapret-discord-youtube"
FLOWSEAL_VERSION_URL = "https://raw.githubusercontent.com/Flowseal/zapret-discord-youtube/main/.service/version.txt"
KINLAY_REPO = "kinlay0/zapret2-discord-youtube-strats"
KINLAY_VERSION_URL = "https://raw.githubusercontent.com/kinlay0/zapret2-discord-youtube-strats/main/.service/version.txt"
KINLAY_TAG = " [kinlay0]"

PLACEHOLDER_IP = "203.0.113.113/32"
PLACEHOLDER_DOMAIN = "domain.example.abc"
# порт-заглушка, которую service.bat подставляет при выключенном игровом фильтре
GAME_FILTER_OFF_PORT = "12"
DEFAULT_GAME_RANGE = "1024-65535"


def winws_exe(root: Path) -> Path:
    return root / "bin" / WINWS_EXE


def winws_running() -> bool:
    return any(winutil.process_running(exe) for exe in (WINWS_EXE, LEGACY_EXE))


def kill_winws() -> None:
    for exe in (WINWS_EXE, LEGACY_EXE):
        if winutil.process_running(exe):
            winutil.kill_process(exe)


# ---------- наборы стратегий ----------

def kinlay0_dir(zdir: Path) -> Path | None:
    """Папка набора kinlay0; None — если в настройках указана та же папка, что и основная."""
    kdir = settings.kinlay0_dir()
    try:
        if kdir.resolve() == zdir.resolve():
            return None
    except OSError:
        pass
    return kdir


def local_version(root: Path) -> str | None:
    try:
        m = re.search(r'set\s+"LOCAL_VERSION=([^"]+)"', (root / "service.bat").read_text(encoding="utf-8", errors="replace"))
        if m:
            return m.group(1).strip()
    except OSError:
        pass
    try:
        return (root / "version.txt").read_text(encoding="utf-8").strip() or None
    except OSError:
        return None


def is_legacy(root: Path) -> bool:
    """В папке ещё zapret 1 (Flowseal до 2.0): winws.exe есть, winws2.exe нет."""
    return (root / "bin" / LEGACY_EXE).is_file() and not winws_exe(root).is_file()


def _natural_key(name: str):
    # как в service.bat: числа дополняются нулями до 8 знаков и сравниваются как строки
    return re.sub(r"\d+", lambda m: m.group(0).zfill(8), name).lower()


def _pack_names(root: Path) -> list[str]:
    """Имена .bat-стратегий набора без расширения, как их показывает service.bat."""
    if not winws_exe(root).is_file():
        return []
    check = (root / "bin" / LEGACY_EXE).is_file()  # рядом могли остаться .bat от zapret 1 — их не показываем
    names = []
    for p in root.glob("*.bat"):
        if p.name.lower().startswith("service"):
            continue
        if check:
            try:
                if WINWS_EXE not in p.read_text(encoding="utf-8", errors="replace").lower():
                    continue
            except OSError:
                continue
        names.append(p.stem)
    return sorted(names, key=_natural_key)


def list_strategies(zdir: Path) -> list[str]:
    """Общий список: сначала стратегии Flowseal, потом kinlay0 с пометкой « [kinlay0]»."""
    names = _pack_names(zdir)
    kdir = kinlay0_dir(zdir)
    if kdir is not None:
        names += [n + KINLAY_TAG for n in _pack_names(kdir)]
    return names


def strategy_pack(zdir: Path, strategy: str) -> Path:
    """Папка набора, к которому относится стратегия (её winws2.exe, bin и lua)."""
    if strategy.endswith(KINLAY_TAG):
        kdir = kinlay0_dir(zdir)
        if kdir is not None:
            return kdir
    return zdir


def strategy_bat(zdir: Path, strategy: str) -> Path:
    root = strategy_pack(zdir, strategy)
    name = strategy[:-len(KINLAY_TAG)] if root != zdir else strategy
    return root / f"{name}.bat"


# ---------- игровой фильтр ----------

@dataclass
class GameFilter:
    mode: str = "disabled"  # disabled | all | tcp | udp
    tcp: str = DEFAULT_GAME_RANGE
    udp: str = DEFAULT_GAME_RANGE

    @property
    def tcp_value(self) -> str:
        return self.tcp if self.mode in ("all", "tcp") else GAME_FILTER_OFF_PORT

    @property
    def udp_value(self) -> str:
        return self.udp if self.mode in ("all", "udp") else GAME_FILTER_OFF_PORT

    def to_dict(self) -> dict:
        return asdict(self)


_RANGE_ITEM = re.compile(r"^[1-9]\d{0,4}(-[1-9]\d{0,4})?$")


def validate_range(value: str) -> str | None:
    value = (value or "").replace(" ", "")
    if not value:
        return None
    for item in value.split(","):
        if not _RANGE_ITEM.match(item):
            return None
        a, _, b = item.partition("-")
        start, end = int(a), int(b or a)
        if start > 65535 or end > 65535 or start > end:
            return None
    return value


def game_filter_file(zdir: Path) -> Path:
    return zdir / "utils" / "game_filter.enabled"


def read_game_filter(zdir: Path) -> GameFilter:
    gf = GameFilter()
    try:
        text = game_filter_file(zdir).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return gf
    mode = "disabled"
    for raw in text.splitlines():
        key, _, val = raw.strip().partition("=")
        key, val = key.strip().lower(), val.strip()
        if key == "mode":
            mode = val.lower()
        elif key == "all":
            mode = "all"
        elif key in ("tcp", "udp"):
            if not val:
                mode = key
            elif validate_range(val):
                setattr(gf, key, validate_range(val))
    gf.mode = mode if mode in ("all", "tcp", "udp") else "disabled"
    return gf


def write_game_filter(zdir: Path, gf: GameFilter) -> None:
    write_text_atomic(game_filter_file(zdir), f"mode={gf.mode}\ntcp={gf.tcp}\nudp={gf.udp}\n")


# ---------- YouTube WS ----------

YOUTUBE_WS_MODES = ("disabled", "ws-disorder", "ws-disorder2", "ws-fake")
_YOUTUBE_WS_ACTIONS = {
    "ws-fake": (
        "--lua-desync=fake:blob=gz:tcp_seq=-10000:tcp_ack=-66000:ip_id=zero:repeats=5 "
        "--lua-desync=multidisorder:pos=1,midsld:ip_id=zero",
        "--blob=gz:0x00000000",
    ),
    "ws-disorder": ("--lua-desync=multidisorder:pos=1,midsld-1:ip_id=zero", ""),
    "ws-disorder2": ("--lua-desync=multidisorder:pos=1,sld+2,midsld+2,endhost-3:ip_id=zero", ""),
}


def youtube_ws_file(zdir: Path) -> Path:
    return zdir / "utils" / "youtube_ws.enabled"


def read_youtube_ws(zdir: Path) -> str:
    """Режим YouTube WS: если файла ещё нет — ws-disorder (как в service.bat)."""
    p = youtube_ws_file(zdir)
    try:
        text = p.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return "ws-disorder"
    for raw in text.splitlines():
        key, _, val = raw.strip().partition("=")
        if key.strip().lower() == "mode":
            mode = val.strip().lower()
            return mode if mode in YOUTUBE_WS_MODES else "disabled"
    return "disabled"


def write_youtube_ws(zdir: Path, mode: str) -> None:
    if mode not in YOUTUBE_WS_MODES:
        raise StrategyError(f"неизвестный режим YouTube WS: {mode}")
    write_text_atomic(youtube_ws_file(zdir), f"mode={mode}\n")


def youtube_ws_vars(zdir: Path, mode: str | None = None, pack: Path | None = None) -> tuple[str, str]:
    """(YoutubeWSOptions, YoutubeWSProfile) — так же, как :youtube_ws_status в service.bat.
    Режим — из основной папки zdir, lua-скрипты — из папки набора pack."""
    mode = read_youtube_ws(zdir) if mode is None else mode
    if mode not in _YOUTUBE_WS_ACTIONS:
        return "", ""
    lua = str(pack or zdir).rstrip("\\/") + "\\lua\\"
    actions, extra = _YOUTUBE_WS_ACTIONS[mode]
    opts = f'--wf-tcp-empty=1 --ipcache-hostname=1 --lua-init=@"{lua}wssize-compensate.lua" --lua-init=@"{lua}wssize-retry.lua"'
    if extra:
        opts += f" {extra}"
    prof = (
        "--name=GooglevideoWS --filter-tcp=443 --hostlist-domains=googlevideo.com --payload=all "
        "--in-range=-s1 --lua-desync=wssize_first_retry --lua-desync=wssize_compensate "
        "--in-range=x --lua-desync=wssize:wsize=1:scale=1 "
        f"--payload=tls_client_hello {actions} --new"
    )
    return opts, prof


# ---------- режим IPSet ----------

def ipset_all(zdir: Path) -> Path:
    return zdir / "lists" / "ipset-all.txt"


def ipset_mode(zdir: Path) -> str:
    """loaded | none | any — так же, как считает service.bat."""
    try:
        text = ipset_all(zdir).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return "any"
    if not text:
        return "any"
    return "none" if PLACEHOLDER_IP in text else "loaded"


# ---------- разбор .bat ----------

class StrategyError(ValueError):
    pass


_EXE_IN_START = re.compile(r"winws2\.exe", re.I)


def extract_winws_command(bat_text: str) -> str:
    """Аргументы winws2.exe из строки `start ... "%BIN%winws2.exe" ... ^`.

    Пустые строки внутри команды пропускаем: у zapret2 блоки опций разделены
    пустыми строками, и service.bat их тоже пропускает."""
    parts: list[str] = []
    capture = False
    for line in bat_text.splitlines():
        s = line.strip()
        if not capture:
            m = _EXE_IN_START.search(s)
            if not m or not s.lower().startswith("start"):
                continue
            capture = True
            s = s[m.end():]
            if s.startswith('"'):
                s = s[1:]
        elif not s:
            continue
        cont = s.endswith("^")
        if cont:
            s = s[:-1]
        if s.strip():
            parts.append(s.strip())
        if not cont:
            break
    if not capture:
        raise StrategyError("в файле нет строки запуска winws2.exe")
    return " ".join(parts)


def _cmd_unescape(s: str) -> str:
    """Снимаем экранирование cmd (^x -> x) вне кавычек."""
    out, in_quote, i = [], False, 0
    while i < len(s):
        c = s[i]
        if c == '"':
            in_quote = not in_quote
        elif c == "^" and not in_quote and i + 1 < len(s):
            i += 1
            c = s[i]
        out.append(c)
        i += 1
    return "".join(out)


def _split_args(s: str) -> list[str]:
    tokens, cur, in_quote, has = [], [], False, False
    for c in s:
        if c == '"':
            in_quote = not in_quote
            cur.append(c)
            has = True
        elif c.isspace() and not in_quote:
            if has:
                tokens.append("".join(cur))
            cur, has = [], False
        else:
            cur.append(c)
            has = True
    if has:
        tokens.append("".join(cur))
    return tokens


def build_args(zdir: Path, strategy: str, gf: GameFilter) -> list[str]:
    """Аргументы winws2.exe набора стратегии: bin и lua — из папки набора, списки и настройки — из zdir."""
    if strategy not in list_strategies(zdir):  # только .bat из папок наборов: «..\x» в реестр службы не попадёт
        raise StrategyError(f"нет стратегии «{strategy}»")
    pack = strategy_pack(zdir, strategy)
    bat = strategy_bat(zdir, strategy)
    try:
        text = bat.read_text(encoding="utf-8", errors="replace")
    except OSError as e:
        raise StrategyError(f"не найдена стратегия {bat.name}") from e
    cmd = extract_winws_command(text)
    root = str(pack).rstrip("\\/") + "\\"
    lists = str(zdir).rstrip("\\/") + "\\lists\\"
    yws_opts, yws_prof = youtube_ws_vars(zdir, pack=pack)
    values = {
        "BIN": root + "bin\\",
        "LISTS": lists,  # общие списки (сплит, игры, *-user.txt) — из основной папки
        "LUA": root + "lua\\",  # в .bat это ..\lua\ относительно bin — у службы нужен полный путь
        "GAMEFILTER": gf.tcp_value if gf.mode != "udp" else gf.udp_value,
        "GAMEFILTERTCP": gf.tcp_value,
        "GAMEFILTERUDP": gf.udp_value,
        "YOUTUBEWSOPTIONS": yws_opts,
        "YOUTUBEWSPROFILE": yws_prof,
    }
    cmd = cmd.replace("%~dp0", root)

    def sub(m: re.Match) -> str:
        name = m.group(1).upper()
        if name not in values:
            raise StrategyError(f"неизвестная переменная %{m.group(1)}% в {bat.name}")
        return values[name]

    cmd = re.sub(r"%([A-Za-z_][A-Za-z0-9_]*)%", sub, cmd)
    cmd = _cmd_unescape(cmd)
    # lua/blobs.lua ищет .bin относительно текущей папки, а служба стартует из System32.
    # --chdir без значения — перейти в папку exe (bin)
    args = ["--chdir"]
    for tok in _split_args(cmd):
        plain = tok.replace('"', "")
        # кавычки нужны только путям с пробелами; иначе пишем как service.bat
        args.append(plain if not any(ch.isspace() for ch in plain) else tok)
    return args


def build_bin_path(zdir: Path, strategy: str, gf: GameFilter) -> str:
    return f'"{winws_exe(strategy_pack(zdir, strategy))}" ' + " ".join(build_args(zdir, strategy, gf))


# ---------- служба ----------

_STATES = {1: "stopped", 2: "start_pending", 3: "stop_pending", 4: "running", 5: "continue_pending", 6: "pause_pending", 7: "paused"}


def service_state(name: str = SERVICE) -> str | None:
    """None — служба не установлена."""
    r = winutil.run(["sc", "query", name])
    m = re.search(r"STATE\s*:\s*(\d+)", r.stdout)
    if not m:
        return None
    return _STATES.get(int(m.group(1)), "unknown")


def installed_strategy() -> str | None:
    try:
        import winreg
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, STRATEGY_REG_KEY) as k:
            return str(winreg.QueryValueEx(k, STRATEGY_REG_VALUE)[0])
    except OSError:
        return None


def _set_installed_strategy(strategy: str) -> None:
    import winreg
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, STRATEGY_REG_KEY, 0, winreg.KEY_SET_VALUE) as k:
        winreg.SetValueEx(k, STRATEGY_REG_VALUE, 0, winreg.REG_SZ, strategy)


class ServiceError(RuntimeError):
    pass


def _check(r, what: str) -> None:
    if r.returncode != 0:
        msg = (r.stdout + r.stderr).strip().splitlines()
        raise ServiceError(f"{what}: {msg[-1] if msg else 'код ' + str(r.returncode)}")


def _wait_state(want: str, timeout: float = 15) -> bool:
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if service_state() == want:
            return True
        time.sleep(0.4)
    return service_state() == want


def tcp_timestamps_enable() -> None:
    """Как :tcp_enable в service.bat — нужно части стратегий."""
    out = winutil.run(["netsh", "interface", "tcp", "show", "global"]).stdout.lower()
    if not any("timestamps" in l and "enabled" in l for l in out.splitlines()):
        winutil.run(["netsh", "interface", "tcp", "set", "global", "timestamps=enabled"])


def autostart_enabled(name: str = SERVICE) -> bool | None:
    """True — служба стартует с Windows (AUTO_START), None — службы нет."""
    r = winutil.run(["sc", "qc", name])
    m = re.search(r"START_TYPE\s*:\s*(\d+)", r.stdout)
    if not m:
        return None
    return int(m.group(1)) == 2


def set_autostart(enabled: bool) -> None:
    if service_state() is None:
        raise ServiceError("служба не установлена")
    _check(winutil.run(["sc", "config", SERVICE, "start=", "auto" if enabled else "demand"]), "sc config")


def install_service(zdir: Path, strategy: str, start: bool, autostart: bool | None = None) -> None:
    """autostart=None — для новой службы выключен, для существующей не меняется."""
    exe = winws_exe(strategy_pack(zdir, strategy))
    if not exe.exists():
        raise ServiceError(f"нет {exe}")
    bin_path = build_bin_path(zdir, strategy, read_game_filter(zdir))
    tcp_timestamps_enable()
    if service_state() is None:
        start_type = "auto" if autostart else "demand"
        r = winutil.run(["sc", "create", SERVICE, "binPath=", bin_path, "DisplayName=", "zapret", "start=", start_type])
        _check(r, "sc create")
        winutil.run(["sc", "description", SERVICE, "Zapret DPI bypass software"])
    else:
        args = ["sc", "config", SERVICE, "binPath=", bin_path]
        if autostart is not None:
            args += ["start=", "auto" if autostart else "demand"]
        _check(winutil.run(args), "sc config")
    _set_installed_strategy(strategy)
    if start:
        start_service()


def reconfigure_service(zdir: Path) -> bool:
    """Пересобрать binPath установленной службы (после смены игрового фильтра/обновления).
    Возвращает True, если служба запущена и её нужно перезапустить."""
    strategy = installed_strategy()
    if service_state() is None or not strategy:
        return False
    bin_path = build_bin_path(zdir, strategy, read_game_filter(zdir))
    _check(winutil.run(["sc", "config", SERVICE, "binPath=", bin_path]), "sc config")
    return service_state() == "running"


def start_service() -> None:
    if winws_running() and service_state() != "running":
        raise ServiceError("winws уже запущен отдельно (через .bat). Закройте его или нажмите «Остановить».")
    tcp_timestamps_enable()
    r = winutil.run(["sc", "start", SERVICE])
    if r.returncode not in (0, 1056):  # 1056 — уже запущена
        _check(r, "sc start")
    if not _wait_state("running", 10):
        raise ServiceError("служба не запустилась — посмотрите «Диагностику» в service.bat")


def stop_all(stop_driver: bool = False) -> None:
    """Остановить службу и winws2.exe (и winws.exe от zapret 1). stop_driver — ещё и выгрузить WinDivert
    (для обновления файлов: драйвер грузится из папки того, кто его запустил)."""
    if service_state() not in (None, "stopped"):
        winutil.run(["sc", "stop", SERVICE])
        _wait_state("stopped", 15)
    if winws_running():
        kill_winws()
        time.sleep(0.5)
    if stop_driver:
        for drv in ("WinDivert", "WinDivert14"):
            if service_state(drv) not in (None, "stopped"):
                winutil.run(["sc", "stop", drv])
        time.sleep(0.5)


def restart_service() -> None:
    stop_all()
    start_service()


def remove_service() -> None:
    stop_all()
    if service_state() is not None:
        _check(winutil.run(["sc", "delete", SERVICE]), "sc delete")
    for drv in ("WinDivert", "WinDivert14"):
        if service_state(drv) is not None:
            winutil.run(["sc", "stop", drv])
            winutil.run(["sc", "delete", drv])


def packs_info(zdir: Path) -> list[dict]:
    kdir = kinlay0_dir(zdir)
    out = [{"id": "flowseal", "title": "Flowseal", "dir": str(zdir), "installed": winws_exe(zdir).is_file(),
            "legacy": is_legacy(zdir), "version": local_version(zdir), "count": len(_pack_names(zdir))}]
    if kdir is not None:
        out.append({"id": "kinlay0", "title": "kinlay0", "dir": str(kdir), "installed": winws_exe(kdir).is_file(),
                    "legacy": False, "version": local_version(kdir), "count": len(_pack_names(kdir))})
    return out


def status(zdir: Path) -> dict:
    state = service_state()
    strategies = list_strategies(zdir)
    return {
        "exe": WINWS_EXE,
        "dir": str(zdir),
        "exists": bool(strategies),  # есть хотя бы один рабочий набор стратегий
        "version": local_version(zdir),
        "packs": packs_info(zdir),
        "service": state,  # None — не установлена
        "strategy": installed_strategy() if state is not None else None,
        "autostart": autostart_enabled() if state is not None else False,
        "winws_running": winws_running(),
        "strategies": strategies,
        "game_filter": read_game_filter(zdir).to_dict(),
        "ipset_mode": ipset_mode(zdir),
        "youtube_ws": read_youtube_ws(zdir),
    }
