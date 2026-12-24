//! Alpha: a Japanese voice reading every language of the app with a strong
//! accent. Her model (Kokoro's `jf_alpha`, Apache 2.0) is too slow to run
//! during a game, so the cues are recorded in `voices/alpha`. They leave out
//! champion and item names.

macro_rules! cues {
    ($language:literal) => {
        [
            ("Dragon spawning", include_bytes!(concat!("../voices/alpha/", $language, "-dragon.wav"))),
            ("Baron spawning", include_bytes!(concat!("../voices/alpha/", $language, "-baron.wav"))),
            ("Voidgrubs spawning", include_bytes!(concat!("../voices/alpha/", $language, "-grubs.wav"))),
            ("Herald spawning", include_bytes!(concat!("../voices/alpha/", $language, "-herald.wav"))),
            ("Recall ready", include_bytes!(concat!("../voices/alpha/", $language, "-recall.wav"))),
            ("Place wards", include_bytes!(concat!("../voices/alpha/", $language, "-wards.wav"))),
            (" completed ", include_bytes!(concat!("../voices/alpha/", $language, "-item.wav"))),
        ]
    };
}

type Cue = (&'static str, &'static [u8]);
static PT: [Cue; 7] = cues!("pt");
static EN: [Cue; 7] = cues!("en");
static ES: [Cue; 7] = cues!("es");
static FR: [Cue; 7] = cues!("fr");
static DE: [Cue; 7] = cues!("de");

fn cues(language: &str) -> &'static [Cue] {
    match language { "pt" => &PT, "es" => &ES, "fr" => &FR, "de" => &DE, _ => &EN }
}

/// The recording for a cue, found by its English text.
pub fn wav(english: &str, language: &str) -> Option<&'static [u8]> {
    cues(language).iter().find(|(text, _)| english.contains(text)).map(|(_, wav)| *wav)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cue_has_its_own_recording() {
        let spoken = ["Dragon spawning in 30 seconds", "Baron spawning in 30 seconds", "Voidgrubs spawning in 30 seconds",
            "Herald spawning in 30 seconds", "Recall ready, Trinity Force", "Place wards", "Garen completed Trinity Force"];
        let mut all = std::collections::HashSet::new();
        for language in crate::i18n::LANGUAGES {
            let found: std::collections::HashSet<_> = spoken.iter().map(|s| wav(s, language).expect(s).as_ptr()).collect();
            assert_eq!(found.len(), spoken.len());
            all.extend(found);
            for (_, w) in cues(language) { assert_eq!((&w[..4], &w[8..12]), (&b"RIFF"[..], &b"WAVE"[..])); }
        }
        assert_eq!(all.len(), spoken.len() * crate::i18n::LANGUAGES.len());
    }
}
