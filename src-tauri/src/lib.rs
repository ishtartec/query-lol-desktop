mod advisor;
mod clip;
mod config;
mod hud;
#[cfg(target_os = "windows")]
mod alpha;
mod i18n;
#[cfg(target_os = "windows")]
mod piper;
#[cfg(windows)]
mod hud_windows;
mod lcu;
mod matchups;
mod mistakes;
mod models;
mod opgg;
mod recorder;
mod tts;

use models::{AppState, ConnectionStatus};
use std::sync::Arc;
use tauri::{Emitter, Manager};
use tokio::sync::Mutex;

type SharedState = Arc<Mutex<AppState>>;

fn save_config(app: &tauri::AppHandle, s: &models::AppState) {
    // Merge into the on-disk config so other accounts' buckets (and the
    // active one) stay intact even if we don't yet know our puuid.
    let mut cfg = config::load(app);
    cfg.region = s.region.clone();
    cfg.auto_apply = s.auto_apply;
    cfg.tts_enabled = s.tts_enabled;
    cfg.tts_voice = s.tts_voice.clone();
    cfg.language = s.language.clone();
    cfg.record_games = s.record_games;
    cfg.match_found_notify = s.match_found_notify;
    cfg.flash_key = s.flash_key.clone();
    cfg.hud = s.hud.clone();
    if let Some(puuid) = s.summoner_puuid.as_deref() {
        cfg.set_lp_history(puuid, s.lp_history.clone());
        cfg.set_goals(puuid, s.game_goal.clone(), s.goal_history.clone());
    }
    // If puuid isn't known yet (rare: pre-connect save), don't touch lp buckets.
    config::save(app, &cfg);
}

/// Summoner's Rift queues a goal is checked in: ranked solo/flex and the
/// normal queues, the same set the lobby's improvement panel counts. ARAM,
/// customs and the Practice Tool would skew CS/min and vision.
const GOAL_QUEUES: [i64; 5] = [420, 440, 400, 430, 490];

/// Checks the local player's game against the active goal. None when there
/// is no local player or the game was a remake.
fn evaluate_goal(goal: &config::GameGoal, stats: &models::PostGameStats, queue_id: i64) -> Option<config::GoalOutcome> {
    if stats.game_duration_secs < 300 || stats.game_id <= 0 { return None; }
    let me = stats.teams.iter().flat_map(|t| t.players.iter()).find(|p| p.is_local)?;
    let mins = stats.game_duration_secs as f64 / 60.0;
    let round = |v: f64, decimals: i32| { let f = 10f64.powi(decimals); (v * f).round() / f };
    let value = match goal.metric.as_str() {
        "deaths" => me.deaths as f64,
        "cs_min" => round(me.cs as f64 / mins, 1),
        "vision_min" => round(me.vision_score as f64 / mins, 2),
        "kp" => round(me.kill_participation * 100.0, 0),
        "damage_share" => round(me.damage_share * 100.0, 0),
        _ => return None,
    };
    let met = if goal.metric == "deaths" { value <= goal.target } else { value >= goal.target };
    Some(config::GoalOutcome {
        game_id: stats.game_id,
        timestamp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64,
        metric: goal.metric.clone(),
        target: goal.target,
        value,
        met,
        champion_id: me.champion_id,
        queue_id,
    })
}

const FLASH_SPELL_ID: i64 = 4;

/// Which key the player habitually puts Flash on, from recent match history.
/// Needs a few games and a clear majority; otherwise we leave OP.GG's order.
fn detect_flash_key(history: &[models::MatchHistoryEntry]) -> Option<String> {
    let (mut on_d, mut on_f) = (0, 0);
    for e in history.iter().take(20) {
        if e.spell_ids[0] == FLASH_SPELL_ID { on_d += 1; }
        if e.spell_ids[1] == FLASH_SPELL_ID { on_f += 1; }
    }
    if on_d + on_f < 3 { return None; }
    if on_d * 3 >= (on_d + on_f) * 2 { Some("D".into()) }
    else if on_f * 3 >= (on_d + on_f) * 2 { Some("F".into()) }
    else { None }
}

fn set_match_history(s: &mut AppState, history: Vec<models::MatchHistoryEntry>) {
    s.flash_key_detected = detect_flash_key(&history);
    s.match_history = history;
    orient_build_spells(s);
}

/// Swaps the build's spells (and the spell alternatives) so Flash sits on
/// the user's key. Done when the build is stored, so the UI shows the same
/// order the client receives and every apply path inherits it.
fn orient_build_spells(s: &mut AppState) {
    let key = match s.flash_key.as_str() {
        "D" | "F" => Some(s.flash_key.clone()),
        "auto" => s.flash_key_detected.clone(),
        _ => None,
    };
    let Some(key) = key else { return };
    let flash_slot = if key == "D" { 0 } else { 1 };
    let orient = |ids: &mut [i64; 2]| {
        if ids[1 - flash_slot] == FLASH_SPELL_ID && ids[flash_slot] != FLASH_SPELL_ID {
            ids.swap(0, 1);
        }
    };
    if let Some(ids) = s.build.as_mut().and_then(|b| b.summoner_spells.as_mut()) {
        orient(ids);
    }
    if let Some(alts) = s.build_alternatives.as_mut() {
        for opt in alts.summoner_spells.iter_mut() {
            orient(&mut opt.ids);
        }
    }
}

fn notify(app: &tauri::AppHandle, title: &str, body: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        let _ = std::process::Command::new("osascript")
            .arg("-e")
            .arg(format!(
                "display notification \"{}\" with title \"{}\" sound name \"Glass\"",
                body.replace('"', "\\\""),
                title.replace('"', "\\\"")
            ))
            .spawn();
    }
    #[cfg(target_os = "windows")]
    {
        use tauri_plugin_notification::NotificationExt;
        if let Err(e) = app.notification().builder().title(title).body(body).show() {
            log::warn!("Notification failed: {}", e);
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, title, body);
    }
}

/// Whether the QueryLoL main window has keyboard focus. A notification is
/// pointless when the user is already looking at the app.
fn main_window_focused(app: &tauri::AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false)
}

fn map_position(pos: &str) -> &'static str {
    match pos {
        "top" => "top",
        "jungle" => "jungle",
        "middle" | "mid" => "mid",
        "bottom" | "adc" => "adc",
        "utility" | "support" => "support",
        _ => "mid",
    }
}

/// What a recording is of: queue, champion and key moments from the live
/// game, and the result from post-game stats when the game reached them
/// (the Practice Tool and remakes never do).
fn recording_info(s: &AppState, post: Option<&models::PostGameStats>) -> recorder::GameInfo {
    let mut info = recorder::GameInfo::default();
    let me = |n: &str| {
        let key = |x: &str| x.split('#').next().unwrap_or(x).trim().to_lowercase();
        key(n) == key(s.summoner_name.as_deref().unwrap_or(""))
    };
    if let Some(lg) = &s.live_game {
        info.queue = lg.queue_name.clone();
        if let Some(p) = lg.allies.iter().find(|p| me(&p.summoner_name)) {
            info.champion_id = p.champion_id;
            if let Some(l) = &p.live {
                (info.kills, info.deaths, info.assists) = (l.kills, l.deaths, l.assists);
            }
        }
        if let Some(ld) = &lg.live_data {
            info.moments = ld.moments.clone();
            info.win = ld.moments.iter().find(|m| m.kind == "end").map(|m| m.ally);
        }
        info.mistakes = detect_mistakes(s);
    }
    if let Some(stats) = post {
        info.game_id = stats.game_id;
        info.gold_timeline = stats.gold_timeline.clone();
        info.mistakes = stats.mistakes.clone();
        for team in &stats.teams {
            if let Some(p) = team.players.iter().find(|p| p.is_local) {
                info.win = Some(team.is_winner);
                info.champion_id = p.champion_id;
                (info.kills, info.deaths, info.assists) = (p.kills, p.deaths, p.assists);
            }
        }
    }
    info
}

/// The local player's mistakes from the live game's trace and its death
/// events. Computed here, in Rust, when the game ends: the trace never leaves
/// the backend, and the result is stored in both `PostGameStats` and the
/// recording's metadata, so the library can show it long after the game.
fn detect_mistakes(s: &AppState) -> Vec<models::Mistake> {
    let Some(lg) = &s.live_game else { return vec![] };
    let Some(ld) = &lg.live_data else { return vec![] };
    let key = |x: &str| x.split('#').next().unwrap_or(x).trim().to_lowercase();
    let me = key(s.summoner_name.as_deref().unwrap_or(""));
    let position = lg.allies.iter()
        .find(|p| key(&p.summoner_name) == me)
        .map(|p| p.position.as_str())
        .unwrap_or("");
    let deaths: Vec<f64> = ld.moments.iter().filter(|m| m.kind == "death").map(|m| m.time).collect();
    mistakes::detect(&ld.trace, &deaths, position, &ld.game_mode)
}

/// Mirrors the recorder's status and the permission into AppState, emitting
/// only on change. Called every poll.
async fn sync_recording_status(state: &SharedState, rec: &recorder::SharedRecorder, app: &tauri::AppHandle) {
    let mut s = state.lock().await;
    if !s.record_games {
        return;
    }
    let status = recorder::status(rec);
    let permission = recorder::has_permission();
    if s.recording != status || s.recording_permission != permission {
        s.recording = status;
        s.recording_permission = permission;
        let _ = app.emit("app-state-changed", s.clone());
    }
}

#[tauri::command]
async fn open_screen_recording_settings(app_handle: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    app_handle
        .opener()
        .open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture", None::<&str>)
        .map_err(|e| e.to_string())
}

/// Finalises the recording off the async runtime and tells the UI.
fn finish_recording(rec: &recorder::SharedRecorder, app: &tauri::AppHandle, info: recorder::GameInfo) {
    let (rec, app) = (rec.clone(), app.clone());
    tokio::task::spawn_blocking(move || {
        let saved = recorder::finish(&rec, info).is_some();
        let state = app.state::<SharedState>().inner().clone();
        tauri::async_runtime::block_on(sync_recording_status(&state, &rec, &app));
        if saved {
            let _ = app.emit("recordings-changed", ());
        }
    });
}

#[tauri::command]
async fn set_record_games(
    enabled: bool,
    state: tauri::State<'_, SharedState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    if enabled && recorder::SUPPORTED && !recorder::has_permission() {
        // Ask now rather than as the next game loads. Only the first request
        // shows a prompt; after that the user must use System Settings.
        recorder::request_permission();
    }
    let mut s = state.lock().await;
    s.record_games = enabled;
    s.recording_permission = recorder::has_permission();
    if !enabled {
        s.recording.error = None;
    }
    let _ = app_handle.emit("app-state-changed", s.clone());
    save_config(&app_handle, &s);
    Ok(())
}

#[tauri::command]
async fn list_recordings(app_handle: tauri::AppHandle) -> Result<Vec<recorder::RecordingEntry>, String> {
    let dir = recorder::recordings_dir(&app_handle);
    tokio::task::spawn_blocking(move || recorder::list(&dir)).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_recording_kept(id: String, kept: bool, app_handle: tauri::AppHandle) -> Result<(), String> {
    recorder::set_kept(&recorder::recordings_dir(&app_handle), &id, kept)?;
    let _ = app_handle.emit("recordings-changed", ());
    Ok(())
}

#[tauri::command]
async fn delete_recording(id: String, app_handle: tauri::AppHandle) -> Result<(), String> {
    recorder::delete(&recorder::recordings_dir(&app_handle), &id)?;
    let _ = app_handle.emit("recordings-changed", ());
    Ok(())
}

#[tauri::command]
async fn open_recordings_folder(app_handle: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let dir = recorder::recordings_dir(&app_handle);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    app_handle.opener().open_path(dir.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

/// Where exported clips go: Downloads, because that is where the share
/// sheets of Discord and browsers open first. Not the recordings folder:
/// everything there is listed as a recording and pruned after ten games.
fn clips_dir(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    app.path().download_dir().map_err(|_| "Couldn't find your Downloads folder".to_string())
}

/// Copies [start, end) of a recording (video seconds) into a new MP4 in
/// Downloads, without re-encoding. `title` names the file ("Ahri 12m05s").
#[tauri::command]
async fn export_clip(
    id: String,
    start: f64,
    end: f64,
    title: Option<String>,
    app_handle: tauri::AppHandle,
) -> Result<clip::ClipResult, String> {
    let src = recorder::video_for(&recorder::recordings_dir(&app_handle), &id)?;
    let dir = clips_dir(&app_handle)?;
    let name: String = title
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '\'' | '.'))
        .take(60)
        .collect();
    let name = name.trim().trim_start_matches('.');
    let stem = if name.is_empty() { "QueryLoL clip".to_string() } else { format!("QueryLoL {name}") };
    tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let started = std::time::Instant::now();
        let r = clip::export(&src, &clip::unique_path(&dir, &stem), start, end);
        match &r {
            Ok(c) => log::info!("clip exported in {:.2}s: {c:?}", started.elapsed().as_secs_f64()),
            Err(e) => log::warn!("clip export failed: {e}"),
        }
        r.map_err(|e| format!("Couldn't export the clip: {e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Shows an exported clip selected in Finder / Explorer.
#[tauri::command]
async fn reveal_clip(path: String, app_handle: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let path = std::path::PathBuf::from(path);
    let inside = path.parent().is_some_and(|p| clips_dir(&app_handle).is_ok_and(|d| d == p));
    if !inside || path.extension().is_none_or(|x| x != "mp4") {
        return Err("Not an exported clip".into());
    }
    app_handle.opener().reveal_item_in_dir(&path).map_err(|e| e.to_string())
}

/// Spike helper: lists capturable windows, to confirm the game window's name.
#[tauri::command]
async fn list_capture_windows() -> Result<Vec<recorder::CaptureWindow>, String> {
    tokio::task::spawn_blocking(recorder::list_windows).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_state(state: tauri::State<'_, SharedState>) -> Result<AppState, String> {
    Ok(state.lock().await.clone())
}

#[tauri::command]
async fn set_auto_apply(
    enabled: bool,
    state: tauri::State<'_, SharedState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let mut s = state.lock().await;
    s.auto_apply = enabled;
    let _ = app_handle.emit("app-state-changed", s.clone());
    save_config(&app_handle, &s);
    Ok(())
}

#[tauri::command]
async fn set_region(
    region: String,
    state: tauri::State<'_, SharedState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let mut s = state.lock().await;
    s.region = region;
    let _ = app_handle.emit("app-state-changed", s.clone());
    save_config(&app_handle, &s);
    Ok(())
}

/// Watches for the LoL client to start, connects, runs the poll loop,
/// and reconnects automatically when the client restarts.
async fn watcher_loop(state: SharedState, app_handle: tauri::AppHandle) {
    loop {
        // Phase 1: Wait for LCU to become available
        let creds = loop {
            if let Some(creds) = lcu::read_lockfile() {
                if let Ok(summoner) = lcu::get_current_summoner(&creds).await {
                    let mut s = state.lock().await;
                    s.status = ConnectionStatus::Connected;
                    s.summoner_name = summoner.game_name;
                    s.summoner_id = summoner.summoner_id;
                    let new_puuid = summoner.puuid.filter(|p| !p.is_empty());
                    // Hydrate lp_history from the right bucket on first
                    // connect or genuine account switch. We only treat
                    // Some(other) as a switch — None means the LCU didn't
                    // return puuid this poll, not that the account changed.
                    if let Some(ref puuid) = new_puuid {
                        let switched = s.summoner_puuid.as_ref() != Some(puuid);
                        s.summoner_puuid = Some(puuid.clone());
                        if switched {
                            let cfg = config::load(&app_handle);
                            let history = cfg.lp_history_for(puuid);
                            s.lp_history = history;
                            let (goal, goal_history) = cfg.goals_for(puuid);
                            s.game_goal = goal;
                            s.goal_history = goal_history;
                            // Persist the migration so the next account
                            // that logs in doesn't inherit the legacy bucket.
                            if !cfg.legacy_lp_history.is_empty() && !cfg.accounts.contains_key(puuid) {
                                save_config(&app_handle, &s);
                            }
                        }
                    }
                    // Fetch match history and ranked stats
                    if let Ok(history) = lcu::get_match_history(&creds).await {
                        set_match_history(&mut s, history);
                    }
                    if let Ok(ranked) = lcu::get_ranked_stats(&creds).await {
                        // Record initial LP if history is empty or LP changed
                        let should_record = s.lp_history.last()
                            .map(|last| last.lp != ranked.lp || last.tier != ranked.tier || last.rank != ranked.rank)
                            .unwrap_or(true);
                        if should_record && ranked.tier != "UNRANKED" {
                            s.lp_history.push(config::LpEntry {
                                timestamp: std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_millis() as i64,
                                lp: ranked.lp,
                                tier: ranked.tier.clone(),
                                rank: ranked.rank.clone(),
                            });
                        }
                        s.ranked = Some(ranked);
                    }
                    let _ = app_handle.emit("app-state-changed", s.clone());
                    log::info!("Connected to LCU");
                    break creds;
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        };

        // Phase 2: Run poll loop (returns when LCU disconnects)
        poll_loop(creds, Arc::clone(&state), app_handle.clone()).await;

        // Phase 3: LCU disconnected, loop back to watch
        log::info!("LCU disconnected, watching for reconnect...");
    }
}

/// The general OP.GG build for the champion in hand, kept so the matchup
/// adjustment is always re-derived from it rather than stacked on a previous one.
struct BaseBuild {
    champion_id: i64,
    position: String,
    build: models::ChampionBuild,
    profile: models::BuildProfile,
    counter_games: std::collections::HashMap<i64, i64>,
}

/// Adjusts the build to the lane opponent once one can be identified, and
/// again whenever it changes. Re-applies to the client if auto-apply is on.
async fn refresh_matchup(
    creds: &models::LcuCredentials,
    state: &SharedState,
    app_handle: &tauri::AppHandle,
    base: &BaseBuild,
    draft: &models::DraftState,
    matchup_key: &mut Option<(i64, i64)>,
) {
    if !opgg::matchup_adjusts_position(&base.position) {
        return;
    }
    let enemies: Vec<(i64, String)> = draft.enemies.iter()
        .filter(|e| e.champion_id > 0)
        .map(|e| (e.champion_id, e.position.clone()))
        .collect();
    let Some(opponent) = opgg::pick_lane_opponent(&base.position, &enemies, &base.counter_games) else { return };
    if *matchup_key == Some((base.champion_id, opponent)) {
        return;
    }
    // Set before fetching so a failed request is not retried every second.
    *matchup_key = Some((base.champion_id, opponent));

    let games = base.counter_games.get(&opponent).copied().unwrap_or(0);
    let (build, matchup) = if games >= opgg::MATCHUP_MIN_GAMES {
        let region = state.lock().await.region.clone();
        match opgg::fetch_matchup_data(&region, base.champion_id, &base.position, opponent).await {
            Ok(data) => {
                let (build, changes) = opgg::adjust_for_matchup(&base.build, &base.profile, &data);
                log::info!("Matchup vs {}: {} significant shifts", opponent, changes.len());
                (build, Some(models::MatchupAdjustment { opponent_id: opponent, games, changes }))
            }
            Err(e) => {
                log::warn!("Failed to fetch matchup build: {}", e);
                return;
            }
        }
    } else {
        // Too few games to trust; undo any adjustment made for a previous opponent.
        (base.build.clone(), None)
    };

    let (old, auto_apply, summoner_id) = {
        let mut s = state.lock().await;
        if s.champion_id != Some(base.champion_id) {
            return;
        }
        let old = s.build.clone();
        s.build = Some(build.clone());
        s.matchup = matchup;
        orient_build_spells(&mut s);
        let _ = app_handle.emit("app-state-changed", s.clone());
        (old, s.auto_apply, s.summoner_id)
    };

    if !auto_apply {
        return;
    }
    let runes_changed = old.as_ref().and_then(|b| b.runes.as_ref()).map(|r| &r.selected_perk_ids)
        != build.runes.as_ref().map(|r| &r.selected_perk_ids);
    let items_changed = old.as_ref().map(|b| (&b.starter_items, &b.boots, &b.core_items))
        != Some((&build.starter_items, &build.boots, &build.core_items));
    if runes_changed {
        if let Some(ref runes) = build.runes {
            if let Err(e) = lcu::apply_runes(creds, runes).await {
                log::warn!("Failed to apply matchup runes: {}", e);
            }
        }
    }
    if items_changed {
        if let Some(sid) = summoner_id {
            if let Err(e) = lcu::apply_item_set(creds, sid, base.champion_id, &build).await {
                log::warn!("Failed to apply matchup items: {}", e);
            }
        }
    }
}

async fn pick_advice(
    state: &SharedState,
    draft: &models::DraftState,
    rank: &str,
    position: &str,
    lane: &[advisor::LaneChampion],
    mastery: &std::collections::HashMap<i64, advisor::Mastery>,
    pickable: &std::collections::HashSet<i64>,
) -> advisor::PickAdvice {
    let picked = |p: &&models::DraftPlayer| p.champion_id > 0;
    let me = draft.allies.iter().find(|a| a.is_local);
    let allies: Vec<i64> = draft.allies.iter().filter(|a| !a.is_local).filter(picked).map(|a| a.champion_id).collect();
    let taken: std::collections::HashSet<i64> = allies.iter().copied()
        .chain(draft.enemies.iter().filter(picked).map(|e| e.champion_id))
        .chain(draft.ally_bans.iter().chain(&draft.enemy_bans).copied())
        .collect();
    let opponent = draft.enemies.iter().filter(picked)
        .find(|e| !e.position.is_empty() && map_position(&e.position) == position);

    let facing: Vec<i64> = match opponent {
        Some(e) => vec![e.champion_id],
        None => advisor::likely_opponents(lane, &taken).iter().map(|o| o.champion_id).collect(),
    };
    let requests: Vec<_> = facing.into_iter().map(|id| {
        let (rank, position) = (rank.to_string(), position.to_string());
        (id, tokio::spawn(async move { opgg::fetch_matchups(&rank, id, &position).await }))
    }).collect();
    let mut matchups = std::collections::HashMap::new();
    for (id, request) in requests {
        match request.await {
            Ok(Ok(m)) => { matchups.insert(id, m); }
            Ok(Err(e)) => log::warn!("No matchups for {}: {}", id, e),
            Err(e) => log::warn!("Matchup request for {} died: {}", id, e),
        }
    }

    let mut recent = std::collections::HashMap::new();
    for m in &state.lock().await.match_history { *recent.entry(m.champion_id).or_insert(0) += 1; }

    advisor::advise(&advisor::Draft {
        rank,
        position,
        lane,
        opponent: opponent.map(|e| e.champion_id),
        opponent_estimated: opponent.is_some_and(|e| e.position_estimated),
        matchups: &matchups,
        allies: &allies,
        taken: &taken,
        pickable,
        hovered: me.map(|m| m.champion_id).filter(|id| *id > 0 && !taken.contains(id)),
        mastery,
        recent: &recent,
    })
}

async fn poll_loop(
    creds: models::LcuCredentials,
    state: SharedState,
    app_handle: tauri::AppHandle,
) {
    let rec = app_handle.state::<recorder::SharedRecorder>().inner().clone();
    let mut last_champion_id: i64 = 0;
    let mut last_draft_hash: u64 = 0;
    let mut base_build: Option<BaseBuild> = None;
    let mut matchup_key: Option<(i64, i64)> = None;
    // Bounded retries for backfilling the post-game gold chart from the LCU.
    let mut timeline_backfill_tries: u32 = 0;
    // Re-fetches of an incomplete live-game roster, and when the last ran.
    let mut roster_refetches: u32 = 0;
    let mut build_tried: Option<std::time::Instant> = None;
    let mut kda_tried: Option<std::time::Instant> = None;
    let mut last_roster_refetch: Option<std::time::Instant> = None;
    // One notification per ready check; reset once the phase moves on, so a
    // declined check followed by a new one notifies again.
    let mut ready_check_notified = false;
    // Read again on every champion select: both change between games.
    let mut mastery = std::collections::HashMap::new();
    let mut pickable = std::collections::HashSet::new();

    loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;

        let phase = match lcu::get_gameflow_phase(&creds).await {
            Ok(p) => {
                log::debug!("Phase: {}", p);
                p
            }
            Err(_) => {
                let mut s = state.lock().await;
                s.status = ConnectionStatus::Disconnected;
                s.champion_id = None;
                s.build = None;
                s.build_alternatives = None;
                s.matchup = None;
                s.counters.clear();
                s.draft = None;
                s.advice = None;
                let _ = app_handle.emit("app-state-changed", s.clone());
                break;
            }
        };

        // A game that ends without reaching EndOfGame (remake, reconnect
        // loop) must not leave the recording running into the lobby.
        let in_game = matches!(
            phase.as_str(),
            "GameStart" | "InProgress" | "PreEndOfGame" | "WaitingForStats" | "EndOfGame" | "Reconnect"
        );
        if !in_game {
            if recorder::is_recording(&rec) {
                let info = recording_info(&*state.lock().await, None);
                finish_recording(&rec, &app_handle, info);
            }
            recorder::reset_game(&rec);
        }
        sync_recording_status(&state, &rec, &app_handle).await;

        if phase == "ReadyCheck" {
            // Only tells the player; accepting stays in the client (Riot's
            // policy forbids acting for the player).
            if !ready_check_notified {
                ready_check_notified = true;
                let enabled = state.lock().await.match_found_notify;
                if enabled && !main_window_focused(&app_handle) {
                    notify(&app_handle, "QueryLoL", i18n::t(i18n::MATCH_FOUND));
                }
            }
            continue;
        }
        ready_check_notified = false;

        if phase == "ChampSelect" {
            // Detect game mode + fetch ban suggestions on first tick
            let first_tick = state.lock().await.status != ConnectionStatus::ChampSelect;
            if first_tick {
                let mut is_aram_mode = false;
                if let Ok((queue_id, _)) = lcu::get_current_queue(&creds).await {
                    is_aram_mode = queue_id == 450 || queue_id == 900;
                    let mut s = state.lock().await;
                    s.game_mode = if is_aram_mode { "aram".to_string() } else { "classic".to_string() };
                }

                if !is_aram_mode {
                    // Extract what we need from state BEFORE making HTTP calls
                    let rank = opgg::rank_filter(state.lock().await.ranked.as_ref().map_or("", |r| r.tier.as_str()));

                    if let Ok(session) = lcu::get_champ_select_session(&creds).await {
                        let my_pos = session.my_team.iter()
                            .find(|p| p.cell_id == session.local_player_cell_id)
                            .and_then(|p| p.assigned_position.clone())
                            .unwrap_or_default()
                            .to_lowercase();
                        let opgg_pos = map_position(&my_pos);

                        // Fetch ban suggestions (no lock held during HTTP)
                        if let Ok(bans) = opgg::fetch_ban_suggestions(rank, opgg_pos).await {
                            state.lock().await.ban_suggestions = bans;
                        }
                    }
                }
                mastery.clear();
                pickable.clear();
                last_draft_hash = 0;
            }
            let is_aram = state.lock().await.game_mode == "aram";

            let session = match lcu::get_champ_select_session(&creds).await {
                Ok(s) => s,
                Err(_) => continue,
            };

            let (mut champion_id, position, champion_locked) = lcu::extract_champion_from_session(&session);
            let mut draft = lcu::extract_draft_state(&session);

            // The lane we advise for, and everyone's likely lanes. Cached, so
            // this costs one request per champion select.
            let (rank, my_lane) = {
                let s = state.lock().await;
                let assigned = draft.allies.iter().find(|a| a.is_local).map(|a| a.position.as_str()).unwrap_or("");
                let lane = if assigned.is_empty() { advisor::main_lane(&s.match_history).unwrap_or("mid") } else { map_position(assigned) };
                (opgg::rank_filter(s.ranked.as_ref().map_or("", |r| r.tier.as_str())), lane)
            };
            let lanes = if is_aram { None } else {
                opgg::fetch_lanes(rank, my_lane).await.map_err(|e| log::warn!("No lane data: {}", e)).ok()
            };
            if let Some((_, rates)) = &lanes { advisor::estimate_lanes(&mut draft.enemies, rates); }

            // If our hovered/intended champion got banned, drop the pick so the
            // stale build is cleared and pick recommendations come back. You can
            // never have a locked champion that is banned, so this only ever fires
            // on a pre-lock intent during the ban phase.
            if champion_id > 0
                && (draft.ally_bans.contains(&champion_id) || draft.enemy_bans.contains(&champion_id))
            {
                log::info!("Intended champion {} was banned; clearing pick state", champion_id);
                champion_id = 0;
                if last_champion_id != 0 {
                    last_champion_id = 0;
                    let mut s = state.lock().await;
                    s.champion_id = None;
                    s.build = None;
                    s.build_alternatives = None;
                    s.matchup = None;
                    s.counters.clear();
                    let _ = app_handle.emit("app-state-changed", s.clone());
                }
            }

            // Check if ban phase is still active
            let ban_active = session.actions.iter().flatten()
                .any(|a| a.action_type == "ban" && !a.completed);

            // Hash draft state to detect changes
            let draft_hash = {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                for a in &draft.allies { a.champion_id.hash(&mut hasher); }
                for e in &draft.enemies { e.champion_id.hash(&mut hasher); }
                for b in &draft.ally_bans { b.hash(&mut hasher); }
                for b in &draft.enemy_bans { b.hash(&mut hasher); }
                my_lane.hash(&mut hasher);
                // Turns true once, when the lane data finally loads.
                lanes.is_some().hash(&mut hasher);
                hasher.finish()
            };

            // Update status
            {
                let mut s = state.lock().await;
                if s.status != ConnectionStatus::ChampSelect {
                    s.status = ConnectionStatus::ChampSelect;
                    s.viewing_past_match = false;
                    s.post_game = None;
                    notify(&app_handle, "QueryLoL", i18n::t(i18n::SELECT_STARTED));
                }
                s.draft = Some(draft.clone());
                s.ban_phase_active = ban_active;
                s.champion_locked = champion_locked;
                let _ = app_handle.emit("app-state-changed", s.clone());

                // ARAM: update bench champion IDs (after emit so UI always updates)
                if is_aram && !session.bench_champion_ids.is_empty() {
                    let bench_changed = s.aram_bench.iter().map(|b| b.champion_id).collect::<Vec<_>>()
                        != session.bench_champion_ids;
                    if bench_changed {
                        let all_ids: Vec<i64> = session.bench_champion_ids.iter()
                            .chain(session.my_team.iter().map(|p| &p.champion_id))
                            .filter(|&&id| id > 0)
                            .copied()
                            .collect();
                        let region = s.region.clone();
                        drop(s);
                        // Try ARAM tier list, fallback to ranked tier list
                        let rates = match opgg::fetch_aram_win_rates(&region, &all_ids).await {
                            Ok(r) => r,
                            Err(_) => opgg::fetch_champion_win_rates(&region, "aram", &all_ids).await.unwrap_or_default(),
                        };
                        if !rates.is_empty() {
                            let mut s = state.lock().await;
                            s.aram_bench = all_ids.iter().map(|&id| {
                                models::AramBenchChampion {
                                    champion_id: id,
                                    win_rate: *rates.get(&id).unwrap_or(&0.0),
                                }
                            }).collect();
                            let _ = app_handle.emit("app-state-changed", s.clone());
                        }
                    }
                }
            }

            // If our champion changed, fetch build
            if champion_id > 0 && champion_id != last_champion_id {
                last_champion_id = champion_id;
                log::info!("Champion detected: {} (position: {})", champion_id, position);

                {
                    let mut s = state.lock().await;
                    s.champion_id = Some(champion_id);
                    s.assigned_position = Some(position.clone());
                    s.build = None;
                s.build_alternatives = None;
                s.matchup = None;
                s.counters.clear();
                    let _ = app_handle.emit("app-state-changed", s.clone());
                }

                let (region, auto_apply, summoner_id) = {
                    let s = state.lock().await;
                    (s.region.clone(), s.auto_apply, s.summoner_id)
                };

                let opgg_pos = if is_aram { "aram" } else { map_position(&position) };

                match opgg::fetch_champion_data(&region, champion_id, opgg_pos).await {
                    Ok(result) => {
                        log::info!("Champion data fetched for {}", champion_id);
                        base_build = Some(BaseBuild {
                            champion_id,
                            position: opgg_pos.to_string(),
                            build: result.build.clone(),
                            profile: result.profile,
                            counter_games: result.counter_games,
                        });
                        matchup_key = None;
                        let build = {
                            let mut s = state.lock().await;
                            s.build = Some(result.build);
                            s.build_alternatives = Some(result.alternatives);
                            orient_build_spells(&mut s);
                            // Store counters with string keys for JSON serialization
                            s.counters = result.counters.iter()
                                .map(|(k, v)| (k.to_string(), *v))
                                .collect();
                            let _ = app_handle.emit("app-state-changed", s.clone());
                            s.build.clone().unwrap()
                        };

                        if auto_apply {
                            if let Some(ref runes) = build.runes {
                                if let Err(e) = lcu::apply_runes(&creds, runes).await {
                                    log::warn!("Failed to apply runes: {}", e);
                                }
                            }
                            if let Some([s1, s2]) = build.summoner_spells {
                                if let Err(e) = lcu::apply_summoner_spells(&creds, s1, s2).await {
                                    log::warn!("Failed to apply spells: {}", e);
                                }
                            }
                            if let Some(sid) = summoner_id {
                                if let Err(e) = lcu::apply_item_set(&creds, sid, champion_id, &build).await {
                                    log::warn!("Failed to apply items: {}", e);
                                }
                            }
                            log::info!("Auto-apply completed");
                        }
                    }
                    Err(e) => log::warn!("Failed to fetch champion data: {}", e),
                }
            }

            if let Some(base) = base_build.as_ref().filter(|b| b.champion_id == champion_id && !is_aram) {
                refresh_matchup(&creds, &state, &app_handle, base, &draft, &mut matchup_key).await;
            }

            // If draft changed and we haven't locked in yet, generate recommendations
            if draft_hash != last_draft_hash {
                last_draft_hash = draft_hash;

                let region = state.lock().await.region.clone();
                // Get position from draft state (more reliable than assigned_position)
                let my_pos = draft.allies.iter()
                    .find(|a| a.is_local)
                    .map(|a| a.position.clone())
                    .unwrap_or_default();
                let opgg_pos = map_position(&my_pos);

                // Advise until the pick is locked in (hovering is not deciding).
                if let (false, Some((lane, _))) = (champion_locked, &lanes) {
                    if mastery.is_empty() {
                        match lcu::get_mastery(&creds).await {
                            Ok(m) => mastery = m,
                            Err(e) => log::warn!("No mastery data: {}", e),
                        }
                    }
                    if pickable.is_empty() {
                        match lcu::get_pickable_champions(&creds).await {
                            Ok(p) => pickable = p,
                            Err(e) => log::warn!("No list of pickable champions: {}", e),
                        }
                    }
                    let advice = pick_advice(&state, &draft, rank, my_lane, lane, &mastery, &pickable).await;
                    let mut s = state.lock().await;
                    // One number per matchup on screen: the build header reads this.
                    if let (Some(me), Some(them)) = (&advice.current, advice.opponent) {
                        s.counters.insert(them.to_string(), me.win_rate);
                    }
                    s.advice = Some(advice);
                    let _ = app_handle.emit("app-state-changed", s.clone());
                }

                // Fetch counters for visible enemies (even before we pick)
                let visible_enemies: Vec<(i64, String)> = draft.enemies.iter()
                    .filter(|e| e.champion_id > 0)
                    .map(|e| (e.champion_id, map_position(&e.position).to_string()))
                    .collect();

                if !visible_enemies.is_empty() && !is_aram {
                    let mut all_counters: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
                    for (enemy_id, enemy_pos) in &visible_enemies {
                        let pos = if enemy_pos.is_empty() { opgg_pos } else { enemy_pos.as_str() };
                        if let Ok(counters) = opgg::fetch_counters(rank, *enemy_id, pos).await {
                            // Store as "our WR vs this enemy" — invert the perspective
                            // counters contains enemy's WR against each champion
                            // We want: for each enemy, what's the average WR against them
                            let avg_wr = if counters.is_empty() { 0.5 } else {
                                counters.values().sum::<f64>() / counters.len() as f64
                            };
                            // avg_wr is the enemy's average WR against all champions
                            // So 1.0 - avg_wr is roughly "how beatable" the enemy is
                            all_counters.insert(enemy_id.to_string(), 1.0 - avg_wr);
                        }
                    }
                    if !all_counters.is_empty() {
                        let mut s = state.lock().await;
                        // Merge: only fill in entries we don't already have from the build's counter list.
                        // The build's counters are real per-matchup OP.GG data; all_counters is a generic
                        // "beatability" derivation. Real data should always win when available.
                        for (k, v) in all_counters {
                            s.counters.entry(k).or_insert(v);
                        }
                        let _ = app_handle.emit("app-state-changed", s.clone());
                    }

                    // Generate prediction if both teams have picks
                    if !visible_enemies.is_empty() {
                        let ally_champs: Vec<(i64, String)> = draft.allies.iter()
                            .filter(|a| a.champion_id > 0)
                            .map(|a| (a.champion_id, map_position(&a.position).to_string()))
                            .collect();

                        if !ally_champs.is_empty() {
                            match opgg::generate_prediction(&region, &ally_champs, &visible_enemies).await {
                                Ok(pred) => {
                                    let mut s = state.lock().await;
                                    s.prediction = Some(pred);
                                    let _ = app_handle.emit("app-state-changed", s.clone());
                                }
                                Err(e) => log::warn!("Failed to generate prediction: {}", e),
                            }
                        }
                    }
                }
            }
        } else if phase == "InProgress" || phase == "GameStart" {
            let (already_in_game, sid, my_name, clock, record) = {
                let s = state.lock().await;
                let clock = s.live_game.as_ref()
                    .and_then(|lg| lg.live_data.as_ref())
                    .and_then(|ld| ld.polled_at.map(|t| (ld.game_time, t)));
                (s.status == ConnectionStatus::InGame, s.summoner_id, s.summoner_name.clone().unwrap_or_default(), clock,
                 s.record_games && recorder::SUPPORTED)
            };
            if record {
                let (rec, app) = (rec.clone(), app_handle.clone());
                let _ = tokio::task::spawn_blocking(move || recorder::tick(&rec, &app, clock)).await;
            }
            if !already_in_game {
                // Fetch live game info once on transition
                match lcu::get_live_game(&creds, sid, &my_name).await {
                    Ok(mut live) => {
                        let mut s = state.lock().await;
                        // Preserve build into live game state for power spike alerts
                        live.recommended_build = s.build.clone();
                        live.recommended_alternatives = s.build_alternatives.clone();
                        s.status = ConnectionStatus::InGame;
                        s.live_game = Some(live);
                        roster_refetches = 0;
                        last_roster_refetch = Some(std::time::Instant::now());
                        s.champion_id = None;
                        s.build = None;
                        s.build_alternatives = None;
                        s.matchup = None;
                        s.counters.clear();
                        s.draft = None;
                        s.advice = None;
                        last_champion_id = 0;
                        last_draft_hash = 0;
                        let _ = app_handle.emit("app-state-changed", s.clone());
                        log::info!("Live game info loaded");
                    }
                    Err(e) => log::warn!("Failed to fetch live game: {}", e),
                }
            } else {
                // Poll live client data API for real-time stats
                let mut s = state.lock().await;
                if let Some(ref mut live) = s.live_game {
                    match lcu::poll_live_game_data(live, &my_name).await {
                        // Only the game changed: sending the whole state (match
                        // history included) every second cost far more.
                        Ok(_) => {
                            live.build_plan = hud::build_plan(live, &my_name);
                            let _ = app_handle.emit("live-game-changed", &*live);
                        }
                        Err(e) => {
                            log::debug!("Live client poll: {}", e);
                        }
                    }
                }
                // The roster is fetched once, at GameStart, and the LCU
                // session sometimes lists a team short then (an enemy top
                // laner went missing for a whole game). Re-fetch while the
                // game itself reports more players, or one side is short.
                let short = s.live_game.as_ref().is_some_and(|lg| {
                    let have = lg.allies.len() + lg.enemies.len();
                    let roster = lg.live_data.as_ref().map(|d| d.roster_size).unwrap_or(0);
                    have < roster.max(2 * lg.allies.len().max(lg.enemies.len()))
                });
                // Opened after champion select: there is no build to carry over.
                let pick = if s.live_game.as_ref().is_some_and(|lg| lg.recommended_build.is_none()) { hud::my_pick(&s) } else { None };
                let region = s.region.clone();
                let tier = hud::compared_tier(&s);
                let kda_pick = if s.live_game.as_ref().is_some_and(|lg| lg.champion_kda.as_ref().is_none_or(|k| k.tier != tier)) {
                    hud::my_pick(&s).filter(|(_, lane)| *lane != "aram")
                } else { None };
                drop(s);
                if let Some((champion_id, lane)) = kda_pick.filter(|_| kda_tried.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(5))) {
                    kda_tried = Some(std::time::Instant::now());
                    match opgg::fetch_champion_kda(champion_id, lane, &tier).await {
                        Ok(kda) => {
                            if let Some(lg) = state.lock().await.live_game.as_mut() {
                                lg.champion_kda = Some(models::ChampionKda { tier, kda });
                            }
                        }
                        Err(e) => log::warn!("No average KDA for the champion: {}", e),
                    }
                }
                if let Some((champion_id, lane)) = pick.filter(|_| build_tried.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(20))) {
                    build_tried = Some(std::time::Instant::now());
                    match opgg::fetch_champion_data(&region, champion_id, lane).await {
                        Ok(data) => {
                            let mut s = state.lock().await;
                            if let Some(lg) = s.live_game.as_mut() {
                                lg.recommended_build = Some(data.build);
                                lg.recommended_alternatives = Some(data.alternatives);
                            }
                            let _ = app_handle.emit("app-state-changed", s.clone());
                        }
                        Err(e) => log::warn!("No build for the running game: {}", e),
                    }
                }
                let due = last_roster_refetch.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(15));
                if short && due && roster_refetches < 8 {
                    roster_refetches += 1;
                    last_roster_refetch = Some(std::time::Instant::now());
                    match lcu::get_live_game(&creds, sid, &my_name).await {
                        Ok(fresh) => {
                            let mut s = state.lock().await;
                            if let Some(ref mut live) = s.live_game {
                                // Bots are added by the poll, so only people count here.
                                let people = |lg: &models::LiveGameState| lg.allies.iter().chain(&lg.enemies).filter(|p| !p.puuid.is_empty()).count();
                                let (before, after) = (people(live), people(&fresh));
                                log::info!("Live roster re-fetch {}: {} -> {} players", roster_refetches, before, after);
                                if after > before {
                                    live.allies = fresh.allies;
                                    live.enemies = fresh.enemies;
                                    let _ = app_handle.emit("app-state-changed", s.clone());
                                }
                            }
                        }
                        Err(e) => log::warn!("Live roster re-fetch failed: {}", e),
                    }
                }
            }
        } else if phase == "WaitingForStats" || phase == "EndOfGame" {
            let mut s = state.lock().await;
            if s.status != ConnectionStatus::PostGame {
                // Transition into post-game: fetch stats once
                match lcu::get_end_of_game_stats(&creds).await {
                    Ok(mut stats) => {
                        s.status = ConnectionStatus::PostGame;
                        // Compute phase stats and gold timeline from live game snapshots
                        if let Some(ref live_game) = s.live_game {
                            if let Some(ref live_data) = live_game.live_data {
                                if !live_data.snapshots.is_empty() {
                                    log::info!("Computing phase stats from {} snapshots", live_data.snapshots.len());
                                    for team in &mut stats.teams {
                                        for player in &mut team.players {
                                            let phases = lcu::compute_phase_stats(&live_data.snapshots, &player.summoner_name);
                                            if !phases.is_empty() {
                                                player.phase_stats = phases;
                                            }
                                        }
                                    }
                                    // Gold timeline and death impacts
                                    let ally_names: Vec<String> = live_game.allies.iter().map(|p| p.summoner_name.clone()).collect();
                                    let enemy_names: Vec<String> = live_game.enemies.iter().map(|p| p.summoner_name.clone()).collect();
                                    let champions: std::collections::HashMap<String, i64> = live_game.allies.iter()
                                        .chain(live_game.enemies.iter())
                                        .map(|p| (p.summoner_name.clone(), p.champion_id))
                                        .collect();
                                    let (timeline, deaths) = lcu::compute_gold_timeline(&live_data.snapshots, &ally_names, &enemy_names, &champions);
                                    stats.gold_timeline = timeline;
                                    stats.death_events = deaths;
                                }
                            }
                        }
                        // No snapshots (app started mid-game, or Live Client
                        // Data never answered) means an empty chart. The LCU
                        // has the real timeline — try it now, and keep retrying
                        // below, since the match is indexed a few seconds after
                        // the game ends.
                        if stats.gold_timeline.is_empty() && stats.game_id > 0 {
                            match lcu::get_gold_timeline_for_game(&creds, stats.game_id).await {
                                Ok((timeline, deaths)) => {
                                    stats.gold_timeline = timeline;
                                    stats.death_events = deaths;
                                    log::info!("Gold timeline backfilled from LCU at post-game transition");
                                }
                                Err(e) => log::info!("Gold timeline not ready yet: {}", e),
                            }
                        }
                        stats.mistakes = detect_mistakes(&s);
                        timeline_backfill_tries = 0;
                        // Check the game against the active goal. The queue comes
                        // from the gameflow session, falling back to the one seen
                        // when the game started in case it is gone by EndOfGame.
                        if let Some(goal) = s.game_goal.clone() {
                            let queue_id = match lcu::get_current_queue(&creds).await.map(|(id, _)| id) {
                                Ok(id) if id > 0 => id,
                                _ => s.live_game.as_ref().map(|g| g.queue_id).unwrap_or(0),
                            };
                            let seen = s.goal_history.iter().any(|o| o.game_id == stats.game_id);
                            if GOAL_QUEUES.contains(&queue_id) && !seen {
                                if let Some(outcome) = evaluate_goal(&goal, &stats, queue_id) {
                                    log::info!("Goal {} {}: {} ({})", outcome.metric, outcome.target, outcome.value, if outcome.met { "met" } else { "missed" });
                                    s.goal_history.push(outcome);
                                    let excess = s.goal_history.len().saturating_sub(config::GOAL_HISTORY_MAX);
                                    s.goal_history.drain(..excess);
                                    save_config(&app_handle, &s);
                                }
                            }
                        }
                        if recorder::is_recording(&rec) {
                            let info = recording_info(&s, Some(&stats));
                            finish_recording(&rec, &app_handle, info);
                        }
                        s.post_game = Some(stats);
                        s.live_game = None; // Clean up after consuming snapshots
                        s.champion_id = None;
                        s.build = None;
                s.build_alternatives = None;
                s.matchup = None;
                s.counters.clear();
                        s.draft = None;
                        s.advice = None;
                        last_champion_id = 0;
                        last_draft_hash = 0;
                        let _ = app_handle.emit("app-state-changed", s.clone());
                        log::info!("Post-game stats loaded");
                    }
                    Err(e) => log::warn!("Failed to fetch post-game stats: {}", e),
                }
            } else {
                // Already in post-game. Retry the backfill until the LCU has
                // indexed the match, so the user does not have to leave and
                // re-open the game to see the chart.
                let pending = s.post_game.as_ref()
                    .map(|p| p.gold_timeline.is_empty() && p.game_id > 0)
                    .unwrap_or(false);
                if pending && timeline_backfill_tries < 15 {
                    timeline_backfill_tries += 1;
                    let game_id = s.post_game.as_ref().map(|p| p.game_id).unwrap_or(0);
                    if let Ok((timeline, deaths)) = lcu::get_gold_timeline_for_game(&creds, game_id).await {
                        if !timeline.is_empty() {
                            if let Some(ref mut pg) = s.post_game {
                                pg.gold_timeline = timeline;
                                pg.death_events = deaths;
                            }
                            let _ = app_handle.emit("app-state-changed", s.clone());
                            log::info!("Gold timeline backfilled after {} tries", timeline_backfill_tries);
                        }
                    }
                }
            }
        } else {
            let mut s = state.lock().await;
            // When viewing a past match, only interrupt for important phases
            if s.viewing_past_match {
                drop(s);
                continue;
            }
            if s.status != ConnectionStatus::Connected {
                s.status = ConnectionStatus::Connected;
                s.champion_id = None;
                s.champion_name = None;
                s.assigned_position = None;
                s.build = None;
                s.build_alternatives = None;
                s.matchup = None;
                s.counters.clear();
                s.draft = None;
                s.advice = None;
                s.post_game = None;
                // Keep live_game until post-game has consumed snapshots
                if s.live_game.as_ref().and_then(|lg| lg.live_data.as_ref()).map(|ld| ld.snapshots.is_empty()).unwrap_or(true) {
                    s.live_game = None;
                }
                s.game_mode = "classic".to_string();
                last_champion_id = 0;
                last_draft_hash = 0;
                timeline_backfill_tries = 0;
                // Refresh match history and ranked stats (delay for API indexing)
                drop(s);
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                let mut s = state.lock().await;
                if let Ok(history) = lcu::get_match_history(&creds).await {
                    set_match_history(&mut s, history);
                }
                if let Ok(ranked) = lcu::get_ranked_stats(&creds).await {
                    // Record LP if it changed
                    let should_record = s.ranked.as_ref()
                        .map(|old| old.lp != ranked.lp || old.tier != ranked.tier || old.rank != ranked.rank)
                        .unwrap_or(true);

                    if should_record && ranked.tier != "UNRANKED" {
                        let entry = config::LpEntry {
                            timestamp: std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_millis() as i64,
                            lp: ranked.lp,
                            tier: ranked.tier.clone(),
                            rank: ranked.rank.clone(),
                        };
                        s.lp_history.push(entry);
                        // Keep last 50 entries
                        if s.lp_history.len() > 50 {
                            s.lp_history = s.lp_history[s.lp_history.len()-50..].to_vec();
                        }
                        // Persist
                        save_config(&app_handle, &s);
                    }

                    s.ranked = Some(ranked);
                }
                let _ = app_handle.emit("app-state-changed", s.clone());
            }
        }
    }
}

#[tauri::command]
async fn apply_build_now(state: tauri::State<'_, SharedState>) -> Result<(), String> {
    let s = state.lock().await;
    let creds = lcu::read_lockfile().ok_or("League client not found")?;

    if let Some(ref build) = s.build {
        if let Some(ref runes) = build.runes {
            lcu::apply_runes(&creds, runes).await?;
        }
        if let Some([s1, s2]) = build.summoner_spells {
            lcu::apply_summoner_spells(&creds, s1, s2).await?;
        }
        if let (Some(sid), Some(cid)) = (s.summoner_id, s.champion_id) {
            lcu::apply_item_set(&creds, sid, cid, build).await?;
        }
        Ok(())
    } else {
        Err("No build available".to_string())
    }
}

#[tauri::command]
async fn select_build_option(
    category: String,
    index: usize,
    state: tauri::State<'_, SharedState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let mut s = state.lock().await;

    // Clone what we need from alternatives before mutating build
    let alts = s.build_alternatives.clone().ok_or("No alternatives available")?;

    let build = s.build.as_mut().ok_or("No build available")?;
    match category.as_str() {
        "runes" => {
            let opt = alts.runes.get(index).ok_or("Invalid rune index")?;
            build.runes = Some(opt.build.clone());
        }
        "spells" => {
            let opt = alts.summoner_spells.get(index).ok_or("Invalid spell index")?;
            build.summoner_spells = Some(opt.ids);
        }
        "items" => {
            let opt = alts.core_items.get(index).ok_or("Invalid item index")?;
            build.core_items = opt.ids.clone();
        }
        _ => return Err("Unknown category".to_string()),
    }

    let _ = app_handle.emit("app-state-changed", s.clone());

    // Re-apply if auto_apply
    if s.auto_apply {
        let creds = lcu::read_lockfile().ok_or("League client not found")?;
        let build = s.build.clone().unwrap();
        let summoner_id = s.summoner_id;
        let champion_id = s.champion_id;
        drop(s);

        if let Some(ref runes) = build.runes {
            if category == "runes" {
                let _ = lcu::apply_runes(&creds, runes).await;
            }
        }
        if let Some([s1, s2]) = build.summoner_spells {
            if category == "spells" {
                let _ = lcu::apply_summoner_spells(&creds, s1, s2).await;
            }
        }
        if category == "items" {
            if let (Some(sid), Some(cid)) = (summoner_id, champion_id) {
                let _ = lcu::apply_item_set(&creds, sid, cid, &build).await;
            }
        }
    }

    Ok(())
}

#[tauri::command]
async fn set_tts_enabled(
    enabled: bool,
    state: tauri::State<'_, SharedState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let mut s = state.lock().await;
    s.tts_enabled = enabled;
    let _ = app_handle.emit("app-state-changed", s.clone());
    save_config(&app_handle, &s);
    Ok(())
}

/// Changes one of the HUD settings that are not a position.
#[tauri::command]
async fn set_hud_option(key: String, value: serde_json::Value, state: tauri::State<'_, SharedState>, app_handle: tauri::AppHandle) -> Result<(), String> {
    if !["panel", "items", "gold", "spells", "tips", "tier"].contains(&key.as_str()) {
        return Err(format!("Unknown HUD option: {}", key));
    }
    let mut s = state.lock().await;
    let mut hud = serde_json::to_value(&s.hud).map_err(|e| e.to_string())?;
    hud[key] = value;
    s.hud = serde_json::from_value(hud).map_err(|e| e.to_string())?;
    let _ = app_handle.emit("app-state-changed", s.clone());
    save_config(&app_handle, &s);
    Ok(())
}

/// Shows the HUD for placing. Right-clicking the HUD saves the layout;
/// turning this off from the menu discards what was moved.
#[tauri::command]
async fn set_hud_editing(editing: bool, state: tauri::State<'_, SharedState>, app_handle: tauri::AppHandle) -> Result<(), String> {
    let mut s = state.lock().await;
    s.hud_editing = editing && s.hud_supported;
    let _ = app_handle.emit("app-state-changed", s.clone());
    Ok(())
}

#[tauri::command]
async fn set_match_found_notify(
    enabled: bool,
    state: tauri::State<'_, SharedState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let mut s = state.lock().await;
    s.match_found_notify = enabled;
    let _ = app_handle.emit("app-state-changed", s.clone());
    save_config(&app_handle, &s);
    Ok(())
}

#[tauri::command]
async fn set_flash_key(
    key: String,
    state: tauri::State<'_, SharedState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    if !matches!(key.as_str(), "auto" | "D" | "F" | "off") {
        return Err(format!("Invalid flash key: {}", key));
    }
    let mut s = state.lock().await;
    s.flash_key = key;
    orient_build_spells(&mut s);
    let _ = app_handle.emit("app-state-changed", s.clone());
    save_config(&app_handle, &s);
    Ok(())
}

/// Sets the per-game goal, or clears it when `metric` is None. Past outcomes
/// are kept either way; the lobby shows the ones for the active metric.
#[tauri::command]
async fn set_game_goal(
    metric: Option<String>,
    target: Option<f64>,
    state: tauri::State<'_, SharedState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let goal = match metric {
        None => None,
        Some(metric) => {
            if !config::GOAL_METRICS.contains(&metric.as_str()) {
                return Err(format!("Invalid goal metric: {}", metric));
            }
            let target = target.filter(|t| t.is_finite() && *t >= 0.0).ok_or("Invalid goal target")?;
            Some(config::GameGoal { metric, target })
        }
    };
    let mut s = state.lock().await;
    s.game_goal = goal;
    let _ = app_handle.emit("app-state-changed", s.clone());
    save_config(&app_handle, &s);
    Ok(())
}

#[tauri::command]
async fn speak(
    text: String,
    english: String,
    test: Option<bool>,
    state: tauri::State<'_, SharedState>,
) -> Result<(), String> {
    let s = state.lock().await;
    if s.tts_enabled || test == Some(true) {
        tts::speak(&text, &english, i18n::code(), &s.tts_voice);
    }
    Ok(())
}

/// Installed voices of the interface language.
#[tauri::command]
async fn list_voices() -> Result<Vec<tts::Voice>, String> {
    Ok(tts::voices(i18n::code()))
}

/// Emits `voice-download` with the percentage as it goes.
#[tauri::command]
async fn download_voice(voice: String, app_handle: tauri::AppHandle) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let shown = std::sync::atomic::AtomicU64::new(u64::MAX);
        return piper::download(&voice, |done, total| {
            let percent = done * 100 / total.max(1);
            if shown.swap(percent, std::sync::atomic::Ordering::Relaxed) != percent {
                let _ = app_handle.emit("voice-download", percent);
            }
        }).await;
    }
    #[cfg(not(target_os = "windows"))]
    { let _ = (voice, app_handle); Err("Not available on this system".into()) }
}

#[tauri::command]
async fn set_tts_voice(voice: String, state: tauri::State<'_, SharedState>, app_handle: tauri::AppHandle) -> Result<(), String> {
    let mut s = state.lock().await;
    s.tts_voice = voice;
    let _ = app_handle.emit("app-state-changed", s.clone());
    save_config(&app_handle, &s);
    Ok(())
}

#[tauri::command]
async fn get_language(state: tauri::State<'_, SharedState>) -> Result<String, String> {
    Ok(state.lock().await.language.clone())
}

/// `reload` makes both windows load again in the new language.
#[tauri::command]
async fn set_language(language: String, reload: bool, state: tauri::State<'_, SharedState>, app_handle: tauri::AppHandle) -> Result<(), String> {
    if !i18n::LANGUAGES.contains(&language.as_str()) { return Err(format!("Unknown language: {}", language)); }
    let mut s = state.lock().await;
    i18n::set(&language);
    if s.language != language { s.tts_voice.clear(); }
    s.language = language;
    let _ = app_handle.emit("app-state-changed", s.clone());
    save_config(&app_handle, &s);
    if reload { let _ = app_handle.emit("language-changed", ()); }
    Ok(())
}

#[tauri::command]
async fn pick_champion(champion_id: i64) -> Result<(), String> {
    let creds = lcu::read_lockfile().ok_or("League client not found")?;
    let session = lcu::get_champ_select_session(&creds).await?;

    // Log all actions for debugging
    for (gi, group) in session.actions.iter().enumerate() {
        for action in group {
            if action.actor_cell_id == session.local_player_cell_id {
                log::info!(
                    "My action[{}]: id={} type={} champ={} completed={} inProgress={}",
                    gi, action.id, action.action_type, action.champion_id, action.completed, action.is_in_progress
                );
            }
        }
    }

    let action_id = lcu::find_my_action(&session, "pick")
        .ok_or("No active pick action — it's not your turn to pick")?;

    lcu::select_champion(&creds, action_id, champion_id).await
}

#[tauri::command]
async fn ban_champion(champion_id: i64) -> Result<(), String> {
    let creds = lcu::read_lockfile().ok_or("League client not found")?;
    let session = lcu::get_champ_select_session(&creds).await?;

    for (gi, group) in session.actions.iter().enumerate() {
        for action in group {
            if action.actor_cell_id == session.local_player_cell_id {
                log::info!(
                    "My ban action[{}]: id={} type={} champ={} completed={} inProgress={}",
                    gi, action.id, action.action_type, action.champion_id, action.completed, action.is_in_progress
                );
            }
        }
    }

    let action_id = lcu::find_my_action(&session, "ban")
        .ok_or("No active ban action — it's not your turn to ban")?;

    lcu::select_champion(&creds, action_id, champion_id).await
}

#[derive(serde::Serialize)]
struct PlayerProfile {
    name: String,
    rank: String,
    matches: Vec<models::MatchHistoryEntry>,
}

#[tauri::command]
async fn view_player_profile(puuid: String) -> Result<PlayerProfile, String> {
    let creds = lcu::read_lockfile().ok_or("League client not found")?;
    let c1 = creds.clone();
    let c2 = creds.clone();
    let p1 = puuid.clone();
    let p2 = puuid.clone();

    let (name, rank, matches) = tokio::join!(
        lcu::get_summoner_name_by_puuid(&c1, &p1),
        lcu::get_player_rank(&c2, &p2),
        lcu::get_player_match_history(&creds, &puuid),
    );

    Ok(PlayerProfile {
        name,
        rank,
        matches: matches.unwrap_or_default(),
    })
}

#[tauri::command]
async fn view_match_details(
    game_id: i64,
    state: tauri::State<'_, SharedState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let creds = lcu::read_lockfile().ok_or("League client not found")?;
    let stats = lcu::get_match_details(&creds, game_id).await?;

    let mut s = state.lock().await;
    s.post_game = Some(stats);
    s.status = models::ConnectionStatus::PostGame;
    s.viewing_past_match = true;
    let _ = app_handle.emit("app-state-changed", s.clone());
    Ok(())
}

/// All matchup notes, keyed "{myChampionId}:{enemyChampionId}".
#[tauri::command]
async fn get_matchup_notes(app_handle: tauri::AppHandle) -> Result<std::collections::HashMap<String, String>, String> {
    Ok(config::load(&app_handle).matchup_notes)
}

/// Saves (or, when blank, deletes) the note for one matchup. Returns the
/// updated map so the frontend never has to merge it itself.
#[tauri::command]
async fn set_matchup_note(
    champion_id: i64,
    enemy_champion_id: i64,
    text: String,
    app_handle: tauri::AppHandle,
) -> Result<std::collections::HashMap<String, String>, String> {
    if champion_id <= 0 || enemy_champion_id <= 0 {
        return Err("Invalid champion".to_string());
    }
    let text: String = text.trim().chars().take(1000).collect();
    let key = matchups::note_key(champion_id, enemy_champion_id);
    let mut cfg = config::load(&app_handle);
    if text.is_empty() {
        cfg.matchup_notes.remove(&key);
    } else {
        cfg.matchup_notes.insert(key, text);
    }
    config::save(&app_handle, &cfg);
    Ok(cfg.matchup_notes)
}

/// The player's own record with a champion against an enemy champion, from
/// the match history already loaded into state.
#[tauri::command]
async fn get_matchup_record(
    champion_id: i64,
    enemy_champion_id: i64,
    state: tauri::State<'_, SharedState>,
) -> Result<models::MatchupRecord, String> {
    let creds = lcu::read_lockfile().ok_or("League client not found")?;
    let history = state.lock().await.match_history.clone();
    Ok(matchups::record(&creds, &history, champion_id, enemy_champion_id).await)
}

#[tauri::command]
async fn swap_aram_bench(champion_id: i64) -> Result<(), String> {
    let creds = lcu::read_lockfile().ok_or("League client not found")?;
    lcu::swap_bench_champion(&creds, champion_id).await
}

#[tauri::command]
async fn back_to_lobby(
    state: tauri::State<'_, SharedState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let mut s = state.lock().await;
    s.status = models::ConnectionStatus::Connected;
    s.post_game = None;
    s.viewing_past_match = false;
    let _ = app_handle.emit("app-state-changed", s.clone());
    Ok(())
}

#[tauri::command]
async fn set_overlay_position(
    position: String,
    state: tauri::State<'_, SharedState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    state.lock().await.overlay_position = position.clone();
    if position == "off" {
        show_overlay(&app_handle, false);
        return Ok(());
    }
    if position == "panel" { return Ok(()); } // follows the panel, see overlay_loop
    if let Some(window) = app_handle.get_webview_window("overlay") {
        let scale = window.scale_factor().unwrap_or(1.0);
        let monitor = window.current_monitor()
            .map_err(|e| format!("Failed to get monitor: {}", e))?
            .ok_or("No monitor found")?;
        let screen = monitor.size();
        let ow = (320.0 * scale) as i32 + 20;
        let oh = (260.0 * scale) as i32 + 20;
        let margin = (10.0 * scale) as i32;
        let sw = screen.width as i32;
        let sh = screen.height as i32;
        let (x, y) = match position.as_str() {
            "top-left" => (margin, margin),
            "top-right" => (sw - ow, margin),
            "bottom-left" => (margin, sh - oh),
            "bottom-right" => (sw - ow, sh - oh),
            "center" => (sw / 2 - ow / 2, sh / 2 - oh / 2),
            _ => (margin, margin),
        };
        window.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(x, y)))
            .map_err(|e| format!("Failed to set position: {}", e))?;
    }
    Ok(())
}

fn show_overlay(app_handle: &tauri::AppHandle, visible: bool) {
    let Some(window) = app_handle.get_webview_window("overlay") else { return };
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() { hud_windows::set_overlay_visible(hwnd, visible); }
    #[cfg(not(windows))]
    let _ = if visible { window.show() } else { window.hide() };
}

/// Monitors TAB key and shows/hides the overlay window during in-game.
async fn overlay_loop(state: SharedState, app_handle: tauri::AppHandle) {
    // Try to initialize keyboard listener — may fail without accessibility permission
    #[cfg(not(windows))]
    let device_state = match std::panic::catch_unwind(device_query::DeviceState::new) {
        Ok(ds) => ds,
        Err(_) => {
            log::warn!("Overlay disabled: could not access keyboard. On macOS, grant Accessibility permission in System Settings > Privacy & Security > Accessibility, then restart the app.");
            return; // Exit overlay loop — overlay won't work without keyboard access
        }
    };
    log::info!("Overlay keyboard listener active");
    // Before it is ever shown: changing it later would restyle a live window.
    if let Some(window) = app_handle.get_webview_window("overlay") {
        let _ = window.set_ignore_cursor_events(true);
    }
    let mut was_visible = false;
    #[cfg(windows)]
    let mut checked = std::time::Instant::now();

    loop {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        #[cfg(windows)]
        if checked.elapsed() >= std::time::Duration::from_secs(1) {
            checked = std::time::Instant::now();
            if let Some(fullscreen) = hud_windows::game_fullscreen() {
                let mut s = state.lock().await;
                if s.game_fullscreen != fullscreen {
                    s.game_fullscreen = fullscreen;
                    let _ = app_handle.emit("app-state-changed", s.clone());
                }
            }
        }

        let (is_in_game, overlay_off) = {
            let s = state.lock().await;
            (s.status == ConnectionStatus::InGame, s.overlay_position == "off" || (cfg!(windows) && !s.hud.tips))
        };

        if overlay_off || !is_in_game {
            if was_visible {
                show_overlay(&app_handle, false);
                let _ = app_handle.emit("overlay-visible", false);
                was_visible = false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            continue;
        }

        #[cfg(windows)]
        let tab_pressed = hud_windows::tab_down();
        #[cfg(not(windows))]
        let tab_pressed = {
            use device_query::{DeviceQuery, Keycode};
            device_state.get_keys().contains(&Keycode::Tab)
        };

        if tab_pressed && !was_visible {
            let _ = app_handle.emit("overlay-visible", true);
            #[cfg(windows)]
            if state.lock().await.overlay_position == "panel" {
                if let Some(hwnd) = app_handle.get_webview_window("overlay").and_then(|w| w.hwnd().ok()) { hud_windows::place_overlay(hwnd); }
            }
            show_overlay(&app_handle, true);
            was_visible = true;
        } else if !tab_pressed && was_visible {
            show_overlay(&app_handle, false);
            let _ = app_handle.emit("overlay-visible", false);
            was_visible = false;
        }
    }
}

/// The hidden overlay window would keep the process alive after the player
/// closes the app, one more copy each time it is opened again.
fn quit_with_main_window(window: &tauri::Window, event: &tauri::WindowEvent) {
    if window.label() != "main" || !matches!(event, tauri::WindowEvent::Destroyed) { return; }
    let app = window.app_handle().clone();
    std::thread::spawn(move || {
        let rec = app.state::<recorder::SharedRecorder>().inner().clone();
        if recorder::is_recording(&rec) {
            let info = recording_info(&app.state::<SharedState>().blocking_lock(), None);
            let _ = recorder::finish(&rec, info);
        }
        app.exit(0);
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_logger::init();

    let state: SharedState = Arc::new(Mutex::new(AppState::default()));

    let builder = tauri::Builder::default()
        // Must be the first plugin.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .on_window_event(quit_with_main_window)
        .manage(recorder::SharedRecorder::default())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init());
    // macOS notifies through osascript (see `notify`); Windows uses the plugin.
    #[cfg(target_os = "windows")]
    let builder = builder.plugin(tauri_plugin_notification::init());
    builder
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            get_state,
            set_auto_apply,
            set_region,
            apply_build_now,
            select_build_option,
            pick_champion,
            ban_champion,
            view_player_profile,
            view_match_details,
            back_to_lobby,
            swap_aram_bench,
            set_overlay_position,
            set_tts_enabled,
            set_hud_option,
            set_hud_editing,
            set_match_found_notify,
            set_flash_key,
            set_game_goal,
            speak,
            list_voices,
            download_voice,
            set_tts_voice,
            get_language,
            set_language,
            list_capture_windows,
            set_record_games,
            list_recordings,
            set_recording_kept,
            delete_recording,
            open_recordings_folder,
            export_clip,
            reveal_clip,
            open_screen_recording_settings,
            get_matchup_notes,
            set_matchup_note,
            get_matchup_record,
        ])
        .setup(|app| {
            #[cfg(target_os = "windows")]
            if let Ok(dir) = app.path().app_local_data_dir() { piper::set_dir(dir.join("voices")); }
            // A crash or forced quit mid-game leaves a video with no metadata.
            let rec_dir = recorder::recordings_dir(app.handle());
            std::thread::spawn(move || recorder::recover_orphans(&rec_dir));
            // Load persisted preferences
            let cfg = config::load(app.handle());
            let state = app.state::<SharedState>();
            {
                let mut s = tauri::async_runtime::block_on(state.lock());
                s.region = cfg.region;
                s.auto_apply = cfg.auto_apply;
                s.tts_enabled = cfg.tts_enabled;
                s.tts_voice = cfg.tts_voice;
                i18n::set(&cfg.language);
                s.language = cfg.language;
                s.record_games = cfg.record_games;
                s.match_found_notify = cfg.match_found_notify;
                s.recording_permission = recorder::has_permission();
                s.flash_key = cfg.flash_key;
                s.hud = cfg.hud;
                // lp_history stays empty until the watcher learns the active
                // puuid; at that point we hydrate from the right bucket.
                s.lp_history = vec![];
            }

            // Spawn auto-reconnect watcher
            let state_clone = Arc::clone(&*app.state::<SharedState>());
            let app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                watcher_loop(state_clone, app_handle).await;
            });

            // Spawn overlay keyboard listener (TAB hold-to-show)
            let overlay_state = Arc::clone(&*app.state::<SharedState>());
            let overlay_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                overlay_loop(overlay_state, overlay_handle).await;
            });

            // Native HUD, and the item prices its gold comparison needs
            tauri::async_runtime::spawn(hud::load_catalog());
            #[cfg(windows)]
            hud_windows::spawn(Arc::clone(&*app.state::<SharedState>()), app.handle().clone());

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
