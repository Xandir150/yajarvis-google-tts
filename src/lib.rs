//! Google Cloud TTS provider for YaJarvis: WaveNet / Chirp 3 HD /
//! Standard Russian voices with the user's own API key, guarded by a
//! hard monthly free-tier character cap (see `usage`). Returns PCM16
//! mono LE at 24 kHz.

pub mod audio;
pub mod google;
pub mod text;
pub mod usage;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use usage::{Limits, UsageStore, VoiceClass};

/// (voice id, display name, note) — Russian voices verified against
/// Google Cloud TTS docs: WaveNet C/D, Chirp 3 HD ru-RU speakers
/// (Aoede/Kore/Leda/Zephyr female, Charon/Fenrir/Orus/Puck male),
/// Standard C/D.
pub const VOICES: &[(&str, &str, &str)] = &[
    ("ru-RU-Wavenet-C", "WaveNet C (женский)", "Google WaveNet, free 4 млн знаков/мес вместе со Standard"),
    ("ru-RU-Wavenet-D", "WaveNet D (мужской)", "Google WaveNet, free 4 млн знаков/мес вместе со Standard"),
    ("ru-RU-Chirp3-HD-Aoede", "Chirp 3 HD Aoede (женский)", "Google Chirp 3 HD, free 1 млн знаков/мес"),
    ("ru-RU-Chirp3-HD-Kore", "Chirp 3 HD Kore (женский)", "Google Chirp 3 HD, free 1 млн знаков/мес"),
    ("ru-RU-Chirp3-HD-Leda", "Chirp 3 HD Leda (женский)", "Google Chirp 3 HD, free 1 млн знаков/мес"),
    ("ru-RU-Chirp3-HD-Zephyr", "Chirp 3 HD Zephyr (женский)", "Google Chirp 3 HD, free 1 млн знаков/мес"),
    ("ru-RU-Chirp3-HD-Charon", "Chirp 3 HD Charon (мужской)", "Google Chirp 3 HD, free 1 млн знаков/мес"),
    ("ru-RU-Chirp3-HD-Fenrir", "Chirp 3 HD Fenrir (мужской)", "Google Chirp 3 HD, free 1 млн знаков/мес"),
    ("ru-RU-Chirp3-HD-Orus", "Chirp 3 HD Orus (мужской)", "Google Chirp 3 HD, free 1 млн знаков/мес"),
    ("ru-RU-Chirp3-HD-Puck", "Chirp 3 HD Puck (мужской)", "Google Chirp 3 HD, free 1 млн знаков/мес"),
    ("ru-RU-Standard-C", "Standard C (женский)", "Google Standard, free 4 млн знаков/мес вместе с WaveNet"),
    ("ru-RU-Standard-D", "Standard D (мужской)", "Google Standard, free 4 млн знаков/мес вместе с WaveNet"),
];

#[derive(Clone, Debug)]
pub struct SynthSettings {
    pub voice: String,
    pub api_key: String,
    pub rate_pct: i32,
    pub pitch_hz: i32,
    pub limits: Limits,
}

impl Default for SynthSettings {
    fn default() -> Self {
        SynthSettings {
            voice: "ru-RU-Wavenet-C".into(),
            api_key: String::new(),
            rate_pct: 0,
            pitch_hz: 0,
            limits: Limits::default(),
        }
    }
}

/// Resolve the voice to use: the core's `voice` field (exact Google
/// voice name, optionally `google:`-prefixed as in the Edge plugin),
/// otherwise the plugin setting. Unknown classes are rejected so no
/// synthesis ever bypasses the counter.
pub fn resolve_voice(settings: &SynthSettings, requested: &str) -> Result<String, String> {
    let req = requested.trim().strip_prefix("google:").unwrap_or(requested.trim());
    let voice = if req.is_empty() { settings.voice.as_str() } else { req };
    if VoiceClass::of_voice(voice).is_none() || !voice.starts_with("ru-RU-") {
        return Err(format!(
            "неизвестный голос Google: {voice}. Поддерживаются ru-RU Wavenet/Chirp3-HD/Standard."
        ));
    }
    Ok(voice.to_string())
}

/// Synthesize `text` to PCM16 mono LE at 24 kHz. Characters are
/// reserved in the persistent monthly counter before the first HTTP
/// request; if the reservation would cross the free-tier cap the call
/// is refused and nothing is sent to Google. `store_lock` serializes
/// reservations across concurrent calls.
pub fn synthesize(
    settings: &SynthSettings,
    store: &UsageStore,
    store_lock: &Mutex<()>,
    text: &str,
    requested_voice: &str,
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    if settings.api_key.trim().is_empty() {
        return Err(
            "для Google Cloud TTS нужен API-ключ в настройках плагина «Google Cloud TTS»".into(),
        );
    }
    let voice = resolve_voice(settings, requested_voice)?;
    let class = VoiceClass::of_voice(&voice).unwrap();
    let chunks = text::chunk(text, 700);
    if chunks.is_empty() {
        return Err("пустой текст для озвучки".into());
    }
    let chars = text::billable_chars(&chunks);
    {
        let _guard = store_lock.lock().unwrap_or_else(|e| e.into_inner());
        store.reserve(class, chars, &settings.limits)?;
    }
    let mut pcm: Vec<u8> = Vec::new();
    for chunk in &chunks {
        if Instant::now() >= deadline {
            return Err("не хватило времени на синтез речи".into());
        }
        let part = google::synth_pcm(
            &settings.api_key,
            chunk,
            &voice,
            settings.rate_pct,
            settings.pitch_hz,
            deadline,
        )?;
        pcm.extend_from_slice(&part);
    }
    if pcm.is_empty() {
        return Err("синтез вернул пустое аудио".into());
    }
    Ok(pcm)
}

/// Human-readable counter status for the panel (<= 500 chars).
pub fn usage_status(store: &UsageStore, limits: &Limits) -> String {
    let u = store.snapshot();
    let line = |class: VoiceClass| {
        format!(
            "{}: {} / {} (осталось {})",
            class.label(),
            usage::fmt_num(u.used(class)),
            usage::fmt_num(limits.effective(class)),
            usage::fmt_num(u.remaining(class, limits))
        )
    };
    let mut msg = format!(
        "Знаки за {} (UTC), сброс 1-го числа. {}. {}. {}. WaveNet+Standard у Google — один free-пул 4 000 000.",
        u.month,
        line(VoiceClass::WaveNet),
        line(VoiceClass::Chirp),
        line(VoiceClass::Standard)
    );
    if limits.allow_over_free {
        msg.push_str(" ВНИМАНИЕ: разрешён выход за free — возможна оплата по тарифам Google.");
    }
    msg
}

/// Convenience deadline: `secs` from now.
pub fn deadline(secs: u64) -> Instant {
    Instant::now() + Duration::from_secs(secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_resolution() {
        let s = SynthSettings::default();
        assert_eq!(resolve_voice(&s, "").unwrap(), "ru-RU-Wavenet-C");
        assert_eq!(resolve_voice(&s, "ru-RU-Chirp3-HD-Puck").unwrap(), "ru-RU-Chirp3-HD-Puck");
        assert_eq!(resolve_voice(&s, "google:ru-RU-Standard-D").unwrap(), "ru-RU-Standard-D");
        assert!(resolve_voice(&s, "ru-RU-SvetlanaNeural").is_err());
        assert!(resolve_voice(&s, "en-US-Wavenet-C").is_err());
    }

    #[test]
    fn all_listed_voices_have_a_class() {
        for (id, _, _) in VOICES {
            assert!(VoiceClass::of_voice(id).is_some(), "{id}");
        }
    }

    #[test]
    fn no_key_no_reservation() {
        let dir = std::env::temp_dir().join(format!("google-tts-lib-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = UsageStore::in_dir(&dir);
        let lock = Mutex::new(());
        let s = SynthSettings::default(); // empty key
        let err = synthesize(&s, &store, &lock, "Привет!", "", deadline(5)).unwrap_err();
        assert!(err.contains("API-ключ"));
        assert_eq!(store.snapshot().wavenet, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cap_refusal_sends_nothing_and_books_nothing() {
        let dir = std::env::temp_dir().join(format!("google-tts-lib-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = UsageStore::in_dir(&dir);
        let lock = Mutex::new(());
        // Limit below the test phrase length; key present but the cap
        // must refuse before any HTTP request is attempted.
        let s = SynthSettings {
            api_key: "dummy".into(),
            limits: Limits { wavenet: 3, ..Limits::default() },
            ..SynthSettings::default()
        };
        let err = synthesize(&s, &store, &lock, "Привет, мир!", "", deadline(5)).unwrap_err();
        assert!(err.contains("лимит"), "{err}");
        assert_eq!(store.snapshot().wavenet, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
