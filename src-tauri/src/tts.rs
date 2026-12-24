// Text-to-speech for time-critical in-game audio cues.
// macOS uses the built-in `say` command; Windows its own speech engine.
// Errors only reach the log: a voice cue must never get in the game's way.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Voice {
    pub id: String,
    pub name: String,
    /// To download before it can speak; 0 = ready.
    pub bytes: u64,
}

/// Voices of a language ("pt"): the ones in Windows, then the human-sounding
/// ones, which may still need a download.
#[cfg(target_os = "windows")]
pub fn voices(language: &str) -> Vec<Voice> {
    windows_voices(language).map_err(|e| log::warn!("No voice list: {}", e)).unwrap_or_default()
        .into_iter().map(|(voice, _)| voice)
        .chain(crate::alpha::speaks(language).then(|| Voice { id: crate::alpha::ID.into(), name: "Alpha".into(), bytes: 0 }))
        .chain(crate::piper::voices(language).into_iter().map(|v| Voice { id: v.id, name: v.name.into(), bytes: v.bytes }))
        .collect()
}

#[cfg(target_os = "windows")]
type Installed = (Voice, windows::Media::SpeechSynthesis::VoiceInformation);

#[cfg(target_os = "windows")]
fn windows_voices(language: &str) -> windows::core::Result<Vec<Installed>> {
    use windows::Media::SpeechSynthesis::SpeechSynthesizer;
    let mut out = vec![];
    for v in SpeechSynthesizer::AllVoices()? {
        if !v.Language()?.to_string().to_lowercase().starts_with(language) { continue; }
        let name = v.DisplayName()?.to_string().replace("Microsoft ", "");
        out.push((Voice { id: v.Id()?.to_string(), name, bytes: 0 }, v));
    }
    Ok(out)
}

/// Says `text` with the chosen voice, or the first one of the language. With
/// no voice for the language, says the English text in an English voice: a
/// phrase read with the wrong accent cannot be understood.
#[cfg(target_os = "windows")]
pub fn speak(text: &str, english: &str, language: &'static str, voice: &str) {
    use std::sync::Mutex;
    // One cue at a time; they queue instead of talking over each other.
    static SPEAKING: Mutex<()> = Mutex::new(());
    let (text, english, voice) = (sanitize(text), sanitize(english), voice.to_string());
    if text.is_empty() { return; }
    std::thread::spawn(move || {
        let _turn = SPEAKING.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = say(&text, &english, language, &voice) { log::warn!("Voice cue failed: {}", e); }
    });
}

#[cfg(target_os = "windows")]
fn say(text: &str, english: &str, language: &str, voice: &str) -> windows::core::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};

    let play = |wav: &[u8]| {
        // `wav` outlives the call: SND_SYNC returns once it has played.
        unsafe { let _ = PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_SYNC | SND_NODEFAULT); }
    };
    // Also the voice of a player who chose none and has none in Windows.
    let chosen = crate::piper::pick(voice, language, false).is_some();
    if voice == crate::alpha::ID || (!chosen && windows_voices(language)?.is_empty()) {
        if let Some(wav) = crate::alpha::wav(english, language) { play(wav); return Ok(()); }
    }
    let piper = |any| {
        let key = crate::piper::pick(voice, language, any)?;
        crate::piper::synthesize(text, key).map_err(|e| log::warn!("Piper voice failed: {}", e)).ok()
    };
    let wav = match piper(false) {
        Some(wav) => wav,
        // Better a voice of the language than the phrase in English.
        None if windows_voices(language)?.is_empty() => match piper(true) {
            Some(wav) => wav,
            None => synthesize(text, english, language, voice)?,
        },
        None => synthesize(text, english, language, voice)?,
    };
    play(&wav);
    Ok(())
}

#[cfg(target_os = "windows")]
fn synthesize(text: &str, english: &str, language: &str, voice: &str) -> windows::core::Result<Vec<u8>> {
    use windows::core::HSTRING;
    use windows::Media::SpeechSynthesis::SpeechSynthesizer;
    use windows::Storage::Streams::DataReader;

    let installed = windows_voices(language)?;
    let (text, installed) = if installed.is_empty() { (english, windows_voices("en")?) } else { (text, installed) };
    let synth = SpeechSynthesizer::new()?;
    if let Some((_, info)) = installed.iter().find(|(v, _)| v.id == voice).or(installed.first()) { synth.SetVoice(info)?; }
    synth.Options()?.SetSpeakingRate(1.15)?;
    let stream = synth.SynthesizeTextToStreamAsync(&HSTRING::from(text))?.get()?;
    let reader = DataReader::CreateDataReader(&stream)?;
    let size = stream.Size()? as u32;
    reader.LoadAsync(size)?.get()?;
    let mut wav = vec![0u8; size as usize];
    reader.ReadBytes(&mut wav)?;
    Ok(wav)
}

#[cfg(target_os = "macos")]
fn macos_voice(language: &str) -> (&'static str, &'static str) {
    match language {
        "pt" => ("Luciana", "Luciana"), "es" => ("Paulina", "Paulina"), "fr" => ("Thomas", "Thomas"),
        "de" => ("Anna", "Anna"), _ => ("Samantha", "Samantha"),
    }
}

#[cfg(target_os = "macos")]
pub fn voices(language: &str) -> Vec<Voice> {
    let (id, name) = macos_voice(language);
    vec![Voice { id: id.into(), name: name.into(), bytes: 0 }]
}

#[cfg(target_os = "macos")]
pub fn speak(text: &str, _english: &str, language: &'static str, voice: &str) {
    let text = sanitize(text);
    if text.is_empty() { return; }
    let voice = if voice.is_empty() { macos_voice(language).0 } else { voice };
    let _ = std::process::Command::new("say").args(["-v", voice, "-r", "220"]).arg(&text).spawn();
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn voices(_language: &str) -> Vec<Voice> { vec![] }

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn speak(_text: &str, _english: &str, _language: &'static str, _voice: &str) {}

// Strip control chars and limit length to keep audio short.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn sanitize(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(160).collect()
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    /// Needs an English voice, which build servers may lack.
    #[test]
    fn a_cue_becomes_a_wav_even_without_a_voice_for_the_language() {
        if super::windows_voices("en").map_or(true, |v| v.is_empty()) { return; }
        let wav = super::synthesize("Coloque wards", "Place wards", "pt", "").unwrap();
        assert_eq!((&wav[..4], &wav[8..12]), (&b"RIFF"[..], &b"WAVE"[..]));
        assert!(wav.len() > 10_000, "{} bytes", wav.len());
    }
}
