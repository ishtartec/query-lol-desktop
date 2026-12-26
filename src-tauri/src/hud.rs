//! Data behind the native in-game HUD (`hud_windows.rs`): what the panel
//! shows, where things sit on screen, and the spell timers. No drawing here,
//! so all of it can be tested without a window.

use crate::i18n;
use crate::models::{AppState, BuildAlternatives, ChampionBuild, ConnectionStatus, BuildStep, Cooldown, LiveGamePlayer, LiveGameState, MatchHistoryEntry};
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
    curve: Curve,
    traits: Traits,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Traits { magic_damage: Vec<i64>, hard_cc: Vec<i64> }

/// How far each average is from its value at the end of a game, by minute.
#[derive(Deserialize)]
struct Curve {
    minutes: Vec<f64>,
    cs: HashMap<String, Vec<f64>>,
    gold: HashMap<String, Vec<f64>>,
}

impl Curve {
    fn at(&self, factors: &[f64], minute: f64) -> f64 {
        let after = self.minutes.partition_point(|m| *m <= minute);
        if after == 0 { return factors[0]; }
        if after >= self.minutes.len() { return factors[factors.len() - 1]; }
        let (from, to) = (self.minutes[after - 1], self.minutes[after]);
        factors[after - 1] + (factors[after] - factors[after - 1]) * (minute - from) / (to - from)
    }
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

/// Whether a top laner has finished the lane quest. The game does not say, so
/// it is worked out from the points: 1200, of which being in lane gives 1.5 a
/// second from 1:05 on. In a sample of ranked games the rest of what they
/// earned put that between 0.95 and 1.85 a second, turret plates included.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Quest { No, Maybe, Done }

pub fn top_quest(game_time: f64, level: i64, cs: i64, takedowns: i64, turrets: i64, epics: i64) -> Quest {
    let in_lane = (game_time - 65.0).max(0.0);
    let earned = (2 * cs + 15 * takedowns + 50 * turrets + 30 * epics) as f64;
    // Only the quest lifts the level cap past 18.
    if level > 18 || earned + 0.95 * in_lane >= 1200.0 { Quest::Done }
        else if earned + 1.85 * in_lane >= 1200.0 { Quest::Maybe }
        else { Quest::No }
}

/// Cooldown of a spell used now, or None for the ones not worth timing
/// (Smite, unknown). `inspiration` is whether the player has that rune tree.
pub fn spell_cooldown(spell: i64, level: i64, items: &[i64], inspiration: bool, quest: Quest, game_time: f64) -> Option<Cooldown> {
    let unleashed = spell == TELEPORT && game_time >= UNLEASHED_AT;
    let base = if unleashed {
        // 330 s at level 1 down to 240 s at level 18.
        330.0 - 90.0 * (level.clamp(1, 18) - 1) as f64 / 17.0
    } else {
        *TABLES.spell_cooldowns.get(&spell)?
    };
    let boots = BOOTS_HASTE.iter().filter(|(id, _)| items.contains(id)).map(|(_, haste)| *haste).fold(0.0, f64::max);
    let with = |cut: f64, haste: f64| (base - cut) * 100.0 / (100.0 + haste);
    let cut = |done: bool| if unleashed && done { TOP_QUEST_CUT } else { 0.0 };
    let (sure, best) = (cut(quest == Quest::Done), cut(quest != Quest::No));
    Some(Cooldown {
        full: with(sure, boots),
        earliest: with(best, if inspiration { boots + INSIGHT_HASTE } else { boots }),
        with_rune: inspiration.then(|| with(sure, boots + INSIGHT_HASTE)),
    })
}

// --- Full item prices ---

#[derive(Debug, Clone, Default)]
struct Item {
    total: f64,
    from: Vec<i64>,
    boots: bool,
    armor: f64,
    magic_resist: f64,
    /// Gold its physical and its magic damage stats are worth.
    physical: f64,
    magic: f64,
}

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

/// What is left to pay for an item, using up the parts already in the bag.
fn missing_cost(items: &HashMap<i64, Item>, id: i64, bag: &mut Vec<i64>) -> f64 {
    if let Some(i) = bag.iter().position(|&held| held == id) { bag.swap_remove(i); return 0.0; }
    let Some(item) = items.get(&id) else { return 0.0 };
    let total = |id: &i64| items.get(id).map_or(0.0, |i| i.total);
    item.total + item.from.iter().map(|part| missing_cost(items, *part, bag) - total(part)).sum::<f64>()
}

/// Items of the same group cannot be bought together.
const EXCLUSIVE: [&[i64]; 9] = [
    &[3071, 3302, 3033, 3036, 6694],       // Last Whisper
    &[3302, 3137, 8010, 3135],             // Void Staff
    &[3119, 3003, 3004, 2526],             // Tear
    &[6664, 3068],                         // Immolate
    &[6698, 6631, 3074, 3748],             // Cleave
    &[3078, 2510, 6662, 3508, 3100],       // Spellblade
    &[3814, 3102],                         // Spell shield
    &[3087, 3032, 3095, 3094],             // Energized
    &[2525, 3156, 3053, 6673, 3003],       // Lifeline
];

/// Legendary items cost from here on, parts less.
const LEGENDARY: f64 = 2000.0;
/// Bought boots, not the plain ones (300).
const REAL_BOOTS: f64 = 800.0;
/// Six slots, boots included.
const BUILD_SIZE: usize = 6;

/// What the enemies deal.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Threat {
    /// Share of the damage that is magic, 0 to 1.
    magic: f64,
    /// Champions with hard crowd control.
    hard_cc: usize,
}

/// Weighs each enemy by the damage in their bag and by how the game goes for
/// them, so a fed mage counts for more than one who is behind.
fn threat(items: &HashMap<i64, Item>, enemies: &[LiveGamePlayer]) -> Threat {
    let (mut magic, mut physical) = (0.0, 0.0);
    for p in enemies {
        // Their own damage, before items.
        let (mut m, mut ph) = if TABLES.traits.magic_damage.contains(&p.champion_id) { (1000.0, 0.0) } else { (0.0, 1000.0) };
        let live = p.live.as_ref();
        for item in live.iter().flat_map(|l| &l.items).filter_map(|id| items.get(id)) { m += item.magic; ph += item.physical; }
        let fed = live.map_or(1.0, |l| ((l.kills as f64 + 0.3 * l.assists as f64 + 3.0) / (l.deaths as f64 + 3.0)).clamp(0.4, 2.5));
        magic += m * fed;
        physical += ph * fed;
    }
    let total = magic + physical;
    Threat {
        magic: if total > 0.0 { magic / total } else { 0.5 },
        hard_cc: enemies.iter().filter(|p| TABLES.traits.hard_cc.contains(&p.champion_id)).count(),
    }
}

/// How much more (or less) a defensive item is worth against this damage.
/// What is already in the bag for that side makes another one worth less.
fn defence(items: &HashMap<i64, Item>, id: i64, owned: &[i64], t: Threat) -> f64 {
    let Some(item) = items.get(&id) else { return 1.0 };
    let against = |share: f64, has: &dyn Fn(&Item) -> bool| {
        let had = owned.iter().filter(|o| items.get(o).is_some_and(has)).count();
        (share / 0.5).powi(2).max(0.05) * 0.75f64.powi(had as i32)
    };
    match (item.armor > 0.0, item.magic_resist > 0.0) {
        (true, false) => against(1.0 - t.magic, &|i| i.armor > 0.0),
        // Magic resistance boots also shorten crowd control.
        (false, true) => against(t.magic, &|i| i.magic_resist > 0.0) * if item.boots { 1.0 + 0.1 * t.hard_cc as f64 } else { 1.0 },
        _ => 1.0,
    }
}

/// The whole build in buying order: what is in the bag first, then what
/// players with those same items go on to buy, leaning towards the parts
/// already bought and towards the defence this game asks for.
fn build_steps(items: &HashMap<i64, Item>, build: &ChampionBuild, seen: Option<&BuildAlternatives>, held: &[i64], gold: f64, t: Threat) -> Vec<BuildStep> {
    let total = |id: i64| items.get(&id).map_or(0.0, |i| i.total);
    let is_boots = |id: i64| items.get(&id).is_some_and(|i| i.boots);
    let legendary = |id: i64| total(id) >= LEGENDARY && !is_boots(id);
    // Gold already spent on parts of an item, plain boots aside: they fit any.
    let invested = |id: i64| {
        let mut bag: Vec<i64> = held.iter().copied().filter(|&h| !(is_boots(h) && total(h) < REAL_BOOTS)).collect();
        total(id) - missing_cost(items, id, &mut bag)
    };
    // A single part tells which boots are coming, and there is only one pair.
    let leaning = |id: i64| 1.0 + if is_boots(id) { 10.0 } else { 4.0 } * invested(id) / total(id).max(1.0);

    let mut owned: Vec<i64> = vec![];
    for &id in held {
        if (legendary(id) || is_boots(id) && total(id) >= REAL_BOOTS) && !owned.contains(&id) { owned.push(id); }
    }
    let mut steps: Vec<BuildStep> = owned.iter().take(BUILD_SIZE).map(|&id| BuildStep { id, owned: true, missing: None }).collect();
    let mut plan: Vec<i64> = vec![];

    let boots = if owned.iter().any(|&id| is_boots(id)) { None } else {
        let first = build.boots.first().copied();
        let mut rates: Vec<(i64, f64)> = seen.iter().flat_map(|s| &s.item_pool).filter(|p| is_boots(p.id)).map(|p| (p.id, p.pick_rate)).collect();
        if let Some(id) = first.filter(|id| items.contains_key(id) && !rates.iter().any(|(r, _)| r == id)) { rates.push((id, 0.5)); }
        rates.into_iter().map(|(id, rate)| (id, rate * defence(items, id, &owned, t) * leaning(id)))
            .max_by(|a, b| a.1.total_cmp(&b.1)).map(|(id, _)| id)
    };

    // The core shown before the game counts as the most played one: it may
    // have been picked for the matchup.
    let mut paths: Vec<(&[i64], f64)> = seen.iter().flat_map(|s| &s.core_paths).map(|p| (p.ids.as_slice(), p.games as f64)).collect();
    paths.push((&build.core_items, paths.iter().map(|p| p.1).fold(1.0, f64::max)));
    let slots = BUILD_SIZE.saturating_sub(owned.len() + boots.is_some() as usize);
    for _ in 0..slots {
        let have: Vec<i64> = owned.iter().chain(&plan).copied().filter(|&id| legendary(id)).collect();
        let free = |id: i64| legendary(id) && !have.contains(&id)
            && !EXCLUSIVE.iter().any(|g| g.contains(&id) && have.iter().any(|h| g.contains(h)));
        // Cores that share more with the bag say much more about what is next.
        let mut scores: HashMap<i64, f64> = HashMap::new();
        let mut weights = 0.0;
        for (ids, games) in &paths {
            let weight = games * 8f64.powi(ids.iter().filter(|id| have.contains(id)).count() as i32);
            let left: Vec<i64> = ids.iter().copied().filter(|&id| free(id)).collect();
            if left.is_empty() { continue; }
            weights += weight;
            for (i, id) in left.into_iter().enumerate() { *scores.entry(id).or_default() += weight / (i + 1) as f64; }
        }
        for score in scores.values_mut() { *score /= weights; }
        for p in seen.iter().flat_map(|s| &s.item_pool).filter(|p| free(p.id)) { *scores.entry(p.id).or_default() += 0.5 * p.pick_rate; }
        let holding: Vec<i64> = owned.iter().chain(&plan).chain(&boots).copied().collect();
        let best = scores.into_iter().map(|(id, score)| (id, score * defence(items, id, &holding, t) * leaning(id)))
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
        let Some((id, _)) = best else { break };
        plan.push(id);
    }
    if let Some(id) = boots {
        // Boots come first, unless the parts bought are for the item.
        let item = plan.first().map_or(0.0, |&next| invested(next));
        plan.insert((item >= 600.0 && item > invested(id)) as usize, id);
    }

    for (i, id) in plan.into_iter().enumerate() {
        let missing = (i == 0).then(|| (missing_cost(items, id, &mut held.to_vec()) - gold).max(0.0).ceil());
        steps.push(BuildStep { id, owned: false, missing });
    }
    steps
}

pub fn build_plan(game: &LiveGameState, my_name: &str) -> Vec<BuildStep> {
    let me = game.allies.iter().find(|p| short_name(&p.summoner_name) == short_name(my_name)).and_then(|p| p.live.as_ref());
    let Some((build, live)) = game.recommended_build.as_ref().zip(me) else { return vec![] };
    let items = ITEMS.read().unwrap();
    build_steps(&items, build, game.recommended_alternatives.as_ref(), &live.items, live.current_gold, threat(&items, &game.enemies))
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
        .filter_map(|(id, item)| {
            let stat = |name: &str| item["stats"][name].as_f64().unwrap_or(0.0);
            Some((id.parse().ok()?, Item {
                total: item["gold"]["total"].as_f64()?,
                from: item["from"].as_array().into_iter().flatten().filter_map(|p| p.as_str()?.parse().ok()).collect(),
                boots: item["tags"].as_array().is_some_and(|tags| tags.iter().any(|t| t == "Boots")),
                armor: stat("FlatArmorMod"),
                magic_resist: stat("FlatSpellBlockMod"),
                // Price of a point: 35 of damage, 25 of attack speed, 40 of crit, 20 of power.
                physical: 35.0 * stat("FlatPhysicalDamageMod") + 2500.0 * stat("PercentAttackSpeedMod") + 4000.0 * stat("FlatCritChanceMod"),
                magic: 20.0 * stat("FlatMagicDamageMod"),
            }))
        })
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
    /// Enemies on the right half of the scoreboard: the player is on blue side.
    pub grid: SpellGrid,
    /// Enemies on the left half. Until placed by hand it follows `grid`.
    pub grid_left: Option<SpellGrid>,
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
            grid_left: None,
            items: true,
            gold: true,
            tips: true,
            tier: String::new(),
        }
    }
}

/// How far left of the right team's spells the left team's are, at the
/// scoreboard's default size.
const LEFT_TEAM: f64 = 539.0 / 1080.0;

impl HudConfig {
    /// The spell boxes for the half of the scoreboard the enemies are on.
    pub fn spell_grid(&self, left: bool) -> SpellGrid {
        if !left { return self.grid; }
        self.grid_left.unwrap_or_else(|| {
            let mut g = self.grid;
            g.origin.x -= LEFT_TEAM * g.size / HudConfig::default().grid.size;
            g
        })
    }

    pub fn set_spell_grid(&mut self, left: bool, grid: SpellGrid) {
        if left { self.grid_left = Some(grid); } else { self.grid = grid; }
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
    pub items: Vec<BuildStep>,
    pub lanes: Vec<Lane>,
    pub enemies: Vec<Enemy>,
    /// The enemies are the left team of the scoreboard.
    pub enemies_left: bool,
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

/// The game lists the scoreboard's left team first.
fn listed_first(team: &[LiveGamePlayer], other: &[LiveGamePlayer]) -> bool {
    let first = |t: &[LiveGamePlayer]| t.iter().filter_map(|p| p.live.as_ref()).map(|l| l.slot).min();
    matches!((first(team), first(other)), (Some(a), Some(b)) if a < b)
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
pub const TIERS: [(&str, i18n::Text); 10] = [("IRON", i18n::IRON), ("BRONZE", i18n::BRONZE), ("SILVER", i18n::SILVER), ("GOLD", i18n::GOLD),
    ("PLATINUM", i18n::PLATINUM), ("EMERALD", i18n::EMERALD), ("DIAMOND", i18n::DIAMOND), ("MASTER", i18n::MASTER),
    ("GRANDMASTER", i18n::GRANDMASTER), ("CHALLENGER", i18n::CHALLENGER)];

pub fn tier_name(tier: &str) -> &'static str {
    i18n::t(TIERS.iter().find(|(id, _)| *id == tier).map_or(i18n::MY_RANK, |(_, name)| *name))
}

/// The rank before or after this one; the player's own ("") sits between the ends.
pub fn next_tier(tier: &str, back: bool) -> &'static str {
    let ids: Vec<&'static str> = std::iter::once("").chain(TIERS.iter().map(|(id, _)| *id)).collect();
    let i = ids.iter().position(|id| *id == tier).unwrap_or(0);
    ids[(i + if back { ids.len() - 1 } else { 1 }) % ids.len()]
}

/// The rank picked in the settings, else the player's own.
pub fn compared_tier(s: &AppState) -> String {
    Some(s.hud.tier.clone()).filter(|t| !t.is_empty())
        .or_else(|| s.ranked.as_ref().map(|r| r.tier.to_uppercase()))
        .filter(|t| TABLES.tiers.contains_key(t))
        .unwrap_or_else(|| "GOLD".to_string())
}

/// The average of a rank and role at this point of the game. `kda` is the
/// champion's own average, when known.
fn bench_at(tier: &str, role: &str, minute: f64, kda: Option<f64>) -> Bench {
    let (base, of_role, curve) = (TABLES.tiers[tier], TABLES.roles[role], &TABLES.curve);
    Bench {
        cs_min: base.cs_min * of_role.cs_min * curve.at(&curve.cs[role], minute),
        gold_min: base.gold_min * of_role.gold_min * curve.at(&curve.gold[role], minute),
        kda: kda.unwrap_or(base.kda * of_role.kda),
    }
}

pub fn view(s: &AppState) -> Option<View> {
    if s.status != ConnectionStatus::InGame { return None; }
    let game = s.live_game.as_ref()?;
    let data = game.live_data.as_ref()?;
    let my_name = short_name(s.summoner_name.as_deref()?);
    let me = game.allies.iter().find(|p| short_name(&p.summoner_name) == my_name);
    let live = me.and_then(|p| p.live.as_ref());

    let minutes = (data.game_time / 60.0).max(1.0);
    let tier = compared_tier(s);
    let bench = me.and_then(|p| bench_lane(p, &data.game_mode, &s.match_history)).map(|i| {
        let kda = game.champion_kda.as_ref().filter(|k| k.tier == tier).and_then(|k| k.kda);
        bench_at(&tier, ROLES[i], data.game_time / 60.0, kda)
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
        items: game.build_plan.clone(),
        lanes,
        enemies_left: listed_first(&game.enemies, &game.allies),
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
    /// Enemies who used a spell again before they could without the rune, and
    /// the spell that gave it away.
    has_rune: HashMap<String, i64>,
    last_seen: f64,
}

impl Timers {
    /// Forgets everything when the clock goes back: that is another game.
    pub fn sync(&mut self, now: f64) {
        if now + 10.0 < self.last_seen { self.clear(); }
        self.last_seen = now;
        self.ready_at.retain(|_, ready| ready.full > now);
    }

    pub fn clear(&mut self) { *self = Timers::default(); }

    /// Starts the timer. One that is already running keeps its time, unless
    /// the spell could be back: then it was used again, so the enemy does have
    /// the rune. Teleport proves nothing, the quest shortens it too.
    pub fn start(&mut self, enemy: &str, spell: i64, cooldown: Option<Cooldown>, now: f64) {
        let Some(mut cd) = cooldown else { return };
        let key = (enemy.to_string(), spell);
        if let Some(ready) = self.ready_at.get(&key).filter(|r| r.full > now) {
            if ready.earliest > now || ready.earliest == ready.full { return; }
            if spell != TELEPORT { self.has_rune.entry(enemy.to_string()).or_insert(spell); }
        }
        if let Some(full) = cd.with_rune.filter(|_| self.has_rune.contains_key(enemy)) { cd.full = full; }
        self.ready_at.insert(key, Cooldown { full: now + cd.full, earliest: now + cd.earliest, with_rune: None });
    }

    /// Takes a click back, and what it proved.
    pub fn cancel(&mut self, enemy: &str, spell: i64) {
        self.ready_at.remove(&(enemy.to_string(), spell));
        if self.has_rune.get(enemy) == Some(&spell) { self.has_rune.remove(enemy); }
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

/// One decimal, the way the language writes it.
pub fn decimal(value: f64) -> String {
    format!("{value:.1}").replace('.', &i18n::separators().0.to_string())
}

pub fn thousands(value: f64) -> String {
    let n = value.round() as i64;
    let digits = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 { out.push(i18n::separators().1); }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{CorePath, PoolItem};

    #[test]
    fn timers_start_cancel_expire_and_reset() {
        let mut t = Timers::default();
        let flash = spell_cooldown(4, 1, &[], false, Quest::No, 0.0);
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
        assert_eq!(spell_cooldown(11, 1, &[], false, Quest::No, 0.0), None);
        let mut t = Timers::default();
        t.start("a", 11, None, 0.0);
        assert_eq!(t.label("a", 11, 1.0), None);
    }

    #[test]
    fn cooldowns_count_boots_level_and_a_possible_rune() {
        let secs = |spell, level, items: &[i64], inspiration, time| {
            spell_cooldown(spell, level, items, inspiration, Quest::No, time).map(|c| (c.full.round(), c.earliest.round())).unwrap()
        };
        assert_eq!(secs(4, 9, &[1001], false, 700.0), (300.0, 300.0));
        assert_eq!(secs(4, 9, &[3158], false, 700.0), (273.0, 273.0));
        assert_eq!(secs(4, 9, &[3171], false, 700.0), (250.0, 250.0));
        assert_eq!(secs(4, 9, &[3158], true, 700.0), (273.0, 234.0));
        // Teleport follows the level only once it is unleashed.
        assert_eq!(secs(12, 6, &[], false, 599.0), (300.0, 300.0));
        assert_eq!(secs(12, 1, &[], false, 600.0), (330.0, 330.0));
        assert_eq!(secs(12, 20, &[], false, 600.0), (240.0, 240.0));
        // The quest shortens Teleport only.
        let quest = |spell, quest| spell_cooldown(spell, 18, &[], false, quest, 900.0).map(|c| (c.full, c.earliest));
        assert_eq!(quest(12, Quest::Maybe), Some((240.0, 210.0)));
        assert_eq!(quest(12, Quest::Done), Some((210.0, 210.0)));
        assert_eq!(quest(4, Quest::Done), Some((300.0, 300.0)));
    }

    #[test]
    fn the_quest_is_worked_out_from_the_points() {
        assert_eq!(top_quest(540.0, 9, 60, 1, 0, 0), Quest::No);
        assert_eq!(top_quest(750.0, 11, 80, 3, 0, 0), Quest::Maybe);
        assert_eq!(top_quest(1080.0, 13, 120, 4, 1, 0), Quest::Done);
        assert_eq!(top_quest(1080.0, 19, 0, 0, 0, 0), Quest::Done);
    }

    #[test]
    fn a_second_use_gives_the_rune_away() {
        let flash = spell_cooldown(4, 9, &[], true, Quest::No, 0.0); // 254 s or 300 s
        let mut t = Timers::default();
        t.start("a", 4, flash, 0.0);
        t.start("a", 4, flash, 100.0); // pinged again: too early to be another use
        assert_eq!(t.label("a", 4, 200.0).as_deref(), Some("0:55?"));
        t.start("a", 4, flash, 260.0);
        assert_eq!(t.label("a", 4, 260.0).as_deref(), Some("4:15"));
        assert_eq!(t.label("b", 4, 260.0), None);
        // Known for their other spells too, until the click is taken back.
        t.start("a", 14, spell_cooldown(14, 9, &[], true, Quest::No, 0.0), 260.0);
        assert_eq!(t.label("a", 14, 260.0).as_deref(), Some("2:33"));
        t.cancel("a", 4);
        t.start("a", 4, flash, 270.0);
        assert_eq!(t.label("a", 4, 270.0).as_deref(), Some("4:15?"));
    }

    #[test]
    fn averages_grow_with_the_game() {
        let cs = |minute| bench_at("PLATINUM", "TOP", minute, None).cs_min;
        assert!(cs(2.0) < cs(6.0) && cs(6.0) < cs(15.0), "{} {} {}", cs(2.0), cs(6.0), cs(15.0));
        assert_eq!(cs(90.0), cs(60.0));
        assert_eq!(bench_at("PLATINUM", "TOP", 10.0, Some(1.7)).kda, 1.7);
        for role in ROLES {
            for factors in [&TABLES.curve.cs[role], &TABLES.curve.gold[role]] { assert_eq!(factors.len(), TABLES.curve.minutes.len()); }
        }
    }

    #[test]
    fn an_uncertain_timer_says_so() {
        let mut t = Timers::default();
        t.start("a", 4, spell_cooldown(4, 9, &[], true, Quest::No, 0.0), 0.0); // 254 s or 300 s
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
    fn the_boxes_follow_the_enemies_side() {
        // Measured on a 1920x1080 screenshot: spells at x 969 on the right and 430 on the left.
        let mut cfg = HudConfig::default();
        let x = |cfg: &HudConfig, left| (960.0 + cfg.spell_grid(left).cell(0, 0).x * 1080.0).round();
        assert_eq!((x(&cfg, false), x(&cfg, true)), (969.0, 430.0));
        // Placing one side by hand leaves the other alone.
        cfg.set_spell_grid(true, cfg.spell_grid(true).drag(Handle::Move, Vec2 { x: 0.01, y: 0.0 }));
        assert_eq!((x(&cfg, false), x(&cfg, true)), (969.0, 441.0));
    }

    #[test]
    fn items_count_in_full_once_the_catalog_is_known() {
        assert_eq!(item_value(-1, 325.0), 325.0);
        ITEMS.write().unwrap().insert(6672, Item { total: 3000.0, ..Default::default() });
        assert_eq!(item_value(6672, 325.0), 3000.0);
    }

    /// Real prices and OP.GG numbers for Darius in the top lane.
    fn darius() -> (HashMap<i64, Item>, ChampionBuild, BuildAlternatives) {
        let item = |total: f64, from: &[i64], armor: f64, magic_resist: f64| Item { total, from: from.to_vec(), armor, magic_resist, ..Default::default() };
        let boots = |i: Item| Item { boots: true, ..i };
        let items = HashMap::from([
            (1001, boots(item(300.0, &[], 0.0, 0.0))), (1029, item(300.0, &[], 15.0, 0.0)), (1033, item(400.0, &[], 0.0, 20.0)),
            (3047, boots(item(1200.0, &[1001, 1029], 25.0, 0.0))), (3111, boots(item(1250.0, &[1001, 1033], 0.0, 20.0))),
            (3174, boots(item(1700.0, &[3047], 35.0, 0.0))),
            (3077, item(1200.0, &[], 0.0, 0.0)), (3044, item(1100.0, &[], 0.0, 0.0)),
            (6631, item(3300.0, &[3077, 3044], 0.0, 0.0)), (3142, item(2700.0, &[], 0.0, 0.0)), (3742, item(2900.0, &[], 55.0, 0.0)),
            (6333, item(3300.0, &[], 50.0, 0.0)), (3053, item(3200.0, &[], 0.0, 0.0)), (4401, item(2800.0, &[1033], 0.0, 55.0)),
            (3748, item(3300.0, &[3077], 0.0, 0.0)),
        ]);
        let build = ChampionBuild { runes: None, summoner_spells: None, starter_items: vec![], core_items: vec![3142, 3742, 6333],
            boots: vec![3047], skill_order: vec![], skill_levels: vec![] };
        let path = |ids: [i64; 3], games: i64| CorePath { ids: ids.to_vec(), games };
        let seen = BuildAlternatives { runes: vec![], summoner_spells: vec![], core_items: vec![], starter_items: vec![], boots: vec![],
            item_pool: [(3047, 0.577), (3111, 0.276), (3142, 0.514), (3742, 0.482), (6333, 0.318), (6631, 0.316), (3053, 0.302), (4401, 0.262)]
                .map(|(id, pick_rate)| PoolItem { id, pick_rate }).to_vec(),
            core_paths: vec![path([3142, 3742, 6333], 5146), path([3142, 3742, 4401], 3026), path([6631, 3742, 6333], 1027),
                path([6631, 3053, 3742], 977), path([6631, 3742, 4401], 809)] };
        (items, build, seen)
    }

    const EVEN: Threat = Threat { magic: 0.4, hard_cc: 1 };

    #[test]
    fn the_next_item_counts_the_parts_in_the_bag() {
        let (items, build, seen) = darius();
        let steps = |held: &[i64], gold, t| build_steps(&items, &build, Some(&seen), held, gold, t).into_iter().map(|s| (s.id, s.owned, s.missing)).collect::<Vec<_>>();
        // Plain boots in the bag: 1200 - 300, minus the gold in hand.
        assert_eq!(steps(&[1001], 200.0, EVEN)[..2], [(3047, false, Some(700.0)), (3142, false, None)]);
        // Upgraded boots are boots.
        assert_eq!(steps(&[3174], 5000.0, EVEN)[..2], [(3174, true, None), (3142, false, Some(0.0))]);
        // Without the list of cores the fixed build still works.
        assert_eq!(build_steps(&items, &build, None, &[], 0.0, EVEN).iter().map(|s| s.id).collect::<Vec<_>>(), [3047, 3142, 3742, 6333]);
    }

    #[test]
    fn the_build_follows_what_was_bought() {
        let (items, build, seen) = darius();
        let ids = |held: &[i64], t| build_steps(&items, &build, Some(&seen), held, 0.0, t).into_iter().map(|s| s.id).collect::<Vec<_>>();
        // Tiamat and Phage: the item comes before the boots.
        assert_eq!(ids(&[3077, 3044], EVEN)[0], 6631);
        // Another first item than the usual one stays on the list, first.
        let bought = build_steps(&items, &build, Some(&seen), &[6631], 0.0, EVEN);
        assert_eq!((bought[0].id, bought[0].owned), (6631, true));
        assert_eq!((bought[1].id, bought[2].id), (3047, 3742));
        assert!(bought.len() <= BUILD_SIZE && !bought.iter().any(|s| s.id == 3748));
        // A full bag has nothing next.
        assert!(!build_steps(&items, &build, Some(&seen), &[6631, 3047, 3742, 6333, 3053, 4401], 0.0, EVEN).iter().any(|s| !s.owned));
    }

    #[test]
    fn defence_follows_the_enemies_damage() {
        let (items, build, seen) = darius();
        let ids = |held: &[i64], magic| build_steps(&items, &build, Some(&seen), held, 0.0, Threat { magic, hard_cc: 2 }).into_iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(ids(&[6631], 0.65)[1], 3111);
        assert_eq!(ids(&[6631], 0.3)[1], 3047);
        // The magic resistance part was bought on purpose.
        assert_eq!(ids(&[6631, 1033], 0.44)[1], 3111);
        assert_eq!(ids(&[6631, 1029], 0.6)[1], 3047);
        assert_eq!(ids(&[6631, 3047], 0.8)[2], 4401);
        assert_ne!(ids(&[6631, 3047], 0.3)[2], 4401);
    }

    #[test]
    fn a_fed_mage_weighs_more() {
        let items = HashMap::from([(1, Item { magic: 2000.0, ..Default::default() }), (2, Item { physical: 2000.0, ..Default::default() })]);
        let enemy = |champion: i64, item: i64, kills: i64, deaths: i64| -> LiveGamePlayer {
            serde_json::from_value(serde_json::json!({
                "champion_id": champion, "summoner_name": "", "rank": "", "puuid": "", "position": "", "smurf": null,
                "ranked_wins": 0, "ranked_losses": 0, "ranked_win_rate": 0.0, "streak": 0, "champ_games": 0, "champ_wins": 0,
                "champ_kda": 0.0, "history_games": 0, "premade_group": null,
                "live": { "kills": kills, "deaths": deaths, "assists": 0, "cs": 0, "level": 1, "current_gold": 0.0, "total_gold": 0.0,
                    "items": [item], "spell1_id": 0, "spell2_id": 0 },
            })).unwrap()
        };
        let share = |kills, deaths| threat(&items, &[enemy(103, 1, kills, deaths), enemy(122, 2, 3, 3)]).magic;
        assert_eq!(share(3, 3), 0.5);
        assert!(share(12, 2) > 0.65 && share(0, 8) < 0.35);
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
        let blue = [player(86, "TOP", 0), player(161, "UTILITY", 4)];
        assert!(listed_first(&blue, &team) && !listed_first(&team, &blue) && !listed_first(&team, &[]));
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
        // Only this test touches the language, which is shared.
        i18n::set("pt");
        assert_eq!(thousands(12345.4), "12.345");
        assert_eq!(decimal(7.25), "7,2");
        assert_eq!(tier_name("GOLD"), "OURO");
        assert_eq!(thousands(950.0), "950");
        assert_eq!(thousands(-1200.0), "-1.200");
        i18n::set("en");
        assert_eq!(thousands(12345.4), "12,345");
        assert_eq!(tier_name(""), "MY RANK");
        i18n::set("xx");
        assert_eq!(i18n::code(), "en");
    }

    #[test]
    fn every_tier_and_role_is_in_the_tables() {
        assert_eq!(TABLES.tiers.len(), 10);
        for role in ROLES { assert!(TABLES.roles.contains_key(role)); }
    }
}
