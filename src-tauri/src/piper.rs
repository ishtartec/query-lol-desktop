//! Human-sounding voices: Piper, a free offline speech program. Neither the
//! program nor the voices ship with the app; the player downloads the voice
//! they pick (about 60 MB, plus 22 MB for the program the first time).
//! Only voices free for any use are listed. Files are pinned by hash.

use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use sha2::{Digest, Sha256};

struct Model { key: &'static str, name: &'static str, bytes: u64, sha256: &'static str }

const MODELS: [Model; 8] = [
    Model { key: "pt_BR-faber", name: "Faber", bytes: 63_201_294, sha256: "858555e3a064209c57088fe6bd70c4c3dc54d03eaa00c45d5ecaf43a33f95aa7" },
    Model { key: "pt_BR-cadu", name: "Cadu", bytes: 62_950_044, sha256: "765f0809a6ea9035d4a6d0d008dbf8876e68b2dd32029312672fa8f405bdb535" },
    Model { key: "pt_BR-jeff", name: "Jeff", bytes: 62_950_044, sha256: "3a6f4c46355813c2b7bbc4d16b6d13d60ed72074b952a393baace82a7d0c94b5" },
    Model { key: "en_US-kristin", name: "Kristin", bytes: 63_531_379, sha256: "5849957f929cbf720c258f8458692d6103fff2f0e3d3b19c8259474bb06a18d4" },
    Model { key: "en_US-john", name: "John", bytes: 63_531_379, sha256: "789c6c875726e627ddee93d51d8727859abe9c091c3d141591f4b83c2072e988" },
    Model { key: "es_MX-ald", name: "Ald", bytes: 63_201_294, sha256: "019b3803293c93e34a206dd2e53a3889209a514e786fd7144f7b70196c579b63" },
    Model { key: "fr_FR-siwis", name: "Siwis", bytes: 63_201_294, sha256: "641d1ab097da2b81128c076810edb052b385decc8be3381814802a64a73baf99" },
    Model { key: "de_DE-thorsten", name: "Thorsten", bytes: 63_201_294, sha256: "7e64762d8e5118bb578f2eea6207e1a35a8e0c30595010b666f983fc87bb7819" },
];
const PROGRAM: (&str, u64, &str) = (
    "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_windows_amd64.zip",
    22_477_236, "f3c58906402b24f3a96d92145f58acba6d86c9b5db896d207f78dc80811efcea",
);
// The edition made for this program; later ones need another Piper.
const VOICES: &str = "https://huggingface.co/rhasspy/piper-voices/resolve/v1.0.0";
const PREFIX: &str = "piper:";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

static DIR: OnceLock<PathBuf> = OnceLock::new();

pub fn set_dir(dir: PathBuf) { let _ = DIR.set(dir); }

pub struct Voice { pub id: String, pub name: &'static str, /** Still to download. */ pub bytes: u64 }

fn program(dir: &Path) -> PathBuf { dir.join("piper").join("piper.exe") }

fn installed(dir: &Path, m: &Model) -> bool {
    program(dir).exists() && dir.join(format!("{}.onnx", m.key)).exists() && dir.join(format!("{}.onnx.json", m.key)).exists()
}

pub fn voices(language: &str) -> Vec<Voice> {
    let Some(dir) = DIR.get() else { return vec![] };
    let program_bytes = if program(dir).exists() { 0 } else { PROGRAM.1 };
    MODELS.iter().filter(|m| m.key.starts_with(language)).map(|m| {
        let installed = installed(dir, m);
        Voice { id: format!("{PREFIX}{}", m.key), name: m.name, bytes: if installed { 0 } else { m.bytes + program_bytes } }
    }).collect()
}

/// Fetches a voice and, the first time, the program. `progress` gets (done, total) bytes.
pub async fn download(id: &str, progress: impl Fn(u64, u64)) -> Result<(), String> {
    let dir = DIR.get().ok_or("No folder for voices")?;
    let m = MODELS.iter().find(|m| Some(m.key) == id.strip_prefix(PREFIX)).ok_or("Unknown voice")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let needs_program = !program(dir).exists();
    let total = m.bytes + if needs_program { PROGRAM.1 } else { 0 };
    let mut before = 0;

    if needs_program {
        let zip = dir.join("piper.zip");
        fetch(PROGRAM.0, &zip, Some(PROGRAM.2), |n| progress(n, total)).await?;
        before = PROGRAM.1;
        let (fresh, target) = (dir.join("new"), dir.join("piper"));
        let _ = std::fs::remove_dir_all(&fresh);
        std::fs::create_dir_all(&fresh).map_err(|e| e.to_string())?;
        // Windows 10 and later ship a tar that opens zip files.
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let out = Command::new(Path::new(&system).join("System32").join("tar.exe"))
            .args(["-xf", "piper.zip", "-C", "new"]).current_dir(dir)
            .creation_flags(CREATE_NO_WINDOW).output().map_err(|e| e.to_string())?;
        if !out.status.success() { return Err(String::from_utf8_lossy(&out.stderr).trim().to_string()); }
        let _ = std::fs::remove_dir_all(&target);
        std::fs::rename(fresh.join("piper"), &target).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_dir_all(&fresh);
        let _ = std::fs::remove_file(&zip);
    }

    let (locale, name) = m.key.split_once('-').unwrap_or_default();
    let url = format!("{VOICES}/{}/{locale}/{name}/medium/{}-medium.onnx", &locale[..2], m.key);
    fetch(&format!("{url}.json"), &dir.join(format!("{}.onnx.json", m.key)), None, |_| {}).await?;
    fetch(&url, &dir.join(format!("{}.onnx", m.key)), Some(m.sha256), |n| progress(before + n, total)).await
}

/// The file only gets its name once complete and checked.
async fn fetch(url: &str, to: &Path, sha256: Option<&str>, progress: impl Fn(u64)) -> Result<(), String> {
    let part = to.with_extension("part");
    let client = reqwest::Client::builder().read_timeout(std::time::Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
    let mut resp = client.get(url).send().await.and_then(|r| r.error_for_status()).map_err(|e| e.to_string())?;
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let (mut hash, mut done) = (Sha256::new(), 0u64);
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        file.write_all(&chunk).map_err(|e| e.to_string())?;
        hash.update(&chunk);
        done += chunk.len() as u64;
        progress(done);
    }
    drop(file);
    if sha256.is_some_and(|expected| format!("{:x}", hash.finalize()) != expected) {
        let _ = std::fs::remove_file(&part);
        return Err("The downloaded file is damaged".into());
    }
    std::fs::rename(&part, to).map_err(|e| e.to_string())
}

/// Installed voice to use for the language: the chosen one, or with
/// `any` whichever is there.
pub fn pick(id: &str, language: &str, any: bool) -> Option<&'static str> {
    let dir = DIR.get()?;
    MODELS.iter().filter(|m| m.key.starts_with(language) && installed(dir, m))
        .find(|m| any || id.strip_prefix(PREFIX) == Some(m.key)).map(|m| m.key)
}

/// WAV bytes. Callers take turns, so one output file is enough.
pub fn synthesize(text: &str, key: &str) -> Result<Vec<u8>, String> {
    synthesize_in(DIR.get().ok_or("No folder for voices")?, text, key)
}

fn synthesize_in(dir: &Path, text: &str, key: &str) -> Result<Vec<u8>, String> {
    // Relative paths: Piper cannot open files under a folder with accents.
    let mut child = Command::new(program(dir))
        .args(["--model", &format!("{key}.onnx"), "--espeak_data", "piper/espeak-ng-data", "--output_file", "cue.wav", "--quiet"])
        .current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
        .spawn().map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() { writeln!(stdin, "{text}").map_err(|e| e.to_string())?; }
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() { return Err(format!("Piper stopped: {status}")); }
    let wav = dir.join("cue.wav");
    let bytes = std::fs::read(&wav).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&wav);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_of_the_app_has_a_voice() {
        for l in crate::i18n::LANGUAGES { assert!(MODELS.iter().any(|m| m.key.starts_with(l)), "{l}"); }
    }

    /// Real downloads: only runs when PIPER_TEST_DIR names a folder.
    #[tokio::test]
    async fn downloads_and_speaks() {
        let Ok(dir) = std::env::var("PIPER_TEST_DIR") else { return };
        set_dir(dir.into());
        let id = "piper:pt_BR-faber";
        assert!(pick(id, "pt", false).is_none());
        let last = std::sync::Mutex::new((0, 0));
        download(id, |done, total| *last.lock().unwrap() = (done, total)).await.unwrap();
        let (done, total) = *last.lock().unwrap();
        assert_eq!(done, total);
        assert_eq!(pick(id, "pt", false), Some("pt_BR-faber"));
        assert!(pick(id, "en", true).is_none());
        let start = std::time::Instant::now();
        let wav = synthesize("Dragão em trinta segundos", "pt_BR-faber").unwrap();
        println!("fala: {} bytes em {:?}", wav.len(), start.elapsed());
        assert_eq!(&wav[..4], b"RIFF");
        assert!(wav.len() > 30_000);
    }
}
