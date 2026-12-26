use crate::models::*;
use base64::Engine;
use log::info;
use std::path::PathBuf;

/// Normalise a lane/position string coming from the client.
///
/// Modes without lanes still fill the field, and each endpoint picks its own
/// marker: the end-of-game block reports "INVALID" for ARAM while match details
/// report "NONE". Both used to reach the UI verbatim, rendering as
/// "Xerath · INVALID" on the scoreboard and "GOLD INVALID" on the performance
/// panel. An empty string is the honest answer — every render site already
/// hides the position when it is blank.
fn normalize_position(raw: &str) -> String {
    let up = raw.trim().to_uppercase();
    match up.as_str() {
        "INVALID" | "NONE" | "AFFINITY_NONE" | "UNSELECTED" => String::new(),
        _ => up,
    }
}

/// Read an integer stat under any of the given spellings. The end-of-game
/// block uses SCREAMING_SNAKE (`TOTAL_DAMAGE_DEALT_TO_CHAMPIONS`) while match
/// details use camelCase (`totalDamageDealtToChampions`), and neither is
/// documented, so callers pass every spelling they expect.
fn stat_i64(stats: &serde_json::Value, keys: &[&str]) -> i64 {
    for k in keys {
        if let Some(v) = stats.get(*k).and_then(|v| v.as_i64()) {
            return v;
        }
    }
    0
}

/// Where the Riot Client says League is installed, from its product settings
/// (`product_install_full_path`). The game is not always where the default
/// paths below assume: Riot Client 143 refuses to patch an install sitting
/// directly in /Applications and moves it into a subfolder.
fn riot_install_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let metadata = PathBuf::from("/Users/Shared/Riot Games/Metadata");
    #[cfg(target_os = "windows")]
    let metadata = PathBuf::from(std::env::var("PROGRAMDATA").unwrap_or_else(|_| "C:\\ProgramData".into()))
        .join("Riot Games\\Metadata");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    return None;

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let settings = metadata.join("league_of_legends.live").join("league_of_legends.live.product_settings.yaml");
        let content = std::fs::read_to_string(settings).ok()?;
        let value = content.lines()
            .find_map(|l| l.trim().strip_prefix("product_install_full_path:"))?
            .trim().trim_matches('"').trim();
        // The metadata folder is writable by other local users, so only trust
        // an absolute local path: a UNC/network path would make Windows
        // authenticate to that host just to read it. Checked on the parsed
        // path, not the string, so mixed slashes or \\?\UNC\ can't slip by.
        use std::path::Component;
        let path = PathBuf::from(value);
        if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
            return None;
        }
        #[cfg(target_os = "windows")]
        {
            use std::path::Prefix;
            match path.components().next() {
                Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) => {}
                _ => return None,
            }
        }
        #[cfg(target_os = "macos")]
        if value.starts_with("//") {
            return None;
        }
        Some(path)
    }
}

/// Try to find and parse the League client lockfile.
pub fn read_lockfile() -> Option<LcuCredentials> {
    let mut possible_paths: Vec<Option<PathBuf>> = vec![];

    // The install the Riot Client itself points at comes first.
    if let Some(install) = riot_install_path() {
        #[cfg(target_os = "macos")]
        possible_paths.push(Some(install.join("Contents/LoL/lockfile")));
        #[cfg(target_os = "windows")]
        possible_paths.push(Some(install.join("lockfile")));
    }

    // macOS paths
    #[cfg(target_os = "macos")]
    {
        possible_paths.push(Some(PathBuf::from("/Applications/League of Legends.app/Contents/LoL/lockfile")));
        if let Ok(home) = std::env::var("HOME") {
            let path = PathBuf::from(home)
                .join("Library/Application Support/Riot Games/League of Legends/lockfile");
            if path.exists() { possible_paths.push(Some(path)); }
        }
    }

    // Windows paths
    #[cfg(target_os = "windows")]
    {
        let common_paths = [
            "C:\\Riot Games\\League of Legends\\lockfile",
            "D:\\Riot Games\\League of Legends\\lockfile",
            "C:\\Program Files\\Riot Games\\League of Legends\\lockfile",
            "C:\\Program Files (x86)\\Riot Games\\League of Legends\\lockfile",
        ];
        for p in &common_paths {
            possible_paths.push(Some(PathBuf::from(p)));
        }
        // Also check LOCALAPPDATA for Riot Client install path
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let install_path = PathBuf::from(&local).join("Riot Games\\League of Legends\\lockfile");
            possible_paths.push(Some(install_path));
        }
    }

    for path in possible_paths.into_iter().flatten() {
        if let Ok(content) = std::fs::read_to_string(&path) {
            let parts: Vec<&str> = content.trim().split(':').collect();
            if parts.len() >= 5 {
                if let Ok(port) = parts[2].parse::<u16>() {
                    info!("Found lockfile at {:?} (port: {})", path, port);
                    return Some(LcuCredentials {
                        port,
                        password: parts[3].to_string(),
                    });
                }
            }
        }
    }

    read_from_process()
}

fn read_from_process() -> Option<LcuCredentials> {
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("ps")
            .args(["-A", "-o", "args="])
            .output()
            .ok()?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            if !line.contains("LeagueClientUx") { continue; }
            let port = extract_arg(line, "--app-port=")?;
            let token = extract_arg(line, "--remoting-auth-token=")?;
            info!("Found LCU via process args (port: {})", port);
            return Some(LcuCredentials { port: port.parse().ok()?, password: token });
        }
    }

    #[cfg(target_os = "windows")]
    {
        // CREATE_NO_WINDOW (0x08000000): suppress the console window wmic would
        // otherwise flash, which steals focus from a fullscreen game. This path
        // is only a lockfile-read fallback, but the focus-theft cost is the same.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let output = std::process::Command::new("wmic")
            .args(["process", "where", "name='LeagueClientUx.exe'", "get", "CommandLine", "/format:list"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            if !line.contains("LeagueClientUx") { continue; }
            let port = extract_arg(line, "--app-port=")?;
            let token = extract_arg(line, "--remoting-auth-token=")?;
            info!("Found LCU via process args (port: {})", port);
            return Some(LcuCredentials { port: port.parse().ok()?, password: token });
        }
    }

    None
}

fn extract_arg(line: &str, prefix: &str) -> Option<String> {
    line.split_whitespace()
        .find(|arg| arg.starts_with(prefix))
        .map(|arg| arg.trim_start_matches(prefix).to_string())
}

fn auth_header(password: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(format!("riot:{}", password));
    format!("Basic {}", encoded)
}

/// One client for every call: building one sets up TLS from scratch, and this
/// is called several times a second. Clones share the same connections.
fn lcu_client() -> reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .http1_only()
            .build()
            .expect("Failed to build HTTP client")
    });
    CLIENT.clone()
}

fn lcu_url(creds: &LcuCredentials, path: &str) -> String {
    format!("https://127.0.0.1:{}{}", creds.port, path)
}

// --- REST API calls ---

pub async fn get_gameflow_phase(creds: &LcuCredentials) -> Result<String, String> {
    let client = lcu_client();
    let resp = client
        .get(lcu_url(creds, "/lol-gameflow/v1/gameflow-phase"))
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to get gameflow phase: {}", e))?;

    let text = resp.text().await
        .map_err(|e| format!("Failed to read gameflow phase: {}", e))?;
    Ok(text.trim_matches('"').to_string())
}

pub async fn get_current_summoner(creds: &LcuCredentials) -> Result<LcuSummoner, String> {
    logged_in(get_json(creds, "/lol-summoner/v1/current-summoner").await?)
}

/// While the client starts up it answers before anyone is logged in, with an
/// error body or an empty name. Taking that as the player left the app without
/// name, rank and history (and so without the HUD) until it was restarted.
fn logged_in(raw: serde_json::Value) -> Result<LcuSummoner, String> {
    let mut summoner: LcuSummoner = serde_json::from_value(raw)
        .map_err(|e| format!("Failed to parse summoner: {}", e))?;
    summoner.game_name = summoner.game_name.filter(|n| !n.is_empty())
        .or(summoner.display_name.take().filter(|n| !n.is_empty()));
    if summoner.game_name.is_none() { return Err("Nobody is logged in yet".into()); }
    Ok(summoner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bot(champion_id: i64, team: &str, cs: i64) -> Unlisted {
        let stats = LivePlayerStats {
            slot: 0, spell_cooldowns: [None; 2],
            kills: 0, deaths: 0, assists: 0, cs, level: 1, current_gold: 0.0, total_gold: 0.0,
            items: vec![], spell1_id: 4, spell2_id: 14, ward_score: 0.0,
        };
        Unlisted { champion_id, name: "Karma".into(), team: team.into(), position: "UTILITY".into(), stats }
    }

    #[test]
    fn objectives_count_for_killers_and_assisters() {
        let raw = json!({ "events": { "Events": [
            { "EventName": "TurretKilled", "KillerName": "Ana", "Assisters": [] },
            { "EventName": "TurretKilled", "KillerName": "Minion_T100L1", "Assisters": ["ana"] },
            { "EventName": "HordeKill", "KillerName": "Bia", "Assisters": ["Ana"] },
            { "EventName": "ChampionKill", "KillerName": "Ana", "Assisters": [] },
            { "EventName": "DragonKill", "KillerName": "Bia", "Assisters": [] },
        ] } });
        assert_eq!(objective_takedowns(&raw, "Ana"), (2, 1));
    }

    #[test]
    fn bots_join_their_side_once() {
        let mut live = LiveGameState {
            queue_id: 0, queue_name: String::new(), allies: vec![], enemies: vec![],
            live_data: None, recommended_build: None, recommended_alternatives: None, champion_kda: None, build_plan: vec![],
        };
        // The same champion on both sides, polled twice.
        for cs in [1, 7] {
            place_unlisted(&mut live, vec![bot(43, "ORDER", cs), bot(43, "CHAOS", cs + 1)], "CHAOS");
        }
        assert_eq!((live.allies.len(), live.enemies.len()), (1, 1));
        assert_eq!(live.allies[0].live.as_ref().unwrap().cs, 8);
        assert_eq!(live.enemies[0].live.as_ref().unwrap().cs, 7);
        assert_eq!(live.enemies[0].position, "UTILITY");
        // In the roster under another name: matched once, never listed twice.
        live.enemies[0] = LiveGamePlayer { puuid: "x".into(), live: None, summoner_name: String::new(), ..live.enemies[0].clone() };
        for cs in [1, 7] { place_unlisted(&mut live, vec![bot(43, "ORDER", cs)], "CHAOS"); }
        assert_eq!((live.enemies.len(), live.enemies[0].live.as_ref().unwrap().cs), (1, 7));
    }

    #[test]
    fn waits_for_the_login() {
        assert!(logged_in(json!({"errorCode": "RPC_ERROR", "httpStatus": 404, "message": "You are not logged in."})).is_err());
        assert!(logged_in(json!({"gameName": "", "displayName": "", "summonerId": 0})).is_err());
        assert_eq!(logged_in(json!({"gameName": "Ana", "displayName": "", "summonerId": 1})).unwrap().game_name.unwrap(), "Ana");
        assert_eq!(logged_in(json!({"displayName": "Ana"})).unwrap().game_name.unwrap(), "Ana");
    }
}

pub async fn get_champ_select_session(creds: &LcuCredentials) -> Result<ChampSelectSession, String> {
    let client = lcu_client();
    let resp = client
        .get(lcu_url(creds, "/lol-champ-select/v1/session"))
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to get champ select: {}", e))?;

    let raw: serde_json::Value = resp.json().await
        .map_err(|e| format!("Failed to parse champ select session: {}", e))?;

    let mut session: ChampSelectSession = serde_json::from_value(raw.clone())
        .map_err(|e| format!("Failed to deserialize champ select session: {}", e))?;

    // Parse benchChampions (array of objects with championId) into bench_champion_ids
    if let Some(bench) = raw.get("benchChampions").and_then(|b| b.as_array()) {
        session.bench_champion_ids = bench.iter()
            .filter_map(|c| c.get("championId").and_then(|v| v.as_i64()))
            .filter(|&id| id > 0)
            .collect();
    }

    Ok(session)
}

pub async fn apply_runes(creds: &LcuCredentials, build: &RuneBuild) -> Result<(), String> {
    let client = lcu_client();

    let pages: Vec<LcuRunePage> = client
        .get(lcu_url(creds, "/lol-perks/v1/pages"))
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to get rune pages: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Failed to parse rune pages: {}", e))?;

    if let Some(page) = pages.iter().find(|p| p.id.unwrap_or(0) > 0) {
        let _ = client
            .delete(lcu_url(creds, &format!("/lol-perks/v1/pages/{}", page.id.unwrap())))
            .header("Authorization", auth_header(&creds.password))
            .send()
            .await;
        info!("Deleted rune page: {}", page.name);
    }

    let new_page = LcuRunePage {
        id: None,
        name: "QueryLoL Auto".to_string(),
        primary_style_id: build.primary_style_id,
        sub_style_id: build.sub_style_id,
        selected_perk_ids: build.selected_perk_ids.clone(),
        current: true,
    };

    let resp = client
        .post(lcu_url(creds, "/lol-perks/v1/pages"))
        .header("Authorization", auth_header(&creds.password))
        .json(&new_page)
        .send()
        .await
        .map_err(|e| format!("Failed to create rune page: {}", e))?;

    if resp.status().is_success() {
        info!("Runes applied successfully");
        Ok(())
    } else {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        Err(format!("Failed to create rune page: {} - {}", status, body))
    }
}

pub async fn apply_summoner_spells(creds: &LcuCredentials, spell1: i64, spell2: i64) -> Result<(), String> {
    let client = lcu_client();
    let body = serde_json::json!({ "spell1Id": spell1, "spell2Id": spell2 });

    let resp = client
        .patch(lcu_url(creds, "/lol-champ-select/v1/session/my-selection"))
        .header("Authorization", auth_header(&creds.password))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Failed to apply spells: {}", e))?;

    if resp.status().is_success() {
        info!("Summoner spells applied: {} / {}", spell1, spell2);
        Ok(())
    } else {
        Err(format!("Failed to apply spells: {}", resp.status()))
    }
}

pub async fn apply_item_set(
    creds: &LcuCredentials,
    summoner_id: i64,
    champion_id: i64,
    build: &ChampionBuild,
) -> Result<(), String> {
    let client = lcu_client();
    let mut blocks = vec![];

    if !build.starter_items.is_empty() {
        blocks.push(serde_json::json!({
            "type": "Starter Items",
            "items": build.starter_items.iter().map(|id| serde_json::json!({"id": id.to_string(), "count": 1})).collect::<Vec<_>>()
        }));
    }
    if !build.boots.is_empty() {
        blocks.push(serde_json::json!({
            "type": "Boots",
            "items": build.boots.iter().map(|id| serde_json::json!({"id": id.to_string(), "count": 1})).collect::<Vec<_>>()
        }));
    }
    if !build.core_items.is_empty() {
        blocks.push(serde_json::json!({
            "type": "Core Build",
            "items": build.core_items.iter().map(|id| serde_json::json!({"id": id.to_string(), "count": 1})).collect::<Vec<_>>()
        }));
    }

    let item_set = serde_json::json!({
        "title": "QueryLoL Recommended",
        "type": "custom",
        "map": "SR",
        "mode": "any",
        "priority": true,
        "sortrank": 0,
        "blocks": blocks,
        "associatedChampions": [champion_id],
    });

    let body = serde_json::json!({
        "accountId": summoner_id,
        "itemSets": [item_set],
    });

    let url = lcu_url(creds, &format!("/lol-item-sets/v1/item-sets/{}/sets", summoner_id));
    let resp = client
        .put(&url)
        .header("Authorization", auth_header(&creds.password))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Failed to apply item set: {}", e))?;

    if resp.status().is_success() {
        info!("Item set applied for champion {}", champion_id);
        Ok(())
    } else {
        Err(format!("Failed to apply item set: {}", resp.status()))
    }
}

pub async fn get_end_of_game_stats(creds: &LcuCredentials) -> Result<PostGameStats, String> {
    let client = lcu_client();
    let resp = client
        .get(lcu_url(creds, "/lol-end-of-game/v1/eog-stats-block"))
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to get EOG stats: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("EOG stats returned: {}", resp.status()));
    }

    let raw: serde_json::Value = resp.json().await
        .map_err(|e| format!("Failed to parse EOG stats: {}", e))?;

    let game_duration_secs = raw.get("gameLength")
        .and_then(|v| v.as_i64())
        .or_else(|| raw.get("gameDuration").and_then(|v| v.as_i64()))
        .unwrap_or(0);

    let game_id = raw.get("gameId")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);

    // Parse the LCU response into our clean types
    let mut teams = vec![];

    if let Some(raw_teams) = raw.get("teams").and_then(|t| t.as_array()) {
        for raw_team in raw_teams {
            let is_winner = raw_team.get("isWinningTeam")
                .and_then(|w| w.as_bool())
                .unwrap_or(false);

            let mut players = vec![];
            if let Some(raw_players) = raw_team.get("players").and_then(|p| p.as_array()) {
                for rp in raw_players {
                    let stats = rp.get("stats").unwrap_or(&serde_json::Value::Null);
                    // Name: prefer riotIdGameName, fall back to summonerName, then championName
                    let name = [
                        rp.get("riotIdGameName").and_then(|v| v.as_str()).filter(|s| !s.is_empty()),
                        rp.get("summonerName").and_then(|v| v.as_str()).filter(|s| !s.is_empty()),
                        rp.get("championName").and_then(|v| v.as_str()),
                    ]
                    .into_iter()
                    .flatten()
                    .next()
                    .unwrap_or("Unknown");

                    // Items: try player-level array first, then stats ITEM0-ITEM5
                    let items: Vec<i64> = rp.get("items")
                        .and_then(|v| v.as_array())
                        .map(|arr| arr.iter().filter_map(|v| v.as_i64()).filter(|&id| id > 0).collect())
                        .unwrap_or_else(|| {
                            (0..6).filter_map(|i| {
                                stats.get(&format!("ITEM{}", i)).and_then(|v| v.as_i64()).filter(|&id| id > 0)
                            }).collect()
                        });

                    let position = normalize_position(
                        rp.get("detectedTeamPosition")
                            .and_then(|v| v.as_str())
                            .or_else(|| rp.get("selectedPosition").and_then(|v| v.as_str()))
                            .unwrap_or(""),
                    );

                    let puuid_str = rp.get("puuid").and_then(|v| v.as_str()).unwrap_or("");
                    let rank = if !puuid_str.is_empty() {
                        get_player_rank(creds, puuid_str).await
                    } else {
                        String::new()
                    };

                    players.push(PostGamePlayer {
                        champion_id: rp.get("championId").and_then(|v| v.as_i64()).unwrap_or(0),
                        summoner_name: name.to_string(),
                        position,
                        rank,
                        puuid: puuid_str.to_string(),
                        is_local: rp.get("isLocalPlayer").and_then(|v| v.as_bool()).unwrap_or(false),
                        kills: stats.get("CHAMPIONS_KILLED").and_then(|v| v.as_i64()).unwrap_or(0),
                        deaths: stats.get("NUM_DEATHS").and_then(|v| v.as_i64()).unwrap_or(0),
                        assists: stats.get("ASSISTS").and_then(|v| v.as_i64()).unwrap_or(0),
                        total_damage: stats.get("TOTAL_DAMAGE_DEALT_TO_CHAMPIONS").and_then(|v| v.as_i64()).unwrap_or(0),
                        physical_damage: stat_i64(stats, &["PHYSICAL_DAMAGE_DEALT_TO_CHAMPIONS", "physicalDamageDealtToChampions"]),
                        magic_damage: stat_i64(stats, &["MAGIC_DAMAGE_DEALT_TO_CHAMPIONS", "magicDamageDealtToChampions"]),
                        true_damage: stat_i64(stats, &["TRUE_DAMAGE_DEALT_TO_CHAMPIONS", "trueDamageDealtToChampions"]),
                        damage_taken: stat_i64(stats, &["TOTAL_DAMAGE_TAKEN", "totalDamageTaken"]),
                        physical_taken: stat_i64(stats, &["PHYSICAL_DAMAGE_TAKEN", "physicalDamageTaken"]),
                        // Riot spells this one "magical", not "magic", unlike
                        // every other damage field.
                        magic_taken: stat_i64(stats, &["MAGIC_DAMAGE_TAKEN", "MAGICAL_DAMAGE_TAKEN", "magicalDamageTaken"]),
                        true_taken: stat_i64(stats, &["TRUE_DAMAGE_TAKEN", "trueDamageTaken"]),
                        self_mitigated: stat_i64(stats, &["DAMAGE_SELF_MITIGATED", "damageSelfMitigated"]),
                        champion_level: stat_i64(stats, &["LEVEL", "CHAMPION_LEVEL", "champLevel"]),
                        gold_earned: stats.get("GOLD_EARNED").and_then(|v| v.as_i64()).unwrap_or(0),
                        cs: stats.get("MINIONS_KILLED").and_then(|v| v.as_i64()).unwrap_or(0)
                            + stats.get("NEUTRAL_MINIONS_KILLED").and_then(|v| v.as_i64()).unwrap_or(0),
                        vision_score: stats.get("VISION_SCORE").and_then(|v| v.as_i64()).unwrap_or(0),
                        wards_placed: stats.get("WARD_PLACED").and_then(|v| v.as_i64()).unwrap_or(0),
                        wards_killed: stats.get("WARD_KILLED").and_then(|v| v.as_i64()).unwrap_or(0),
                        damage_share: 0.0,
                        kill_participation: 0.0,
                        double_kills: stats.get("DOUBLE_KILLS").and_then(|v| v.as_i64()).unwrap_or(0),
                        triple_kills: stats.get("TRIPLE_KILLS").and_then(|v| v.as_i64()).unwrap_or(0),
                        quadra_kills: stats.get("QUADRA_KILLS").and_then(|v| v.as_i64()).unwrap_or(0),
                        penta_kills: stats.get("PENTA_KILLS").and_then(|v| v.as_i64()).unwrap_or(0),
                        mvp_score: 0.0,
                        is_mvp: false,
                        items,
                        phase_stats: vec![],
                    });
                }
            }

            // Calculate damage share and kill participation
            let team_total_damage = players.iter().map(|p| p.total_damage).sum::<i64>().max(1);
            let team_total_kills = players.iter().map(|p| p.kills).sum::<i64>().max(1);
            for p in &mut players {
                p.damage_share = p.total_damage as f64 / team_total_damage as f64;
                p.kill_participation = (p.kills + p.assists) as f64 / team_total_kills as f64;
            }

            // Calculate MVP scores
            for p in &mut players {
                p.mvp_score = p.kills as f64 * 4.0
                    + p.assists as f64 * 2.0
                    - p.deaths as f64 * 3.0
                    + p.total_damage as f64 / 1000.0 * 1.0
                    + p.cs as f64 * 0.1
                    + p.vision_score as f64 * 0.2
                    + (p.kills + p.assists) as f64 / (p.deaths.max(1)) as f64 * 5.0;
            }

            // Mark MVP (highest score)
            if let Some(max_score) = players.iter().map(|p| p.mvp_score).reduce(f64::max) {
                if let Some(mvp) = players.iter_mut().find(|p| (p.mvp_score - max_score).abs() < 0.01) {
                    mvp.is_mvp = true;
                }
            }

            // Calculate team averages
            let count = players.len().max(1) as i64;
            let avg_damage = players.iter().map(|p| p.total_damage).sum::<i64>() / count;
            let avg_gold = players.iter().map(|p| p.gold_earned).sum::<i64>() / count;
            let avg_cs = players.iter().map(|p| p.cs).sum::<i64>() / count;
            let avg_vision = players.iter().map(|p| p.vision_score).sum::<i64>() / count;

            teams.push(PostGameTeam {
                is_winner, players,
                avg_damage, avg_gold, avg_cs, avg_vision,
            });
        }
    }

    info!("Post-game stats parsed: {} teams, duration: {}s, gameId: {}", teams.len(), game_duration_secs, game_id);
    Ok(PostGameStats { teams, game_duration_secs, game_id, gold_timeline: vec![], death_events: vec![], mistakes: vec![] })
}

async fn get_json(creds: &LcuCredentials, path: &str) -> Result<serde_json::Value, String> {
    lcu_client().get(lcu_url(creds, path))
        .header("Authorization", auth_header(&creds.password))
        .send().await.and_then(|r| r.error_for_status())
        .map_err(|e| format!("{path}: {e}"))?
        .json().await
        .map_err(|e| format!("{path}: {e}"))
}

/// The player's mastery on every champion they have played.
pub async fn get_mastery(creds: &LcuCredentials) -> Result<std::collections::HashMap<i64, crate::advisor::Mastery>, String> {
    let raw = get_json(creds, "/lol-champion-mastery/v1/local-player/champion-mastery").await?;
    Ok(raw.as_array().into_iter().flatten().filter_map(|m| Some((
        m["championId"].as_i64()?,
        crate::advisor::Mastery { level: m["championLevel"].as_i64().unwrap_or(0), points: m["championPoints"].as_i64()? },
    ))).collect())
}

/// Champions the player owns or has in the free rotation.
pub async fn get_pickable_champions(creds: &LcuCredentials) -> Result<std::collections::HashSet<i64>, String> {
    let raw = get_json(creds, "/lol-champ-select/v1/pickable-champion-ids").await?;
    Ok(raw.as_array().into_iter().flatten().filter_map(|v| v.as_i64()).collect())
}

/// Hover a champion for the current pick or ban. Never locks it in: Riot's
/// policy rules out taking actions on the player's behalf, so the player
/// confirms in the client.
pub async fn select_champion(
    creds: &LcuCredentials,
    action_id: i64,
    champion_id: i64,
) -> Result<(), String> {
    let client = lcu_client();
    let url = lcu_url(creds, &format!("/lol-champ-select/v1/session/actions/{}", action_id));
    let resp = client
        .patch(&url)
        .header("Authorization", auth_header(&creds.password))
        .json(&serde_json::json!({ "championId": champion_id }))
        .send()
        .await
        .map_err(|e| format!("Failed to select champion: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Select champion failed: {}", resp.status()));
    }

    info!("Champion {} selected on action {}", champion_id, action_id);
    Ok(())
}

/// Find the current player's active pick or ban action ID.
pub fn find_my_action(session: &ChampSelectSession, action_type: &str) -> Option<i64> {
    let my_cell = session.local_player_cell_id;
    for group in &session.actions {
        for action in group {
            if action.actor_cell_id == my_cell
                && action.action_type == action_type
                && action.is_in_progress
                && !action.completed
            {
                return Some(action.id);
            }
        }
    }
    None
}

/// Extract full draft state from champ select session.
pub fn extract_draft_state(session: &ChampSelectSession) -> DraftState {
    let my_cell = session.local_player_cell_id;

    // Build a map of cell_id -> champion_id from actions (pre-lock picks)
    let mut action_picks: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
    let mut ally_bans: Vec<i64> = vec![];
    let mut enemy_bans: Vec<i64> = vec![];

    // Collect ally cell IDs for ban attribution
    let ally_cells: std::collections::HashSet<i64> = session.my_team.iter().map(|p| p.cell_id).collect();

    for action_group in &session.actions {
        for action in action_group {
            if action.action_type == "pick" && action.champion_id > 0 {
                action_picks.insert(action.actor_cell_id, action.champion_id);
            }
            if action.action_type == "ban" && action.champion_id > 0 && action.completed {
                if ally_cells.contains(&action.actor_cell_id) {
                    ally_bans.push(action.champion_id);
                } else {
                    enemy_bans.push(action.champion_id);
                }
            }
        }
    }

    let allies: Vec<DraftPlayer> = session.my_team.iter().map(|p| {
        let champ_id = if p.champion_id > 0 {
            p.champion_id
        } else {
            action_picks.get(&p.cell_id).copied().unwrap_or(0)
        };
        DraftPlayer {
            champion_id: champ_id,
            position: p.assigned_position.clone().unwrap_or_default().to_lowercase(),
            is_local: p.cell_id == my_cell,
            position_estimated: false,
        }
    }).collect();

    let enemies: Vec<DraftPlayer> = session.their_team.iter().map(|p| {
        let champ_id = if p.champion_id > 0 {
            p.champion_id
        } else {
            action_picks.get(&p.cell_id).copied().unwrap_or(0)
        };
        DraftPlayer {
            champion_id: champ_id,
            position: p.assigned_position.clone().unwrap_or_default().to_lowercase(),
            is_local: false,
            position_estimated: false,
        }
    }).collect();

    ally_bans.dedup();
    enemy_bans.dedup();

    DraftState { allies, enemies, ally_bans, enemy_bans }
}

/// Extract champion ID from session, checking both myTeam and actions.
/// Before lock-in, championId in myTeam is 0; the actual pick is in actions.
///
/// The third element is true only when our pick action is completed (locked in).
/// A hovered champion yields `(id, pos, false)` — callers use that to keep pick
/// recommendations flowing while the choice is still reversible.
pub fn extract_champion_from_session(session: &ChampSelectSession) -> (i64, String, bool) {
    let my_cell = session.local_player_cell_id;

    let my_player = session.my_team.iter().find(|p| p.cell_id == my_cell);
    let position = my_player
        .and_then(|p| p.assigned_position.clone())
        .unwrap_or_default()
        .to_lowercase();

    let locked = session.actions.iter().flatten().any(|a| {
        a.actor_cell_id == my_cell
            && a.action_type == "pick"
            && a.champion_id > 0
            && a.completed
    });

    if let Some(player) = my_player {
        if player.champion_id > 0 {
            return (player.champion_id, position, locked);
        }
    }

    // Fallback: check actions for our pick (before lock-in)
    for action_group in &session.actions {
        for action in action_group {
            if action.actor_cell_id == my_cell
                && action.action_type == "pick"
                && action.champion_id > 0
            {
                return (action.champion_id, position, locked);
            }
        }
    }

    (0, position, false)
}

/// Fetch ranked stats for current summoner.
pub async fn get_ranked_stats(creds: &LcuCredentials) -> Result<RankedInfo, String> {
    let client = lcu_client();
    let resp = client
        .get(lcu_url(creds, "/lol-ranked/v1/current-ranked-stats"))
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to get ranked stats: {}", e))?;

    let raw: serde_json::Value = resp.json().await
        .map_err(|e| format!("Failed to parse ranked stats: {}", e))?;

    // Find solo queue stats
    let queues = raw.get("queues").and_then(|q| q.as_array());
    if let Some(queues) = queues {
        for q in queues {
            let queue_type = q.get("queueType").and_then(|v| v.as_str()).unwrap_or("");
            if queue_type == "RANKED_SOLO_5x5" {
                return Ok(RankedInfo {
                    tier: q.get("tier").and_then(|v| v.as_str()).unwrap_or("UNRANKED").to_string(),
                    rank: q.get("division").and_then(|v| v.as_str())
                        .or_else(|| q.get("rank").and_then(|v| v.as_str()))
                        .unwrap_or("").to_string(),
                    lp: q.get("leaguePoints").and_then(|v| v.as_i64()).unwrap_or(0),
                    wins: q.get("wins").and_then(|v| v.as_i64()).unwrap_or(0),
                    losses: q.get("losses").and_then(|v| v.as_i64()).unwrap_or(0),
                });
            }
        }
    }

    Err("No ranked data found".to_string())
}

/// Resolve summoner name by summoner ID.
pub async fn get_summoner_name(creds: &LcuCredentials, summoner_id: i64) -> String {
    let client = lcu_client();
    let url = lcu_url(creds, &format!("/lol-summoner/v1/summoners/{}", summoner_id));
    let resp = match client
        .get(&url)
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return String::new(),
    };

    let raw: serde_json::Value = match resp.json().await {
        Ok(v) => v,
        Err(_) => return String::new(),
    };

    raw.get("gameName")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| raw.get("displayName").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
        .unwrap_or("")
        .to_string()
}

/// Resolve summoner name by puuid.
pub async fn get_summoner_name_by_puuid(creds: &LcuCredentials, puuid: &str) -> String {
    let client = lcu_client();
    let url = lcu_url(creds, &format!("/lol-summoner/v2/summoners/puuid/{}", puuid));
    let resp = match client.get(&url).header("Authorization", auth_header(&creds.password)).send().await {
        Ok(r) => r,
        Err(_) => return String::new(),
    };
    let raw: serde_json::Value = match resp.json().await {
        Ok(v) => v,
        Err(_) => return String::new(),
    };
    raw.get("gameName").and_then(|v| v.as_str()).filter(|s| !s.is_empty())
        .or_else(|| raw.get("displayName").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
        .unwrap_or("Unknown").to_string()
}

/// Fetch ranked tier for a player by puuid. Returns e.g. "GOLD III" or "".
pub async fn get_player_rank(creds: &LcuCredentials, puuid: &str) -> String {
    let (rank, _, _) = get_player_ranked_stats(creds, puuid).await;
    rank
}

/// Fetch ranked stats: (rank string, wins, losses).
pub async fn get_player_ranked_stats(creds: &LcuCredentials, puuid: &str) -> (String, i64, i64) {
    let client = lcu_client();
    let url = lcu_url(creds, &format!("/lol-ranked/v1/ranked-stats/{}", puuid));
    let resp = match client
        .get(&url)
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return (String::new(), 0, 0),
    };

    let raw: serde_json::Value = match resp.json().await {
        Ok(v) => v,
        Err(_) => return (String::new(), 0, 0),
    };

    // Try "queues" array first, then "queueMap" object (different LCU versions)
    let solo_queue = if let Some(queues) = raw.get("queues").and_then(|q| q.as_array()) {
        queues.iter().find(|q| q.get("queueType").and_then(|v| v.as_str()).unwrap_or("") == "RANKED_SOLO_5x5").cloned()
    } else if let Some(qmap) = raw.get("queueMap").and_then(|q| q.as_object()) {
        qmap.get("RANKED_SOLO_5x5").cloned()
    } else {
        None
    };

    if let Some(q) = solo_queue {
        let tier = q.get("tier").and_then(|v| v.as_str()).unwrap_or("");
        let division = q.get("division").and_then(|v| v.as_str())
            .or_else(|| q.get("rank").and_then(|v| v.as_str()))
            .unwrap_or("");
        let wins = q.get("wins").and_then(|v| v.as_i64()).unwrap_or(0);
        let losses = q.get("losses").and_then(|v| v.as_i64()).unwrap_or(0);
        let rank = if !tier.is_empty() && tier != "NONE" {
            format!("{} {}", tier, division)
        } else {
            String::new()
        };
        info!("Ranked stats for {}: {} ({}W {}L)", puuid.chars().take(8).collect::<String>(), rank, wins, losses);
        return (rank, wins, losses);
    }
    (String::new(), 0, 0)
}

/// Fetch account level by puuid.
pub async fn get_account_level(creds: &LcuCredentials, puuid: &str) -> i64 {
    let client = lcu_client();
    let url = lcu_url(creds, &format!("/lol-summoner/v2/summoners/puuid/{}", puuid));
    let resp = match client.get(&url).header("Authorization", auth_header(&creds.password)).send().await {
        Ok(r) => r,
        Err(_) => return 0,
    };
    let raw: serde_json::Value = match resp.json().await {
        Ok(v) => v,
        Err(_) => return 0,
    };
    raw.get("summonerLevel").and_then(|v| v.as_i64()).unwrap_or(0)
}

/// Calculate smurf score (0-100) from account signals.
pub fn analyze_smurf(
    account_level: i64,
    _rank: &str,
    wins: i64,
    losses: i64,
    matches: &[MatchHistoryEntry],
) -> SmurfAnalysis {
    // The LCU reports 0 losses for other players, so ranked W/L is only usable
    // when it actually contains losses. Otherwise every enemy looked like a 100%
    // win-rate account and scored +45 from data that did not exist.
    let ranked_games = wins + losses;
    let ranked_complete = losses > 0;
    let (games_played, win_rate) = if matches.len() >= 10 {
        let recent_wins = matches.iter().filter(|m| m.win).count();
        (matches.len() as i64, recent_wins as f64 / matches.len() as f64)
    } else if ranked_complete {
        (ranked_games, wins as f64 / ranked_games as f64)
    } else {
        (0, 0.0)
    };

    let (avg_kda, unique_champions) = if !matches.is_empty() {
        let mut total_k = 0i64;
        let mut total_d = 0i64;
        let mut total_a = 0i64;
        let mut champs = std::collections::HashSet::new();
        for m in matches {
            total_k += m.kills;
            total_d += m.deaths;
            total_a += m.assists;
            champs.insert(m.champion_id);
        }
        let kda = if total_d == 0 {
            (total_k + total_a) as f64
        } else {
            (total_k + total_a) as f64 / total_d as f64
        };
        (kda, champs.len() as i64)
    } else {
        (0.0, 0)
    };

    let mut score: f64 = 0.0;

    // Factor 1: Low account level (max 25)
    score += if account_level < 35 {
        25.0
    } else if account_level < 50 {
        20.0
    } else if account_level < 80 {
        12.0
    } else if account_level < 120 {
        5.0
    } else {
        0.0
    };

    // Factor 2: High win rate (max 30)
    if games_played >= 10 {
        score += if win_rate > 0.70 {
            30.0
        } else if win_rate > 0.62 {
            22.0
        } else if win_rate > 0.55 {
            10.0
        } else {
            0.0
        };
    }

    // Factor 3: Few ranked games (max 15). Skipped when the ranked totals are
    // missing their losses — the count would be wins alone.
    if ranked_complete {
        score += if ranked_games < 30 {
            15.0
        } else if ranked_games < 60 {
            8.0
        } else if ranked_games < 100 {
            3.0
        } else {
            0.0
        };
    }

    // Factor 4: High KDA (max 20)
    score += if avg_kda > 5.0 {
        20.0
    } else if avg_kda > 3.5 {
        15.0
    } else if avg_kda > 2.5 {
        8.0
    } else {
        0.0
    };

    // Factor 5: Low champion diversity (max 10)
    let match_count = matches.len() as i64;
    if match_count >= 5 {
        let ratio = unique_champions as f64 / match_count as f64;
        score += if ratio < 0.15 {
            10.0
        } else if ratio < 0.25 {
            7.0
        } else if ratio < 0.35 {
            3.0
        } else {
            0.0
        };
    }

    // A smurf stomps. A low-level account that is losing and dying is a new or
    // struggling player, so keep it under the badge threshold (50).
    if !matches.is_empty() && avg_kda < 2.0 && games_played > 0 && win_rate < 0.5 {
        score = score.min(40.0);
    }

    SmurfAnalysis {
        score: (score as u8).min(100),
        account_level,
        games_played,
        win_rate,
        avg_kda,
        unique_champions,
    }
}

/// Fetch match history for any player by puuid.
// Derive a player position from a participant block in the match-history JSON.
// Riot's `timeline.lane` is unreliable on its own (junglers report JUNGLE which
// the LCU sometimes returns as TOP), so we cross-check with summoner spell 11
// (Smite) and CS/vision heuristics — same pattern used in `get_match_details`.
fn derive_position_from_history(participant: &serde_json::Value, stats: &serde_json::Value, duration_secs: i64) -> String {
    let timeline = participant.get("timeline").unwrap_or(&serde_json::Value::Null);
    let lane = timeline.get("lane").and_then(|v| v.as_str()).unwrap_or("");
    let role = timeline.get("role").and_then(|v| v.as_str()).unwrap_or("");
    let s1 = participant.get("spell1Id").and_then(|v| v.as_i64()).unwrap_or(0);
    let s2 = participant.get("spell2Id").and_then(|v| v.as_i64()).unwrap_or(0);
    let has_smite = s1 == 11 || s2 == 11;
    let cs = stats.get("totalMinionsKilled").and_then(|v| v.as_i64()).unwrap_or(0)
        + stats.get("neutralMinionsKilled").and_then(|v| v.as_i64()).unwrap_or(0);
    let vs = stats.get("visionScore").and_then(|v| v.as_i64()).unwrap_or(0);
    // ADC vs support in bottom lane. Verified against real LCU data: the
    // `timeline.role` field is reliable for SR and reports "SUPPORT" / "CARRY"
    // (NOT "DUO_SUPPORT"). Vision/min is the best numeric fallback (support ~2-3,
    // ADC ~0.5-1) — CS/min is unreliable because a support in a 40-min game still
    // creeps to ~4 CS/min, overlapping with low-farm ADCs.
    let role_u = role.to_uppercase();
    let minutes = (duration_secs as f64 / 60.0).max(1.0);
    let cs_per_min = cs as f64 / minutes;
    let vis_per_min = vs as f64 / minutes;

    if has_smite { return "JUNGLE".to_string(); }
    let raw = match (lane, role) {
        ("JUNGLE", _) => "TOP",
        ("TOP", _) => "TOP",
        ("MIDDLE", _) | ("MID", _) => "MIDDLE",
        ("BOTTOM", _) | ("BOT", _) => {
            if role_u.contains("SUPPORT") { "UTILITY" }
            else if role_u.contains("CARRY") { "BOTTOM" }
            // Role ambiguous (SOLO/DUO/NONE): heavy warding + light farm ⇒ support.
            else if (vs > 0 && vis_per_min > 1.5) || cs_per_min < 2.5 { "UTILITY" }
            else { "BOTTOM" }
        }
        _ => lane,
    };
    normalize_position(raw)
}

/// Player history for the live-game cards: up to three tries, since a
/// failed or empty answer is common while ten are requested at load time.
async fn fetch_history_with_retry(creds: &LcuCredentials, puuid: &str) -> Vec<MatchHistoryEntry> {
    for (attempt, wait_ms) in [0u64, 700, 1800].into_iter().enumerate() {
        if wait_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(wait_ms)).await;
        }
        match get_player_match_history(creds, puuid).await {
            Ok(m) if !m.is_empty() => return m,
            Ok(_) => log::debug!("player history empty (attempt {})", attempt + 1),
            Err(e) => log::debug!("player history failed (attempt {}): {}", attempt + 1, e),
        }
    }
    vec![]
}

pub async fn get_player_match_history(creds: &LcuCredentials, puuid: &str) -> Result<Vec<MatchHistoryEntry>, String> {
    let client = lcu_client();
    let url = lcu_url(creds, &format!("/lol-match-history/v1/products/lol/{}/matches", puuid));
    let resp = client
        .get(&url)
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to get player history: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Player history returned: {}", resp.status()));
    }

    let raw: serde_json::Value = resp.json().await
        .map_err(|e| format!("Failed to parse player history: {}", e))?;

    let mut entries = vec![];
    if let Some(games) = raw.get("games").and_then(|g| g.get("games")).and_then(|g| g.as_array()) {
        for game in games {
            let game_mode = game.get("gameMode").and_then(|v| v.as_str()).unwrap_or("CLASSIC").to_string();
            let queue_id = game.get("queueId").and_then(|v| v.as_i64()).unwrap_or(0);
            let duration = game.get("gameDuration").and_then(|v| v.as_i64()).unwrap_or(0);
            let timestamp = game.get("gameCreation").and_then(|v| v.as_i64()).unwrap_or(0);

            if let Some(participants) = game.get("participants").and_then(|p| p.as_array()) {
                if let Some(me) = participants.first() {
                    let stats = me.get("stats").unwrap_or(&serde_json::Value::Null);
                    let game_id = game.get("gameId").and_then(|v| v.as_i64()).unwrap_or(0);
                    entries.push(MatchHistoryEntry {
                        game_id,
                        champion_id: me.get("championId").and_then(|v| v.as_i64()).unwrap_or(0),
                        queue_id,
                        game_mode,
                        win: stats.get("win").and_then(|v| v.as_bool()).unwrap_or(false),
                        kills: stats.get("kills").and_then(|v| v.as_i64()).unwrap_or(0),
                        deaths: stats.get("deaths").and_then(|v| v.as_i64()).unwrap_or(0),
                        assists: stats.get("assists").and_then(|v| v.as_i64()).unwrap_or(0),
                        duration_secs: duration,
                        timestamp,
                        cs: stats.get("totalMinionsKilled").and_then(|v| v.as_i64()).unwrap_or(0)
                            + stats.get("neutralMinionsKilled").and_then(|v| v.as_i64()).unwrap_or(0),
                        vision_score: stats.get("visionScore").and_then(|v| v.as_i64()).unwrap_or(0),
                        gold_earned: stats.get("goldEarned").and_then(|v| v.as_i64()).unwrap_or(0),
                        total_damage: stats.get("totalDamageDealtToChampions").and_then(|v| v.as_i64()).unwrap_or(0),
                        position: derive_position_from_history(me, stats, duration),
                        team_id: me.get("teamId").and_then(|v| v.as_i64()).unwrap_or(0),
                        spell_ids: [
                            me.get("spell1Id").and_then(|v| v.as_i64()).unwrap_or(0),
                            me.get("spell2Id").and_then(|v| v.as_i64()).unwrap_or(0),
                        ],
                    });
                }
            }
        }
    }
    Ok(entries)
}

/// Fetch match history for current summoner.
pub async fn get_match_history(creds: &LcuCredentials) -> Result<Vec<MatchHistoryEntry>, String> {
    let client = lcu_client();
    let resp = client
        .get(lcu_url(creds, "/lol-match-history/v1/products/lol/current-summoner/matches?begIndex=0&endIndex=50"))
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to get match history: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Match history returned: {}", resp.status()));
    }

    let raw: serde_json::Value = resp.json().await
        .map_err(|e| format!("Failed to parse match history: {}", e))?;

    let mut entries = vec![];
    if let Some(games) = raw.get("games").and_then(|g| g.get("games")).and_then(|g| g.as_array()) {
        for game in games {
            let game_mode = game.get("gameMode").and_then(|v| v.as_str()).unwrap_or("CLASSIC").to_string();
            let queue_id = game.get("queueId").and_then(|v| v.as_i64()).unwrap_or(0);
            let duration = game.get("gameDuration").and_then(|v| v.as_i64()).unwrap_or(0);
            let timestamp = game.get("gameCreation").and_then(|v| v.as_i64()).unwrap_or(0);

            // Find the local player's participant data
            if let Some(participants) = game.get("participants").and_then(|p| p.as_array()) {
                if let Some(me) = participants.first() {
                    let stats = me.get("stats").unwrap_or(&serde_json::Value::Null);
                    let win = stats.get("win").and_then(|v| v.as_bool()).unwrap_or(false);
                    let champion_id = me.get("championId").and_then(|v| v.as_i64()).unwrap_or(0);
                    let kills = stats.get("kills").and_then(|v| v.as_i64()).unwrap_or(0);
                    let deaths = stats.get("deaths").and_then(|v| v.as_i64()).unwrap_or(0);
                    let assists = stats.get("assists").and_then(|v| v.as_i64()).unwrap_or(0);

                    let game_id = game.get("gameId").and_then(|v| v.as_i64()).unwrap_or(0);
                    entries.push(MatchHistoryEntry {
                        game_id,
                        champion_id,
                        queue_id,
                        game_mode,
                        win,
                        kills,
                        deaths,
                        assists,
                        duration_secs: duration,
                        timestamp,
                        cs: stats.get("totalMinionsKilled").and_then(|v| v.as_i64()).unwrap_or(0)
                            + stats.get("neutralMinionsKilled").and_then(|v| v.as_i64()).unwrap_or(0),
                        vision_score: stats.get("visionScore").and_then(|v| v.as_i64()).unwrap_or(0),
                        gold_earned: stats.get("goldEarned").and_then(|v| v.as_i64()).unwrap_or(0),
                        total_damage: stats.get("totalDamageDealtToChampions").and_then(|v| v.as_i64()).unwrap_or(0),
                        position: derive_position_from_history(me, stats, duration),
                        team_id: me.get("teamId").and_then(|v| v.as_i64()).unwrap_or(0),
                        spell_ids: [
                            me.get("spell1Id").and_then(|v| v.as_i64()).unwrap_or(0),
                            me.get("spell2Id").and_then(|v| v.as_i64()).unwrap_or(0),
                        ],
                    });
                }
            }
        }
    }

    info!("Match history: {} entries", entries.len());
    Ok(entries)
}

/// One participant of a past game, as far as the matchup record needs it.
#[derive(Debug, Clone)]
pub struct LineupPlayer {
    pub champion_id: i64,
    pub team_id: i64,
    pub position: String,
}

/// Champions, sides and positions of all ten players in a past game.
///
/// The match-list endpoint (`/products/lol/{puuid}/matches`) carries only the
/// queried player in `participants`, so the opponents need the per-game
/// endpoint. Positions use the same heuristic as the history list.
pub async fn get_game_lineup(creds: &LcuCredentials, game_id: i64) -> Result<Vec<LineupPlayer>, String> {
    let client = lcu_client();
    let resp = client
        .get(lcu_url(creds, &format!("/lol-match-history/v1/games/{}", game_id)))
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to get game lineup: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Game lineup returned: {}", resp.status()));
    }

    let raw: serde_json::Value = resp.json().await
        .map_err(|e| format!("Failed to parse game lineup: {}", e))?;
    let duration = raw.get("gameDuration").and_then(|v| v.as_i64()).unwrap_or(0);

    let players = raw.get("participants").and_then(|p| p.as_array())
        .map(|ps| ps.iter().map(|p| {
            let stats = p.get("stats").unwrap_or(&serde_json::Value::Null);
            LineupPlayer {
                champion_id: p.get("championId").and_then(|v| v.as_i64()).unwrap_or(0),
                team_id: p.get("teamId").and_then(|v| v.as_i64()).unwrap_or(0),
                position: derive_position_from_history(p, stats, duration),
            }
        }).collect::<Vec<_>>())
        .unwrap_or_default();
    if players.is_empty() {
        return Err("Game lineup has no participants".to_string());
    }
    Ok(players)
}

/// Fetch details for a past match by game ID.
pub async fn get_match_details(creds: &LcuCredentials, game_id: i64) -> Result<PostGameStats, String> {
    let client = lcu_client();
    let resp = client
        .get(lcu_url(creds, &format!("/lol-match-history/v1/games/{}", game_id)))
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to get match details: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Match details returned: {}", resp.status()));
    }

    let raw: serde_json::Value = resp.json().await
        .map_err(|e| format!("Failed to parse match details: {}", e))?;

    let game_duration_secs = raw.get("gameDuration")
        .and_then(|v| v.as_i64())
        .or_else(|| raw.get("gameLength").and_then(|v| v.as_i64()))
        .unwrap_or(0);

    // Match details have a different structure: participants + participantIdentities
    let mut team_map: std::collections::HashMap<i64, Vec<PostGamePlayer>> = std::collections::HashMap::new();
    let mut winning_team: i64 = 0;

    // Get winning team from teams array
    if let Some(teams) = raw.get("teams").and_then(|t| t.as_array()) {
        for t in teams {
            let win = t.get("win").and_then(|v| v.as_str()).unwrap_or("") == "Win";
            if win {
                winning_team = t.get("teamId").and_then(|v| v.as_i64()).unwrap_or(0);
            }
        }
    }

    let parts = map_match_participants(creds, &raw).await;
    let identities_map = &parts.identities;
    let my_pid = parts.my_pid;

    if let Some(participants) = raw.get("participants").and_then(|p| p.as_array()) {
        for p in participants {
            let pid = p.get("participantId").and_then(|v| v.as_i64()).unwrap_or(0);
            let team_id = p.get("teamId").and_then(|v| v.as_i64()).unwrap_or(0);
            let stats = p.get("stats").unwrap_or(&serde_json::Value::Null);

            let kills = stats.get("kills").and_then(|v| v.as_i64()).unwrap_or(0);
            let deaths = stats.get("deaths").and_then(|v| v.as_i64()).unwrap_or(0);
            let assists = stats.get("assists").and_then(|v| v.as_i64()).unwrap_or(0);
            let total_damage = stats.get("totalDamageDealtToChampions").and_then(|v| v.as_i64()).unwrap_or(0);
            let gold_earned = stats.get("goldEarned").and_then(|v| v.as_i64()).unwrap_or(0);
            let cs = stats.get("totalMinionsKilled").and_then(|v| v.as_i64()).unwrap_or(0)
                + stats.get("neutralMinionsKilled").and_then(|v| v.as_i64()).unwrap_or(0);
            let vision_score = stats.get("visionScore").and_then(|v| v.as_i64()).unwrap_or(0);

            let items: Vec<i64> = (0..6).filter_map(|i| {
                stats.get(&format!("item{}", i)).and_then(|v| v.as_i64()).filter(|&id| id > 0)
            }).collect();

            let timeline = p.get("timeline").unwrap_or(&serde_json::Value::Null);
            let lane = timeline.get("lane").and_then(|v| v.as_str()).unwrap_or("");
            let role = timeline.get("role").and_then(|v| v.as_str()).unwrap_or("");
            let has_smite = p.get("spell1Id").and_then(|v| v.as_i64()).unwrap_or(0) == 11
                || p.get("spell2Id").and_then(|v| v.as_i64()).unwrap_or(0) == 11;
            let position = normalize_position(if has_smite {
                "JUNGLE"
            } else {
                match (lane, role) {
                    ("JUNGLE", _) => "TOP",  // JUNGLE without Smite = likely TOP
                    ("TOP", _) => "TOP",
                    ("MIDDLE" | "MID", _) => "MIDDLE",
                    ("BOTTOM" | "BOT", "DUO_SUPPORT") => "UTILITY",
                    ("BOTTOM" | "BOT", _) if cs < 100 && vision_score > 15 => "UTILITY",
                    ("BOTTOM" | "BOT", _) => "BOTTOM",
                    _ => lane,
                }
            });

            let (name, puuid) = identities_map.get(&pid)
                .cloned()
                .unwrap_or_else(|| ("Unknown".to_string(), String::new()));

            // Fetch rank for this player
            let rank = if !puuid.is_empty() {
                get_player_rank(creds, &puuid).await
            } else {
                String::new()
            };

            let mut player = PostGamePlayer {
                champion_id: p.get("championId").and_then(|v| v.as_i64()).unwrap_or(0),
                summoner_name: name,
                position,
                rank,
                puuid: puuid.clone(),
                is_local: my_pid == Some(pid),
                kills, deaths, assists, total_damage, gold_earned, cs, vision_score,
                physical_damage: stat_i64(stats, &["physicalDamageDealtToChampions"]),
                magic_damage: stat_i64(stats, &["magicDamageDealtToChampions"]),
                true_damage: stat_i64(stats, &["trueDamageDealtToChampions"]),
                damage_taken: stat_i64(stats, &["totalDamageTaken"]),
                physical_taken: stat_i64(stats, &["physicalDamageTaken"]),
                magic_taken: stat_i64(stats, &["magicalDamageTaken"]),
                true_taken: stat_i64(stats, &["trueDamageTaken"]),
                self_mitigated: stat_i64(stats, &["damageSelfMitigated"]),
                champion_level: stat_i64(stats, &["champLevel"]),
                wards_placed: stats.get("wardsPlaced").and_then(|v| v.as_i64()).unwrap_or(0),
                wards_killed: stats.get("wardsKilled").and_then(|v| v.as_i64()).unwrap_or(0),
                damage_share: 0.0,
                kill_participation: 0.0,
                double_kills: stats.get("doubleKills").and_then(|v| v.as_i64()).unwrap_or(0),
                triple_kills: stats.get("tripleKills").and_then(|v| v.as_i64()).unwrap_or(0),
                quadra_kills: stats.get("quadraKills").and_then(|v| v.as_i64()).unwrap_or(0),
                penta_kills: stats.get("pentaKills").and_then(|v| v.as_i64()).unwrap_or(0),
                mvp_score: 0.0,
                is_mvp: false,
                items,
                phase_stats: vec![],
            };

            player.mvp_score = kills as f64 * 4.0
                + assists as f64 * 2.0
                - deaths as f64 * 3.0
                + total_damage as f64 / 1000.0 * 1.0
                + cs as f64 * 0.1
                + vision_score as f64 * 0.2
                + (kills + assists) as f64 / (deaths.max(1)) as f64 * 5.0;

            team_map.entry(team_id).or_default().push(player);
        }
    }

    let mut teams = vec![];
    for (team_id, mut players) in team_map {
        // Calculate damage share and kill participation
        let team_dmg = players.iter().map(|p| p.total_damage).sum::<i64>().max(1);
        let team_kills = players.iter().map(|p| p.kills).sum::<i64>().max(1);
        for p in &mut players {
            p.damage_share = p.total_damage as f64 / team_dmg as f64;
            p.kill_participation = (p.kills + p.assists) as f64 / team_kills as f64;
        }

        // Mark MVP
        if let Some(max_score) = players.iter().map(|p| p.mvp_score).reduce(f64::max) {
            if let Some(mvp) = players.iter_mut().find(|p| (p.mvp_score - max_score).abs() < 0.01) {
                mvp.is_mvp = true;
            }
        }

        let count = players.len().max(1) as i64;
        teams.push(PostGameTeam {
            is_winner: team_id == winning_team,
            avg_damage: players.iter().map(|p| p.total_damage).sum::<i64>() / count,
            avg_gold: players.iter().map(|p| p.gold_earned).sum::<i64>() / count,
            avg_cs: players.iter().map(|p| p.cs).sum::<i64>() / count,
            avg_vision: players.iter().map(|p| p.vision_score).sum::<i64>() / count,
            players,
        });
    }

    // Sort teams: winning team first
    teams.sort_by(|a, b| b.is_winner.cmp(&a.is_winner));

    // Best-effort: a missing timeline just leaves the chart hidden, it must not
    // fail the whole match view.
    let (gold_timeline, death_events) =
        match get_match_timeline(creds, game_id, &parts).await {
            Ok(t) => t,
            Err(e) => {
                info!("Match timeline unavailable for {}: {}", game_id, e);
                (vec![], vec![])
            }
        };

    Ok(PostGameStats { teams, game_duration_secs, game_id, gold_timeline, death_events, mistakes: vec![] })
}

/// participantId -> team / identity / champion for one match, plus which side
/// counts as "ally" for the local player.
pub struct MatchParticipants {
    pub pid_team: std::collections::HashMap<i64, i64>,
    pub identities: std::collections::HashMap<i64, (String, String)>,
    pub pid_champion: std::collections::HashMap<i64, i64>,
    pub my_pid: Option<i64>,
    pub ally_team: i64,
}

async fn map_match_participants(creds: &LcuCredentials, raw: &serde_json::Value) -> MatchParticipants {
    let mut identities: std::collections::HashMap<i64, (String, String)> = std::collections::HashMap::new();
    if let Some(idents) = raw.get("participantIdentities").and_then(|p| p.as_array()) {
        for ident in idents {
            let pid = ident.get("participantId").and_then(|v| v.as_i64()).unwrap_or(0);
            let player = ident.get("player").unwrap_or(&serde_json::Value::Null);
            let name = player.get("gameName").and_then(|v| v.as_str()).filter(|s| !s.is_empty())
                .or_else(|| player.get("summonerName").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
                .unwrap_or("Unknown")
                .to_string();
            let puuid = player.get("puuid").and_then(|v| v.as_str()).unwrap_or("").to_string();
            identities.insert(pid, (name, puuid));
        }
    }

    // Resolve the local player so the gold timeline knows which side is "ally".
    // puuid first, display name second — `summonerId` is unreliable on Riot-ID
    // clients (same caveat as `get_live_game`).
    let me = get_current_summoner(creds).await.ok();
    let my_puuid = me.as_ref().and_then(|s| s.puuid.clone()).unwrap_or_default();
    let my_name = me.as_ref()
        .and_then(|s| s.game_name.clone().or_else(|| s.display_name.clone()))
        .unwrap_or_default();
    let my_pid = identities.iter().find(|(_, (name, puuid))| {
        (!my_puuid.is_empty() && *puuid == my_puuid) || (!my_name.is_empty() && *name == my_name)
    }).map(|(pid, _)| *pid);

    let mut pid_team: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
    let mut pid_champion: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
    if let Some(participants) = raw.get("participants").and_then(|p| p.as_array()) {
        for p in participants {
            let pid = p.get("participantId").and_then(|v| v.as_i64()).unwrap_or(0);
            pid_team.insert(pid, p.get("teamId").and_then(|v| v.as_i64()).unwrap_or(0));
            pid_champion.insert(pid, p.get("championId").and_then(|v| v.as_i64()).unwrap_or(0));
        }
    }
    // Falls back to blue side when we are not in this game (viewing someone
    // else's match), which just fixes the chart's perspective to team 100.
    let ally_team = my_pid.and_then(|pid| pid_team.get(&pid).copied()).unwrap_or(100);

    MatchParticipants { pid_team, identities, pid_champion, my_pid, ally_team }
}

/// Gold timeline for a match we only know the id of — used to backfill the
/// post-game chart when the app collected no live snapshots.
pub async fn get_gold_timeline_for_game(
    creds: &LcuCredentials,
    game_id: i64,
) -> Result<(Vec<GoldDiffPoint>, Vec<DeathImpact>), String> {
    let client = lcu_client();
    let resp = client
        .get(lcu_url(creds, &format!("/lol-match-history/v1/games/{}", game_id)))
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to get match for timeline: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Match lookup returned: {}", resp.status()));
    }

    let raw: serde_json::Value = resp.json().await
        .map_err(|e| format!("Failed to parse match for timeline: {}", e))?;

    let parts = map_match_participants(creds, &raw).await;
    get_match_timeline(creds, game_id, &parts).await
}

/// Fetch the gold-diff timeline and death markers for a past match.
///
/// The LCU serves an old V4-shaped timeline: `participantFrames` carry only
/// gold/xp/level (no `damageStats`) and the only events are CHAMPION_KILL and
/// BUILDING_KILL. That is still enough to rebuild the gold chart for games the
/// app never watched live, where `compute_gold_timeline` has no snapshots to
/// work from. Frames are one per minute.
pub async fn get_match_timeline(
    creds: &LcuCredentials,
    game_id: i64,
    parts: &MatchParticipants,
) -> Result<(Vec<GoldDiffPoint>, Vec<DeathImpact>), String> {
    let (pid_team, identities, ally_team) = (&parts.pid_team, &parts.identities, parts.ally_team);
    let client = lcu_client();
    let resp = client
        .get(lcu_url(creds, &format!("/lol-match-history/v1/game-timelines/{}", game_id)))
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to get match timeline: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Match timeline returned: {}", resp.status()));
    }

    let raw: serde_json::Value = resp.json().await
        .map_err(|e| format!("Failed to parse match timeline: {}", e))?;

    let frames = raw.get("frames").and_then(|f| f.as_array())
        .ok_or("Match timeline has no frames")?;

    let mut timeline: Vec<GoldDiffPoint> = vec![];
    let mut raw_deaths: Vec<(f64, i64)> = vec![]; // (game_time, victim participantId)

    for frame in frames {
        // Timeline timestamps are milliseconds; the rest of the app and the
        // frontend chart work in seconds.
        let game_time = frame.get("timestamp").and_then(|v| v.as_f64()).unwrap_or(0.0) / 1000.0;

        let mut ally_gold = 0.0;
        let mut enemy_gold = 0.0;
        if let Some(pframes) = frame.get("participantFrames").and_then(|p| p.as_object()) {
            for pf in pframes.values() {
                let pid = pf.get("participantId").and_then(|v| v.as_i64()).unwrap_or(0);
                let gold = pf.get("totalGold").and_then(|v| v.as_f64()).unwrap_or(0.0);
                match pid_team.get(&pid) {
                    Some(&t) if t == ally_team => ally_gold += gold,
                    Some(_) => enemy_gold += gold,
                    None => {}
                }
            }
        }
        timeline.push(GoldDiffPoint { game_time, gold_diff: ally_gold - enemy_gold });

        if let Some(events) = frame.get("events").and_then(|e| e.as_array()) {
            for ev in events {
                if ev.get("type").and_then(|v| v.as_str()) != Some("CHAMPION_KILL") {
                    continue;
                }
                let victim = ev.get("victimId").and_then(|v| v.as_i64()).unwrap_or(0);
                if victim == 0 {
                    continue;
                }
                let t = ev.get("timestamp").and_then(|v| v.as_f64()).unwrap_or(0.0) / 1000.0;
                raw_deaths.push((t, victim));
            }
        }
    }

    // Every death inside the same frame shares one gold swing. Split it between
    // them rather than crediting each one with the whole minute — ARAM games
    // routinely pack half a dozen kills into a single frame.
    let frame_of = |t: f64| timeline.iter().position(|p| p.game_time >= t);
    let mut deaths_per_frame: std::collections::HashMap<usize, f64> = std::collections::HashMap::new();
    for (t, _) in &raw_deaths {
        if let Some(i) = frame_of(*t) {
            *deaths_per_frame.entry(i).or_insert(0.0) += 1.0;
        }
    }

    let mut death_events = vec![];
    for (game_time, victim) in raw_deaths {
        let is_ally = pid_team.get(&victim).copied() == Some(ally_team);
        let summoner_name = identities.get(&victim)
            .map(|(name, _)| name.clone())
            .unwrap_or_else(|| "Unknown".to_string());
        let champion_id = parts.pid_champion.get(&victim).copied().unwrap_or(0);
        let gold_swing = match frame_of(game_time) {
            Some(i) => {
                let after = timeline[i].gold_diff;
                let before = if i > 0 { timeline[i - 1].gold_diff } else { 0.0 };
                let share = deaths_per_frame.get(&i).copied().unwrap_or(1.0).max(1.0);
                (after - before) / share
            }
            None => 0.0,
        };
        death_events.push(DeathImpact { game_time, summoner_name, champion_id, is_ally, gold_swing });
    }

    info!("Match timeline {}: {} frames, {} deaths", game_id, timeline.len(), death_events.len());
    Ok((timeline, death_events))
}

/// Get the current queue ID from the gameflow session.
pub async fn get_current_queue(creds: &LcuCredentials) -> Result<(i64, String), String> {
    let client = lcu_client();
    let resp = client
        .get(lcu_url(creds, "/lol-gameflow/v1/session"))
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to get gameflow session: {}", e))?;

    let raw: serde_json::Value = resp.json().await
        .map_err(|e| format!("Failed to parse gameflow session: {}", e))?;

    let queue_id = raw.get("gameData")
        .and_then(|g| g.get("queue"))
        .and_then(|q| q.get("id"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);

    let queue_name = raw.get("gameData")
        .and_then(|g| g.get("queue"))
        .and_then(|q| q.get("description"))
        .and_then(|v| v.as_str())
        .unwrap_or("Normal")
        .to_string();

    Ok((queue_id, queue_name))
}

/// Get live game session info (players in current game).
pub async fn get_live_game(creds: &LcuCredentials, my_summoner_id: Option<i64>, my_name: &str) -> Result<LiveGameState, String> {
    let client = lcu_client();
    let resp = client
        .get(lcu_url(creds, "/lol-gameflow/v1/session"))
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to get live game: {}", e))?;

    let raw: serde_json::Value = resp.json().await
        .map_err(|e| format!("Failed to parse live game: {}", e))?;

    let queue_id = raw.get("gameData")
        .and_then(|g| g.get("queue"))
        .and_then(|q| q.get("id"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);

    let queue_name = raw.get("gameData")
        .and_then(|g| g.get("queue"))
        .and_then(|q| q.get("description"))
        .and_then(|v| v.as_str())
        .unwrap_or("Game")
        .to_string();

    // Log gameData keys for debugging
    if let Some(gd) = raw.get("gameData").and_then(|g| g.as_object()) {
        let keys: Vec<&str> = gd.keys().map(|k| k.as_str()).collect();
        info!("Live game gameData keys: {:?}", keys);
    }

    let mut allies = vec![];
    let mut enemies = vec![];

    // Parse players with summoner IDs and puuids
    struct RawPlayer {
        player: LiveGamePlayer,
        summoner_id: i64,
        puuid: String,
        is_enemy: bool,
    }

    fn parse_players_raw(arr: &[serde_json::Value]) -> Vec<RawPlayer> {
        arr.iter().map(|p| {
            let sid = p.get("summonerId").and_then(|v| v.as_i64()).unwrap_or(0);
            let puuid = p.get("puuid").and_then(|v| v.as_str()).unwrap_or("").to_string();

            let name = p.get("riotIdGameName")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| p.get("summonerName").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
                .or_else(|| p.get("gameName").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
                .or_else(|| p.get("summonerInternalName").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
                .unwrap_or("")
                .to_string();

            let position = normalize_position(
                p.get("selectedPosition").and_then(|v| v.as_str()).unwrap_or(""),
            );

            RawPlayer {
                player: LiveGamePlayer {
                    champion_id: p.get("championId").and_then(|v| v.as_i64()).unwrap_or(0),
                    summoner_name: name,
                    rank: String::new(),
                    puuid: puuid.clone(),
                    position,
                    smurf: None,
                    ranked_wins: 0,
                    ranked_losses: 0,
                    ranked_win_rate: 0.0,
                    streak: 0,
                    champ_games: 0,
                    champ_wins: 0,
                    champ_kda: 0.0,
                    history_games: 0,
                    premade_group: None,
                    live: None,
                },
                summoner_id: sid,
                puuid,
                is_enemy: false,
            }
        }).collect()
    }

    let mut team_one_raw = vec![];
    let mut team_two_raw = vec![];
    let mut my_team_is_one = true;
    let mut team_resolved = false;

    if let Some(arr) = raw.get("gameData").and_then(|g| g.get("teamOne")).and_then(|t| t.as_array()) {
        team_one_raw = parse_players_raw(arr);
    }
    if let Some(arr) = raw.get("gameData").and_then(|g| g.get("teamTwo")).and_then(|t| t.as_array()) {
        team_two_raw = parse_players_raw(arr);
    }

    info!("Live game roster from LCU session: teamOne {}, teamTwo {}", team_one_raw.len(), team_two_raw.len());

    // Resolve which team the local player is on. Try summoner_id first, then
    // fall back to summoner-name matching (post-Riot-ID clients sometimes omit
    // summoner_id entirely, leaving team detection inverted).
    if let Some(sid) = my_summoner_id.filter(|s| *s > 0) {
        if team_one_raw.iter().any(|r| r.summoner_id == sid) {
            my_team_is_one = true;
            team_resolved = true;
        } else if team_two_raw.iter().any(|r| r.summoner_id == sid) {
            my_team_is_one = false;
            team_resolved = true;
        }
    }
    if !team_resolved && !my_name.is_empty() {
        let target = my_name.split('#').next().unwrap_or(my_name).trim().to_lowercase();
        let name_matches = |player: &LiveGamePlayer| {
            let n = player.summoner_name.split('#').next().unwrap_or(&player.summoner_name).trim().to_lowercase();
            !n.is_empty() && n == target
        };
        if team_one_raw.iter().any(|r| name_matches(&r.player)) {
            my_team_is_one = true;
            team_resolved = true;
        } else if team_two_raw.iter().any(|r| name_matches(&r.player)) {
            my_team_is_one = false;
            team_resolved = true;
        }
    }
    if !team_resolved {
        log::warn!("get_live_game: could not resolve local player team (sid={:?}, name='{}') — defaulting to team_one", my_summoner_id, my_name);
    }

    // Mark enemy teams before merging
    for r in &mut team_one_raw {
        r.is_enemy = !my_team_is_one;
    }
    for r in &mut team_two_raw {
        r.is_enemy = my_team_is_one;
    }

    // Fetch ranks, smurf analysis, and resolve names in parallel
    let mut all_raw: Vec<RawPlayer> = team_one_raw.into_iter().chain(team_two_raw.into_iter()).collect();

    struct PlayerFetchResult {
        rank: String,
        wins: i64,
        losses: i64,
        name: String,
        smurf: Option<SmurfAnalysis>,
        streak: i32,
        champ_games: i32,
        champ_wins: i32,
        champ_kda: f64,
        history_games: i32,
        // Recent ranked/normal games keyed as (game_id, team_id) for premade detection.
        // ARAM and other non-team-queue games are excluded (same-side is meaningless there).
        match_keys: Vec<(i64, i64)>,
    }

    let mut futures = vec![];
    for raw in &all_raw {
        let puuid = raw.puuid.clone();
        let sid = raw.summoner_id;
        let champion_id = raw.player.champion_id;
        let needs_name = raw.player.summoner_name.is_empty();
        let is_enemy = raw.is_enemy;
        let creds = creds.clone();
        futures.push(tokio::spawn(async move {
            let (rank, wins, losses) = if !puuid.is_empty() {
                get_player_ranked_stats(&creds, &puuid).await
            } else {
                (String::new(), 0, 0)
            };
            let name = if needs_name && sid > 0 {
                get_summoner_name(&creds, sid).await
            } else {
                String::new()
            };

            // Fetch match history for all players (used for stats + smurf).
            // Ten of these fire at once while the game loads and some came
            // back failed or empty, which then read as "1st time" on a
            // 20-game one-trick. Retry, and report how many games we got.
            let matches = if !puuid.is_empty() {
                fetch_history_with_retry(&creds, &puuid).await
            } else {
                vec![]
            };

            // Streak: count consecutive wins or losses from most recent
            let streak = {
                let mut s: i32 = 0;
                for m in &matches {
                    if s == 0 {
                        s = if m.win { 1 } else { -1 };
                    } else if (s > 0 && m.win) || (s < 0 && !m.win) {
                        s += if m.win { 1 } else { -1 };
                    } else {
                        break;
                    }
                }
                s
            };

            // Stats on current champion
            let champ_matches: Vec<&MatchHistoryEntry> = matches.iter()
                .filter(|m| m.champion_id == champion_id)
                .collect();
            let champ_games = champ_matches.len() as i32;
            let champ_wins = champ_matches.iter().filter(|m| m.win).count() as i32;
            let champ_kda = if !champ_matches.is_empty() {
                let k: i64 = champ_matches.iter().map(|m| m.kills).sum();
                let d: i64 = champ_matches.iter().map(|m| m.deaths).sum();
                let a: i64 = champ_matches.iter().map(|m| m.assists).sum();
                if d == 0 { (k + a) as f64 } else { (k + a) as f64 / d as f64 }
            } else {
                0.0
            };

            // Smurf detection for enemies only
            let smurf = if is_enemy && !puuid.is_empty() {
                let level = get_account_level(&creds, &puuid).await;
                Some(analyze_smurf(level, &rank, wins, losses, &matches))
            } else {
                None
            };

            // Keys for premade detection: keep only games with a resolved side.
            let match_keys: Vec<(i64, i64)> = matches.iter()
                .filter(|m| m.game_id != 0 && (m.team_id == 100 || m.team_id == 200))
                .map(|m| (m.game_id, m.team_id))
                .collect();

            let history_games = matches.len() as i32;
            PlayerFetchResult { rank, wins, losses, name, smurf, streak, champ_games, champ_wins, champ_kda, history_games, match_keys }
        }));
    }

    let player_count = all_raw.len();
    let mut match_keys_by_player: Vec<Vec<(i64, i64)>> = vec![Vec::new(); player_count];
    for (i, fut) in futures.into_iter().enumerate() {
        if let Ok(r) = fut.await {
            let p = &mut all_raw[i].player;
            p.rank = r.rank;
            p.smurf = r.smurf;
            p.ranked_wins = r.wins;
            p.ranked_losses = r.losses;
            let total = r.wins + r.losses;
            p.ranked_win_rate = if total > 0 { r.wins as f64 / total as f64 } else { 0.0 };
            p.streak = r.streak;
            p.champ_games = r.champ_games;
            p.champ_wins = r.champ_wins;
            p.champ_kda = r.champ_kda;
            p.history_games = r.history_games;
            if !r.name.is_empty() {
                p.summoner_name = r.name;
            }
            match_keys_by_player[i] = r.match_keys;
        }
    }

    // Premade detection: two players who appear in the same past game on the SAME
    // side, in >= PREMADE_MIN_SHARED recent games, are very likely a party. We only
    // compare players within the same current team (you can't be premade with an enemy)
    // and use union-find to merge duos/trios into one group id per cluster.
    {
        let team_one_count = raw.get("gameData")
            .and_then(|g| g.get("teamOne")).and_then(|t| t.as_array())
            .map(|a| a.len()).unwrap_or(5);
        // Index recent (game_id, team_id) -> player indices, so shared games are O(n).
        let mut seen: std::collections::HashMap<(i64, i64), Vec<usize>> = std::collections::HashMap::new();
        for (idx, keys) in match_keys_by_player.iter().enumerate() {
            for key in keys {
                seen.entry(*key).or_default().push(idx);
            }
        }
        // Count shared same-side games per unordered pair.
        let mut shared: std::collections::HashMap<(usize, usize), u32> = std::collections::HashMap::new();
        for players in seen.values() {
            if players.len() < 2 { continue; }
            for a in 0..players.len() {
                for b in (a + 1)..players.len() {
                    let (i, j) = (players[a], players[b]);
                    // Only pair players that are on the same current team.
                    let same_team = (i < team_one_count) == (j < team_one_count);
                    if !same_team { continue; }
                    let pair = if i < j { (i, j) } else { (j, i) };
                    *shared.entry(pair).or_default() += 1;
                }
            }
        }
        // Union-find over players linked by >= threshold shared same-side games.
        const PREMADE_MIN_SHARED: u32 = 2;
        let mut parent: Vec<usize> = (0..player_count).collect();
        fn find(parent: &mut Vec<usize>, x: usize) -> usize {
            let mut r = x;
            while parent[r] != r { r = parent[r]; }
            // path compression
            let mut c = x;
            while parent[c] != r { let n = parent[c]; parent[c] = r; c = n; }
            r
        }
        let mut linked = false;
        for (&(i, j), &count) in &shared {
            if count >= PREMADE_MIN_SHARED {
                let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
                if ri != rj { parent[ri] = rj; linked = true; }
            }
        }
        if linked {
            // Assign a small stable group id per team only to clusters of size >= 2.
            let mut cluster_size: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
            for i in 0..player_count {
                let r = find(&mut parent, i);
                *cluster_size.entry(r).or_default() += 1;
            }
            let mut group_ids: std::collections::HashMap<usize, u8> = std::collections::HashMap::new();
            let mut next_group: u8 = 1;
            for i in 0..player_count {
                let r = find(&mut parent, i);
                if cluster_size.get(&r).copied().unwrap_or(0) < 2 { continue; }
                let gid = *group_ids.entry(r).or_insert_with(|| { let g = next_group; next_group += 1; g });
                all_raw[i].player.premade_group = Some(gid);
            }
            if next_group > 1 {
                info!("Premade detection: {} group(s) found across live game", next_group - 1);
            }
        }
    }

    // Re-split: first N are team one, rest are team two
    let team_one_count = raw.get("gameData")
        .and_then(|g| g.get("teamOne"))
        .and_then(|t| t.as_array())
        .map(|a| a.len())
        .unwrap_or(5);

    let (t1, t2): (Vec<_>, Vec<_>) = all_raw.into_iter().enumerate()
        .partition(|(i, _)| *i < team_one_count);

    let team_one: Vec<LiveGamePlayer> = t1.into_iter().map(|(_, r)| r.player).collect();
    let team_two: Vec<LiveGamePlayer> = t2.into_iter().map(|(_, r)| r.player).collect();

    if my_team_is_one {
        allies = team_one;
        enemies = team_two;
    } else {
        allies = team_two;
        enemies = team_one;
    }

    info!("Live game: {} allies, {} enemies with ranks", allies.len(), enemies.len());
    Ok(LiveGameState { queue_id, queue_name, allies, enemies, live_data: None, recommended_build: None, recommended_alternatives: None, champion_kda: None, build_plan: vec![] })
}

// ============================================================
// Live Client Data API (https://127.0.0.1:2999) — real-time in-game data
// ============================================================

fn live_client_url(path: &str) -> String {
    format!("https://127.0.0.1:2999{}", path)
}

/// Fetch all live game data and update the LiveGameState with real-time stats.
/// A player the client's roster may leave out, as the running game reports it:
/// a bot, or someone who hides their name.
struct Unlisted {
    champion_id: i64,
    name: String,
    team: String,
    position: String,
    stats: LivePlayerStats,
}

/// The client's roster leaves out the bots of custom games and the practice
/// tool, and players who hide their name. They go by champion, unique within a
/// team, since both teams can field a bot of the same name.
fn place_unlisted(live: &mut LiveGameState, bots: Vec<Unlisted>, my_team: &str) {
    for bot in bots {
        let side = if bot.team == my_team { &mut live.allies } else { &mut live.enemies };
        let known = side.iter().position(|p| p.champion_id == bot.champion_id && (p.puuid.is_empty() || p.live.is_none() || p.summoner_name == bot.name));
        let i = known.unwrap_or_else(|| {
            side.push(LiveGamePlayer {
                champion_id: bot.champion_id,
                summoner_name: bot.name.clone(),
                rank: String::new(),
                puuid: String::new(),
                position: String::new(),
                smurf: None,
                ranked_wins: 0,
                ranked_losses: 0,
                ranked_win_rate: 0.0,
                streak: 0,
                champ_games: 0,
                champ_wins: 0,
                champ_kda: 0.0,
                history_games: 0,
                premade_group: None,
                live: None,
            });
            side.len() - 1
        });
        if !bot.position.is_empty() { side[i].position = bot.position; }
        side[i].summoner_name = bot.name;
        side[i].live = Some(bot.stats);
    }
}

pub async fn poll_live_game_data(live_state: &mut LiveGameState, my_name: &str) -> Result<(), String> {
    let client = lcu_client(); // reuse — accepts self-signed certs

    let resp = client.get(live_client_url("/liveclientdata/allgamedata"))
        .send().await
        .map_err(|e| format!("Live client API unreachable: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Live client API returned {}", resp.status()));
    }

    let polled_at = std::time::Instant::now();
    let raw: serde_json::Value = resp.json().await
        .map_err(|e| format!("Failed to parse live client data: {}", e))?;

    let game_time = raw.get("gameData")
        .and_then(|g| g.get("gameTime"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);

    // Parse player list
    let players = raw.get("allPlayers").and_then(|p| p.as_array());

    // Build a lookup: summoner name -> live stats
    let mut player_stats: std::collections::HashMap<String, LivePlayerStats> = std::collections::HashMap::new();
    let mut player_teams: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut player_positions: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut bots: Vec<Unlisted> = vec![];
    // Display champion name per player, keyed by `name_key` (events name
    // players inconsistently: game name alone or the full Riot ID).
    let mut player_champs: std::collections::HashMap<String, String> = std::collections::HashMap::new();

    // The local player for the mistake trace. `activePlayer` is the only
    // place gold in hand is reported; `allPlayers` has death state and scores.
    let active = raw.get("activePlayer").unwrap_or(&serde_json::Value::Null);
    let active_name = active.get("riotIdGameName")
        .or_else(|| active.get("summonerName"))
        .and_then(|v| v.as_str())
        .map(name_key)
        .unwrap_or_default();
    let mut my_trace: Option<crate::mistakes::TraceSample> = None;

    if let Some(players) = players {
        for (slot, p) in players.iter().enumerate() {
            // A hidden name leaves the Riot ID empty and the champion's name
            // as the summoner name.
            let riot_name = p.get("riotIdGameName").and_then(|v| v.as_str());
            let unlisted = riot_name == Some("") || p.get("isBot").and_then(|v| v.as_bool()).unwrap_or(false);
            let name = riot_name.filter(|n| !n.is_empty())
                .or_else(|| p.get("summonerName").and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string();
            let is_me = !name.is_empty()
                && (name_key(&name) == name_key(my_name) || name_key(&name) == active_name);
            if is_me {
                let scores = p.get("scores").unwrap_or(&serde_json::Value::Null);
                my_trace = Some(crate::mistakes::TraceSample {
                    t: game_time,
                    gold: active.get("currentGold").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    dead: p.get("isDead").and_then(|v| v.as_bool()).unwrap_or(false),
                    ward_score: scores.get("wardScore").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    cs: scores.get("creepScore").and_then(|v| v.as_i64()).unwrap_or(0),
                });
            }
            let team = p.get("team").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let position = normalize_position(p.get("position").and_then(|v| v.as_str()).unwrap_or(""));

            let scores = p.get("scores").unwrap_or(&serde_json::Value::Null);
            let kills = scores.get("kills").and_then(|v| v.as_i64()).unwrap_or(0);
            let deaths = scores.get("deaths").and_then(|v| v.as_i64()).unwrap_or(0);
            let assists = scores.get("assists").and_then(|v| v.as_i64()).unwrap_or(0);
            let cs = scores.get("creepScore").and_then(|v| v.as_i64()).unwrap_or(0);
            let ward_score = scores.get("wardScore").and_then(|v| v.as_f64()).unwrap_or(0.0);

            let level = p.get("level").and_then(|v| v.as_i64()).unwrap_or(1);
            // Gold in hand is reported only for the local player, under
            // `activePlayer`; `allPlayers` entries never carry it, so reading
            // it there left everyone at 0 (recall-ready never fired and the
            // build's "gold to next item" showed full prices).
            let current_gold = if is_me {
                active.get("currentGold").and_then(|v| v.as_f64()).unwrap_or(0.0)
            } else {
                p.get("currentGold").and_then(|v| v.as_f64()).unwrap_or(0.0)
            };

            let items_arr = p.get("items").and_then(|i| i.as_array());
            let items: Vec<i64> = items_arr
                .map(|arr| arr.iter()
                    .filter_map(|item| item.get("itemID").and_then(|v| v.as_i64()))
                    .collect())
                .unwrap_or_default();
            // What the held items are worth in full; the API's `price` is only
            // the last combine, see `item_value`.
            let items_gold: f64 = items_arr
                .map(|arr| arr.iter()
                    .map(|item| {
                        let number = |key| item.get(key).and_then(|v| v.as_f64());
                        crate::hud::item_value(
                            item.get("itemID").and_then(|v| v.as_i64()).unwrap_or(0),
                            number("price").unwrap_or(0.0),
                        ) * number("count").unwrap_or(1.0)
                    })
                    .sum())
                .unwrap_or(0.0);
            // Item value only: gold in hand is known for the local player alone,
            // so adding it would inflate every gold comparison in our favour.
            // The sum of no items is -0.0, which would show as "-0".
            let total_gold = items_gold + 0.0;

            let spell1 = p.get("summonerSpells")
                .and_then(|s| s.get("summonerSpellOne"))
                .and_then(|s| s.get("rawDisplayName"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let spell2 = p.get("summonerSpells")
                .and_then(|s| s.get("summonerSpellTwo"))
                .and_then(|s| s.get("rawDisplayName"))
                .and_then(|v| v.as_str())
                .unwrap_or("");

            let s1 = spell_name_to_id(spell1);
            let s2 = spell_name_to_id(spell2);

            // Detect jungle by Smite
            let resolved_pos = if !position.is_empty() {
                position.clone()
            } else if s1 == 11 || s2 == 11 {
                "JUNGLE".to_string()
            } else {
                String::new()
            };

            // Only the trees are reported for other players, not the runes.
            let inspiration = ["primaryRuneTree", "secondaryRuneTree"].iter()
                .any(|tree| p["runes"][*tree]["id"].as_i64() == Some(8300));
            let quest = if position == "TOP" {
                let (turrets, epics) = objective_takedowns(&raw, &name);
                crate::hud::top_quest(game_time, level, cs, kills + assists, turrets, epics)
            } else { crate::hud::Quest::No };
            let spell_cooldowns = [s1, s2].map(|spell| crate::hud::spell_cooldown(spell, level, &items, inspiration, quest, game_time));

            let stats = LivePlayerStats {
                slot,
                spell_cooldowns,
                kills, deaths, assists, cs, level, current_gold, total_gold, items,
                spell1_id: s1,
                spell2_id: s2,
                ward_score,
            };
            if unlisted {
                let raw_name = p.get("rawChampionName").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(champion_id) = crate::hud::champion_id(raw_name) {
                    bots.push(Unlisted { champion_id, name: name.clone(), team: team.clone(), position: resolved_pos.clone(), stats });
                }
            } else {
                player_stats.insert(name.clone(), stats);
            }
            if let Some(champ) = p.get("championName").and_then(|v| v.as_str()) {
                player_champs.insert(name_key(&name), champ.to_string());
            }
            player_teams.insert(name.clone(), team);
            if !resolved_pos.is_empty() && !unlisted {
                player_positions.insert(name, resolved_pos);
            }
        }
    }

    // Match live stats and positions to existing players by summoner name (case-insensitive)
    for player in live_state.allies.iter_mut().chain(live_state.enemies.iter_mut()) {
        let key = player_stats.keys()
            .find(|k| k.eq_ignore_ascii_case(&player.summoner_name))
            .cloned();
        if let Some(k) = key {
            if let Some(stats) = player_stats.remove(&k) {
                player.live = Some(stats);
            }
        }
        let pos_key = player_positions.keys()
            .find(|k| k.eq_ignore_ascii_case(&player.summoner_name))
            .cloned();
        if let Some(k) = pos_key {
            if let Some(pos) = player_positions.remove(&k) {
                if player.position.is_empty() || !pos.is_empty() {
                    player.position = pos;
                }
            }
        }
    }

    let bot_side = player_teams.iter()
        .find(|(name, _)| !active_name.is_empty() && name_key(name) == active_name)
        .map(|(_, team)| team.clone());
    if let Some(mine) = bot_side { place_unlisted(live_state, bots, &mine); }

    // Calculate gold totals from matched players (allies/enemies already known)
    let ally_gold: f64 = live_state.allies.iter()
        .filter_map(|p| p.live.as_ref())
        .map(|l| l.total_gold)
        .sum();
    let enemy_gold: f64 = live_state.enemies.iter()
        .filter_map(|p| p.live.as_ref())
        .map(|l| l.total_gold)
        .sum();

    // Figure out which team is "my team" for event labeling
    let my_team = player_teams.get(my_name).cloned().unwrap_or_default();

    // Parse game events (objectives)
    let mut events = vec![];
    if let Some(ev_data) = raw.get("events").and_then(|e| e.get("Events")).and_then(|e| e.as_array()) {
        for ev in ev_data {
            let event_name = ev.get("EventName").and_then(|v| v.as_str()).unwrap_or("");
            let time = ev.get("EventTime").and_then(|v| v.as_f64()).unwrap_or(0.0);

            let (event_type, label) = match event_name {
                "DragonKill" => {
                    let dragon = ev.get("DragonType").and_then(|v| v.as_str()).unwrap_or("Dragon");
                    let killer = ev.get("KillerName").and_then(|v| v.as_str()).unwrap_or("");
                    let team = player_teams.get(killer).map(|t| if *t == my_team { "Ally" } else { "Enemy" }).unwrap_or("?");
                    ("DragonKill".to_string(), format!("{} {} killed", team, dragon))
                }
                "BaronKill" => {
                    let killer = ev.get("KillerName").and_then(|v| v.as_str()).unwrap_or("");
                    let team = player_teams.get(killer).map(|t| if *t == my_team { "Ally" } else { "Enemy" }).unwrap_or("?");
                    ("BaronKill".to_string(), format!("{} Baron killed", team))
                }
                "HeraldKill" | "RiftHeraldKill" => {
                    let killer = ev.get("KillerName").and_then(|v| v.as_str()).unwrap_or("");
                    let team = player_teams.get(killer).map(|t| if *t == my_team { "Ally" } else { "Enemy" }).unwrap_or("?");
                    ("HeraldKill".to_string(), format!("{} Herald killed", team))
                }
                "TurretKilled" => {
                    let killer = ev.get("KillerName").and_then(|v| v.as_str()).unwrap_or("");
                    let team = player_teams.get(killer).map(|t| if *t == my_team { "Ally" } else { "Enemy" }).unwrap_or("?");
                    ("TurretKilled".to_string(), format!("{} turret destroyed", team))
                }
                "InhibKilled" => {
                    let killer = ev.get("KillerName").and_then(|v| v.as_str()).unwrap_or("");
                    let team = player_teams.get(killer).map(|t| if *t == my_team { "Ally" } else { "Enemy" }).unwrap_or("?");
                    ("InhibKilled".to_string(), format!("{} inhibitor destroyed", team))
                }
                "Multikill" => {
                    let killer = ev.get("KillerName").and_then(|v| v.as_str()).unwrap_or("?");
                    let count = ev.get("KillStreak").and_then(|v| v.as_i64()).unwrap_or(2);
                    let kind = match count {
                        3 => "Triple Kill",
                        4 => "Quadra Kill",
                        5 => "Penta Kill",
                        _ => "Multi Kill",
                    };
                    ("Multikill".to_string(), format!("{} — {}", killer, kind))
                }
                "Ace" => {
                    let team_str = ev.get("AcingTeam").and_then(|v| v.as_str()).unwrap_or("?");
                    ("Ace".to_string(), format!("{} aced!", team_str))
                }
                _ => continue, // skip GameStart, MinionsSpawning, etc.
            };

            events.push(GameEvent { event_type, time, label });
        }
    }

    let moments = raw.get("events").and_then(|e| e.get("Events")).and_then(|e| e.as_array())
        .map(|evs| key_moments(evs, my_name, &my_team, &player_teams, &player_champs))
        .unwrap_or_default();

    // Preserve existing snapshots and add new ones every ~30s
    let mut snapshots = live_state.live_data.as_ref()
        .map(|d| d.snapshots.clone())
        .unwrap_or_default();

    let last_snapshot_time = snapshots.last().map(|s| s.game_time).unwrap_or(0.0);
    if game_time - last_snapshot_time >= 30.0 || snapshots.is_empty() {
        info!("Recording snapshot at game_time={:.0}s ({} existing snapshots)", game_time, snapshots.len());
        for player in live_state.allies.iter().chain(live_state.enemies.iter()) {
            if let Some(live) = &player.live {
                snapshots.push(PlayerSnapshot {
                    game_time,
                    summoner_name: player.summoner_name.clone(),
                    cs: live.cs,
                    kills: live.kills,
                    deaths: live.deaths,
                    assists: live.assists,
                    gold: live.total_gold,
                });
            }
        }
    }

    // One sample per poll (~1 s) while the game clock runs; a paused or
    // loading game repeats its time and adds nothing.
    let mut trace = live_state.live_data.as_mut()
        .map(|d| std::mem::take(&mut d.trace))
        .unwrap_or_default();
    if let Some(sample) = my_trace {
        if trace.last().is_none_or(|s| sample.t - s.t >= 0.5) {
            trace.push(sample);
        }
    }
    let game_mode = raw.get("gameData")
        .and_then(|g| g.get("gameMode"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    live_state.live_data = Some(LiveGameData {
        game_time,
        ally_gold,
        enemy_gold,
        events,
        snapshots,
        moments,
        polled_at: Some(polled_at),
        roster_size: players.map(|p| p.len()).unwrap_or(0),
        trace,
        game_mode,
    });

    Ok(())
}

/// Normalises a player name from the Live Client API for lookups: events
/// may carry "Name#TAG" where `allPlayers` has the bare game name.
/// Turrets and epic monsters a player took part in, from the event feed.
fn objective_takedowns(raw: &serde_json::Value, name: &str) -> (i64, i64) {
    let is_them = |v: &serde_json::Value| v.as_str().is_some_and(|n| name_key(n) == name_key(name));
    let (mut turrets, mut epics) = (0, 0);
    for ev in raw["events"]["Events"].as_array().into_iter().flatten() {
        if !is_them(&ev["KillerName"]) && !ev["Assisters"].as_array().is_some_and(|a| a.iter().any(is_them)) { continue; }
        match ev["EventName"].as_str().unwrap_or("") {
            "TurretKilled" => turrets += 1,
            "DragonKill" | "BaronKill" | "HeraldKill" | "RiftHeraldKill" | "HordeKill" | "AtakhanKill" => epics += 1,
            _ => {}
        }
    }
    (turrets, epics)
}

fn name_key(name: &str) -> String {
    name.split('#').next().unwrap_or(name).trim().to_lowercase()
}

/// Extracts the recording's key moments from the live event feed: the local
/// player's kills, deaths, assists and multikills, objectives, and the end.
fn key_moments(
    events: &[serde_json::Value],
    my_name: &str,
    my_team: &str,
    player_teams: &std::collections::HashMap<String, String>,
    player_champs: &std::collections::HashMap<String, String>,
) -> Vec<KeyMoment> {
    let me = name_key(my_name);
    let is_me = |n: &str| !me.is_empty() && name_key(n) == me;
    let champ = |n: &str| player_champs.get(&name_key(n)).cloned();
    let ally = |n: &str| {
        player_teams.iter().any(|(k, t)| name_key(k) == name_key(n) && t == my_team)
    };
    let str_of = |ev: &serde_json::Value, k: &str| ev.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let team_label = |is_ally: bool| if is_ally { "Your team" } else { "Enemy team" };

    let mut out = vec![];
    for ev in events {
        let time = ev.get("EventTime").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let killer = str_of(ev, "KillerName");
        let moment = |kind: &str, title: String, detail: String, ally: bool| KeyMoment {
            time, kind: kind.to_string(), title, detail, ally,
        };
        let m = match ev.get("EventName").and_then(|v| v.as_str()).unwrap_or("") {
            "ChampionKill" => {
                let victim = str_of(ev, "VictimName");
                let assisted = ev.get("Assisters").and_then(|a| a.as_array())
                    .map(|a| a.iter().filter_map(|v| v.as_str()).any(|n| is_me(n)))
                    .unwrap_or(false);
                let victim_c = champ(&victim).unwrap_or(victim.clone());
                if is_me(&killer) {
                    moment("kill", "Kill".into(), format!("You killed {victim_c}"), true)
                } else if is_me(&victim) {
                    // Turrets and minions are not in `allPlayers`.
                    let by = champ(&killer).unwrap_or_else(|| "a turret or minions".into());
                    moment("death", "You died".into(), format!("Killed by {by}"), false)
                } else if assisted {
                    let by = champ(&killer).unwrap_or(killer.clone());
                    moment("assist", "Assist".into(), format!("{by} killed {victim_c}"), true)
                } else {
                    continue;
                }
            }
            "Multikill" if is_me(&killer) => {
                let title = match ev.get("KillStreak").and_then(|v| v.as_i64()).unwrap_or(2) {
                    2 => "Double kill",
                    3 => "Triple kill",
                    4 => "Quadra kill",
                    _ => "Penta kill",
                };
                moment("multikill", title.into(), String::new(), true)
            }
            "DragonKill" => {
                let a = ally(&killer);
                let kind = str_of(ev, "DragonType");
                let title = if kind.is_empty() { "Dragon".to_string() } else { format!("{kind} Dragon") };
                moment("objective", title, team_label(a).into(), a)
            }
            "BaronKill" => { let a = ally(&killer); moment("objective", "Baron".into(), team_label(a).into(), a) }
            "HeraldKill" | "RiftHeraldKill" => { let a = ally(&killer); moment("objective", "Rift Herald".into(), team_label(a).into(), a) }
            "InhibKilled" => { let a = ally(&killer); moment("objective", "Inhibitor".into(), team_label(a).into(), a) }
            "Ace" => {
                let a = str_of(ev, "AcingTeam") == my_team;
                moment("objective", "Ace".into(), team_label(a).into(), a)
            }
            "GameEnd" => {
                let won = str_of(ev, "Result") == "Win";
                moment("end", if won { "Victory" } else { "Defeat" }.into(), "Nexus destroyed".into(), won)
            }
            _ => continue,
        };
        out.push(m);
    }
    out
}

/// Swap a champion from the ARAM bench.
pub async fn swap_bench_champion(creds: &LcuCredentials, champion_id: i64) -> Result<(), String> {
    let client = lcu_client();
    let url = lcu_url(creds, &format!("/lol-champ-select/v1/session/bench/swap/{}", champion_id));
    let resp = client
        .post(&url)
        .header("Authorization", auth_header(&creds.password))
        .send()
        .await
        .map_err(|e| format!("Failed to swap bench champion: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Bench swap returned: {}", resp.status()));
    }
    info!("Swapped bench champion: {}", champion_id);
    Ok(())
}

/// Compute per-phase stats from live game snapshots for a given player.
pub fn compute_phase_stats(snapshots: &[PlayerSnapshot], player_name: &str) -> Vec<PhaseStats> {
    let mine: Vec<&PlayerSnapshot> = snapshots.iter()
        .filter(|s| s.summoner_name == player_name)
        .collect();

    if mine.len() < 2 { return vec![]; }

    // Phase boundaries in seconds
    let phases = [
        ("Early (0-14m)", 0.0, 840.0),
        ("Mid (14-25m)", 840.0, 1500.0),
        ("Late (25m+)", 1500.0, f64::MAX),
    ];

    let mut result = vec![];

    for (label, start, end) in &phases {
        // Find first and last snapshot in this phase
        let in_phase: Vec<&&PlayerSnapshot> = mine.iter()
            .filter(|s| s.game_time >= *start && s.game_time < *end)
            .collect();

        if in_phase.len() < 2 { continue; }

        let first = in_phase.first().unwrap();
        let last = in_phase.last().unwrap();
        let duration_min = (last.game_time - first.game_time) / 60.0;
        if duration_min < 0.5 { continue; }

        let cs_delta = (last.cs - first.cs) as f64;
        let gold_delta = last.gold - first.gold;

        result.push(PhaseStats {
            phase: label.to_string(),
            cs_per_min: cs_delta / duration_min,
            gold_per_min: gold_delta / duration_min,
            kills: last.kills - first.kills,
            deaths: last.deaths - first.deaths,
            assists: last.assists - first.assists,
        });
    }

    result
}

/// Compute gold diff timeline and death impacts from snapshots.
pub fn compute_gold_timeline(
    snapshots: &[PlayerSnapshot],
    ally_names: &[String],
    enemy_names: &[String],
    champions: &std::collections::HashMap<String, i64>,
) -> (Vec<GoldDiffPoint>, Vec<DeathImpact>) {
    let ally_set: std::collections::HashSet<&str> = ally_names.iter().map(|s| s.as_str()).collect();
    let enemy_set: std::collections::HashSet<&str> = enemy_names.iter().map(|s| s.as_str()).collect();

    // Group snapshots by game_time
    let mut time_groups: std::collections::BTreeMap<i64, Vec<&PlayerSnapshot>> = std::collections::BTreeMap::new();
    for s in snapshots {
        let t = s.game_time as i64;
        time_groups.entry(t).or_default().push(s);
    }

    let mut timeline = vec![];
    let mut prev_snapshots: std::collections::HashMap<String, &PlayerSnapshot> = std::collections::HashMap::new();
    let mut deaths = vec![];

    for (_, group) in &time_groups {
        let mut ally_gold = 0.0;
        let mut enemy_gold = 0.0;
        let game_time = group.first().map(|s| s.game_time).unwrap_or(0.0);

        for s in group {
            if ally_set.contains(s.summoner_name.as_str()) {
                ally_gold += s.gold;
            } else if enemy_set.contains(s.summoner_name.as_str()) {
                enemy_gold += s.gold;
            }

            // Detect deaths by comparing with previous snapshot
            if let Some(prev) = prev_snapshots.get(s.summoner_name.as_str()) {
                if s.deaths > prev.deaths {
                    let is_ally = ally_set.contains(s.summoner_name.as_str());
                    deaths.push(DeathImpact {
                        game_time: s.game_time,
                        summoner_name: s.summoner_name.clone(),
                        champion_id: champions.get(&s.summoner_name).copied().unwrap_or(0),
                        is_ally,
                        gold_swing: 0.0, // filled below
                    });
                }
            }
            prev_snapshots.insert(s.summoner_name.clone(), s);
        }

        let diff = ally_gold - enemy_gold;
        timeline.push(GoldDiffPoint { game_time, gold_diff: diff });
    }

    // Compute gold swing for each death: diff at death time vs diff at previous
    // snapshot. `gold_diff` is ally - enemy, so its delta is already signed from
    // our point of view — positive means the death left us better off, whoever
    // died. Negating it for enemy deaths made good events read as negative.
    for death in &mut deaths {
        let idx = timeline.iter().position(|p| p.game_time >= death.game_time);
        if let Some(i) = idx {
            let after = timeline[i].gold_diff;
            let before = if i > 0 { timeline[i - 1].gold_diff } else { 0.0 };
            death.gold_swing = after - before;
        }
    }

    (timeline, deaths)
}

fn spell_name_to_id(name: &str) -> i64 {
    // Live Client Data returns `rawDisplayName` as the internal key like
    // "GeneratedTip_SummonerSpell_SummonerDot_DisplayName" (Ignite). Match on
    // both the internal key and the English display name to survive localization.
    match name {
        s if s.contains("SummonerFlash") || s.contains("Flash") => 4,
        s if s.contains("SummonerDot") || s.contains("Ignite") => 14,
        s if s.contains("SummonerTeleport") || s.contains("Teleport") => 12,
        s if s.contains("SummonerExhaust") || s.contains("Exhaust") => 3,
        s if s.contains("SummonerHeal") || s.contains("Heal") => 7,
        s if s.contains("SummonerBarrier") || s.contains("Barrier") => 21,
        s if s.contains("SummonerBoost") || s.contains("Cleanse") => 1,
        s if s.contains("SummonerHaste") || s.contains("Ghost") => 6,
        s if s.contains("SummonerSmite") || s.contains("Smite") => 11,
        s if s.contains("SummonerMana") || s.contains("Clarity") => 13,
        s if s.contains("SummonerSnowball") || s.contains("Mark") => 32, // ARAM snowball
        _ => 0,
    }
}
