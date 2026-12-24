// Pick suggestions in champion select. The ranking comes from advisor.rs;
// this file only shows it.
import type { ReactNode } from "react";
import { language, t, tn } from "./i18n";
import type { ChampionMap } from "./recordings";
import "./pick-advisor.css";

interface Pick {
  champion_id: number;
  win_rate: number;
  games: number;
  estimated: boolean;
  worst: { champion_id: number; win_rate: number } | null;
  overall: number;
  mastery_level: number;
  mastery_points: number;
  recent_games: number;
  fills: string[];
}

export interface PickAdvice {
  rank: string;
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

const LANE: Record<string, string> = { top: t("top"), jungle: t("jungle"), mid: t("mid"), adc: t("bot"), support: t("support") };
const FILLS: Record<string, string> = {
  magic: t("Brings magic damage"), physical: t("Brings physical damage"), frontline: t("Brings a frontline"),
  engage: t("Brings engage"), peel: t("Brings peel"), sustain: t("Brings healing"), cc: t("Brings crowd control"),
};
const RANK: Record<string, string> = {
  iron: t("Iron"), bronze: t("Bronze"), silver: t("Silver"), gold: t("Gold"), platinum: t("Platinum"),
  emerald: t("Emerald"), diamond: t("Diamond"), master_plus: t("Master or above"),
};

const pct = (v: number, digits = 1) => `${(v * 100).toLocaleString(language().locale, { minimumFractionDigits: digits, maximumFractionDigits: digits })}%`;
const tone = (wr: number) => wr >= 0.51 ? "pa-good" : wr < 0.49 ? "pa-bad" : "";

function points(n: number): string {
  if (n >= 1_000_000) return t("{0}M", (n / 1_000_000).toLocaleString(language().locale, { maximumFractionDigits: 1 }));
  return n >= 1000 ? t("{0}k", Math.round(n / 1000)) : `${n}`;
}

function experience(p: Pick, masteryLoaded: boolean): string {
  if (p.mastery_points > 0) return t("Mastery {0} · {1}", p.mastery_level, points(p.mastery_points));
  if (p.recent_games > 0) return p.recent_games === 1 ? t("1 recent game") : t("{0} recent games", p.recent_games);
  return masteryLoaded ? t("You never played it") : "";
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
      [known ? t("Against {0}", rival) : t("Average against the most common enemies in the lane"),
        t("{0} games", p.games.toLocaleString(language().locale)) + (p.estimated ? ` ${t("(few: an estimate)")}` : ""),
        t("{0} against everyone", pct(p.overall))].join(" · ")}>
      {p.estimated && "≈"}{pct(p.win_rate)}
    </span>
  );

  const { current, swap, best } = advice;
  const versus = known ? tn("against {0}", <b>{rival}</b>) : t("against the most common enemies");
  let verdict: ReactNode = null;
  if (swap) {
    verdict = tn("{0} struggles {1} ({2}). You also play {3}, which does better: {4}.",
      <b>{name(swap.from.champion_id)}</b>, versus, pct(swap.from.win_rate, 0), <b>{name(swap.to.champion_id)}</b>, pct(swap.to.win_rate, 0));
  } else if (current) {
    verdict = tn(current.win_rate >= 0.51 ? "{0} does well {1} ({2})." : current.win_rate < 0.49 ? "{0} struggles {1} ({2})." : "{0} is even {1} ({2}).",
      <b>{name(current.champion_id)}</b>, versus, pct(current.win_rate, 0));
  }

  /** Why the headline is the headline, in the player's terms. */
  const why = (p: Pick) => {
    const yours = p.mastery_points >= 50_000 ? `${t("You know this one well.")} ` : p.mastery_points >= 10_000 ? `${t("You already play this one.")} ` : "";
    return <>
      {yours}{tn(p.estimated ? "Wins {0} {1}, an estimate: there are few games." : "Wins {0} {1}.", pct(p.win_rate), versus)}
      {p.worst && p.worst.win_rate < 0.49 && <> {tn("Careful with {0}: {1}.", <b>{name(p.worst.champion_id)}</b>, pct(p.worst.win_rate, 0))}</>}
    </>;
  };

  const row = (p: Pick, value: ReactNode) => (
    <button type="button" key={p.champion_id} className="pa-row" onClick={() => onPick(p.champion_id)}>
      {icon(p.champion_id, 34)}
      <span className="pa-row-text">
        <span className="pa-row-name">{name(p.champion_id)}</span>
        <span className="pa-row-sub">{experience(p, advice.mastery_loaded)}</span>
      </span>
      {value}
    </button>
  );
  // The headline is not repeated in the lists.
  const group = (title: string, hint: string, picks: Pick[], empty: string, value = rate) => {
    const list = picks.filter(p => p.champion_id !== best?.champion_id).slice(0, 4);
    return (
      <div className="pa-group">
        <h4 className="q-label">{title}</h4>
        <p className="pa-hint">{hint}</p>
        {list.length > 0 ? list.map(p => row(p, value(p))) : <p className="pa-empty">{empty}</p>}
      </div>
    );
  };
  const overall = (p: Pick) => <span className={`pa-wr ${tone(p.overall)}`} title={t("Win rate in this lane, against everyone")}>{pct(p.overall)}</span>;

  // Something is hovered: its build is on screen, so only say if it is a good
  // idea and offer the way out.
  if (current) {
    const options = [...(swap ? [swap.to] : []), ...advice.yours, ...advice.counters]
      .filter((p, i, all) => all.findIndex(o => o.champion_id === p.champion_id) === i).slice(0, 4);
    return (
      <section className={`pa pa-compact ${swap ? "pa-warn" : ""}`} aria-label={t("Champion suggestions")}>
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
    <section className="pa" aria-label={t("Champion suggestions")}>
      <header className="pa-head">
        <div>
          <h3>{t("Who to pick: {0}", lane)}</h3>
          <p className="pa-source">{known ? t("Worked out against {0}", rival) : t("Changes once your lane opponent picks")} · {t("{0} data, worldwide", RANK[advice.rank] ?? advice.rank)}</p>
        </div>
        {known ? (
          <span className="pa-rival">{tn("against {0}", <>{icon(advice.opponent!, 22)} <b>{rival}</b></>)}{advice.opponent_estimated && ` ${t("(likely lane)")}`}</span>
        ) : advice.likely.length > 0 && (
          <span className="pa-rival" title={t("How often each one shows up in this lane")}>
            {t("Most common in the lane:")}
            {advice.likely.map(o => <span key={o.champion_id} className="pa-likely" title={name(o.champion_id)}>{icon(o.champion_id, 22)} {pct(o.pick_rate, 0)}</span>)}
          </span>
        )}
      </header>

      {best && (
        <div className="pa-best">
          {champions[best.champion_id] && <div className="pa-best-art" style={{ backgroundImage: `url(${splashUrl(champions[best.champion_id].key)})` }} />}
          <div className="pa-best-body">
            <span className="q-label">{!advice.yours.some(p => p.champion_id === best.champion_id) && !swap ? t("Best pick")
              : known ? t("Your best against {0}", rival) : t("Safe pick among yours")}</span>
            <h2>{name(best.champion_id)}</h2>
            <p className="pa-best-why">
              {verdict ?? why(best)}
            </p>
            <div className="pa-tags">
              {experience(best, advice.mastery_loaded) && <span>{experience(best, advice.mastery_loaded)}</span>}
              {best.fills.map(f => <span key={f}>{FILLS[f] ?? f}</span>)}
            </div>
          </div>
          <div className="pa-best-side">
            <span className="pa-best-wr">{rate(best)}</span>
            <button type="button" className="q-btn q-btn-primary" onClick={() => onPick(best.champion_id)}>{t("Select")}</button>
          </div>
        </div>
      )}

      <div className="pa-groups">
        {group(t("Your champions"), known ? t("Win rate against {0}", rival) : t("Win rate against the most common"), advice.yours, t("None of yours has mastery in this lane."))}
        {group(known ? t("Beat {0}", rival) : t("Beat the most common"), t("Even if you do not play them"), advice.counters, t("No other with a clear edge."))}
        {group(t("Strongest this patch"), t("Win rate in the lane against everyone"), advice.strongest, t("No data right now."), overall)}
      </div>
    </section>
  );
}
