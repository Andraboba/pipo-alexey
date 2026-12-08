import { useEffect, useState } from "react";
import { post, put } from "../../lib/api.js";
import { zapretView } from "../../lib/status.js";
import { go, useStore } from "../../store.jsx";
import { Button, Lamp, Switch, useAction } from "../../ui/controls.jsx";
import { useConfirm } from "../../ui/ConfirmDialog.jsx";
import { useToast } from "../../ui/Toasts.jsx";

export default function EngineCard() {
  const { status, setZapret, setRestartNeeded } = useStore();
  const z = status.zapret;
  const view = zapretView(z);
  const toast = useToast();
  const confirm = useConfirm();
  const act = useAction();
  const [strategy, setStrategy] = useState(z.strategy || z.strategies[0] || "");
  // список меняется после обновлений и установки kinlay0: выбор должен остаться из него
  useEffect(() => {
    setStrategy(z.strategy && z.strategies.includes(z.strategy) ? z.strategy : z.strategies[0] || "");
  }, [z.strategy, z.strategies.join("|")]);
  const TAG = " [kinlay0]";
  const groups = [
    ["Flowseal", z.strategies.filter((s) => !s.endsWith(TAG))],
    ["kinlay0", z.strategies.filter((s) => s.endsWith(TAG))],
  ].filter(([, list]) => list.length);
  const packs = (z.packs || []).filter((p) => p.installed || p.legacy);

  const installed = z.service !== null;
  const running = z.service === "running";

  const run = (path, msg) => async () => {
    setZapret(await post(path));
    if (path.endsWith("restart") || path.endsWith("start")) setRestartNeeded(false);
    toast(msg);
  };

  const install = async () => {
    const ok = await confirm({
      title: installed ? `Переключить службу на «${strategy}»?` : `Установить службу со стратегией «${strategy}»?`,
      body: installed
        ? "Аргументы службы пересоберутся из выбранного .bat. Если запрет работает — перезапустите его после этого."
        : <>Служба будет создана <b>без автозапуска</b> и <b>не запустится</b> сама — включите её кнопкой «Запустить», когда понадобится.</>,
      ok: installed ? "Переключить" : "Установить",
    });
    if (!ok) return;
    const nz = await post("/api/zapret/install", { strategy, start: false });
    setZapret(nz);
    if (nz.service === "running") setRestartNeeded(true);
    toast("Служба настроена: " + strategy);
  };

  const remove = async () => {
    const ok = await confirm({
      title: "Удалить службу zapret?",
      body: "Запрет остановится, служба и драйвер WinDivert будут удалены. Файлы в папке запрета и ваши списки останутся.",
      ok: "Удалить", danger: true,
    });
    if (ok) await act(async () => { setZapret(await post("/api/zapret/remove")); toast("Служба удалена"); });
  };

  const autostart = (on) => act(async () => {
    setZapret(await put("/api/zapret/autostart", { enabled: on }));
    toast(on ? "Автозапуск запрета включён" : "Автозапуск запрета выключен");
  });

  return (
    <div className="engine card" data-tour="engine">
      <div className="engine-head">
        <Lamp state={view.lamp} />
        <div>
          <div className="eyebrow">Служба zapret · ядро zapret2</div>
          <h1>{view.label}</h1>
          <div className="sub">{view.sub}</div>
        </div>
        <div className="engine-actions">
          <Button kind="solid" disabled={!installed || running} onClick={run("/api/zapret/start", "Запрет запущен")}>Запустить</Button>
          <Button disabled={!running && !z.winws_running} onClick={run("/api/zapret/stop", "Запрет остановлен")}>Остановить</Button>
          <Button disabled={!running} onClick={run("/api/zapret/restart", "Запрет перезапущен")}>Перезапустить</Button>
        </div>
      </div>

      <div className="grid2">
        <div className="field">
          <label htmlFor="z-strategy">Стратегия</label>
          <div className="row">
            <select id="z-strategy" value={strategy} onChange={(e) => setStrategy(e.target.value)}>
              {groups.map(([label, list]) => (
                <optgroup key={label} label={label}>
                  {list.map((s) => <option key={s} value={s}>{s}</option>)}
                </optgroup>
              ))}
            </select>
            <Button onClick={install}>{installed ? "Сменить стратегию" : "Установить службу"}</Button>
            <Button onClick={() => go("scan")}>Подбор</Button>
          </div>
          <p className="hint">Стратегии двух наборов: Flowseal и kinlay0 (если установлен). Не знаете, какую выбрать, или сайт не открывается — «Подбор» проверит все на нужных сайтах</p>
        </div>
        <div className="field">
          <div className="field-label">Автозапуск запрета</div>
          <Switch checked={z.autostart} disabled={!installed} onChange={autostart}>
            {!installed ? "Служба не установлена" : z.autostart ? "Включён" : "Выключен"}
          </Switch>
          <p className="hint">Выключен — запрет стартует только по кнопке «Запустить»</p>
        </div>
      </div>

      <div className="engine-foot">
        <span className="mono">
          {packs.length ? packs.map((p) => `${p.title} ${p.legacy ? "(zapret 1)" : p.version || "?"} · ${p.dir}`).join("  |  ") : z.dir}
        </span>
        {installed && <Button plain kind="link danger" onClick={remove}>Удалить службу</Button>}
      </div>
    </div>
  );
}
