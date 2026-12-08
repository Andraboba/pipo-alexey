import { Button } from "../../ui/controls.jsx";

function message(d, tg, pack) {
  if (!d) return "Проверяю…";
  if (d.error) return d.error;
  if (tg && !d.installed) return "Не установлен — кнопка ниже скачает его в папку запрета";
  if (d.legacy) return "У вас zapret 1. Flowseal перешёл на ядро zapret2 — старые стратегии с winws.exe больше не обновляются";
  if (pack && !d.installed) return `Не установлен — кнопка ниже скачает стратегии в ${d.dir}, и они появятся в общем списке на «Пульте»`;
  if (d.newer) {
    const date = d.published ? " · " + new Date(d.published).toLocaleDateString("ru") : "";
    return `Вышла новая версия${date}. Установится только после вашего подтверждения`;
  }
  return "У вас последняя версия";
}

export default function UpdateCard({ title, repo, d, tg, pack, action, disabled, onRun }) {
  return (
    <div className={"card upd" + (d?.newer ? " newer" : "")}>
      <div className="card-title">{title} <span className="sub">{repo}</span></div>
      <div className="versions">
        <div><span>Установлен</span><b>{d?.local || ((tg || pack) && d && !d.installed ? "нет" : "—")}</b></div>
        <div><span>На GitHub</span><b className="latest">{d?.latest || "—"}</b></div>
      </div>
      <p className="upd-msg">{message(d, tg, pack)}</p>
      <Button kind={d?.newer ? "solid" : ""} disabled={disabled} onClick={onRun}>{action}</Button>
    </div>
  );
}
