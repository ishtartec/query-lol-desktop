# QueryLoL Desktop

A desktop companion app for League of Legends that auto-configures optimal builds, provides counter-based pick/ban suggestions, real-time in-game tracking, and post-game analysis — all in real time.

Built with **Tauri** (Rust) + **React** (TypeScript). Lightweight (~15MB), no Overwolf, no Electron. Optionally records your games and lets you jump straight to every kill, death and objective.

**🌐 Website:** https://ishtartec.github.io/query-lol-desktop/ · **⬇️ [Download latest release](https://github.com/victorcarmo2003/query-lol-desktop/releases/latest)**

> Fork of [ishtartec/query-lol-desktop](https://github.com/ishtartec/query-lol-desktop) with a native in-game panel, enemy spell timers and a pick advisor.

---

## Screenshots

### Champion Select — Everything on One Screen
Auto-applied runes, spells, skills and items the moment you pick, in one build card with the alternatives as chips. Your team's column shows a lane verdict per ally and your comp's strengths; the enemy's shows their damage split, situational items and ward timings.

![Champion select: build card, lane plan, your comp, enemy threats and vision](docs/screenshots/champ-select-build.png)

### Level-by-Level Plan
The matchup phases over an 18-level grid vs your lane opponent — per-level advantage from power curves, spike bonuses and ult strength, one action per level, and the details on hover.

![Level-by-level plan timeline](docs/screenshots/level-plan.png)

### Live Game
Real-time recommended build, gold diff, and a full scoreboard with player ranks, OTP and win-streak labels.

![Live game scoreboard and recommended build](docs/screenshots/live-game.png)

### In-Game Overlay (Windows)
The panel on the right stays on during the game: your CS per minute, gold per minute and KDA against the average of a rank at that minute of the game, the next items with the gold still missing (they follow what you already bought and whether the enemies deal more physical or magic damage), and the item gold of every lane. Holding TAB adds the level plan under it.

![The overlay over a game, next to the scoreboard](docs/screenshots/overlay-in-game.png)

<img src="docs/screenshots/overlay-panel.png" alt="Stats panel with rank average, next items and lane gold, above the level plan" width="380"> <img src="docs/screenshots/overlay-settings.png" alt="In-game settings with a switch per part and the rank to compare with" width="372">

### Post-Game Analysis
The recording of the game you just played, ready to watch from your best moment, above the full scoreboard for both teams — damage, KP, CS, vision and gold per player, with the best in each team marked in gold, plus MVP and multikill badges.

![Post-game recording card and scoreboard for both teams](docs/screenshots/post-game.png)

Below it: the gold-advantage curve with the win probability and every kill and death, what your damage ran into (here 72% physical into 136 average armor, 58% of it absorbed), and a role-adjusted performance breakdown (vs Gold BOTTOM) across KDA, CS/min, gold/min, vision/min, damage share and kill participation.

![Gold advantage, damage profile and role-adjusted performance](docs/screenshots/post-game-analysis.png)

### Game Recording & Review
Every game recorded in the background. The review player puts your kills, deaths, assists and objectives on a timeline over the gold-lead curve, so one click takes you 8 seconds before any of them.

![Recording review player with key moments over the gold-lead curve](docs/screenshots/recording-player.png)

### Home Dashboard
Today's recap, your champion pool per role (core, practice, consider dropping), LP progress, role-aware areas to improve (benchmarked against your rank and detected position), your recordings library and recent match history.

![Home dashboard with role-aware improvement panel and LP progress](docs/screenshots/home-dashboard.png)

---

## Features

### Auto-Detection & Connection
- Automatically detects the League of Legends client via LCU (League Client Update)
- **Windows and macOS** support with automatic lockfile and process detection
- Displays summoner name, ranked tier, rank, and LP on connection
- Supports 11 regions: EUW, NA, KR, EUNE, BR, LAS, LAN, OCE, TR, RU, JP
- Persistent configuration saved to disk (region, toggles, LP history)

### Champion Select — Builds
- Fetches optimal builds from OP.GG the moment you pick a champion
- **Auto-apply runes** — writes a full rune page (primary tree, secondary tree, stat shards)
- **Auto-apply summoner spells** — sets the recommended spell pair
- **Auto-apply item sets** — creates a custom item set with starter items, boots, and core build
- **Alternative builds** — up to 3 options per category (runes, spells, items) with win rate and pick rate, switchable via tabs
- **Matchup-adjusted build** — OP.GG's default build is an average over every game against every opponent. Once your lane opponent is known, QueryLoL also fetches the build filtered to that exact matchup and adjusts boots, starter, keystone and core items where players clearly build differently. Malphite into Sylas swaps Sunfire Aegis for Hollow Radiance (picked in 3% of all Malphite games but 73% against Sylas) and Plated Steelcaps for Mercury's Treads. A "vs" card lists each shift with both shares, and auto-apply re-applies the adjusted build. A change needs a shift of at least 10 points that is also well outside sampling noise, on matchups with 500+ games, because the matchup's most-played build often flips by chance. Top, jungle and mid only: across 48 measured matchups, bot-lane builds did not change with the lane opponent
- **Skill order** — color-coded priority (Q/W/E/R) plus the full level-by-level order for levels 1-15, with evolution badges on the levels where champions like Kha'Zix pick one
- **Ability details** — hover any skill pip for that ability's in-game preview clip, name, description, and per-rank cooldown / cost / range
- **Item & rune tooltips** — hover any icon to see name, description, and gold cost
- Manual "Apply" button when auto-apply is disabled

### Champion Select — Drafting Intelligence
- **Pick advisor** — says when a champion you know struggles into your lane opponent and which other one of yours does better, next to the best counters and the strongest picks of the patch. Uses your client mastery and recent games, the matchup win rate (blended with each champion's average when there are few games), and what your team is missing. Numbers come from OP.GG at your own rank, worldwide. The headline is always one of your champions when you have any for the lane, and rare picks carried by specialists are discounted. Only lists champions you can pick. Before the enemy laner shows up it works against the most common ones; enemy lanes the client hides are estimated from where each champion is usually played
- **Ban suggestions** — top ban candidates for your position with win rate and pick rate, one-click ban
- **Matchup win rates** — per-enemy win rate badges (green = favorable, red = unfavorable). Falls back to a curve-based estimate (italic, dashed border, `~XX%`) when OP.GG has no per-matchup data
- **Team composition callouts** — analyzes your team's traits (engage / frontline / peel / scaling / burst) and surfaces strengths and gaps as color-coded callouts
- **All-lanes matchup prediction** — per-position FAVORED/EVEN/UNFAVORED verdict for every ally-vs-enemy pairing with early/late game deltas
- **Trinket recommendation** — yellow / sweeping / blue ward suggested by your role + invisible threats + ranged poke detection
- **Build style labels** — runes/spells/items alternative tabs labeled `Popular` (highest pick rate) or `Best WR` (highest win rate) so you can pick by style
- **Ward placement tips** — timeline of suggested ward spots (0:30, 3:00, 5:30…) for your role, adjusted by the enemy jungler's archetype (ganker / farmer / invader)
- **Matchup analysis by level** — phase-by-phase power comparison (early/mid/late) with actionable tips like "avoid trades level 1-3" or "power spike at level 6"
- **Level-by-level plan** — 18-level timeline vs your lane opponent with a contextual action per level (e.g. "Lvl 3 trade", "All-in con R", "Farm lado opuesto", "R2 + obj"). Calculates per-level advantage from power curves + spike bonuses + ult-strength comparison, laid out as a 9×2 grid under the matchup phases, with spike levels marked and each level edged green where you are ahead and red where you should play safe. Full coverage for all 172 champions. Hover any level to see a coach-style tip in the detail card
- **Matchup notebook** — write your own note per matchup ("vs Leona: don't fight at level 2, wait for her E") and it shows under the lane plan the next time you meet that champion; your own record against them from your recent games sits next to the matchup win rate (games, W-L, KDA; in your lane when the role matches, otherwise labelled as games where they were on the enemy team). The note is shown again on the post-game screen. Notes are stored locally in the app's config
- **Damage composition** — AD/AP split bar for both teams, with warnings for heavy one-type compositions
- **Adaptive item recommendations** — situational items based on enemy comp (antiheal, MR stacking, armor, anti-shield), drawn from the items your champion actually builds according to OP.GG. Jinx gets Mortal Reminder and Mercurial Scimitar, never Spirit Visage
- **Game prediction** — team-vs-team analysis with early/late game phase scores and a strategy tip
- **One-click pick/ban** — click any recommendation or ban suggestion to hover it in the client; you lock it in yourself
- **Full draft visualization** — ally/enemy picks, bans, and positions with role icons displayed in a 3-column layout
- **ARAM bench** — shows available bench champions sorted by ARAM win rate, click to swap

### Lobby
- **Daily summary** — games played today, W/L, winrate, current streak, LP net, best KDA of the day, and total time played. Time turns yellow >3h and red >5h with a "consider a break" hint
- **Tilt gate** — after 3+ ranked losses in under 2 hours, a soft banner shows your personal historic winrate after a 3-loss streak (e.g. "drops from 48% to 31%") to encourage a break
- **Champion pool** — for your main role(s) on Summoner's Rift, sorts your own champions into *Core* (at or above your average on that role with a winning record), *Practice* (promising, few games) and *Consider dropping* (clearly below your own average). Each champion is scored against your average on the role — KDA, CS, gold and damage per minute (vision instead of CS and damage for supports) — with honest sample sizes: 6+ games for Core or Consider dropping, 3–5 for Practice, and dropping only when the gap is larger than normal game-to-game variation. ARAM, other laneless modes and the Practice Tool stay out
- **Improvement priorities** — top 3 areas to improve based on your ranked history vs elo benchmarks, with visual bars and actionable advice
- **Goal per game** — pick one goal (deaths ≤ N, CS/min, vision score/min, kill participation or damage share ≥ N) with a target suggested from your own recent average for your main role. Every ranked or normal game is checked against it after the game ("Goal ≤ 5 deaths · 3 ✓"), and the lobby shows the last 7 days: games, how many met, and the metric's trend against the target
- **Match history** — recent games with champion icon, result, KDA, duration, and relative timestamps
- **Mode filters** — filter by All, Ranked, Normal, or ARAM
- **Practice Tool excluded** — Practice Tool games appear in the history marked "P" but never count towards win rate, streaks, the daily summary or improvement stats
- **Recordings library** — your recorded games with disk usage, a Kept tab, and Watch / Keep / Delete on each (delete can be undone for a few seconds)
- **Champion filter** — filter match history by your top 5 most-played champions
- **Win/loss stats** — win rate percentage and current win/loss streak detection
- **LP progress chart** — SVG line chart tracking LP changes over time (up to 50 data points) with bezier curves and color-coded gains/losses
- **Champion stats bar** — top 5 champions by games played with win rate badges
- **Hero splash background** — dynamic background using your most-played champion's splash art

### Live Game
- **Team compositions** — blue vs red side with champion icons and summoner names, sorted by lane (top → jungle → mid → bot → support)
- **Player ranks** — rank emblems and tier text for every player in the match
- **Player labels** — positive badges only: OTP, Win Streak, High WR. Riot's policy rules out labels that cast a player in a negative light, so there are no loss-streak, tilted, first-time or smurf flags
- **Ranked stats** — W/L record, win rate, and current win streak
- **Champion proficiency** — games played, win rate, and KDA on the picked champion
- **Real-time scoreboard** — live KDA, CS, level, and current items for all players (via Live Client Data API)
- **Gold tracker** — team gold bar with total gold comparison (unspent + item value)
- **Lane matchup gold diff** — per-position gold comparison between matched lane opponents
- **Summoner spell display** — all 10 players show their summoner spells (Flash, Ignite, TP, etc.). Localized LoL clients supported via internal spell-key matching
- **Spell cooldown tracker** — click enemy summoner spells to start countdown timers (Flash 5:00, TP 6:00, etc.), click again to cancel
- **Power spike alerts** — "Enemy completed [item]" when enemies buy key items
- **Real-time recommended build panel** — full build sequence (boots + 4 core items) with owned/next/future states, conic-gradient progress ring on the next item, gold-needed counter, and a "READY" pulse when affordable. The same strip is mirrored compactly in the overlay
- **Threat-response suggestion** — after 8:00 game time, weighs each enemy's threat (KDA × level × gold-vs-baseline) and surfaces one situational defensive item per role (Maw, Force of Nature, Randuin's Omen, Mercury's Treads, Mortal Reminder…). All five branches — antiheal, magic resist, armor, tenacity, anti-shield — are scored by what share of the enemy team the threat represents and the strongest wins, so the advice tracks the game instead of always landing on the same item. Skips the suggestion when you already own coverage
- **Penetration advisor** — reads the enemy team's *actual* resistances (champion base + level growth + the magic resist / armor on the items they are holding right now) and tells you exactly how much damage a penetration item would unlock: `Void Staff +23% dmg · 3 enemies stacking MR · avg MR 92 absorbs 48% of your damage`. The figure is arithmetic, not a guess — the `100/(100+R)` multiplier does not depend on ability ratios. Shown in the main window and as a badge on the overlay build strip
- **Anti-shield hint** — separate from the threat item, because Serpent's Fang counters a mechanic rather than replacing a resistance. Fires when two or more enemies are actively enabling (shielding allies while building utility rather than damage, read from their live items)
- **Build alternatives with WR labels** — top-3 alternative core paths (≥50 games), sorted by WR%, with item icons + game count. Hides the path that matches your current recommendation
- **Objective timers** — Baron buff (3:00), Elder Dragon buff (2:30), and Dragon Soul tracking with countdown and team indicator
- **Objective spawn windows** — Drake / Voidgrubs / Herald / Baron next-spawn chips when ≤90s, urgent pulse at ≤30s, dashed border indicating the team that took the last instance. Season 2026 timings (Drake 5:00, Voidgrubs 8:00 single, Herald 15:00 single, Baron 20:00 with 6:00 respawn)
- **Objective feed** — dragons, baron, herald, turrets, inhibitors, and multikills with timestamps
- **Death timer prediction** — when an enemy dies, computes expected respawn from the official BRW table per level + post-15min time factor. Shows `💀 MID 28s` countdown until they're back
- **Recall optimizer** — checks your current gold against the next reachable item from your build. Shows `1300g Lost Chapter` or pulses gold with `B Lost Chapter` when you can afford it
- **Wave state advisor** — during lane phase, recommends an action based on your CS diff vs lane opponent: *Push prio · roam* / *Push wave* / *Hold wave* / *Last-hit safe* / *Freeze cerca torre*
- **Vision target advisor** — compares your ward score against the Gold-elo benchmark for your role (SUP 1.5/min, JNG 0.9/min, others 0.6/min). Soft red warning when you're <70% of target
- **Voice cues (TTS)** — optional audio alerts for time-critical events that you can't see in the visual overlay during play. Spoken in the interface language with any voice installed in Windows, chosen in the settings menu with a button to hear it; or with a free human-sounding voice ([Piper](https://github.com/rhasspy/piper), offline, ~60 MB) the app downloads when you pick it; Portuguese and Spanish also have Alpha, a Japanese voice with a strong accent ([Kokoro](https://huggingface.co/hexgrad/Kokoro-82M), recorded cues without names); in English when there is no voice for that language (macOS uses `say`). Currently speaks:
  - *"Caitlyn completed Wit's End"* when an enemy buys a ≥2500g item (60s cooldown per item)
  - *"Recall ready, Lost Chapter"* when you can afford a key item (90s cooldown)
  - *"Place wards"* every 3 minutes if your vision score is <50% of target
  - *"Drake spawning in 30 seconds"* — once per spawn instance for Drake / Voidgrubs / Herald / Baron
- **Live stats panel** (Windows) — always-on, click-through: CS/min, estimated gold/min and KDA against the average of your rank (or any rank you pick) for your role, the next items to buy with the gold still missing, and the item gold of every lane matchup. Drawn natively, without a webview
- **Spell timers on the scoreboard** (Windows) — hold TAB and click an enemy spell to time it, right-click to cancel. Times count the enemy's boots and, for Teleport, their level; a "?" means the spell may already be back if they have Cosmic Insight or, for a top laner's Teleport, have just finished the lane quest, which the game does not show. Click again when they use a spell while only the "?" is left: that proves the rune, and their timers are exact for the rest of the match. The click still reaches the game, so its own chat ping works. Line the boxes up once with Settings → On-screen layout → Place. The gear that shows on the left with TAB turns each part on or off without leaving the game. Needs the game in borderless mode
- **In-game overlay** — hold TAB to show a compact overlay with all the above plus lane gold diffs, objective timers, and a **5-level plan preview** (current level + next 4 with actions, advantage, and spike warnings). Borderless windowed mode, configurable position
- **Player profiles** — click any player to view their match history in an overlay

### Post-Game Analysis
- **Full scoreboard** — all 10 players with comprehensive stats and position icons
- **KDA** — kills, deaths, assists with computed KDA ratio (or "Perfect" for 0 deaths)
- **Damage & damage share** — total damage with proportional bar, damage percentage of team total
- **Kill participation** — percentage of team kills involved in
- **CS & vision score** — with ward placement and ward kill breakdown on hover
- **Gold earned** — formatted with "k" suffix
- **Performance highlighting** — the best damage, KP, CS, vision and gold in each team are marked in gold; raw numbers stay neutral so wins and losses read from the outcome, not from a sea of red and green
- **MVP badge** — awarded to the top performer based on a composite score
- **Multikill badges** — triple, quadra, and penta kill indicators
- **Final items** — complete end-game item build for each player with tooltips
- **Gold advantage timeline** — SVG chart of gold diff over time with a win probability curve overlaid, a labelled gold axis, and final / peak / win% figures in the header. Hover any point for the exact gold diff and win chance at that minute; death markers name the champion and the gold swing around their death. Works for any match in your history, not only games the app watched live
- **Elo comparison** — your CS/min, vision/min, KDA, damage share, KP, and gold/min compared against your rank's average with percentage deltas
- **Performance by phase** — CS/min, gold/min, and KDA broken down by early (0-14m), mid (14-25m), and late (25m+) game phases
- **Damage profile** — two cards: what you dealt (physical / magic / true split, the enemy team's real resistances, and how much of your damage they absorbed after your own penetration) and what you took (the incoming split, your finished armor and MR, total mitigated). Flags a genuine mismatch, e.g. 92% magic damage into a team averaging 190 MR with no penetration bought — and stays quiet when you are not the damage source
- **Mistakes to review** — up to five verifiable slips from your own game, most costly first, under one takeaway sentence: dying with 1,300+ gold unspent, a first death before 3:00, dying again within a minute of respawning, two minutes or more without a last hit in lane, eight minutes or more without vision after 20:00. When the game was recorded, each one opens the video just before it happened (Summoner's Rift games the app watched live)
- **Player profiles** — click any player name to view their ranked info and match history

### Game Recording (macOS, Windows beta)
- **Automatic** — with *Record games* on (off by default), every game is recorded from the loading screen to the end, Practice Tool included; a REC badge shows in the live game view
- **Review player** — the timeline sits over the gold-lead curve, with markers for your kills, deaths, assists, multikills, objectives and detected mistakes. Click a marker, a key moment in the side list, or a death on the post-game gold chart to jump 8 seconds before it. Speeds 0.5×–2×, keys ← → (moments), J / L (±5 s), Space
- **Clip export** — mark a start and an end (Set start / Set end, I / O, or ±10 s around the selected moment) and export it as an MP4 to your Downloads folder, ready to drop into Discord. The clip is copied without re-encoding, so it is instant and full quality; it starts on the keyframe up to 2 s before your mark
- **Post-game card** — Watch, Keep or Delete right after the game; it opens at your best moment
- **Library** — in the lobby, with disk usage, a Kept tab, delete with undo, and a Watch button on match history rows that were recorded
- **Storage** — 1080p60 H.264 at 6 Mbps with AAC audio, about 1.6 GB per 35-minute game, encoded on the GPU. The last 10 games are kept automatically; kept recordings are never deleted. Recording is skipped when less than 4 GB of disk is free. On macOS, if the app quits mid-game the video is still playable up to the last 10 seconds
- **macOS** — needs macOS 13 or later and the Screen Recording permission (asked when you turn it on)
- **Windows (beta)** — Windows Graphics Capture + Media Foundation. Records the game window with only the game's own audio, so voice chat and music stay out (Windows 10 2004 or later; older versions record all system audio). Use **Borderless** or **Windowed** display mode: exclusive Fullscreen may produce no video

### Settings (gear menu in the header)
- Region selector
- Auto-apply toggle
- Match found notification toggle (native notification when the ready check pops while QueryLoL is in the background; you still accept in the client)
- Interface language: Portuguese, English, Spanish, French or German. Covers the app, the in-game panel and the voice cues
- Voice cues toggle (TTS audio alerts during the game), and which voice reads them
- Record games toggle (macOS and Windows)
- Flash key (auto-detected from your recent games, or forced to D / F)
- Rank to compare your stats with (yours by default)
- Overlay position selector (Off / Under the stats panel (Windows) / Top-Left / Top-Right / Bottom-Left / Bottom-Right / Center)
- All settings persisted across sessions

### Auto-Update
- Checks for new versions on startup via GitHub Releases
- One-click update & restart from an in-app banner

---

## Download & Install

Pre-built binaries for **Windows** (.exe) and **macOS** (.dmg) are available from the [Releases](../../releases/latest) page; a release may carry only one of them.

### Windows

1. Download the `.exe` installer from the latest release
2. Run the installer — Windows SmartScreen will show a warning because the app is not code-signed yet
3. Click **"More info"** → **"Run anyway"** to proceed with the installation
4. Launch QueryLoL from the Start Menu or desktop shortcut
5. Set League of Legends to **Borderless** display mode (Settings → Video) for the in-game overlay to work. Game recording also needs Borderless or Windowed

### macOS

1. Download the `.dmg` from the latest release
2. Open the DMG and drag QueryLoL to Applications
3. On first launch, macOS may block the app. If you see "app is damaged", open Terminal and run:
   ```bash
   xattr -cr /Applications/QueryLoL.app
   ```
4. Open QueryLoL from Applications
5. To record games, turn on *Record games* and allow QueryLoL under System Settings → Privacy & Security → Screen Recording, then restart the app

### In-Game Overlay

During a match, hold **TAB** to show a compact overlay with gold diff, enemy KDA/items/spells, and objective timers. The overlay position can be configured from the settings menu (gear icon) (Under the stats panel on Windows, Top-Left, Top-Right, Bottom-Left, Bottom-Right, Center, or Off). Requires **Borderless** display mode in League of Legends.

---

## Tech Stack

| Layer | Technology |
|-------|-----------|
| Desktop runtime | [Tauri 2](https://tauri.app/) (Rust) |
| Frontend | React 19 + TypeScript |
| Build tool | Vite 7 |
| HTTP client | Reqwest (Rust) |
| Async runtime | Tokio (Rust) |
| Serialization | Serde (Rust) |
| Game recording | ScreenCaptureKit + AVAssetWriter (macOS), Windows Graphics Capture + Media Foundation + WASAPI (Windows) |

### Data Sources
- **Riot LCU** — local League client API for game state, summoner info, applying builds, match history
- **Riot Live Client Data** — real-time in-game stats (port 2999): KDA, CS, gold, items, game events
- **OP.GG API** — champion builds, counters, win rates, ban suggestions, pick recommendations, game predictions
- **Data Dragon** (Riot CDN) — champion/item/rune/spell metadata, icons, and descriptions
- **CommunityDragon** — rank emblems, stat shard icons, position icons

---

## Getting Started

### Prerequisites
- [Node.js 22](https://nodejs.org/) (current active LTS — ships with corepack)
- [Rust](https://www.rust-lang.org/tools/install)
- [Tauri prerequisites](https://tauri.app/start/prerequisites/)

`pnpm` is managed automatically via [corepack](https://nodejs.org/api/corepack.html) — the version is pinned in `package.json` (`packageManager` field). Enable it once:

```bash
corepack enable
```

### Development

```bash
# Install dependencies (corepack auto-pulls the pinned pnpm version)
pnpm install

# Run in development mode (launches Tauri + Vite dev server)
pnpm tauri dev
```

### Build

```bash
# Build for production
pnpm tauri build
```

### Release

```bash
# Bump version, commit, tag, and push (triggers CI build + GitHub Release)
./scripts/release.sh 0.14.0
```

---

## How It Works

1. **Watcher loop** — the Rust backend continuously polls for the League client process. Once detected, it reads the LCU lockfile to establish a connection.
2. **Phase detection** — polls the game phase every second (lobby, champ select, in-game, post-game) and reacts to transitions.
3. **Build fetching** — when you pick a champion in champ select, it fetches the optimal build from OP.GG for your champion + position + region. When the enemy laner is identified (by known position, or by which enemy OP.GG has the most games against you in that lane), it fetches the matchup-filtered build and adjusts the general one with the choices that shift significantly.
4. **Auto-apply** — writes runes, summoner spells, and item sets directly to the League client via LCU endpoints.
5. **Draft analysis** — as enemies are revealed, it calculates matchup win rates, power curves, damage composition, generates pick/ban recommendations, adaptive item suggestions, a game prediction, and an 18-level action plan against your lane opponent (combining interpolated power curves, per-champion spike levels, and ult-strength comparison).
6. **Live game data** — during a match, polls the Live Client Data API (port 2999) every second for real-time KDA, CS, gold, items, ward score, and game events. Records snapshots every 30s for post-game phase analysis.
7. **Live coaching engine** — heuristics derived from the polled data:
   - **Death timer**: official BRW (base respawn wait) table by level × post-15min time factor for accurate countdowns.
   - **Recall optimizer**: compares current gold against the next unowned item from your fetched OP.GG build.
   - **Vision benchmarks**: ward-score comparisons against role-specific Gold-elo averages.
8. **Voice cues** — `say` on macOS or Windows SAPI for time-critical audio alerts (enemy item completions, recall ready, objective spawns, vision reminders). Throttled with per-event cooldowns.
9. **Overlay** — a second transparent window (hold TAB) shows compact live game info on top of the game (Windows borderless windowed).
10. **Post-game analysis** — computes gold timeline, death impacts, per-phase stats, and elo comparison from collected snapshots.
11. **Game recording** — when the game window appears, it is captured and hardware-encoded to MP4 next to a JSON file with the key moments, gold timeline and the offset between video time and game time, so every marker lands on the right frame.
12. **State sync** — the backend emits `app-state-changed` events to the React frontend, which re-renders reactively.

---

## Disclaimer

QueryLoL Desktop is not endorsed by Riot Games and does not reflect the views or opinions of Riot Games or anyone officially involved in producing or managing Riot Games properties. Riot Games and all associated properties are trademarks or registered trademarks of Riot Games, Inc.

## License

[MIT](LICENSE)
