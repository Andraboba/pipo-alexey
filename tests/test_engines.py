"""Одно ядро zapret2, два набора стратегий: Flowseal (основная папка) и kinlay0 (своя папка)."""
from __future__ import annotations

import json
import zipfile
from unittest import mock

from app import migrate, scan, settings, updater, zapret
from tests.test_core import TempCase

# как в сборке kinlay0: блоки опций разделены пустыми строками, пути относительно bin
BAT2 = r'''@echo off
set "BIN=%~dp0bin\"
set "LISTS=..\lists\"
set "LUA=..\lua\"
cd /d "%BIN%"

start "zapret: %~n0" /min "%BIN%winws2.exe" --wf-tcp-out=80,443,%GameFilterTCP% --wf-udp-out=443,%GameFilterUDP% %YoutubeWSOptions% ^

--lua-init=@"%LUA%zapret-lib.lua" ^
--lua-init=@"%LUA%zapret-antidpi.lua" ^

%YoutubeWSProfile% ^
--name="domain tls" ^
--filter-tcp=80,443 ^
--hostlist="%LISTS%list-general.txt" ^
--payload=tls_client_hello ^
--lua-desync=fake:blob=tls_google:repeats=6 ^
--lua-desync=multisplit:pos=2
'''

TAG = zapret.KINLAY_TAG


class Zapret2Case(TempCase):
    def setUp(self):
        super().setUp()
        self.z2 = self.tmp / "Zapret2"
        for d in ("bin", "lists", "lua", "utils"):
            (self.z2 / d).mkdir(parents=True)
        (self.z2 / "bin" / "winws2.exe").write_bytes(b"winws2")
        (self.z2 / "service.bat").write_text('@echo off\nset "LOCAL_VERSION=1.1.5"\n', encoding="utf-8")
        (self.z2 / "general (SIMPLE FAKE).bat").write_text(BAT2, encoding="utf-8")
        (self.z2 / "general (ALT14).bat").write_text(BAT2, encoding="utf-8")
        (self.z2 / "lists" / "ipset-all.txt").write_text("192.0.2.0/24\n", encoding="utf-8")
        blobs = {"tls_google": "tls_clienthello_www_google_com.bin", "tls_4pda": "tls_clienthello_4pda_to.bin",
                 "stun2": "stun2.bin", "tls_ghost": "tls_clienthello_missing.bin"}  # .bin последнего нет
        (self.z2 / "lua" / "blobs.lua").write_text(
            "local blobs = {\n" + "".join(f'\t{k} = "{v}",\n' for k, v in blobs.items()) + "}\n", encoding="utf-8")
        for k, v in blobs.items():
            if k != "tls_ghost":
                (self.z2 / "bin" / v).write_bytes(b"fake")
        settings.save({"zapret_dir": str(self.z), "zapret2_dir": str(self.z2)})


class StrategyListTests(Zapret2Case):
    def test_merged_list_flowseal_first(self):
        self.assertEqual(zapret.list_strategies(self.z),
                         ["general", "general (ALT)", "general (ALT14)" + TAG, "general (SIMPLE FAKE)" + TAG])

    def test_pack_of_strategy(self):
        self.assertEqual(zapret.strategy_pack(self.z, "general"), self.z)
        self.assertEqual(zapret.strategy_pack(self.z, "general (ALT14)" + TAG), self.z2)
        self.assertEqual(zapret.strategy_bat(self.z, "general (ALT14)" + TAG), self.z2 / "general (ALT14).bat")

    def test_same_folder_means_no_kinlay0(self):
        settings.save({"zapret2_dir": str(self.z)})
        self.assertEqual(zapret.list_strategies(self.z), ["general", "general (ALT)"])

    def test_kinlay0_not_installed(self):
        (self.z2 / "bin" / "winws2.exe").unlink()
        self.assertEqual(zapret.list_strategies(self.z), ["general", "general (ALT)"])

    def test_legacy_zapret1_hidden(self):
        (self.z / "bin" / "winws2.exe").rename(self.z / "bin" / "winws.exe")
        for f in ("general.bat", "general (ALT).bat"):
            p = self.z / f
            p.write_text(p.read_text(encoding="utf-8").replace("winws2.exe", "winws.exe"), encoding="utf-8")
        self.assertTrue(zapret.is_legacy(self.z))
        self.assertEqual(zapret.list_strategies(self.z), ["general (ALT14)" + TAG, "general (SIMPLE FAKE)" + TAG])
        st = {p["id"]: p for p in zapret.packs_info(self.z)}
        self.assertTrue(st["flowseal"]["legacy"])
        self.assertEqual(st["kinlay0"]["count"], 2)


class Kinlay0ArgsTests(Zapret2Case):
    def test_pack_files_and_shared_lists(self):
        args = zapret.build_args(self.z, "general (SIMPLE FAKE)" + TAG, zapret.GameFilter("tcp", "1024-65535"))
        k, z = str(self.z2) + "\\", str(self.z) + "\\"
        self.assertIn(f"--lua-init=@{k}lua\\zapret-lib.lua", args)  # lua — своего набора
        self.assertIn(f"--hostlist={z}lists\\list-general.txt", args)  # списки — общие, из основной папки
        self.assertIn('--name="domain tls"', args)  # пробел внутри — кавычки остаются
        self.assertEqual(args[-1], "--lua-desync=multisplit:pos=2")  # пустые строки не обрывают команду
        self.assertIn("--wf-tcp-out=80,443,1024-65535", args)
        self.assertIn("--wf-udp-out=443,12", args)
        self.assertFalse([a for a in args if "..\\" in a or "%" in a])
        self.assertEqual(args[0], "--chdir")  # иначе служба из System32 не найдёт фейки blobs.lua

    def test_youtube_ws_lua_from_pack(self):
        zapret.write_youtube_ws(self.z, "ws-disorder")
        args = zapret.build_args(self.z, "general (ALT14)" + TAG, zapret.GameFilter())
        self.assertIn(f"--lua-init=@{self.z2}\\lua\\wssize-retry.lua", args)
        self.assertIn("--name=GooglevideoWS", args)

    def test_bin_path_uses_pack_exe(self):
        self.assertTrue(zapret.build_bin_path(self.z, "general (ALT14)" + TAG, zapret.GameFilter()).startswith(
            f'"{self.z2 / "bin" / "winws2.exe"}" '))
        self.assertTrue(zapret.build_bin_path(self.z, "general", zapret.GameFilter()).startswith(
            f'"{self.z / "bin" / "winws2.exe"}" '))

    def test_untagged_name_of_kinlay0_refused(self):
        with self.assertRaises(zapret.StrategyError):
            zapret.build_args(self.z, "general (ALT14)", zapret.GameFilter())


def release_zip(path, files: dict[str, str]):
    with zipfile.ZipFile(path, "w") as z:
        for name, text in files.items():
            z.writestr(name, text)
    return path


class PackUpdateTests(Zapret2Case):
    def run_update(self, pack, zp, version, state=None, strategy=None):
        rel = {"version": version, "assets": [{"name": zp.name, "url": "u", "sha256": None}]}
        with mock.patch.object(updater, "_cached_release", return_value=rel), \
             mock.patch.object(updater, "download", return_value=zp), \
             mock.patch.object(zapret, "service_state", return_value=state), \
             mock.patch.object(zapret, "installed_strategy", return_value=strategy), \
             mock.patch.object(zapret, "winws_running", return_value=False), \
             mock.patch.object(zapret, "stop_all") as stop, \
             mock.patch.object(zapret, "reconfigure_service") as reconf:
            updater.update_pack(updater.Job(pack), pack, None)
        return stop, reconf

    def test_safe_extract_wants_winws2(self):
        zp = release_zip(self.tmp / "r.zip", {"service.bat": "x", "bin/winws2.exe": "x"})
        self.assertTrue((updater.safe_extract(zp, self.tmp / "x", "winws2.exe") / "bin" / "winws2.exe").is_file())
        with self.assertRaises(updater.UpdateError):
            updater.safe_extract(zp, self.tmp / "y", "winws.exe")

    def test_fresh_kinlay0_install_joins_list(self):
        target = self.tmp / "Fresh2"
        settings.save({"zapret2_dir": str(target)})
        zp = release_zip(self.tmp / "k.zip", {
            "service.bat": 'set "LOCAL_VERSION=1.2.0"', "bin/winws2.exe": "x",
            "lists/ipset-all.txt": "192.0.2.0/24\n", "general (EXP).bat": BAT2})
        stop, _ = self.run_update("kinlay0", zp, "1.2.0")
        stop.assert_called_once_with(stop_driver=True)  # WinDivert один на всех — на время установки выгружаем
        self.assertTrue((target / "bin" / "winws2.exe").is_file())
        self.assertIn("general (EXP)" + TAG, zapret.list_strategies(self.z))

    def test_kinlay0_into_main_folder_refused(self):
        settings.save({"zapret2_dir": str(self.z)})
        zp = release_zip(self.tmp / "k.zip", {"service.bat": "x", "bin/winws2.exe": "x"})
        with self.assertRaises(updater.UpdateError):
            self.run_update("kinlay0", zp, "1.2.0")

    def test_flowseal_zapret1_to_2(self):
        # в основной папке zapret 1: winws.exe и .bat под него, один из них свой (в релизе его нет)
        (self.z / "bin" / "winws2.exe").rename(self.z / "bin" / "winws.exe")
        old = (self.z / "general.bat").read_text(encoding="utf-8").replace("winws2.exe", "winws.exe")
        for f in ("general.bat", "general (ALT).bat", "general (MY OLD).bat"):
            (self.z / f).write_text(old, encoding="utf-8")
        new = old.replace("winws.exe", "winws2.exe")
        zp = release_zip(self.tmp / "f.zip", {
            "service.bat": 'set "LOCAL_VERSION=2.0.0"', "bin/winws2.exe": "x", "general.bat": new,
            "general (SIMPLE FAKE).bat": new})
        _, reconf = self.run_update("zapret", zp, "2.0.0", state="running", strategy="general")
        self.assertFalse((self.z / "bin" / "winws.exe").exists())
        self.assertFalse((self.z / "general (ALT).bat").exists())  # стратегии zapret 1 убраны
        self.assertFalse((self.z / "general (MY OLD).bat").exists())
        self.assertFalse(zapret.is_legacy(self.z))
        self.assertEqual(zapret.list_strategies(self.z)[:2], ["general", "general (SIMPLE FAKE)"])
        reconf.assert_called_once_with(self.z)  # служба — на winws2.exe с той же стратегией
        backups = list((self.data / "backups").glob("zapret-*.zip"))
        with zipfile.ZipFile(backups[0]) as bz:
            self.assertIn("bin/winws.exe", bz.namelist())
            self.assertIn("general (MY OLD).bat", bz.namelist())


class MigrateTests(Zapret2Case):
    def write_legacy(self, engine):
        f = settings.settings_file()
        data = json.loads(f.read_text(encoding="utf-8"))
        f.write_text(json.dumps(data | {"engine": engine, "strategies": {"zapret2": "general (ALT14)"}}), encoding="utf-8")

    def test_zapret2_user_moves_to_common_list(self):
        self.write_legacy("zapret2")
        (self.z2 / "utils" / "game_filter.enabled").write_text("mode=udp\ntcp=1024-65535\nudp=40000-41000\n", encoding="utf-8")
        (self.z2 / "lists" / "list-general-user.txt").write_text("from-zapret2.example\n", encoding="utf-8")
        with mock.patch.object(zapret, "service_state", return_value="running"), \
             mock.patch.object(zapret, "installed_strategy", return_value="general (ALT14)"), \
             mock.patch.object(zapret, "stop_all"), \
             mock.patch.object(zapret, "install_service") as install:
            self.assertTrue(migrate.run(lambda *a, **k: None))
        install.assert_called_once_with(self.z, "general (ALT14)" + TAG, start=True)
        self.assertEqual(zapret.read_game_filter(self.z).udp, "40000-41000")
        self.assertIn("from-zapret2.example", self.lines("list-general-user.txt"))
        self.assertIsNone(settings.legacy_engine())
        self.assertFalse(migrate.run(lambda *a, **k: None))  # второй раз — нечего

    def test_flowseal_user_untouched(self):
        self.write_legacy("flowseal")
        before = (self.z / "utils" / "game_filter.enabled").read_bytes()
        with mock.patch.object(zapret, "install_service") as install:
            self.assertTrue(migrate.run(lambda *a, **k: None))
        install.assert_not_called()
        self.assertEqual((self.z / "utils" / "game_filter.enabled").read_bytes(), before)
        self.assertIsNone(settings.legacy_engine())


class ScanLastTests(Zapret2Case):
    def test_last_result(self):
        scan.save_last({"best": "general (ALT14)" + TAG})
        self.assertEqual(scan.load_last()["best"], "general (ALT14)" + TAG)


class ApiTests(Zapret2Case):
    def test_same_folder_for_both_packs_refused(self):
        from fastapi import HTTPException
        from app import api
        with self.assertRaises(HTTPException):
            api.settings_put({"zapret2_dir": str(self.z)})

    def test_status_lists_packs(self):
        with mock.patch.object(zapret, "service_state", return_value=None), \
             mock.patch.object(zapret, "winws_running", return_value=False):
            st = zapret.status(self.z)
        self.assertTrue(st["exists"])
        self.assertEqual([p["id"] for p in st["packs"]], ["flowseal", "kinlay0"])
        self.assertEqual(st["packs"][1]["version"], "1.1.5")
