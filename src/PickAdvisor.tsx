// Pick suggestions in champion select. The ranking comes from advisor.rs;
// this file only shows it.
import type { ReactNode } from "react";
import type { ChampionMap } from "./recordings";
import "./pick-advisor.css";

interface Pick {
  champion_id: number;
  win_rate: number;
  games: number;
  overall: number;
  mastery_level: number;
  mastery_points: number;
  recent_games: number;
  fills: string[];
}

export interface PickAdvice {
  position: string;
  opponent: number | null;
  opponent_estimated: boolean;
  likely: { champion_id: number; pick_rate: number }[];
  best: Pick | null;
  yours: Pick[];
  counters: Pick[];
  strongest: Pick[];
  current: Pick | null;
  swap: { from: Pick; to: Pick } | null;
  mastery_loaded: boolean;
}

const LANE: Record<string, string> = { top: "topo", jungle: "selva", mid: "meio", adc: "atirador", support: "suporte" };
const FILLS: Record<string, string> = {
  magic: "dano mágico", physical: "dano físico", frontline: "linha de frente",
  engage: "iniciação", peel: "proteção", sustain: "cura", cc: "controle de grupo",
};
/** Below this the number is mostly an estimate from both champions' averages. */
const FEW_GAMES = 100;

const pct = (v: number, digits = 1) => `${(v * 100).toLocaleString("pt-BR", { minimumFractionDigits: digits, maximumFractionDigits: digits })}%`;
const tone = (wr: number) => wr >= 0.51 ? "pa-good" : wr < 0.49 ? "pa-bad" : "";

function points(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toLocaleString("pt-BR", { maximumFractionDigits: 1 })} mi`;
  return n >= 1000 ? `${Math.round(n / 1000)} mil` : `${n}`;
}

function experience(p: Pick, masteryLoaded: boolean): string {
  if (p.mastery_points > 0) return `Maestria ${p.mastery_level} · ${points(p.mastery_points)}`;
  if (p.recent_games > 0) return `${p.recent_games} ${p.recent_games === 1 ? "partida recente" : "partidas recentes"}`;
  return masteryLoaded ? "Você nunca jogou" : "";
}

export function PickAdvisor({ advice, champions, iconUrl, splashUrl, onPick }: {
  advice: PickAdvice; champions: ChampionMap;
  iconUrl: (key: string) => string; splashUrl: (key: string) => string;
  onPick: (championId: number) => void;
}) {
  const name = (id: number) => champions[id]?.name ?? "...";
  const icon = (id: number, size: number) => champions[id]
    ? <img src={iconUrl(champions[id].key)} alt="" width={size} height={size} />
    : <span className="pa-noicon" style={{ width: size, height: size }} />;
  const lane = LANE[advice.position] ?? advice.position;
  const known = advice.opponent !== null;
  const rival = known ? name(advice.opponent!) : "";
  const rate = (p: Pick) => (
    <span className={`pa-wr ${tone(p.win_rate)}`} title={
      (known ? `Contra ${rival}` : "Média contra os inimigos mais comuns da rota")
      + ` · ${p.games.toLocaleString("pt-BR")} partidas${p.games < FEW_GAMES ? " (poucas: é uma estimativa)" : ""}`
      + ` · ${pct(p.overall)} contra todos`}>
      {p.games < FEW_GAMES && "≈"}{pct(p.win_rate)}
    </span>
  );

  const { current, swap, best } = advice;
  const versus = known ? <>contra <b>{rival}</b></> : <>contra os inimigos mais comuns</>;
  let verdict: ReactNode = null;
  if (swap) {
    verdict = <><b>{name(swap.from.champion_id)}</b> sofre {versus} ({pct(swap.from.win_rate, 0)}). Você também joga de <b>{name(swap.to.champion_id)}</b>, que vai melhor: {pct(swap.to.win_rate, 0)}.</>;
  } else if (current) {
    const how = current.win_rate >= 0.51 ? "vai bem" : current.win_rate < 0.49 ? "sofre" : "fica equilibrado";
    verdict = <><b>{name(current.champion_id)}</b> {how} {versus} ({pct(current.win_rate, 0)}).</>;
  }

  const row = (p: Pick) => (
    <button type="button" key={p.champion_id} className="pa-row" onClick={() => onPick(p.champion_id)}>
      {icon(p.champion_id, 34)}
      <span className="pa-row-text">
        <span className="pa-row-name">{name(p.champion_id)}</span>
        <span className="pa-row-sub">{experience(p, advice.mastery_loaded)}</span>
      </span>
      {rate(p)}
    </button>
  );
  const group = (title: string, picks: Pick[], empty: string) => (
    <div className="pa-group">
      <h4 className="q-label">{title}</h4>
      {picks.length > 0 ? picks.map(row) : <p className="pa-empty">{empty}</p>}
    </div>
  );

  // Something is hovered: its build is on screen, so only say if it is a good
  // idea and offer the way out.
  if (current) {
    const options = [...(swap ? [swap.to] : []), ...advice.yours, ...advice.counters]
      .filter((p, i, all) => all.findIndex(o => o.champion_id === p.champion_id) === i).slice(0, 4);
    return (
      <section className={`pa pa-compact ${swap ? "pa-warn" : ""}`} aria-label="Sugestão de campeão">
        <p className="pa-verdict">{verdict}</p>
        <div className="pa-chips">
          {options.map(p => (
            <button type="button" key={p.champion_id} className={`pa-chip ${p.champion_id === swap?.to.champion_id ? "is-main" : ""}`}
              onClick={() => onPick(p.champion_id)}>
              {icon(p.champion_id, 24)} {name(p.champion_id)} {rate(p)}
            </button>
          ))}
        </div>
      </section>
    );
  }

  return (
    <section className="pa" aria-label="Sugestões de campeão">
      <header className="pa-head">
        <h3>Quem pegar: {lane}</h3>
        {known ? (
          <span className="pa-rival">contra {icon(advice.opponent!, 22)} <b>{rival}</b>{advice.opponent_estimated && " (rota provável)"}</span>
        ) : advice.likely.length > 0 && (
          <span className="pa-rival" title="Com que frequência cada um aparece nesta rota">
            Podem vir:
            {advice.likely.map(o => <span key={o.champion_id} className="pa-likely" title={name(o.champion_id)}>{icon(o.champion_id, 22)} {pct(o.pick_rate, 0)}</span>)}
          </span>
        )}
      </header>

      {best && (
        <div className="pa-best">
          {champions[best.champion_id] && <div className="pa-best-art" style={{ backgroundImage: `url(${splashUrl(champions[best.champion_id].key)})` }} />}
          <div className="pa-best-body">
            <span className="q-label">Melhor escolha para você</span>
            <h2>{name(best.champion_id)}</h2>
            <p className="pa-best-why">
              {verdict ?? <>{pct(best.win_rate)} de vitória {versus}.</>}
            </p>
            <div className="pa-tags">
              {experience(best, advice.mastery_loaded) && <span>{experience(best, advice.mastery_loaded)}</span>}
              {best.fills.map(f => <span key={f}>Traz {FILLS[f] ?? f}</span>)}
            </div>
          </div>
          <div className="pa-best-side">
            <span className="pa-best-wr">{rate(best)}</span>
            <button type="button" className="q-btn q-btn-primary" onClick={() => onPick(best.champion_id)}>Selecionar</button>
          </div>
        </div>
      )}

      <div className="pa-groups">
        {group("Seus melhores aqui", advice.yours, "Nenhum campeão seu com maestria nesta rota.")}
        {group(known ? `Bons contra ${rival}` : "Bons contra os comuns", advice.counters, "Nenhum outro com vantagem clara.")}
        {group("Mais fortes do patch", advice.strongest, "Sem dados agora.")}
      </div>
    </section>
  );
}
