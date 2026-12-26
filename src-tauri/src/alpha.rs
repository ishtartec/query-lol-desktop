//! Alpha: a Japanese voice reading every language of the app with a strong
//! accent. Her model (Kokoro's `jf_alpha`, Apache 2.0) is too slow to run
//! during a game, so the cues are recorded in `voices/alpha`. Champion and
//! item names are recorded apart, in `names.bin`, and joined to the cue. They
//! are the same in every language: the item's English name.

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

/// Every name, packed: a count, then `kind, id, start, samples` for each, then
/// the audio as 4-bit IMA ADPCM. The kinds are `c`hampion, `i`tem and `v`erb,
/// this last one numbered as in `i18n::LANGUAGES`.
static NAMES: &[u8] = include_bytes!("../voices/alpha/names.bin");
const ENTRY: usize = 13;
const RATE: u32 = 24_000;
const WAV_HEADER: usize = 44;

fn u32_at(at: usize) -> usize { u32::from_le_bytes(NAMES[at..at + 4].try_into().unwrap()) as usize }

/// The samples of a recorded name.
fn name(kind: u8, id: i64) -> Option<Vec<i16>> {
    let count = u32_at(0);
    let entry = (0..count).map(|i| 4 + i * ENTRY).find(|&at| NAMES[at] == kind && u32_at(at + 1) as i64 == id)?;
    let audio = 4 + count * ENTRY + u32_at(entry + 5);
    let samples = u32_at(entry + 9);
    Some(adpcm(&NAMES[audio..audio + samples.div_ceil(2)], samples))
}

/// Decodes IMA ADPCM, low half of each byte first.
fn adpcm(data: &[u8], samples: usize) -> Vec<i16> {
    const INDEX: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];
    const STEP: [i32; 89] = [
        7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118,
        130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060,
        1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484,
        7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
    ];
    let (mut value, mut index) = (0i32, 0i32);
    data.iter().flat_map(|b| [b & 15, b >> 4]).take(samples).map(|n| {
        let (n, step) = (n as i32, STEP[index as usize]);
        let mut diff = step >> 3;
        if n & 4 != 0 { diff += step; }
        if n & 2 != 0 { diff += step >> 1; }
        if n & 1 != 0 { diff += step >> 2; }
        value = (if n & 8 != 0 { value - diff } else { value + diff }).clamp(-32768, 32767);
        index = (index + INDEX[(n & 7) as usize]).clamp(0, 88);
        value as i16
    }).collect()
}

/// What to play for a cue, with the names it carries when they are recorded:
/// "Garen completed Hexdrinker", "Recall ready, Trinity Force".
pub fn cue(english: &str, champion: Option<i64>, item: Option<i64>, language: &str) -> Option<Vec<u8>> {
    let plain = wav(english, language)?;
    let item = item.and_then(|id| name(b'i', id));
    let parts = if english.contains(" completed ") {
        let verb = crate::i18n::LANGUAGES.iter().position(|l| *l == language).and_then(|i| name(b'v', i as i64));
        champion.and_then(|id| name(b'c', id)).zip(verb).zip(item).map(|((who, verb), item)| vec![who, verb, item])
    } else {
        item.map(|item| {
            let mut start: Vec<i16> = plain[WAV_HEADER..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            // Without the silence at its end, which would split the sentence.
            start.truncate(start.iter().rposition(|s| s.unsigned_abs() > 500).map_or(0, |i| i + 240));
            vec![start, item]
        })
    };
    Some(parts.map_or_else(|| plain.to_vec(), |parts| to_wav(&parts.concat())))
}

fn to_wav(samples: &[i16]) -> Vec<u8> {
    let size = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(WAV_HEADER + size as usize);
    out.extend(b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1, 0, 1, 0]); // PCM, one channel
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 2).to_le_bytes());
    out.extend([2, 0, 16, 0]); // 16 bits
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    out.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    out
}

/// The recording for a cue, found by its English text.
fn wav(english: &str, language: &str) -> Option<&'static [u8]> {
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

    #[test]
    fn cues_carry_the_names() {
        let seconds = |w: &[u8]| (w.len() - WAV_HEADER) as f64 / 2.0 / RATE as f64;
        for language in crate::i18n::LANGUAGES {
            let said = cue("Garen completed Hexdrinker", Some(86), Some(3155), language).unwrap();
            assert_eq!((&said[..4], &said[8..12]), (&b"RIFF"[..], &b"WAVE"[..]));
            assert!((1.0..5.0).contains(&seconds(&said)), "{language}: {} s", seconds(&said));
            let plain = wav("Recall ready", language).unwrap();
            assert!(cue("Recall ready, Trinity Force", None, Some(3078), language).unwrap().len() > plain.len());
            // An unknown name falls back to the cue without names.
            assert_eq!(cue("X completed Y", Some(86), Some(1), language).unwrap(), wav("X completed Y", language).unwrap());
        }
    }

    #[test]
    fn every_name_can_be_played() {
        let count = u32_at(0);
        assert!(count > 300);
        for at in (0..count).map(|i| 4 + i * ENTRY) {
            let samples = name(NAMES[at], u32_at(at + 1) as i64).unwrap();
            let loudest = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
            assert!(samples.len() > 4_000 && loudest > 2_000, "{} {}", NAMES[at] as char, u32_at(at + 1));
        }
    }
}
