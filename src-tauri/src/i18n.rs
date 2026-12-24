//! The few texts drawn or shown by the backend itself (in-game panel,
//! notifications). Everything else is translated by the frontend, which also
//! chooses the language: see src/i18n.ts.

use std::sync::atomic::{AtomicUsize, Ordering};

pub const LANGUAGES: [&str; 5] = ["pt", "en", "es", "fr", "de"];
static CURRENT: AtomicUsize = AtomicUsize::new(1);

/// Unknown codes fall back to English.
pub fn set(code: &str) {
    CURRENT.store(LANGUAGES.iter().position(|l| *l == code).unwrap_or(1), Ordering::Relaxed);
}

pub fn code() -> &'static str { LANGUAGES[CURRENT.load(Ordering::Relaxed)] }

/// (decimal, thousands) separators.
pub fn separators() -> (char, char) {
    match code() { "en" => ('.', ','), "fr" => (',', '\u{202F}'), _ => (',', '.') }
}

/// Same order as `LANGUAGES`; `{}` marks where a value goes.
pub type Text = [&'static str; 5];

pub fn t(text: Text) -> &'static str { text[CURRENT.load(Ordering::Relaxed)] }

pub const MATCH_FOUND: Text = ["Partida encontrada: aceite no cliente", "Match found: accept in the client", "Partida encontrada: acéptala en el cliente",
    "Partie trouvée : acceptez dans le client", "Spiel gefunden: im Client annehmen"];
pub const SELECT_STARTED: Text = ["A seleção de campeões começou!", "Champion select has started!", "¡Empezó la selección de campeones!",
    "La sélection des champions a commencé !", "Die Championauswahl hat begonnen!"];

pub const DRAG_TO_MOVE: Text = ["ARRASTE PARA MOVER", "DRAG TO MOVE", "ARRASTRA PARA MOVER", "GLISSER POUR DÉPLACER", "ZIEHEN ZUM BEWEGEN"];
pub const YOU: Text = ["VOCÊ", "YOU", "TÚ", "VOUS", "DU"];
pub const NEXT_ITEM: Text = ["PRÓXIMO ITEM", "NEXT ITEM", "PRÓXIMO OBJETO", "PROCHAIN OBJET", "NÄCHSTER GEGENSTAND"];
pub const MISSING: Text = ["faltam {}", "{} to go", "faltan {}", "encore {}", "noch {}"];
pub const CAN_BUY: Text = ["pode comprar", "can buy", "ya alcanza", "achetable", "kaufbar"];
pub const COMPLETE: Text = ["completo", "complete", "completo", "terminé", "fertig"];
pub const ITEM_GOLD: Text = ["OURO EM ITENS", "GOLD IN ITEMS", "ORO EN OBJETOS", "OR EN OBJETS", "GOLD IN ITEMS"];

pub const MENU_PANEL: Text = ["Painel da direita", "Right panel", "Panel derecho", "Panneau de droite", "Rechtes Panel"];
pub const MENU_ITEMS: Text = ["Itens recomendados", "Suggested items", "Objetos sugeridos", "Objets conseillés", "Item-Vorschläge"];
pub const MENU_GOLD: Text = ["Ouro por rota", "Gold per lane", "Oro por línea", "Or par voie", "Gold pro Lane"];
pub const MENU_SPELLS: Text = ["Tempo das spells", "Spell timers", "Tiempo de hechizos", "Temps des sorts", "Zauber-Timer"];
pub const MENU_TIPS: Text = ["Dicas no TAB", "Tips on TAB", "Consejos en TAB", "Conseils sur TAB", "Tipps bei TAB"];
pub const MENU_TIER: Text = ["Comparar com", "Compare with", "Comparar con", "Comparer à", "Vergleich mit"];
pub const MENU_PLACE: Text = ["Posicionar na tela", "Place on screen", "Ubicar en pantalla", "Placer à l'écran", "Position ändern"];

pub const PLACE_DRAG: Text = ["Segure TAB e arraste as caixas até as spells inimigas", "Hold TAB and drag the boxes onto the enemy spells",
    "Mantén TAB y arrastra las cajas a los hechizos rivales", "Maintenez TAB et glissez les cases sur les sorts ennemis",
    "TAB halten und die Kästen auf die Gegnerzauber ziehen"];
pub const PLACE_HANDLES: Text = ["1 move tudo  ·  2 segunda spell  ·  3 linhas  ·  4 tamanho", "1 moves all  ·  2 second spell  ·  3 rows  ·  4 size",
    "1 mueve todo  ·  2 segundo hechizo  ·  3 filas  ·  4 tamaño", "1 tout  ·  2 second sort  ·  3 lignes  ·  4 taille",
    "1 alles  ·  2 zweiter Zauber  ·  3 Reihen  ·  4 Größe"];
pub const PLACE_SAVE: Text = ["Clique com o botão direito numa caixa para salvar", "Right-click a box to save", "Clic derecho en una caja para guardar",
    "Clic droit sur une case pour enregistrer", "Rechtsklick auf einen Kasten zum Speichern"];

pub const MY_RANK: Text = ["MEU ELO", "MY RANK", "MI RANGO", "MON RANG", "MEIN RANG"];
pub const IRON: Text = ["FERRO", "IRON", "HIERRO", "FER", "EISEN"];
pub const BRONZE: Text = ["BRONZE", "BRONZE", "BRONCE", "BRONZE", "BRONZE"];
pub const SILVER: Text = ["PRATA", "SILVER", "PLATA", "ARGENT", "SILBER"];
pub const GOLD: Text = ["OURO", "GOLD", "ORO", "OR", "GOLD"];
pub const PLATINUM: Text = ["PLATINA", "PLATINUM", "PLATINO", "PLATINE", "PLATIN"];
pub const EMERALD: Text = ["ESMERALDA", "EMERALD", "ESMERALDA", "ÉMERAUDE", "SMARAGD"];
pub const DIAMOND: Text = ["DIAMANTE", "DIAMOND", "DIAMANTE", "DIAMANT", "DIAMANT"];
pub const MASTER: Text = ["MESTRE", "MASTER", "MAESTRO", "MAÎTRE", "MEISTER"];
pub const GRANDMASTER: Text = ["GRÃO-MESTRE", "GRANDMASTER", "GRAN MAESTRO", "GRAND MAÎTRE", "GROSSMEISTER"];
pub const CHALLENGER: Text = ["DESAFIANTE", "CHALLENGER", "RETADOR", "CHALLENGER", "HERAUSFORDERER"];
