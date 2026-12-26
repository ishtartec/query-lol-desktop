use crate::advisor::{LaneChampion, Matchups, LANES};
use crate::models::*;
use log::{info, warn};
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

const OPGG_API_BASE: &str = "https://lol-api-champion.op.gg/api";

/// One shared client, so requests reuse the open connection.
fn http_client() -> reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(reqwest::Client::new);
    CLIENT.clone()
}

type Cache<T> = LazyLock<Mutex<HashMap<String, (Instant, Arc<T>)>>>;

/// The draft changes every few seconds and asks for the same pages again.
fn cached<T>(cache: &Cache<T>, url: &str) -> Option<Arc<T>> {
    cache.lock().unwrap().get(url)
        .filter(|(at, _)| at.elapsed() < Duration::from_secs(30 * 60))
        .map(|(_, v)| v.clone())
}

/// A parse failure that should NOT be retried — the body is well-formed enough
/// to read but doesn't match our types. Retrying the same URL is pointless
/// (the response is deterministic), so we surface serde's exact location and
/// give up immediately instead of burning ~4.5s of backoff.
struct ParseError(String);

/// GET + JSON parse with bounded retries. Transient failures (network errors,
/// non-2xx, HTML/empty bodies under load) are retried with backoff. A
/// deserialization mismatch is terminal and returns after the first attempt,
/// logging serde's line/column and a snippet of the offending body — the
/// generic reqwest `.json()` error ("error decoding response body") hid this.
async fn fetch_json_with_retry<T: DeserializeOwned>(url: &str) -> Result<T, String> {
    const MAX_ATTEMPTS: u32 = 3;
    let backoffs_ms = [600u64, 1500, 3000];
    let mut last_err = String::new();
    for attempt in 0..MAX_ATTEMPTS {
        // Outer Result = transient error (retry); inner Err(ParseError) = terminal.
        let res: Result<Result<T, ParseError>, String> = async {
            let resp = http_client()
                .get(url)
                .header("User-Agent", "QueryLoLDesktop/0.1")
                .send()
                .await
                .map_err(|e| format!("HTTP request failed: {}", e))?;
            let status = resp.status();
            let text = resp.text().await.map_err(|e| format!("body read failed: {}", e))?;
            if !status.is_success() {
                return Err(format!("HTTP {} — body: {}", status.as_u16(), body_snippet(&text, 200)));
            }
            match serde_json::from_str::<T>(&text) {
                Ok(v) => Ok(Ok(v)),
                Err(e) => Ok(Err(ParseError(format!(
                    "parse failed at line {} col {}: {} — near: {}",
                    e.line(), e.column(), e, snippet_around(&text, e.line(), e.column())
                )))),
            }
        }
        .await;

        match res {
            Ok(Ok(v)) => {
                if attempt > 0 {
                    info!("OP.GG fetch succeeded on attempt {} for {}", attempt + 1, url);
                }
                return Ok(v);
            }
            // Terminal: shape mismatch. No point retrying an identical body.
            Ok(Err(ParseError(detail))) => {
                warn!("OP.GG fetch: not retrying — {} ({})", detail, url);
                return Err(format!("Failed to parse OP.GG response: {}", detail));
            }
            Err(e) => {
                last_err = e;
                if attempt + 1 < MAX_ATTEMPTS {
                    let delay = backoffs_ms[attempt as usize];
                    warn!("OP.GG fetch attempt {} failed: {} — retrying in {}ms", attempt + 1, last_err, delay);
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
            }
        }
    }
    Err(last_err)
}

/// First ~`n` chars of a body, newlines flattened — safe to log.
fn body_snippet(body: &str, n: usize) -> String {
    body.chars().take(n).collect::<String>().replace(['\n', '\r'], " ")
}

/// Window of `target_line` around `col` (both 1-based, as serde_json reports).
fn snippet_around(body: &str, line: usize, col: usize) -> String {
    let target = body.lines().nth(line.saturating_sub(1)).unwrap_or(body);
    let chars: Vec<char> = target.chars().collect();
    let start = col.saturating_sub(60);
    let end = (col + 60).min(chars.len());
    chars[start.min(end)..end].iter().collect::<String>().replace(['\n', '\r'], " ")
}

/// Parse the tier-list body. Tries a strict parse first; on failure, logs the
/// exact serde location + a snippet, then falls back to parsing champion by
/// champion so one malformed entry can't wipe the whole list (the historic
/// cause of empty pick recommendations during champ select).
fn parse_tier_list(body: &str) -> Result<OpggTierListResponse, String> {
    match serde_json::from_str::<OpggTierListResponse>(body) {
        Ok(parsed) => return Ok(parsed),
        Err(e) => warn!(
            "OP.GG tier list strict parse failed at line {} col {}: {} — near: {}",
            e.line(), e.column(), e, snippet_around(body, e.line(), e.column())
        ),
    }

    // Lenient fallback: drop only the entries that fail.
    let root: serde_json::Value = serde_json::from_str(body).map_err(|e| {
        format!(
            "tier list is not valid JSON (line {} col {}): {} — body starts: {}",
            e.line(), e.column(), e, body_snippet(body, 200)
        )
    })?;
    let arr = root.get("data").and_then(|d| d.as_array()).ok_or_else(|| {
        format!("tier list missing `data` array — body starts: {}", body_snippet(body, 200))
    })?;

    let mut champions = Vec::with_capacity(arr.len());
    let mut skipped = 0usize;
    for entry in arr {
        match serde_json::from_value::<OpggTierChampion>(entry.clone()) {
            Ok(c) => champions.push(c),
            Err(e) => {
                skipped += 1;
                let id = entry.get("id").and_then(|v| v.as_i64()).unwrap_or(-1);
                warn!("OP.GG tier list: dropping champion id={} — {}", id, e);
            }
        }
    }
    if champions.is_empty() {
        return Err(format!("tier list had {} entries but none parsed", arr.len()));
    }
    if skipped > 0 {
        warn!("OP.GG tier list: recovered {} champions, dropped {}", champions.len(), skipped);
    }
    Ok(OpggTierListResponse { data: champions })
}

/// Fetch the tier list with bounded retries, detailed error logging, and
/// per-champion lenient parsing. Shared by all tier-list consumers.
async fn fetch_tier_list_response(url: &str) -> Result<Arc<OpggTierListResponse>, String> {
    static CACHE: Cache<OpggTierListResponse> = LazyLock::new(Default::default);
    if let Some(hit) = cached(&CACHE, url) { return Ok(hit); }
    const MAX_ATTEMPTS: u32 = 3;
    let backoffs_ms = [600u64, 1500, 3000];
    let mut last_err = String::new();
    for attempt in 0..MAX_ATTEMPTS {
        let body: Result<String, String> = async {
            let resp = http_client()
                .get(url)
                .header("User-Agent", "QueryLoLDesktop/0.1")
                .send()
                .await
                .map_err(|e| format!("HTTP request failed: {}", e))?;
            let status = resp.status();
            let text = resp.text().await.map_err(|e| format!("body read failed: {}", e))?;
            if !status.is_success() {
                return Err(format!("HTTP {} — body: {}", status.as_u16(), body_snippet(&text, 200)));
            }
            Ok(text)
        }
        .await;

        match body.and_then(|t| parse_tier_list(&t)) {
            Ok(parsed) => {
                if attempt > 0 {
                    info!("OP.GG tier list parsed on attempt {} for {}", attempt + 1, url);
                }
                let parsed = Arc::new(parsed);
                CACHE.lock().unwrap().insert(url.to_string(), (Instant::now(), parsed.clone()));
                return Ok(parsed);
            }
            Err(e) => {
                last_err = e;
                if attempt + 1 < MAX_ATTEMPTS {
                    let delay = backoffs_ms[attempt as usize];
                    warn!("OP.GG tier list attempt {} failed: {} — retrying in {}ms", attempt + 1, last_err, delay);
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
            }
        }
    }
    Err(last_err)
}

/// Average KDA of a champion in a lane at one rank, worldwide. None with too
/// few games to mean anything.
pub async fn fetch_champion_kda(champion_id: i64, position: &str, tier: &str) -> Result<Option<f64>, String> {
    let url = format!("{}/global/champions/ranked/{}/{}?tier={}", OPGG_API_BASE, champion_id, position, tier.to_lowercase());
    Ok(champion_kda(&fetch_json_with_retry(&url).await?, position))
}

fn champion_kda(raw: &serde_json::Value, position: &str) -> Option<f64> {
    let lane = raw["data"]["summary"]["positions"].as_array()?.iter()
        .find(|p| p["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(position)))?;
    lane["stats"]["play"].as_i64().filter(|games| *games >= 200)?;
    lane["stats"]["kda"].as_f64().filter(|kda| *kda > 0.0)
}

/// Fetch champion build and alternatives in a single API call.
pub async fn fetch_champion_data(
    region: &str,
    champion_id: i64,
    position: &str,
) -> Result<ChampionFetchResult, String> {
    let url = if position == "aram" {
        format!("{}/{}/champions/aram/{}/none", OPGG_API_BASE, region, champion_id)
    } else {
        format!("{}/{}/champions/ranked/{}/{}", OPGG_API_BASE, region, champion_id, position)
    };
    info!("Fetching champion data from OP.GG: {}", url);

    let data: OpggResponse = fetch_json_with_retry(&url).await?;

    // Build (first option)
    let runes = data.data.runes.first().map(|r| RuneBuild {
        primary_style_id: r.primary_page_id,
        sub_style_id: r.secondary_page_id,
        selected_perk_ids: r.primary_rune_ids.iter()
            .chain(r.secondary_rune_ids.iter())
            .chain(r.stat_mod_ids.iter())
            .copied()
            .collect(),
    });

    let summoner_spells = data.data.summoner_spells.first()
        .and_then(|s| if s.ids.len() >= 2 { Some([s.ids[0], s.ids[1]]) } else { None });

    let build = ChampionBuild {
        runes,
        summoner_spells,
        starter_items: data.data.starter_items.first().map(|s| s.ids.clone()).unwrap_or_default(),
        core_items: data.data.core_items.first().map(|c| c.ids.clone()).unwrap_or_default(),
        boots: data.data.boots.first().map(|b| b.ids.clone()).unwrap_or_default(),
        skill_order: data.data.skill_masteries.first().map(|s| s.ids.clone()).unwrap_or_default(),
        skill_levels: data.data.skills.first().map(|s| s.order.clone()).unwrap_or_default(),
    };

    // Alternatives (up to 3 of each)
    let rune_alts: Vec<RuneOption> = data.data.runes.iter().take(3).map(|r| {
        RuneOption {
            build: RuneBuild {
                primary_style_id: r.primary_page_id,
                sub_style_id: r.secondary_page_id,
                selected_perk_ids: r.primary_rune_ids.iter()
                    .chain(r.secondary_rune_ids.iter())
                    .chain(r.stat_mod_ids.iter())
                    .copied()
                    .collect(),
            },
            win_rate: if r.play > 0 { r.win as f64 / r.play as f64 } else { 0.0 },
            pick_rate: r.pick_rate,
        }
    }).collect();

    let spell_alts: Vec<SpellOption> = data.data.summoner_spells.iter().take(3)
        .filter(|s| s.ids.len() >= 2)
        .map(|s| SpellOption {
            ids: [s.ids[0], s.ids[1]],
            win_rate: if s.play > 0 { s.win as f64 / s.play as f64 } else { 0.0 },
            pick_rate: s.pick_rate,
        }).collect();

    let item_alts: Vec<ItemOption> = data.data.core_items.iter().take(3).map(|c| {
        ItemOption {
            ids: c.ids.clone(),
            win_rate: if c.play > 0 { c.win as f64 / c.play as f64 } else { 0.0 },
            pick_rate: c.pick_rate,
            games: c.play,
        }
    }).collect();

    let starter_alts: Vec<ItemOption> = data.data.starter_items.iter().take(3).map(|s| {
        ItemOption {
            ids: s.ids.clone(),
            win_rate: if s.play > 0 { s.win as f64 / s.play as f64 } else { 0.0 },
            pick_rate: s.pick_rate,
            games: s.play,
        }
    }).collect();

    let boots_alts: Vec<ItemOption> = data.data.boots.iter().take(3).map(|b| {
        ItemOption {
            ids: b.ids.clone(),
            win_rate: if b.play > 0 { b.win as f64 / b.play as f64 } else { 0.0 },
            pick_rate: b.pick_rate,
            games: b.play,
        }
    }).collect();

    let item_pool: Vec<PoolItem> = data.data.last_items.iter().map(|r| (&r.ids, r.pick_rate))
        .chain(data.data.boots.iter().map(|r| (&r.ids, r.pick_rate)))
        .filter_map(|(ids, pick_rate)| ids.first().map(|&id| PoolItem { id, pick_rate }))
        .collect();

    let alternatives = BuildAlternatives {
        runes: rune_alts,
        summoner_spells: spell_alts,
        core_items: item_alts,
        starter_items: starter_alts,
        boots: boots_alts,
        item_pool,
        core_paths: data.data.core_items.iter().map(|c| CorePath { ids: c.ids.clone(), games: c.play }).collect(),
    };

    let counter_games: HashMap<i64, i64> = data.data.counters.iter()
        .map(|c| (c.champion_id, c.play))
        .collect();
    let profile = build_profile(&data.data);

    info!("Champion data fetched: {} counters, {} rune options", counter_games.len(), alternatives.runes.len());

    Ok(ChampionFetchResult { build, counter_games, alternatives, profile })
}

// --- Matchup adjustment ---
//
// OP.GG's build is the average over every game, against every opponent. The
// same endpoint takes `?target_champion={id}` and returns the build filtered to
// games against that lane opponent (it is lane-only: Ahri mid vs Leona has one
// game). Measured over 48 matchups, players adapt strongly in top (Malphite vs
// Sylas: Sunfire 84% -> 17%, Hollow Radiance 3% -> 73%), clearly in jungle
// (boots follow the enemy jungler's damage type), in mid only against
// assassins, and not at all in bot lane — so ADC and support are not adjusted.
//
// The per-matchup sample is small (~100 games per exact core build), so its
// top build often flips for no reason. Instead we compare how often each
// choice appears against its general share, and only act on shifts that are
// both large and well outside sampling noise.

/// Fewer games than this and the matchup is not worth a request.
pub const MATCHUP_MIN_GAMES: i64 = 500;
const MATCHUP_MIN_SHIFT: f64 = 0.10;
const MATCHUP_MIN_Z: f64 = 3.0;

/// Positions where the lane opponent changes what players build.
pub fn matchup_adjusts_position(position: &str) -> bool {
    matches!(position, "top" | "jungle" | "mid")
}

fn shares(rows: impl Iterator<Item = (Vec<i64>, i64)>) -> CategoryShares {
    let mut counts: HashMap<i64, i64> = HashMap::new();
    let mut games = 0;
    for (keys, play) in rows {
        games += play;
        for k in keys {
            *counts.entry(k).or_insert(0) += play;
        }
    }
    let shares = if games > 0 {
        counts.into_iter().map(|(k, v)| (k, v as f64 / games as f64)).collect()
    } else {
        HashMap::new()
    };
    CategoryShares { shares, games }
}

pub fn build_profile(d: &OpggChampionData) -> BuildProfile {
    let first = |ids: &[i64]| ids.first().map(|&i| vec![i]).unwrap_or_default();
    BuildProfile {
        core: shares(d.core_items.iter().map(|r| {
            let mut ids = r.ids.clone();
            ids.sort_unstable();
            ids.dedup();
            (ids, r.play)
        })),
        boots: shares(d.boots.iter().map(|r| (first(&r.ids), r.play))),
        // Keyed on the first item: Doran's Blade vs Doran's Shield, not the potions.
        starter: shares(d.starter_items.iter().map(|r| (first(&r.ids), r.play))),
        keystone: shares(d.runes.iter().map(|r| (first(&r.primary_rune_ids), r.play))),
    }
}

/// Change in share of `id` between the general and the matchup profile, or
/// None if it is within sampling noise.
fn significant_shift(base: &CategoryShares, matchup: &CategoryShares, id: i64) -> Option<f64> {
    if matchup.games == 0 {
        return None;
    }
    let b = base.shares.get(&id).copied().unwrap_or(0.0);
    let m = matchup.shares.get(&id).copied().unwrap_or(0.0);
    let diff = m - b;
    // Floor the variance so a choice nobody makes in general (b = 0) still
    // needs a real number of matchup games to count.
    let se = ((b * (1.0 - b)).max(0.0025) / matchup.games as f64).sqrt();
    (diff.abs() >= MATCHUP_MIN_SHIFT && diff.abs() / se >= MATCHUP_MIN_Z).then_some(diff)
}

fn rune_build(r: &OpggRune) -> RuneBuild {
    RuneBuild {
        primary_style_id: r.primary_page_id,
        sub_style_id: r.secondary_page_id,
        selected_perk_ids: r.primary_rune_ids.iter()
            .chain(r.secondary_rune_ids.iter())
            .chain(r.stat_mod_ids.iter())
            .copied()
            .collect(),
    }
}

/// Applies the matchup's significant shifts to the general build. Single-choice
/// categories (boots, starter, keystone) switch only when the matchup's most
/// common choice differs from the build's and rose significantly. A core item
/// is swapped in only when a build item fell significantly to make room.
pub fn adjust_for_matchup(
    base_build: &ChampionBuild,
    base: &BuildProfile,
    matchup: &OpggChampionData,
) -> (ChampionBuild, Vec<MatchupChange>) {
    let mp = build_profile(matchup);
    let mut build = base_build.clone();
    let mut changes: Vec<(f64, MatchupChange)> = Vec::new();

    let rises = |b: &CategoryShares, m: &CategoryShares| -> Vec<(i64, f64)> {
        let mut v: Vec<(i64, f64)> = m.shares.keys()
            .filter_map(|&id| significant_shift(b, m, id).filter(|d| *d > 0.0).map(|d| (id, d)))
            .collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        v
    };
    let top = |m: &CategoryShares| m.shares.iter().max_by(|a, b| a.1.total_cmp(b.1)).map(|(&id, _)| id);
    let change = |cat: &str, id: i64, replaces: Option<i64>, b: &CategoryShares, m: &CategoryShares| MatchupChange {
        category: cat.to_string(),
        id,
        replaces,
        base_share: b.shares.get(&id).copied().unwrap_or(0.0),
        matchup_share: m.shares.get(&id).copied().unwrap_or(0.0),
    };

    let singles: [(&str, &CategoryShares, &CategoryShares); 3] = [
        ("boots", &base.boots, &mp.boots),
        ("starter", &base.starter, &mp.starter),
        ("keystone", &base.keystone, &mp.keystone),
    ];
    for (cat, b, m) in singles {
        let current = match cat {
            "boots" => build.boots.first().copied(),
            "starter" => build.starter_items.first().copied(),
            _ => build.runes.as_ref().and_then(|r| r.selected_perk_ids.first().copied()),
        };
        let top_id = top(m);
        for (id, diff) in rises(b, m) {
            let mut replaces = None;
            if Some(id) == top_id && Some(id) != current {
                let swapped = match cat {
                    "boots" => { build.boots = vec![id]; true }
                    "starter" => match matchup.starter_items.iter().find(|r| r.ids.first() == Some(&id)) {
                        Some(r) => { build.starter_items = r.ids.clone(); true }
                        None => false,
                    },
                    _ => match matchup.runes.iter().find(|r| r.primary_rune_ids.first() == Some(&id)) {
                        Some(r) => { build.runes = Some(rune_build(r)); true }
                        None => false,
                    },
                };
                if swapped {
                    replaces = current;
                }
            }
            changes.push((diff, change(cat, id, replaces, b, m)));
        }
    }

    // Core: build items whose share fell significantly make room, most-fallen first.
    let mut drops: Vec<(i64, f64)> = build.core_items.iter()
        .filter_map(|&id| significant_shift(&base.core, &mp.core, id).filter(|d| *d < 0.0).map(|d| (id, d)))
        .collect();
    drops.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut drops = drops.into_iter();
    for (id, diff) in rises(&base.core, &mp.core) {
        let mut replaces = None;
        if !build.core_items.contains(&id) {
            if let Some((out, _)) = drops.next() {
                if let Some(slot) = build.core_items.iter_mut().find(|i| **i == out) {
                    *slot = id;
                    replaces = Some(out);
                }
            }
        }
        changes.push((diff, change("core", id, replaces, &base.core, &mp.core)));
    }

    // Swaps first, then the biggest shifts.
    changes.sort_by(|a, b| {
        b.1.replaces.is_some().cmp(&a.1.replaces.is_some()).then(b.0.total_cmp(&a.0))
    });
    (build, changes.into_iter().map(|(_, c)| c).collect())
}

/// The enemy in our lane. A known position wins; otherwise the enemy with the
/// most games against us in this position, provided it clearly dominates the
/// runner-up (Garen and Sett both visible to a top laner is ambiguous until
/// one of them shows a role). `enemies` carries the raw LCU position, "" when
/// hidden.
pub fn pick_lane_opponent(
    my_pos: &str,
    enemies: &[(i64, String)],
    counter_games: &HashMap<i64, i64>,
) -> Option<i64> {
    let lcu_pos = |p: &str| match p {
        "middle" => "mid",
        "bottom" => "adc",
        "utility" => "support",
        other => other,
    }.to_string();
    if let Some((id, _)) = enemies.iter().find(|(_, p)| !p.is_empty() && lcu_pos(p) == my_pos) {
        return Some(*id);
    }
    let mut ranked: Vec<(i64, i64)> = enemies.iter()
        .filter(|(id, p)| *id > 0 && p.is_empty())
        .map(|(id, _)| (*id, counter_games.get(id).copied().unwrap_or(0)))
        .filter(|(_, g)| *g > 0)
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1));
    match ranked.as_slice() {
        [] => None,
        [(id, _)] => Some(*id),
        [(id, g1), (_, g2), ..] => (*g1 >= g2 * 2).then_some(*id),
    }
}

/// The build filtered to games against `opponent_id`.
pub async fn fetch_matchup_data(
    region: &str,
    champion_id: i64,
    position: &str,
    opponent_id: i64,
) -> Result<OpggChampionData, String> {
    let url = format!(
        "{}/{}/champions/ranked/{}/{}?target_champion={}",
        OPGG_API_BASE, region, champion_id, position, opponent_id
    );
    info!("Fetching matchup build from OP.GG: {}", url);
    let data: OpggResponse = fetch_json_with_retry(&url).await?;
    Ok(data.data)
}

/// The OP.GG rank filter for a League rank. The very top has too few games of
/// its own, so it shares Master and above.
pub fn rank_filter(tier: &str) -> &'static str {
    match tier.to_ascii_uppercase().as_str() {
        "IRON" => "iron", "BRONZE" => "bronze", "SILVER" => "silver", "PLATINUM" => "platinum",
        "EMERALD" => "emerald", "DIAMOND" => "diamond",
        "MASTER" | "GRANDMASTER" | "CHALLENGER" => "master_plus",
        _ => "gold",
    }
}

/// What a game of another rank or of the last patch counts for, next to one of
/// the player's rank. Matchups differ less between ranks than the luck of a
/// single rank's few games, so leaving those out would only add noise.
const OTHER_GAMES: f64 = 0.4;

/// The patch before this one. The first of a season has none here: the last
/// number of the season before is not known.
fn previous_patch(version: &str) -> Option<String> {
    let (season, patch) = version.split_once('.')?;
    let patch: u32 = patch.parse().ok()?;
    (patch > 1).then(|| format!("{}.{:02}", season, patch - 1))
}

/// Adds up a champion's matchups: at the player's rank, at every rank (which
/// has those same games in it) and at every rank in the last patch.
fn pool(own: &[OpggCounter], all: &[OpggCounter], last_patch: &[OpggCounter]) -> Matchups {
    let mut out = Matchups::new();
    let mut mine: HashMap<i64, (i64, i64)> = HashMap::new();
    for c in own.iter().filter(|c| c.play > 0) {
        mine.insert(c.champion_id, (c.win, c.play));
        out.entry(c.champion_id).or_default().add(c.win, c.play, 1.0);
    }
    for c in all {
        let (win, play) = mine.get(&c.champion_id).copied().unwrap_or_default();
        // The two pages may be from different hours: never below zero.
        let games = (c.play - play).max(0);
        if games > 0 { out.entry(c.champion_id).or_default().add((c.win - win).clamp(0, games), games, OTHER_GAMES); }
    }
    for c in last_patch.iter().filter(|c| c.play > 0) {
        out.entry(c.champion_id).or_default().add(c.win, c.play, OTHER_GAMES);
    }
    out
}

/// A champion's record against each lane opponent, worldwide. The player's
/// rank (see `rank_filter`) counts most, but alone it leaves many matchups
/// with less than a hundred games.
pub async fn fetch_matchups(rank: &str, champion_id: i64, position: &str) -> Result<Arc<Matchups>, String> {
    static CACHE: Cache<Matchups> = LazyLock::new(Default::default);
    let page = format!("{}/global/champions/ranked/{}/{}", OPGG_API_BASE, champion_id, position);
    let key = format!("{page}?tier={rank}");
    if let Some(hit) = cached(&CACHE, &key) { return Ok(hit); }
    let all_url = format!("{page}?tier=all");
    let (own, all) = tokio::join!(fetch_json_with_retry::<OpggResponse>(&key), fetch_json_with_retry::<OpggResponse>(&all_url));
    let complete = own.is_ok() && all.is_ok();
    let version = match (&own, &all) {
        (Ok(page), _) | (_, Ok(page)) => page.meta.version.clone(),
        (Err(e), _) => return Err(e.clone()),
    };
    let last_patch = match previous_patch(&version) {
        Some(v) => fetch_json_with_retry::<OpggResponse>(&format!("{all_url}&version={v}")).await
            .map_err(|e| log::warn!("No matchups of patch {}: {}", v, e)).ok(),
        None => None,
    };
    let counters = |page: Option<OpggResponse>| page.map_or(vec![], |p| p.data.counters);
    let matchups = Arc::new(pool(&counters(own.ok()), &counters(all.ok()), &counters(last_patch)));
    if complete { CACHE.lock().unwrap().insert(key, (Instant::now(), matchups.clone())); }
    Ok(matchups)
}

/// Every champion played in a lane, and how each champion splits its games
/// between lanes, worldwide at one rank.
pub async fn fetch_lanes(rank: &str, position: &str) -> Result<(Vec<LaneChampion>, HashMap<i64, [f64; 5]>), String> {
    let data = fetch_tier_list_response(&format!("{}/global/champions/ranked?tier={}", OPGG_API_BASE, rank)).await?;
    let mut lane = vec![];
    let mut rates = HashMap::new();
    for champ in &data.data {
        let mut split = [0.0; 5];
        for p in &champ.positions {
            let name = p.name.to_lowercase();
            if name == position {
                lane.push(LaneChampion { id: champ.id, win_rate: p.stats.win_rate, pick_rate: p.stats.pick_rate });
            }
            if let Some(i) = LANES.iter().position(|(_, opgg)| name == *opgg) { split[i] = p.stats.role_rate; }
        }
        rates.insert(champ.id, split);
    }
    Ok((lane, rates))
}

/// Fetch game_lengths data for a champion to analyze early/late power.
pub async fn fetch_game_lengths(
    region: &str,
    champion_id: i64,
    position: &str,
) -> Result<Vec<OpggGameLength>, String> {
    let url = format!("{}/{}/champions/ranked/{}/{}", OPGG_API_BASE, region, champion_id, position);
    let data: OpggResponse = http_client()
        .get(&url)
        .header("User-Agent", "QueryLoLDesktop/0.1")
        .send().await.map_err(|e| format!("HTTP: {}", e))?
        .json().await.map_err(|e| format!("Parse: {}", e))?;
    Ok(data.data.game_lengths)
}

/// Generate game prediction based on both teams' champions.
pub async fn generate_prediction(
    region: &str,
    allies: &[(i64, String)],   // (champion_id, position)
    enemies: &[(i64, String)],
) -> Result<GamePrediction, String> {
    // Fetch game_lengths for all champions in parallel
    let mut futures = vec![];
    let all_champs: Vec<(i64, String, bool)> = allies.iter()
        .map(|(id, pos)| (*id, pos.clone(), true))
        .chain(enemies.iter().map(|(id, pos)| (*id, pos.clone(), false)))
        .filter(|(id, _, _)| *id > 0)
        .collect();

    for (champ_id, pos, _) in &all_champs {
        let r = region.to_string();
        let cid = *champ_id;
        let p = if pos.is_empty() { "mid".to_string() } else { pos.clone() };
        futures.push(tokio::spawn(async move {
            fetch_game_lengths(&r, cid, &p).await.unwrap_or_default()
        }));
    }

    let mut results = vec![];
    for fut in futures {
        results.push(fut.await.unwrap_or_default());
    }

    let mut ally_wr_sum = 0.0;
    let mut ally_count = 0;
    let mut ally_early = 0.0;
    let mut ally_late = 0.0;
    let mut enemy_wr_sum = 0.0;
    let mut enemy_count = 0;
    let mut enemy_early = 0.0;
    let mut enemy_late = 0.0;

    for (i, (_, _, is_ally)) in all_champs.iter().enumerate() {
        let gl = &results[i];
        let early_wr = gl.iter().find(|g| g.game_length == 0).map(|g| g.rate).unwrap_or(0.5);
        let late_wr = gl.iter().find(|g| g.game_length >= 35).map(|g| g.rate)
            .or_else(|| gl.iter().find(|g| g.game_length >= 30).map(|g| g.rate))
            .unwrap_or(0.5);
        let avg_wr = gl.iter().map(|g| g.rate).sum::<f64>() / gl.len().max(1) as f64;

        if *is_ally {
            ally_wr_sum += if avg_wr > 0.0 { avg_wr } else { 0.5 };
            ally_early += early_wr;
            ally_late += late_wr;
            ally_count += 1;
        } else {
            enemy_wr_sum += if avg_wr > 0.0 { avg_wr } else { 0.5 };
            enemy_early += early_wr;
            enemy_late += late_wr;
            enemy_count += 1;
        }
    }

    let ally_avg_wr = if ally_count > 0 { ally_wr_sum / ally_count as f64 } else { 0.5 };
    let enemy_avg_wr = if enemy_count > 0 { enemy_wr_sum / enemy_count as f64 } else { 0.5 };
    let ally_early_score = if ally_count > 0 { ally_early / ally_count as f64 } else { 0.5 };
    let ally_late_score = if ally_count > 0 { ally_late / ally_count as f64 } else { 0.5 };
    let enemy_early_score = if enemy_count > 0 { enemy_early / enemy_count as f64 } else { 0.5 };
    let enemy_late_score = if enemy_count > 0 { enemy_late / enemy_count as f64 } else { 0.5 };

    // Generate strategic tip
    let ally_scales = ally_late_score > ally_early_score + 0.02;
    let enemy_scales = enemy_late_score > enemy_early_score + 0.02;
    let ally_early_advantage = ally_early_score > enemy_early_score + 0.01;
    let ally_late_advantage = ally_late_score > enemy_late_score + 0.01;

    let tip = if ally_early_advantage && !ally_late_advantage {
        "Your team is stronger early. Force fights and take early objectives. Close out before 30 min.".to_string()
    } else if !ally_early_advantage && ally_late_advantage {
        "Your team outscales. Play safe early, farm up, and focus objectives after 25 min.".to_string()
    } else if ally_early_advantage && ally_late_advantage {
        "Your team is favored at all stages. Play aggressive and snowball your lead.".to_string()
    } else if enemy_scales && !ally_scales {
        "Enemy team scales better. Prioritize early dragons and rift herald. Force fights before 25 min.".to_string()
    } else if ally_scales && !enemy_scales {
        "Your team scales better. Avoid risky early fights. Prioritize farming and late-game objectives.".to_string()
    } else {
        "Teams are evenly matched. Focus on vision control and pick opportunities.".to_string()
    };

    Ok(GamePrediction {
        ally_avg_wr,
        enemy_avg_wr,
        ally_early_score,
        ally_late_score,
        enemy_early_score,
        enemy_late_score,
        tip,
    })
}

/// Fetch ban suggestions for a position (high threat champions).
pub async fn fetch_ban_suggestions(
    rank: &str,
    position: &str,
) -> Result<Vec<BanSuggestion>, String> {
    let url = format!("{}/global/champions/ranked?tier={}", OPGG_API_BASE, rank);

    let data = fetch_tier_list_response(&url).await?;

    let mut suggestions: Vec<BanSuggestion> = vec![];
    for champ in &data.data {
        if let Some(pos) = champ.positions.iter().find(|p| p.name.to_lowercase() == position) {
            let wr = pos.stats.win_rate;
            let pr = pos.stats.pick_rate;
            let br = champ.average_stats.ban_rate;

            // Only suggest if meaningful pick rate and good win rate
            if pr > 0.02 && wr > 0.50 {
                let score = wr * 0.4 + pr * 0.3 + br * 0.3;
                suggestions.push(BanSuggestion {
                    champion_id: champ.id,
                    win_rate: wr,
                    pick_rate: pr,
                    ban_rate: br,
                    score,
                });
            }
        }
    }

    suggestions.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    suggestions.truncate(3);
    Ok(suggestions)
}

/// Fetch win rate for specific champions from the tier list.
pub async fn fetch_champion_win_rates(
    region: &str,
    position: &str,
    champion_ids: &[i64],
) -> Result<HashMap<i64, f64>, String> {
    let url = format!("{}/{}/champions/ranked", OPGG_API_BASE, region);

    let data = fetch_tier_list_response(&url).await?;

    let mut rates = HashMap::new();
    for champ in &data.data {
        if champion_ids.contains(&champ.id) {
            // Try position-specific, fallback to average
            if let Some(pos) = champ.positions.iter().find(|p| p.name.to_lowercase() == position) {
                rates.insert(champ.id, pos.stats.win_rate);
            } else {
                rates.insert(champ.id, champ.average_stats.win_rate);
            }
        }
    }
    Ok(rates)
}

/// Fetch ARAM win rates for a set of champion IDs.
pub async fn fetch_aram_win_rates(
    region: &str,
    champion_ids: &[i64],
) -> Result<HashMap<i64, f64>, String> {
    let url = format!("{}/{}/champions/aram", OPGG_API_BASE, region);

    let data = fetch_tier_list_response(&url).await?;

    let mut rates = HashMap::new();
    for champ in &data.data {
        if champion_ids.contains(&champ.id) {
            rates.insert(champ.id, champ.average_stats.win_rate);
        }
    }
    Ok(rates)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matchups_add_up_ranks_and_the_last_patch() {
        let c = |champion_id, win, play| OpggCounter { champion_id, win, play };
        // Darius: 88 games at the player's rank, all of them again among every rank's 618.
        let m = pool(&[c(122, 40, 88)], &[c(122, 300, 618), c(17, 50, 100)], &[c(122, 200, 434)]);
        let darius = m[&122];
        assert_eq!(darius.games, 618 + 434);
        assert!((darius.weight - (88.0 + 0.4 * (530.0 + 434.0))).abs() < 1e-9);
        assert!((darius.wins - (40.0 + 0.4 * (260.0 + 200.0))).abs() < 1e-9);
        assert_eq!(m[&17].games, 100);
        // A page a little older than the other must not take games away.
        assert_eq!(pool(&[c(17, 60, 101)], &[c(17, 59, 100)], &[])[&17].games, 101);
    }

    #[test]
    fn the_patch_before() {
        assert_eq!(previous_patch("16.24").as_deref(), Some("16.23"));
        assert_eq!(previous_patch("16.10").as_deref(), Some("16.09"));
        assert_eq!((previous_patch("17.1"), previous_patch("")), (None, None));
    }
}
