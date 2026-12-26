// Spoken in-game cues. Windows plays Alpha's recordings; macOS, which has a
// voice for every language, uses the built-in `say` command.
// Errors only reach the log: a voice cue must never get in the game's way.

/// `english` is the cue's English text, which tells the recordings apart;
/// `champion` and `item` are the ids of the names in it.
#[cfg(target_os = "windows")]
pub fn speak(_text: &str, english: &str, champion: Option<i64>, item: Option<i64>, language: &'static str) {
    use std::sync::Mutex;
    use windows::core::PCWSTR;
    use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
    // One cue at a time; they queue instead of talking over each other.
    static SPEAKING: Mutex<()> = Mutex::new(());
    let Some(wav) = crate::alpha::cue(english, champion, item, language) else {
        log::warn!("No recording for the cue: {}", english);
        return;
    };
    std::thread::spawn(move || {
        let _turn = SPEAKING.lock().unwrap_or_else(|e| e.into_inner());
        // Played to the end before `wav` is dropped (SND_SYNC).
        unsafe { let _ = PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_SYNC | SND_NODEFAULT); }
    });
}

#[cfg(target_os = "macos")]
pub fn speak(text: &str, _english: &str, _champion: Option<i64>, _item: Option<i64>, language: &'static str) {
    // Strip control chars and limit length to keep audio short.
    let text: String = text.chars().filter(|c| !c.is_control()).take(160).collect();
    if text.is_empty() { return; }
    let voice = match language { "pt" => "Luciana", "es" => "Paulina", "fr" => "Thomas", "de" => "Anna", _ => "Samantha" };
    let _ = std::process::Command::new("say").args(["-v", voice, "-r", "220"]).arg(&text).spawn();
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn speak(_text: &str, _english: &str, _champion: Option<i64>, _item: Option<i64>, _language: &'static str) {}
