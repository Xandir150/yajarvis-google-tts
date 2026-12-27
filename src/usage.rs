//! Monthly character counter with a hard free-tier cap.
//!
//! Google Cloud TTS free allowances (per calendar month, per project):
//! WaveNet and Standard share one SKU — 4,000,000 characters combined;
//! Chirp 3 HD — 1,000,000 characters. The plugin counts characters per
//! voice class separately, reserves them in a persistent file in the
//! plugin data directory (process cwd) *before* every request, and
//! refuses synthesis that would cross the effective limit. A failed
//! request keeps its reservation (conservative: a timeout may still
//! have been billed by Google), so the counter never undercounts.

use std::path::{Path, PathBuf};

pub const FREE_WAVENET_STANDARD: u64 = 4_000_000;
pub const FREE_CHIRP: u64 = 1_000_000;
pub const USAGE_FILE: &str = "usage.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceClass {
    WaveNet,
    Chirp,
    Standard,
}

impl VoiceClass {
    pub fn of_voice(voice: &str) -> Option<Self> {
        if voice.contains("Chirp3-HD") {
            Some(Self::Chirp)
        } else if voice.contains("Wavenet") {
            Some(Self::WaveNet)
        } else if voice.contains("Standard") {
            Some(Self::Standard)
        } else {
            None
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::WaveNet => "WaveNet",
            Self::Chirp => "Chirp 3 HD",
            Self::Standard => "Standard",
        }
    }
    pub fn free_limit(self) -> u64 {
        match self {
            Self::Chirp => FREE_CHIRP,
            _ => FREE_WAVENET_STANDARD,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub wavenet: u64,
    pub chirp: u64,
    pub standard: u64,
    /// Explicit user opt-in to exceed the free allowance (paid usage).
    pub allow_over_free: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            wavenet: FREE_WAVENET_STANDARD,
            chirp: FREE_CHIRP,
            standard: FREE_WAVENET_STANDARD,
            allow_over_free: false,
        }
    }
}

impl Limits {
    fn configured(&self, class: VoiceClass) -> u64 {
        match class {
            VoiceClass::WaveNet => self.wavenet,
            VoiceClass::Chirp => self.chirp,
            VoiceClass::Standard => self.standard,
        }
    }
    /// Effective per-class cap: never above free unless explicitly allowed.
    pub fn effective(&self, class: VoiceClass) -> u64 {
        let cfg = self.configured(class);
        if self.allow_over_free {
            cfg
        } else {
            cfg.min(class.free_limit())
        }
    }
    /// WaveNet+Standard share one Google free pool of 4M characters.
    pub fn effective_combined_ws(&self) -> u64 {
        if self.allow_over_free {
            self.wavenet.max(self.standard)
        } else {
            FREE_WAVENET_STANDARD
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Usage {
    pub month: String, // "2026-12", UTC calendar month
    pub wavenet: u64,
    pub chirp: u64,
    pub standard: u64,
}

impl Usage {
    pub fn new(month: &str) -> Self {
        Usage { month: month.to_string(), wavenet: 0, chirp: 0, standard: 0 }
    }
    pub fn used(&self, class: VoiceClass) -> u64 {
        match class {
            VoiceClass::WaveNet => self.wavenet,
            VoiceClass::Chirp => self.chirp,
            VoiceClass::Standard => self.standard,
        }
    }
    fn add(&mut self, class: VoiceClass, chars: u64) {
        match class {
            VoiceClass::WaveNet => self.wavenet += chars,
            VoiceClass::Chirp => self.chirp += chars,
            VoiceClass::Standard => self.standard += chars,
        }
    }
    /// Roll over to a new calendar month (counters reset).
    pub fn roll_to(&mut self, month: &str) {
        if self.month != month {
            *self = Usage::new(month);
        }
    }
    /// Check and book `chars` for `class`. On refusal nothing changes.
    pub fn reserve(&mut self, class: VoiceClass, chars: u64, limits: &Limits) -> Result<(), String> {
        let cap = limits.effective(class);
        let used = self.used(class);
        if used.saturating_add(chars) > cap {
            return Err(format!(
                "месячный лимит {} исчерпан: использовано {} из {} знаков, запрос на {} знаков отклонён, чтобы не выйти за бесплатный объём Google. Лимит сбросится 1-го числа.",
                class.label(), fmt_num(used), fmt_num(cap), fmt_num(chars)
            ));
        }
        if class != VoiceClass::Chirp {
            let combined = self.wavenet.saturating_add(self.standard);
            let combined_cap = limits.effective_combined_ws();
            if combined.saturating_add(chars) > combined_cap {
                return Err(format!(
                    "общий бесплатный объём WaveNet+Standard исчерпан: использовано {} из {} знаков (у Google это один пул), запрос на {} знаков отклонён. Лимит сбросится 1-го числа.",
                    fmt_num(combined), fmt_num(combined_cap), fmt_num(chars)
                ));
            }
        }
        self.add(class, chars);
        Ok(())
    }
    pub fn remaining(&self, class: VoiceClass, limits: &Limits) -> u64 {
        limits.effective(class).saturating_sub(self.used(class))
    }
    pub fn to_json(&self) -> String {
        serde_json::json!({
            "month": self.month,
            "wavenet": self.wavenet,
            "chirp": self.chirp,
            "standard": self.standard,
        })
        .to_string()
    }
    pub fn from_json(s: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        Some(Usage {
            month: v["month"].as_str()?.to_string(),
            wavenet: v["wavenet"].as_u64().unwrap_or(0),
            chirp: v["chirp"].as_u64().unwrap_or(0),
            standard: v["standard"].as_u64().unwrap_or(0),
        })
    }
}

/// Persistent counter in the plugin data directory (process cwd).
pub struct UsageStore {
    path: PathBuf,
}

impl UsageStore {
    pub fn in_dir(dir: &Path) -> Self {
        UsageStore { path: dir.join(USAGE_FILE) }
    }
    pub fn cwd() -> Self {
        let dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self::in_dir(&dir)
    }
    pub fn load(&self, month: &str) -> Usage {
        let mut usage = std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|s| Usage::from_json(&s))
            .unwrap_or_else(|| Usage::new(month));
        usage.roll_to(month);
        usage
    }
    /// Atomic write (tmp + rename). Failure must block synthesis:
    /// without a persisted reservation the cap cannot be guaranteed.
    pub fn save(&self, usage: &Usage) -> Result<(), String> {
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, usage.to_json())
            .map_err(|e| format!("не удалось записать счётчик знаков: {e}"))?;
        std::fs::rename(&tmp, &self.path)
            .map_err(|e| format!("не удалось сохранить счётчик знаков: {e}"))
    }
    /// Load, roll month, reserve, persist — all before any HTTP request.
    pub fn reserve(&self, class: VoiceClass, chars: u64, limits: &Limits) -> Result<Usage, String> {
        self.reserve_at(class, chars, limits, &current_month())
    }
    pub fn reserve_at(
        &self,
        class: VoiceClass,
        chars: u64,
        limits: &Limits,
        month: &str,
    ) -> Result<Usage, String> {
        let mut usage = self.load(month);
        usage.reserve(class, chars, limits)?;
        self.save(&usage)?;
        Ok(usage)
    }
    pub fn snapshot(&self) -> Usage {
        self.load(&current_month())
    }
}

/// "2026-12" for the current UTC calendar month.
pub fn current_month() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    month_key(secs)
}

pub fn month_key(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}")
}

/// 4000000 -> "4 000 000"
pub fn fmt_num(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_store(tag: &str) -> (PathBuf, UsageStore) {
        let dir = std::env::temp_dir().join(format!(
            "google-tts-usage-test-{}-{}",
            std::process::id(),
            tag
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = UsageStore::in_dir(&dir);
        (dir, store)
    }

    #[test]
    fn month_keys() {
        assert_eq!(month_key(0), "1970-01");
        assert_eq!(month_key(1_767_225_600), "2026-01"); // 2026-01-01 UTC
        assert_eq!(month_key(1_798_761_600), "2027-01"); // 2027-01-01 UTC
        assert_eq!(month_key(1_798_761_599), "2026-12"); // last second of 2026
    }

    #[test]
    fn class_detection() {
        assert_eq!(VoiceClass::of_voice("ru-RU-Wavenet-C"), Some(VoiceClass::WaveNet));
        assert_eq!(VoiceClass::of_voice("ru-RU-Chirp3-HD-Aoede"), Some(VoiceClass::Chirp));
        assert_eq!(VoiceClass::of_voice("ru-RU-Standard-D"), Some(VoiceClass::Standard));
        assert_eq!(VoiceClass::of_voice("ru-RU-SvetlanaNeural"), None);
    }

    #[test]
    fn reserve_up_to_free_cap_then_refuse() {
        let limits = Limits::default();
        let mut u = Usage::new("2026-12");
        u.reserve(VoiceClass::Chirp, 999_900, &limits).unwrap();
        u.reserve(VoiceClass::Chirp, 100, &limits).unwrap();
        assert_eq!(u.chirp, 1_000_000);
        let err = u.reserve(VoiceClass::Chirp, 1, &limits).unwrap_err();
        assert!(err.contains("Chirp 3 HD"), "{err}");
        assert_eq!(u.chirp, 1_000_000, "refusal must not book characters");
        // Other classes unaffected.
        u.reserve(VoiceClass::WaveNet, 10, &limits).unwrap();
    }

    #[test]
    fn wavenet_standard_share_one_pool() {
        let limits = Limits::default();
        let mut u = Usage::new("2026-12");
        u.reserve(VoiceClass::WaveNet, 3_000_000, &limits).unwrap();
        // Per-class Standard cap is 4M, but the shared pool has 1M left.
        let err = u.reserve(VoiceClass::Standard, 1_000_001, &limits).unwrap_err();
        assert!(err.contains("WaveNet+Standard"), "{err}");
        u.reserve(VoiceClass::Standard, 1_000_000, &limits).unwrap();
        assert!(u.reserve(VoiceClass::WaveNet, 1, &limits).is_err());
    }

    #[test]
    fn configured_limit_cannot_exceed_free_without_opt_in() {
        let mut limits = Limits { chirp: 5_000_000, ..Limits::default() };
        assert_eq!(limits.effective(VoiceClass::Chirp), FREE_CHIRP);
        let mut u = Usage::new("2026-12");
        assert!(u.reserve(VoiceClass::Chirp, 1_000_001, &limits).is_err());
        limits.allow_over_free = true;
        assert_eq!(limits.effective(VoiceClass::Chirp), 5_000_000);
        u.reserve(VoiceClass::Chirp, 1_000_001, &limits).unwrap();
    }

    #[test]
    fn lowered_limit_is_respected() {
        let limits = Limits { wavenet: 100, ..Limits::default() };
        let mut u = Usage::new("2026-12");
        u.reserve(VoiceClass::WaveNet, 100, &limits).unwrap();
        assert!(u.reserve(VoiceClass::WaveNet, 1, &limits).is_err());
        assert_eq!(u.remaining(VoiceClass::WaveNet, &limits), 0);
    }

    #[test]
    fn month_rollover_resets() {
        let mut u = Usage::new("2026-12");
        u.reserve(VoiceClass::Chirp, 500, &Limits::default()).unwrap();
        u.roll_to("2026-12");
        assert_eq!(u.chirp, 500);
        u.roll_to("2027-01");
        assert_eq!(u.month, "2027-01");
        assert_eq!(u.chirp, 0);
    }

    #[test]
    fn store_persists_and_rolls_month() {
        let (dir, store) = tmp_store("persist");
        let limits = Limits::default();
        let u = store.reserve_at(VoiceClass::WaveNet, 123, &limits, "2026-12").unwrap();
        assert_eq!(u.wavenet, 123);
        // Fresh store over the same dir sees the reservation.
        let store2 = UsageStore::in_dir(&dir);
        assert_eq!(store2.load("2026-12").wavenet, 123);
        // Next month resets, and the new reservation is what persists.
        let u = store2.reserve_at(VoiceClass::Chirp, 7, &limits, "2027-01").unwrap();
        assert_eq!((u.wavenet, u.chirp), (0, 7));
        assert_eq!(store2.load("2027-01").chirp, 7);
        // Refusal leaves the file untouched.
        assert!(store2.reserve_at(VoiceClass::Chirp, 1_000_000, &limits, "2027-01").is_err());
        assert_eq!(store2.load("2027-01").chirp, 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fmt_numbers() {
        assert_eq!(fmt_num(0), "0");
        assert_eq!(fmt_num(999), "999");
        assert_eq!(fmt_num(1_000_000), "1 000 000");
        assert_eq!(fmt_num(4_000_000), "4 000 000");
    }
}
