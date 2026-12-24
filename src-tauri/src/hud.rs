//! Data behind the native in-game HUD (`hud_windows.rs`): what the panel
//! shows, where things sit on screen, and the spell timers. No drawing here,
//! so all of it can be tested without a window.

use crate::models::{AppState, ConnectionStatus, LiveGamePlayer, MatchHistoryEntry, ChampionBuild, Cooldown};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};
use std::time::Instant;

// --- Shared tables (the same file the frontend imports) ---

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
pub struct Bench {
    pub cs_min: f64,
    pub gold_min: f64,
    pub kda: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GameTables {
    spell_cooldowns: HashMap<i64, f64>,
    tiers: HashMap<String, Bench>,
    roles: HashMap<String, Bench>,
}

static TABLES: LazyLock<GameTables> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../src/game-data.json")).expect("src/game-data.json is valid")
});

const TELEPORT: i64 = 12;
/// When Teleport becomes Unleashed Teleport, in game time.
const UNLEASHED_AT: f64 = 600.0;
/// What the top lane quest takes off Unleashed Teleport (patch 26.19). The
/// game does not report who has finished it.
const TOP_QUEST_CUT: f64 = 30.0;
/// Summoner spell haste of Ionian Boots of Lucidity, their upgrade, and the
/// Cosmic Insight rune.
const BOOTS_HASTE: [(i64, f64); 2] = [(3158, 10.0), (3171, 20.0)];
const INSIGHT_HASTE: f64 = 18.0;

/// Cooldown of a spell used now, or None for the ones not worth timing
/// (Smite, unknown). `inspiration` is whether the player has that rune tree.
pub fn spell_cooldown(spell: i64, level: i64, items: &[i64], inspiration: bool, top: bool, game_time: f64) -> Option<Cooldown> {
    let unleashed = spell == TELEPORT && game_time >= UNLEASHED_AT;
    let base = if unleashed {
        // 330 s at level 1 down to 240 s at level 18.
        330.0 - 90.0 * (level.clamp(1, 18) - 1) as f64 / 17.0
    } else {
        *TABLES.spell_cooldowns.get(&spell)?
    };
    let boots = BOOTS_HASTE.iter().filter(|(id, _)| items.contains(id)).map(|(_, haste)| *haste).fold(0.0, f64::max);
    let with = |base: f64, haste: f64| base * 100.0 / (100.0 + haste);
    Some(Cooldown {
        full: with(base, boots),
        earliest: with(
            if unleashed && top { base - TOP_QUEST_CUT } else { base },
            if inspiration { boots + INSIGHT_HASTE } else { boots },
        ),
    })
}

// --- Full item prices ---

#[derive(Debug, Clone, Default)]
struct Item { total: f64, from: Vec<i64> }

static ITEMS: LazyLock<RwLock<HashMap<i64, Item>>> = LazyLock::new(Default::default);
static VERSION: LazyLock<RwLock<String>> = LazyLock::new(Default::default);

/// What an item is worth in full. The game's own `price` is only the cost of
/// the last combine (325 for a 3000 gold Kraken Slayer), so it is just the
/// fallback for items missing from the catalog.
pub fn item_value(id: i64, combine_price: f64) -> f64 {
    ITEMS.read().unwrap().get(&id).map_or(combine_price, |i| i.total)
}

pub fn item_icon_url(id: i64) -> String {
    format!("https://ddragon.leagueoflegends.com/cdn/{}/img/item/{id}.png", VERSION.read().unwrap())
}

/// Whether `held` is `wanted` or was built out of it (upgraded boots).
fn covers(items: &HashMap<i64, Item>, held: i64, wanted: i64) -> bool {
    held == wanted || items.get(&held).is_some_and(|i| i.from.iter().any(|&part| covers(items, part, wanted)))
}

/// What is left to pay for an item, using up the parts already in the bag.
fn missing_cost(items: &HashMap<i64, Item>, id: i64, bag: &mut Vec<i64>) -> f64 {
    if let Some(i) = bag.iter().position(|&held| held == id) { bag.swap_remove(i); return 0.0; }
    let Some(item) = items.get(&id) else { return 0.0 };
    let total = |id: &i64| items.get(id).map_or(0.0, |i| i.total);
    item.total + item.from.iter().map(|part| missing_cost(items, *part, bag) - total(part)).sum::<f64>()
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Owned,
    /// The next one to buy, and the gold still missing for it.
    Next(f64),
    Later,
}

/// Boots and core items in buying order.
fn build_steps(items: &HashMap<i64, Item>, build: &ChampionBuild, held: &[i64], gold: f64) -> Vec<(i64, Step)> {
    let mut next = false;
    build.boots.iter().take(1).chain(build.core_items.iter().take(5)).filter(|id| items.contains_key(id)).take(6).map(|&id| {
        let step = if held.iter().any(|&h| covers(items, h, id)) { Step::Owned }
            else if next { Step::Later }
            else { next = true; Step::Next((missing_cost(items, id, &mut held.to_vec()) - gold).max(0.0).ceil()) };
        (id, step)
    }).collect()
}

static CHAMPION_IDS: LazyLock<RwLock<HashMap<String, i64>>> = LazyLock::new(Default::default);

/// The numeric id behind the game's `rawChampionName`
/// ("game_character_displayname_MonkeyKing"), once the catalog has loaded.
pub fn champion_id(raw_name: &str) -> Option<i64> {
    let key = raw_name.rsplit('_').next()?.to_lowercase();
    CHAMPION_IDS.read().unwrap().get(&key).copied()
}

/// Loads the catalog once at startup, retrying while there is no network.
pub async fn load_catalog() {
    loop {
        match fetch_catalog().await {
            Ok((version, items, champions)) if !items.is_empty() && !champions.is_empty() => {
                *VERSION.write().unwrap() = version;
                *ITEMS.write().unwrap() = items;
                *CHAMPION_IDS.write().unwrap() = champions;
                return;
            }
            Ok(_) => log::warn!("Game catalog came back empty"),
            Err(e) => log::warn!("Game catalog not loaded: {}", e),
        }
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    }
}

async fn fetch_catalog() -> Result<(String, HashMap<i64, Item>, HashMap<String, i64>), reqwest::Error> {
    const CDN: &str = "https://ddragon.leagueoflegends.com";
    let versions: Vec<String> = reqwest::get(format!("{CDN}/api/versions.json")).await?.json().await?;
    let Some(version) = versions.first() else { return Ok(Default::default()) };
    let raw: serde_json::Value = reqwest::get(format!("{CDN}/cdn/{version}/data/en_US/item.json")).await?.json().await?;
    let items = raw["data"].as_object().into_iter().flatten()
        .filter_map(|(id, item)| Some((id.parse().ok()?, Item {
            total: item["gold"]["total"].as_f64()?,
            from: item["from"].as_array().into_iter().flatten().filter_map(|p| p.as_str()?.parse().ok()).collect(),
        })))
        .collect();
    let raw: serde_json::Value = reqwest::get(format!("{CDN}/cdn/{version}/data/en_US/champion.json")).await?.json().await?;
    let champions = raw["data"].as_object().into_iter().flatten()
        .filter_map(|(id, champ)| Some((id.to_lowercase(), champ["key"].as_str()?.parse().ok()?)))
        .collect();
    Ok((version.clone(), items, champions))
}

// --- Layout ---

/// Everything is stored as a fraction of the game's height, measured from the
/// centre of its window, so a layout survives a change of resolution.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Vec2 { pub x: f64, pub y: f64 }

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpellGrid {
    /// Top-left of the first enemy's first spell.
    pub origin: Vec2,
    /// From a player's first spell to the second.
    pub pair: Vec2,
    /// From one player to the next.
    pub row: Vec2,
    pub size: f64,
}

pub const ROWS: usize = 5;

impl SpellGrid {
    pub fn cell(&self, row: usize, slot: usize) -> Vec2 {
        Vec2 {
            x: self.origin.x + self.row.x * row as f64 + self.pair.x * slot as f64,
            y: self.origin.y + self.row.y * row as f64 + self.pair.y * slot as f64,
        }
    }

    /// Applies a drag of one of the four handles. Each handle moves with the
    /// pointer: the first box moves everything, the second one sets where the
    /// second spell is, the last row's first box spreads the rows, and its
    /// second box resizes.
    pub fn drag(&self, handle: Handle, d: Vec2) -> SpellGrid {
        let mut g = *self;
        let last = (ROWS - 1) as f64;
        match handle {
            Handle::Move => { g.origin.x += d.x; g.origin.y += d.y; }
            Handle::Pair => { g.pair.x += d.x; g.pair.y += d.y; }
            Handle::Rows => { g.row.x += d.x / last; g.row.y += d.y / last; }
            Handle::Size => { g.size = (g.size + d.x.max(d.y)).clamp(0.012, 0.08); }
        }
        g
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Handle { Move, Pair, Rows, Size }

impl Handle {
    pub fn at(row: usize, slot: usize) -> Option<Handle> {
        match (row, slot) {
            (0, 0) => Some(Handle::Move),
            (0, 1) => Some(Handle::Pair),
            (r, 0) if r == ROWS - 1 => Some(Handle::Rows),
            (r, 1) if r == ROWS - 1 => Some(Handle::Size),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HudConfig {
    pub panel: bool,
    pub spells: bool,
    /// The spell boxes stay hidden until they were lined up with the
    /// scoreboard once; a wrong guess would swallow clicks meant for the game.
    pub placed: bool,
    pub panel_pos: Vec2,
    pub grid: SpellGrid,
    /// Sections of the panel.
    pub items: bool,
    pub gold: bool,
    /// The advice shown while TAB is held.
    pub tips: bool,
    /// The rank to compare with; empty for the player's own.
    pub tier: String,
}

impl Default for HudConfig {
    fn default() -> Self {
        HudConfig {
            panel: true,
            spells: true,
            placed: false,
            // The panel's top right corner.
            panel_pos: Vec2 { x: 0.878, y: -0.30 },
            // Measured on the scoreboard at its default size.
            grid: SpellGrid {
                origin: Vec2 { x: 0.00833, y: -0.20093 },
                pair: Vec2 { x: 0.0, y: 0.025 },
                row: Vec2 { x: 0.0, y: 0.06944 },
                size: 0.02315,
            },
            items: true,
            gold: true,
            tips: true,
            tier: String::new(),
        }
    }
}

// --- What the HUD shows ---

#[derive(Debug, Clone, PartialEq)]
pub struct Lane {
    pub ally: i64,
    pub enemy: i64,
    /// Value of the items each one is holding.
    pub ally_gold: f64,
    pub enemy_gold: f64,
    pub mine: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Enemy {
    pub name: String,
    pub spells: [i64; 2],
    pub cooldowns: [Option<Cooldown>; 2],
}

#[derive(Debug, Clone)]
pub struct View {
    pub game_time: f64,
    pub polled_at: Instant,
    pub tier: String,
    pub cs_min: f64,
    /// Items plus gold in hand; the game does not report gold earned.
    pub gold_min: f64,
    pub kda: f64,
    /// None where a lane average means nothing (ARAM and other modes).
    pub bench: Option<Bench>,
    pub items: Vec<(i64, Step)>,
    pub lanes: Vec<Lane>,
    pub enemies: Vec<Enemy>,
}

impl View {
    /// Game time now. Stops a few seconds after the last answer from the
    /// game, so a paused game does not run the timers down.
    pub fn now(&self) -> f64 {
        self.game_time + self.polled_at.elapsed().as_secs_f64().min(3.0)
    }
}

fn lane_index(position: &str) -> Option<usize> {
    match position.to_ascii_uppercase().as_str() {
        "TOP" => Some(0),
        "JUNGLE" => Some(1),
        "MIDDLE" | "MID" => Some(2),
        "BOTTOM" | "BOT" | "ADC" => Some(3),
        "UTILITY" | "SUPPORT" => Some(4),
        _ => None,
    }
}

const ROLES: [&str; ROWS] = ["TOP", "JUNGLE", "MIDDLE", "BOTTOM", "UTILITY"];

fn short_name(name: &str) -> String {
    name.split('#').next().unwrap_or("").trim().to_lowercase()
}

/// Lane order when every position is known, else the order the game gave.
fn in_lane_order(team: &[LiveGamePlayer]) -> Vec<&LiveGamePlayer> {
    let mut players: Vec<_> = team.iter().collect();
    if players.iter().all(|p| lane_index(&p.position).is_some()) {
        players.sort_by_key(|p| lane_index(&p.position));
    }
    players
}

/// The rows of the scoreboard, which is where the spell boxes sit. Not
/// always lane order: custom games list players as they joined.
fn in_scoreboard_order(team: &[LiveGamePlayer]) -> Vec<&LiveGamePlayer> {
    let mut players: Vec<_> = team.iter().collect();
    players.sort_by_key(|p| p.live.as_ref().map_or(usize::MAX, |l| l.slot));
    players
}

/// The lane to compare the player with. Custom games and the practice tool
/// name none: then it is where they usually play this champion, or play at
/// all. Other modes have no lanes to compare.
fn bench_lane(me: &LiveGamePlayer, mode: &str, history: &[MatchHistoryEntry]) -> Option<usize> {
    lane_index(&me.position).or_else(|| {
        if !matches!(mode, "CLASSIC" | "PRACTICETOOL" | "SWIFTPLAY") { return None; }
        let usual = |champion: Option<i64>| {
            let mut games = [0; 5];
            for m in history.iter().filter(|m| champion.is_none_or(|c| c == m.champion_id)) {
                if let Some(i) = lane_index(&m.position) { games[i] += 1; }
            }
            (0..5).rev().max_by_key(|&i| games[i]).filter(|&i| games[i] > 0)
        };
        usual(Some(me.champion_id)).or_else(|| usual(None)).or(Some(2))
    })
}

/// The player's champion and OP.GG lane in the running game, to look its
/// build up when the app was opened after champion select.
pub fn my_pick(s: &AppState) -> Option<(i64, &'static str)> {
    let game = s.live_game.as_ref()?;
    let mode = &game.live_data.as_ref()?.game_mode;
    let my_name = short_name(s.summoner_name.as_deref()?);
    let me = game.allies.iter().find(|p| short_name(&p.summoner_name) == my_name).filter(|p| p.champion_id > 0)?;
    let lane = if mode == "ARAM" { "aram" } else {
        ["top", "jungle", "mid", "adc", "support"][bench_lane(me, mode, &s.match_history)?]
    };
    Some((me.champion_id, lane))
}

/// Ranks to pick from, lowest first, with their names on screen.
pub const TIERS: [(&str, &str); 10] = [("IRON", "FERRO"), ("BRONZE", "BRONZE"), ("SILVER", "PRATA"), ("GOLD", "OURO"),
    ("PLATINUM", "PLATINA"), ("EMERALD", "ESMERALDA"), ("DIAMOND", "DIAMANTE"), ("MASTER", "MESTRE"),
    ("GRANDMASTER", "GRÃO-MESTRE"), ("CHALLENGER", "DESAFIANTE")];

pub fn tier_name(tier: &str) -> &'static str {
    TIERS.iter().find(|(id, _)| *id == tier).map_or("MEU ELO", |(_, name)| name)
}

/// The rank before or after this one; the player's own ("") sits between the ends.
pub fn next_tier(tier: &str, back: bool) -> &'static str {
    let ids: Vec<&'static str> = std::iter::once("").chain(TIERS.iter().map(|(id, _)| *id)).collect();
    let i = ids.iter().position(|id| *id == tier).unwrap_or(0);
    ids[(i + if back { ids.len() - 1 } else { 1 }) % ids.len()]
}

pub fn view(s: &AppState) -> Option<View> {
    if s.status != ConnectionStatus::InGame { return None; }
    let game = s.live_game.as_ref()?;
    let data = game.live_data.as_ref()?;
    let my_name = short_name(s.summoner_name.as_deref()?);
    let me = game.allies.iter().find(|p| short_name(&p.summoner_name) == my_name);
    let live = me.and_then(|p| p.live.as_ref());

    let minutes = (data.game_time / 60.0).max(1.0);
    let tier = Some(s.hud.tier.clone()).filter(|t| !t.is_empty())
        .or_else(|| s.ranked.as_ref().map(|r| r.tier.to_uppercase()))
        .filter(|t| TABLES.tiers.contains_key(t))
        .unwrap_or_else(|| "GOLD".to_string());
    let bench = me.and_then(|p| bench_lane(p, &data.game_mode, &s.match_history)).map(|i| {
        let (base, role) = (TABLES.tiers[&tier], TABLES.roles[ROLES[i]]);
        Bench { cs_min: base.cs_min * role.cs_min, gold_min: base.gold_min * role.gold_min, kda: base.kda * role.kda }
    });

    let (allies, enemies) = (in_lane_order(&game.allies), in_lane_order(&game.enemies));
    let gold = |p: &LiveGamePlayer| p.live.as_ref().map_or(0.0, |l| l.total_gold);
    let lanes = allies.iter().zip(&enemies).take(ROWS).map(|(a, e)| Lane {
        ally: a.champion_id,
        enemy: e.champion_id,
        ally_gold: gold(a),
        enemy_gold: gold(e),
        mine: short_name(&a.summoner_name) == my_name,
    }).collect();
    let rows = in_scoreboard_order(&game.enemies);

    Some(View {
        game_time: data.game_time,
        polled_at: data.polled_at?,
        tier,
        cs_min: live.map_or(0.0, |l| l.cs as f64 / minutes),
        gold_min: live.map_or(0.0, |l| (l.total_gold + l.current_gold) / minutes),
        kda: live.map_or(0.0, |l| (l.kills + l.assists) as f64 / l.deaths.max(1) as f64),
        bench,
        items: game.recommended_build.as_ref().zip(live)
            .map_or(vec![], |(b, l)| build_steps(&ITEMS.read().unwrap(), b, &l.items, l.current_gold)),
        lanes,
        enemies: rows.iter().take(ROWS).map(|p| Enemy {
            name: p.summoner_name.clone(),
            spells: p.live.as_ref().map_or([0, 0], |l| [l.spell1_id, l.spell2_id]),
            cooldowns: p.live.as_ref().map_or([None; 2], |l| l.spell_cooldowns),
        }).collect(),
    })
}

// --- Spell timers ---

/// When each enemy spell is back, in game time: at the earliest, and for sure.
#[derive(Default)]
pub struct Timers {
    ready_at: HashMap<(String, i64), Cooldown>,
    last_seen: f64,
}

impl Timers {
    /// Forgets everything when the clock goes back: that is another game.
    pub fn sync(&mut self, now: f64) {
        if now + 10.0 < self.last_seen { self.ready_at.clear(); }
        self.last_seen = now;
        self.ready_at.retain(|_, ready| ready.full > now);
    }

    pub fn clear(&mut self) { *self = Timers::default(); }

    /// Starts the timer. One that is already running keeps its time.
    pub fn start(&mut self, enemy: &str, spell: i64, cooldown: Option<Cooldown>, now: f64) {
        let Some(cd) = cooldown else { return };
        self.ready_at.entry((enemy.to_string(), spell)).or_insert(Cooldown { full: now + cd.full, earliest: now + cd.earliest });
    }

    pub fn cancel(&mut self, enemy: &str, spell: i64) {
        self.ready_at.remove(&(enemy.to_string(), spell));
    }

    /// What to write on the spell. A "?" marks a time that counts on a rune
    /// or quest the enemy may not have; alone, the spell may be back already.
    pub fn label(&self, enemy: &str, spell: i64, now: f64) -> Option<String> {
        let ready = self.ready_at.get(&(enemy.to_string(), spell)).filter(|r| r.full > now)?;
        Some(if ready.earliest == ready.full { clock(ready.full - now) }
            else if ready.earliest > now { format!("{}?", clock(ready.earliest - now)) }
            else { "?".to_string() })
    }
}

pub fn clock(seconds: f64) -> String {
    let s = seconds.ceil() as i64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// One decimal, Brazilian style.
pub fn decimal(value: f64) -> String {
    format!("{value:.1}").replace('.', ",")
}

pub fn thousands(value: f64) -> String {
    let n = value.round() as i64;
    let digits = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 { out.push('.'); }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timers_start_cancel_expire_and_reset() {
        let mut t = Timers::default();
        let flash = spell_cooldown(4, 1, &[], false, false, 0.0);
        t.start("a", 4, flash, 100.0);
        t.start("a", 4, flash, 105.0); // pinged again
        assert_eq!(t.label("a", 4, 160.0).as_deref(), Some("4:00"));
        assert_eq!(t.label("b", 4, 160.0), None);
        t.cancel("a", 4);
        assert_eq!(t.label("a", 4, 170.0), None);
        t.start("a", 4, flash, 200.0);
        t.sync(501.0);
        assert_eq!(t.label("a", 4, 200.0), None);
        t.start("a", 4, flash, 900.0);
        t.sync(900.0);
        t.sync(5.0); // next game
        assert_eq!(t.label("a", 4, 901.0), None);
    }

    #[test]
    fn a_game_without_lanes_is_compared_with_the_usual_one() {
        let game = |champion_id: i64, position: &str| -> MatchHistoryEntry {
            serde_json::from_value(serde_json::json!({
                "game_id": 1, "champion_id": champion_id, "queue_id": 420, "game_mode": "CLASSIC", "win": true,
                "kills": 0, "deaths": 0, "assists": 0, "duration_secs": 1800, "timestamp": 0, "cs": 0,
                "vision_score": 0, "gold_earned": 0, "total_damage": 0, "position": position,
            })).unwrap()
        };
        let me = |position: &str| -> LiveGamePlayer {
            serde_json::from_value(serde_json::json!({
                "champion_id": 122, "summoner_name": "Ana", "rank": "", "puuid": "", "position": position,
                "smurf": null, "ranked_wins": 0, "ranked_losses": 0, "ranked_win_rate": 0.0, "streak": 0,
                "champ_games": 0, "champ_wins": 0, "champ_kda": 0.0, "live": null,
            })).unwrap()
        };
        let history = [game(122, "TOP"), game(99, "MIDDLE"), game(99, "MIDDLE")];
        assert_eq!(bench_lane(&me("JUNGLE"), "CLASSIC", &history), Some(1));
        assert_eq!(bench_lane(&me(""), "PRACTICETOOL", &history), Some(0));
        assert_eq!(bench_lane(&me(""), "PRACTICETOOL", &history[1..]), Some(2));
        assert_eq!(bench_lane(&me(""), "PRACTICETOOL", &[]), Some(2));
        assert_eq!(bench_lane(&me(""), "ARAM", &history), None);
    }

    #[test]
    fn smite_is_not_timed() {
        assert_eq!(spell_cooldown(11, 1, &[], false, false, 0.0), None);
        let mut t = Timers::default();
        t.start("a", 11, None, 0.0);
        assert_eq!(t.label("a", 11, 1.0), None);
    }

    #[test]
    fn cooldowns_count_boots_level_and_a_possible_rune() {
        let secs = |spell, level, items: &[i64], inspiration, time| {
            spell_cooldown(spell, level, items, inspiration, false, time).map(|c| (c.full.round(), c.earliest.round())).unwrap()
        };
        assert_eq!(secs(4, 9, &[1001], false, 700.0), (300.0, 300.0));
        assert_eq!(secs(4, 9, &[3158], false, 700.0), (273.0, 273.0));
        assert_eq!(secs(4, 9, &[3171], false, 700.0), (250.0, 250.0));
        assert_eq!(secs(4, 9, &[3158], true, 700.0), (273.0, 234.0));
        // Teleport follows the level only once it is unleashed.
        assert_eq!(secs(12, 6, &[], false, 599.0), (300.0, 300.0));
        assert_eq!(secs(12, 1, &[], false, 600.0), (330.0, 330.0));
        assert_eq!(secs(12, 20, &[], false, 600.0), (240.0, 240.0));
        // A top laner may have finished the quest that shortens it.
        assert_eq!(spell_cooldown(12, 18, &[], false, true, 900.0), Some(Cooldown { full: 240.0, earliest: 210.0 }));
        assert_eq!(spell_cooldown(4, 18, &[], false, true, 900.0), Some(Cooldown { full: 300.0, earliest: 300.0 }));
    }

    #[test]
    fn an_uncertain_timer_says_so() {
        let mut t = Timers::default();
        t.start("a", 4, spell_cooldown(4, 9, &[], true, false, 0.0), 0.0); // 254 s or 300 s
        assert_eq!(t.label("a", 4, 200.0).as_deref(), Some("0:55?"));
        assert_eq!(t.label("a", 4, 260.0).as_deref(), Some("?"));
        assert_eq!(t.label("a", 4, 300.0), None);
    }

    #[test]
    fn dragging_a_handle_moves_that_box_with_the_pointer() {
        let g = HudConfig::default().grid;
        let d = Vec2 { x: 0.01, y: 0.02 };
        for (handle, row, slot) in [(Handle::Move, 0, 0), (Handle::Pair, 0, 1), (Handle::Rows, ROWS - 1, 0)] {
            let (before, after) = (g.cell(row, slot), g.drag(handle, d).cell(row, slot));
            assert!((after.x - before.x - d.x).abs() < 1e-9 && (after.y - before.y - d.y).abs() < 1e-9);
        }
        assert!((g.drag(Handle::Size, d).size - g.size - 0.02).abs() < 1e-9);
    }

    #[test]
    fn items_count_in_full_once_the_catalog_is_known() {
        assert_eq!(item_value(-1, 325.0), 325.0);
        ITEMS.write().unwrap().insert(6672, Item { total: 3000.0, from: vec![] });
        assert_eq!(item_value(6672, 325.0), 3000.0);
    }

    #[test]
    fn the_next_item_counts_the_parts_in_the_bag() {
        let item = |total: f64, from: &[i64]| Item { total, from: from.to_vec() };
        let items = HashMap::from([(1, item(300.0, &[])), (2, item(1100.0, &[1, 5])), (3, item(1600.0, &[2])),
            (5, item(300.0, &[])), (10, item(3000.0, &[5, 5])), (11, item(2800.0, &[]))]);
        let build = ChampionBuild { runes: None, summoner_spells: None, starter_items: vec![], core_items: vec![10, 11],
            boots: vec![2], skill_order: vec![], skill_levels: vec![] };
        // Plain boots in the bag: 1100 - 300, minus the gold in hand.
        assert_eq!(build_steps(&items, &build, &[1], 200.0), [(2, Step::Next(600.0)), (10, Step::Later), (11, Step::Later)]);
        // The upgraded boots count as the boots; one of the two parts is held.
        assert_eq!(build_steps(&items, &build, &[3, 5], 0.0), [(2, Step::Owned), (10, Step::Next(2700.0)), (11, Step::Later)]);
        assert_eq!(build_steps(&items, &build, &[2], 5000.0)[1], (10, Step::Next(0.0)));
    }

    #[test]
    fn spell_rows_follow_the_scoreboard() {
        // As the practice tool lists them: Maokai, Yunara, Wukong.
        let player = |champion: i64, position: &str, slot: usize| -> LiveGamePlayer {
            serde_json::from_value(serde_json::json!({
                "champion_id": champion, "summoner_name": "", "rank": "", "puuid": "", "position": position, "smurf": null,
                "ranked_wins": 0, "ranked_losses": 0, "ranked_win_rate": 0.0, "streak": 0, "champ_games": 0, "champ_wins": 0,
                "champ_kda": 0.0, "history_games": 0, "premade_group": null,
                "live": { "kills": 0, "deaths": 0, "assists": 0, "cs": 0, "level": 1, "current_gold": 0.0, "total_gold": 0.0,
                    "items": [], "spell1_id": 4, "spell2_id": 14, "slot": slot },
            })).unwrap()
        };
        let team = [player(62, "TOP", 9), player(804, "BOTTOM", 7), player(57, "JUNGLE", 5)];
        let ids = |players: Vec<&LiveGamePlayer>| players.iter().map(|p| p.champion_id).collect::<Vec<_>>();
        assert_eq!(ids(in_scoreboard_order(&team)), [57, 804, 62]);
        assert_eq!(ids(in_lane_order(&team)), [62, 57, 804]);
    }

    #[test]
    fn ranks_go_around() {
        assert_eq!((next_tier("", false), next_tier("", true)), ("IRON", "CHALLENGER"));
        assert_eq!((next_tier("CHALLENGER", false), next_tier("IRON", true)), ("", ""));
        for (id, _) in TIERS { assert!(TABLES.tiers.contains_key(id)); }
    }

    #[test]
    fn formats() {
        assert_eq!(clock(299.2), "5:00");
        assert_eq!(clock(61.0), "1:01");
        assert_eq!(thousands(12345.4), "12.345");
        assert_eq!(thousands(950.0), "950");
        assert_eq!(thousands(-1200.0), "-1.200");
    }

    #[test]
    fn every_tier_and_role_is_in_the_tables() {
        assert_eq!(TABLES.tiers.len(), 10);
        for role in ROLES { assert!(TABLES.roles.contains_key(role)); }
    }
}
