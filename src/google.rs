//! Google Cloud Text-to-Speech client (user's own API key).
//! `POST https://texttospeech.googleapis.com/v1/text:synthesize?key=...`
//! with `audioEncoding: LINEAR16` at 24 kHz; the response `audioContent`
//! is base64 WAV, unwrapped to raw PCM16 mono by `audio::wav_to_pcm`.

use std::time::{Duration, Instant};

use serde_json::json;

use crate::audio;

pub fn synth_pcm(
    api_key: &str,
    text: &str,
    voice_name: &str,
    rate_pct: i32,
    pitch_hz: i32,
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    if api_key.trim().is_empty() {
        return Err(
            "для Google Cloud TTS нужен API-ключ в настройках плагина «Google Cloud TTS»".into(),
        );
    }
    let language = voice_name.split('-').take(2).collect::<Vec<_>>().join("-");
    // Chirp 3 HD speaking rate range is narrower; clamp for all classes.
    let speaking_rate = (1.0 + rate_pct as f64 / 100.0).clamp(0.25, 2.0);
    // Google pitch is semitones (-20..20); map the Hz setting roughly.
    // Chirp 3 HD ignores/partially supports pitch — harmless if dropped.
    let pitch = (pitch_hz as f64 / 5.0).clamp(-20.0, 20.0);
    let body = json!({
        "input": { "text": text },
        "voice": { "languageCode": language, "name": voice_name },
        "audioConfig": {
            "audioEncoding": "LINEAR16",
            "sampleRateHertz": audio::RATE,
            "speakingRate": speaking_rate,
            "pitch": pitch,
        }
    });
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .filter(|d| *d > Duration::from_millis(200))
        .ok_or("не хватило времени на запрос к Google TTS")?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(remaining.min(Duration::from_secs(25))))
        .build()
        .into();
    let url = format!(
        "https://texttospeech.googleapis.com/v1/text:synthesize?key={}",
        api_key.trim()
    );
    let mut resp = agent
        .post(&url)
        .header("Content-Type", "application/json")
        .send_json(&body)
        .map_err(|e| sanitize(&format!("Google TTS: {e}"), api_key))?;
    let status = resp.status().as_u16();
    let text_body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Google TTS: не удалось прочитать ответ: {e}"))?;
    if status != 200 {
        // Google error JSON has error.message; never echo the key.
        let msg = serde_json::from_str::<serde_json::Value>(&text_body)
            .ok()
            .and_then(|v| v["error"]["message"].as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| format!("HTTP {status}"));
        return Err(sanitize(&format!("Google TTS отклонил запрос: {msg}"), api_key));
    }
    let value: serde_json::Value =
        serde_json::from_str(&text_body).map_err(|_| "Google TTS вернул некорректный JSON".to_string())?;
    let audio_b64 = value["audioContent"]
        .as_str()
        .ok_or("в ответе Google TTS нет audioContent")?;
    let wav = audio::b64_decode(audio_b64)?;
    let pcm = audio::wav_to_pcm(&wav);
    if pcm.is_empty() {
        return Err("Google TTS вернул пустое аудио".into());
    }
    Ok(pcm)
}

fn sanitize(msg: &str, api_key: &str) -> String {
    let key = api_key.trim();
    if key.is_empty() {
        msg.to_string()
    } else {
        msg.replace(key, "***")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_never_leaks() {
        assert_eq!(sanitize("url?key=SECRET123 failed", "SECRET123"), "url?key=*** failed");
    }

    #[test]
    fn empty_key_is_clear_error() {
        let err = synth_pcm("", "привет", "ru-RU-Wavenet-C", 0, 0, Instant::now() + Duration::from_secs(5))
            .unwrap_err();
        assert!(err.contains("API-ключ"));
    }
}
