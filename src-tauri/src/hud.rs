//! Data behind the native in-game HUD (`hud_windows.rs`): what the panel
//! shows, where things sit on screen, and the spell timers. No drawing here,
//! so all of it can be tested without a window.

use crate::models::{AppState, ConnectionStatus, LiveGamePlayer};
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

/// Base cooldown, or None for spells not worth timing (Smite, unknown).
pub fn spell_cooldown(spell_id: i64) -> Option<f64> {
    TABLES.spell_cooldowns.get(&spell_id).copied()
}

// --- Full item prices ---

static ITEM_TOTALS: LazyLock<RwLock<HashMap<i64, f64>>> = LazyLock::new(Default::default);

/// What an item is worth in full. The game's own `price` is only the cost of
/// the last combine (325 for a 3000 gold Kraken Slayer), so it is just the
/// fallback for items missing from the catalog.
pub fn item_value(id: i64, combine_price: f64) -> f64 {
    ITEM_TOTALS.read().unwrap().get(&id).copied().unwrap_or(combine_price)
}

/// Loads the catalog once at startup, retrying while there is no network.
pub async fn load_item_totals() {
    loop {
        match fetch_item_totals().await {
            Ok(totals) if !totals.is_empty() => {
                *ITEM_TOTALS.write().unwrap() = totals;
                return;
            }
            Ok(_) => log::warn!("Item catalog came back empty"),
            Err(e) => log::warn!("Item catalog not loaded: {}", e),
        }
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    }
}

async fn fetch_item_totals() -> Result<HashMap<i64, f64>, reqwest::Error> {
    const CDN: &str = "https://ddragon.leagueoflegends.com";
    let versions: Vec<String> = reqwest::get(format!("{CDN}/api/versions.json")).await?.json().await?;
    let Some(version) = versions.first() else { return Ok(HashMap::new()) };
    let raw: serde_json::Value = reqwest::get(format!("{CDN}/cdn/{version}/data/en_US/item.json")).await?.json().await?;
    Ok(raw["data"].as_object().into_iter().flatten()
        .filter_map(|(id, item)| Some((id.parse().ok()?, item["gold"]["total"].as_f64()?)))
        .collect())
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
}

impl Default for HudConfig {
    fn default() -> Self {
        HudConfig {
            panel: true,
            spells: true,
            placed: false,
            panel_pos: Vec2 { x: 0.62, y: -0.30 },
            grid: SpellGrid {
                origin: Vec2 { x: 0.10, y: -0.18 },
                pair: Vec2 { x: 0.0, y: 0.026 },
                row: Vec2 { x: 0.0, y: 0.075 },
                size: 0.024,
            },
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

pub fn tier_name(tier: &str) -> &str {
    match tier {
        "IRON" => "FERRO",
        "SILVER" => "PRATA",
        "GOLD" => "OURO",
        "PLATINUM" => "PLATINA",
        "EMERALD" => "ESMERALDA",
        "DIAMOND" => "DIAMANTE",
        "MASTER" => "MESTRE",
        "GRANDMASTER" => "GRÃO-MESTRE",
        "CHALLENGER" => "DESAFIANTE",
        other => other, // BRONZE is the same word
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

pub fn view(s: &AppState) -> Option<View> {
    if s.status != ConnectionStatus::InGame { return None; }
    let game = s.live_game.as_ref()?;
    let data = game.live_data.as_ref()?;
    let my_name = short_name(s.summoner_name.as_deref()?);
    let me = game.allies.iter().find(|p| short_name(&p.summoner_name) == my_name);
    let live = me.and_then(|p| p.live.as_ref());

    let minutes = (data.game_time / 60.0).max(1.0);
    let tier = s.ranked.as_ref()
        .map(|r| r.tier.to_uppercase())
        .filter(|t| TABLES.tiers.contains_key(t))
        .unwrap_or_else(|| "GOLD".to_string());
    let bench = me.and_then(|p| lane_index(&p.position)).map(|i| {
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

    Some(View {
        game_time: data.game_time,
        polled_at: data.polled_at?,
        tier,
        cs_min: live.map_or(0.0, |l| l.cs as f64 / minutes),
        gold_min: live.map_or(0.0, |l| (l.total_gold + l.current_gold) / minutes),
        kda: live.map_or(0.0, |l| (l.kills + l.assists) as f64 / l.deaths.max(1) as f64),
        bench,
        lanes,
        enemies: enemies.iter().take(ROWS).map(|p| Enemy {
            name: p.summoner_name.clone(),
            spells: p.live.as_ref().map_or([0, 0], |l| [l.spell1_id, l.spell2_id]),
        }).collect(),
    })
}

// --- Spell timers ---

/// When each enemy spell is back, in game time.
#[derive(Default)]
pub struct Timers {
    ready_at: HashMap<(String, i64), f64>,
    last_seen: f64,
}

impl Timers {
    /// Forgets everything when the clock goes back: that is another game.
    pub fn sync(&mut self, now: f64) {
        if now + 10.0 < self.last_seen { self.ready_at.clear(); }
        self.last_seen = now;
        self.ready_at.retain(|_, ready| *ready > now);
    }

    pub fn clear(&mut self) { *self = Timers::default(); }

    /// Starts the timer, or cancels it if it is already running.
    pub fn toggle(&mut self, enemy: &str, spell: i64, now: f64) {
        let key = (enemy.to_string(), spell);
        if self.ready_at.remove(&key).is_some() { return; }
        if let Some(cd) = spell_cooldown(spell) { self.ready_at.insert(key, now + cd); }
    }

    pub fn remaining(&self, enemy: &str, spell: i64, now: f64) -> Option<f64> {
        self.ready_at.get(&(enemy.to_string(), spell)).map(|r| r - now).filter(|r| *r > 0.0)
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
    fn timers_toggle_expire_and_reset() {
        let mut t = Timers::default();
        t.toggle("a", 4, 100.0);
        assert_eq!(t.remaining("a", 4, 160.0), Some(240.0));
        assert_eq!(t.remaining("b", 4, 160.0), None);
        t.toggle("a", 4, 170.0);
        assert_eq!(t.remaining("a", 4, 170.0), None);
        t.toggle("a", 4, 200.0);
        t.sync(501.0);
        assert_eq!(t.remaining("a", 4, 200.0), None);
        t.toggle("a", 4, 900.0);
        t.sync(900.0);
        t.sync(5.0); // next game
        assert_eq!(t.remaining("a", 4, 901.0), None);
    }

    #[test]
    fn smite_is_not_timed() {
        let mut t = Timers::default();
        t.toggle("a", 11, 0.0);
        assert_eq!(t.remaining("a", 11, 1.0), None);
        assert_eq!(spell_cooldown(12), Some(300.0));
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
        ITEM_TOTALS.write().unwrap().insert(6672, 3000.0);
        assert_eq!(item_value(6672, 325.0), 3000.0);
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
