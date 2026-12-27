//! Плагин «Google Cloud TTS» для YaJarvis: провайдер озвучки (tts)
//! для режима «Свой пайплайн (STT → LLM → TTS)». Русские голоса
//! WaveNet, Chirp 3 HD и Standard со своим API-ключом и жёстким
//! месячным лимитом в пределах бесплатного объёма Google
//! (WaveNet+Standard — 4 млн знаков/мес одним пулом, Chirp 3 HD —
//! 1 млн/мес): счётчик резервирует знаки до запроса и отклоняет
//! синтез, который вывел бы за лимит.
//!
//! Контракт ядра: `tts.speak {text, voice, model, language}` ->
//! `{audio: base64 PCM16 mono LE, rate: 24000}` (ядро ждёт 45 с,
//! внутренний потолок — 40 с), `tts.voices`, `panel.action`.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use google_tts::usage::{Limits, UsageStore};
use google_tts::{audio, synthesize, usage_status, SynthSettings, VOICES};
use jarvis_plugin_sdk::{json, process, Map, Plugin, Response, Value};

#[derive(Clone, Default)]
struct Settings {
    synth: SynthSettings,
}

impl Settings {
    fn from_map(m: &Map<String, Value>) -> Self {
        let get = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
        let num = |k: &str, default: i64| -> i64 {
            m.get(k)
                .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .map(|v| v.round() as i64)
                .unwrap_or(default)
        };
        let voice = get("voice");
        Settings {
            synth: SynthSettings {
                voice: voice
                    .split_whitespace()
                    .next()
                    .filter(|s| s.starts_with("ru-RU-"))
                    .unwrap_or("ru-RU-Wavenet-C")
                    .to_string(),
                api_key: get("api_key"),
                rate_pct: num("rate", 0).clamp(-50, 50) as i32,
                pitch_hz: num("pitch", 0).clamp(-50, 50) as i32,
                limits: Limits {
                    wavenet: num("limit_wavenet", 4_000_000).max(0) as u64,
                    chirp: num("limit_chirp", 1_000_000).max(0) as u64,
                    standard: num("limit_standard", 4_000_000).max(0) as u64,
                    allow_over_free: m
                        .get("allow_over_free")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                },
            },
        }
    }
}

struct GoogleTtsPlugin {
    settings: Arc<Mutex<Settings>>,
    store: Arc<UsageStore>,
    store_lock: Arc<Mutex<()>>,
}

const HOWTO: &str = "Google Cloud TTS — озвучка для «Своего пайплайна (STT → LLM → TTS)». \
1) В Google Cloud Console включите Cloud Text-to-Speech API и создайте API-ключ, вставьте его в настройку выше. \
2) Профиль ассистента → «Модель» → «Свой пайплайн», на шаге TTS выберите Google Cloud TTS и голос. \
3) Плагин сам следит за бесплатным объёмом: WaveNet+Standard 4 млн знаков/мес, Chirp 3 HD 1 млн/мес; \
запрос сверх лимита отклоняется до отправки в Google. Остаток — кнопкой «Статус счётчика».";

impl GoogleTtsPlugin {
    fn tts_speak(&self, params: Value) -> Response<'_> {
        let settings = self.settings.lock().unwrap().clone();
        let store = self.store.clone();
        let store_lock = self.store_lock.clone();
        Box::pin(async move {
            let text = params["text"].as_str().unwrap_or("").trim().to_string();
            let voice = params["voice"].as_str().unwrap_or("").trim().to_string();
            if text.is_empty() {
                return Err("пустой текст для озвучки".to_string());
            }
            let started = Instant::now();
            let deadline = google_tts::deadline(40);
            let result = tokio::task::spawn_blocking(move || {
                synthesize(&settings.synth, &store, &store_lock, &text, &voice, deadline)
            })
            .await;
            match result {
                Ok(Ok(pcm)) => {
                    let (secs, _, _) = audio::pcm_stats(&pcm);
                    eprintln!(
                        "[google-tts] tts.speak pcm={} secs={secs:.1} ms={}",
                        pcm.len(),
                        started.elapsed().as_millis()
                    );
                    Ok(json!({"audio": audio::b64_encode(&pcm), "rate": audio::RATE}))
                }
                Ok(Err(e)) => {
                    eprintln!("[google-tts] tts.speak error: {e}");
                    Err(e)
                }
                Err(e) => Err(format!("внутренняя ошибка плагина Google Cloud TTS: {e}")),
            }
        })
    }

    fn panel_action(&self, params: Value) -> Response<'_> {
        let settings = self.settings.lock().unwrap().clone();
        let store = self.store.clone();
        let store_lock = self.store_lock.clone();
        Box::pin(async move {
            let action = params["action"].as_str().unwrap_or("").to_string();
            let result = tokio::task::spawn_blocking(move || match action.as_str() {
                "how-to" => json!({"message": HOWTO}),
                "usage" => json!({"message": usage_status(&store, &settings.synth.limits)}),
                "test" => {
                    if settings.synth.api_key.trim().is_empty() {
                        return json!({"message": "API-ключ не задан. Вставьте ключ Google Cloud TTS в настройку выше и нажмите «Проверить ключ и синтез» ещё раз."});
                    }
                    let started = Instant::now();
                    let deadline = google_tts::deadline(18);
                    match synthesize(
                        &settings.synth,
                        &store,
                        &store_lock,
                        "Привет! Это проверка синтеза речи.",
                        "",
                        deadline,
                    ) {
                        Ok(pcm) => {
                            let (secs, rms, _) = audio::pcm_stats(&pcm);
                            json!({"message": format!(
                                "Ключ и синтез работают: {}, аудио {:.1} с, получено за {:.1} с (RMS {:.2}). {}",
                                settings.synth.voice,
                                secs,
                                started.elapsed().as_secs_f64(),
                                rms,
                                usage_status(&store, &settings.synth.limits)
                            )})
                        }
                        Err(e) => json!({"message": format!("Синтез не удался: {e}")}),
                    }
                }
                _ => json!({"message": "Неизвестное действие."}),
            })
            .await;
            match result {
                Ok(value) => Ok(value),
                Err(e) => {
                    eprintln!("[google-tts] panel.action task failed: {e}");
                    Ok(json!({"message": "Внутренняя ошибка плагина, попробуйте ещё раз."}))
                }
            }
        })
    }
}

impl Plugin for GoogleTtsPlugin {
    fn configure(&self, settings: Map<String, Value>) {
        *self.settings.lock().unwrap() = Settings::from_map(&settings);
        eprintln!("[google-tts] configure");
    }

    fn request(&self, method: &str, params: Value) -> Response<'_> {
        match method {
            "tts.speak" => self.tts_speak(params),
            "tts.voices" => Box::pin(async move {
                Ok(Value::Array(
                    VOICES
                        .iter()
                        .map(|(id, name, note)| json!({"id": id, "name": name, "note": note}))
                        .collect(),
                ))
            }),
            "panel.action" => self.panel_action(params),
            "command" => Box::pin(async move { Ok(Value::Null) }),
            "voice.command" => Box::pin(async move { Ok(json!({"status": "declined"})) }),
            other => {
                eprintln!("[google-tts] unknown method {other}");
                Box::pin(async move { Ok(Value::Null) })
            }
        }
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> std::io::Result<()> {
    eprintln!("[google-tts] starting (Google Cloud TTS, free-tier cap)");
    process::serve(|init| {
        Ok(Box::new(GoogleTtsPlugin {
            settings: Arc::new(Mutex::new(Settings::from_map(&init.settings))),
            // cwd is the plugin data dir; usage.json persists there.
            store: Arc::new(UsageStore::cwd()),
            store_lock: Arc::new(Mutex::new(())),
        }))
    })
    .await
}
