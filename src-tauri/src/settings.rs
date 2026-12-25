//! User preferences (Preferences window), persisted as JSON in the app data dir.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::automix::Style;
use crate::engine::AudioConfig;
use crate::midi::Binding;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct MixingSettings {
    /// Max tempo change (±%) the engine applies to beat-match an incoming track.
    pub sync_range_pct: f64,
    /// Range (±%) of a hardware/onscreen tempo slider.
    pub tempo_slider_pct: f64,
    /// Style used when the AI hasn't planned a transition.
    pub default_style: Style,
    /// Snap cue / hot cue points to the beat grid.
    pub quantize: bool,
    pub limiter: bool,
    /// Headphone mix: 0 = cue only, 1 = master only.
    pub cue_mix: f32,
    /// Separate vocals / music in the background for songs loaded on a deck, so the
    /// VOCALS / MUSIC toggles work instantly.
    pub auto_stems: bool,
    /// Prepare every song in the library in the background (vocals / music, then lyrics),
    /// newest imports first, so any song has a full song map when the AI DJ reaches it.
    pub prepare_library: bool,
}

impl Default for MixingSettings {
    fn default() -> Self {
        MixingSettings { sync_range_pct: 8.0, tempo_slider_pct: 8.0, default_style: Style::BassSwap, quantize: true, limiter: true, cue_mix: 0.5, auto_stems: true, prepare_library: true }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct ControllerSettings {
    pub enabled: bool,
    /// MIDI input port name; None = auto-detect a supported controller.
    pub port: Option<String>,
    /// "ddj-flx4" (also DDJ-400) or "none" (learned mappings only).
    pub preset: String,
    pub learned: Vec<Binding>,
    pub jog_sensitivity: f64,
    /// Route audio to the controller's sound card when it connects (like rekordbox).
    pub auto_audio: bool,
}

impl Default for ControllerSettings {
    fn default() -> Self {
        ControllerSettings { enabled: true, port: None, preset: "ddj-flx4".into(), learned: vec![], jog_sensitivity: 1.0, auto_audio: true }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct LibrarySettings {
    /// Tempo range used by BPM detection (picks the right octave).
    pub bpm_min: f64,
    pub bpm_max: f64,
}

impl Default for LibrarySettings {
    fn default() -> Self {
        LibrarySettings { bpm_min: 78.0, bpm_max: 185.0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct AiSettings {
    /// Call the AI again automatically when the queue runs low.
    pub auto_extend: bool,
    /// Legacy single model field (pre-multi-provider), migrated into the per-provider
    /// fields on load (`Settings::load` takes it) and cleared on save; `None` is not serialized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Act out every AI action on screen with the AI cursor (and wait for it).
    pub cursor: bool,
    /// Which AI drives the DJ: "claude" (Claude Code CLI), "opencode" (OpenCode CLI),
    /// "openai" (OpenAI API), "openai_compatible" (any OpenAI-compatible endpoint),
    /// or "none" (user skipped AI setup — manual DJing only).
    pub provider: String,
    /// Claude Code `--model` alias ("sonnet", "opus"); None = Claude Code's default.
    pub claude_model: Option<String>,
    /// OpenCode model id ("provider/model#variant"); None = OpenCode's default.
    pub opencode_model: Option<String>,
    /// OpenAI API settings (used when provider == "openai").
    pub openai: OpenAiSettings,
    /// OpenAI-compatible endpoint settings (used when provider == "openai_compatible").
    pub openai_compatible: OpenAiSettings,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct OpenAiSettings {
    /// API key. Blank = fall back to OPENAI_API_KEY (OpenAI provider only).
    pub api_key: String,
    pub model: String,
    /// e.g. "https://api.openai.com/v1" or "http://localhost:11434/v1". Blank = provider default.
    pub base_url: String,
}

impl OpenAiSettings {
    /// The effective endpoint: configured base_url, else the provider's default.
    pub fn endpoint(&self, default_base: &str) -> String {
        let b = self.base_url.trim().trim_end_matches('/');
        if b.is_empty() {
            default_base.to_string()
        } else {
            b.to_string()
        }
    }
    /// Configured key, else the OPENAI_API_KEY env var (OpenAI provider only).
    pub fn key(&self, allow_env: bool) -> String {
        let k = self.api_key.trim();
        if !k.is_empty() {
            return k.to_string();
        }
        if allow_env {
            std::env::var("OPENAI_API_KEY").unwrap_or_default().trim().to_string()
        } else {
            String::new()
        }
    }
}

impl Default for AiSettings {
    fn default() -> Self {
        AiSettings { auto_extend: true, model: None, cursor: true, provider: "claude".into(), claude_model: None, opencode_model: None, openai: OpenAiSettings::default(), openai_compatible: OpenAiSettings::default() }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Settings {
    pub audio: AudioConfig,
    pub mixing: MixingSettings,
    pub controller: ControllerSettings,
    pub library: LibrarySettings,
    pub ai: AiSettings,
}

pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join("settings.json")
}

impl Settings {
    pub fn load(data_dir: &Path) -> Settings {
        let mut s: Settings = std::fs::read_to_string(path(data_dir)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        // migrate the legacy single model field into the active provider's field
        if let Some(m) = s.ai.model.take() {
            match s.ai.provider.trim().to_ascii_lowercase().as_str() {
                "opencode" => {
                    if s.ai.opencode_model.is_none() {
                        s.ai.opencode_model = Some(m);
                    }
                }
                "openai" => {
                    if s.ai.openai.model.trim().is_empty() {
                        s.ai.openai.model = m;
                    }
                }
                "openai_compatible" => {
                    if s.ai.openai_compatible.model.trim().is_empty() {
                        s.ai.openai_compatible.model = m;
                    }
                }
                "none" => {} // no AI selected: a legacy model must not resurrect Claude Code
                _ => {
                    if s.ai.claude_model.is_none() {
                        s.ai.claude_model = Some(m);
                    }
                }
            }
        }
        s
    }

    pub fn save(&self, data_dir: &Path) -> anyhow::Result<()> {
        let tmp = data_dir.join("settings.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(tmp, path(data_dir))?;
        Ok(())
    }

    /// Push the values that live outside this struct (statics used by analysis/automix).
    pub fn apply_globals(&self) {
        crate::automix::set_sync_range(self.mixing.sync_range_pct);
        crate::analysis::set_bpm_range(self.library.bpm_min, self.library.bpm_max);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_with(ai_json: &str) -> AiSettings {
        let dir = std::env::temp_dir().join(format!("waddle-settings-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(path(&dir), format!("{{\"ai\": {ai_json}}}")).unwrap();
        let s = Settings::load(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        s.ai
    }

    #[test]
    fn legacy_model_migrates_to_the_active_provider_field() {
        let a = load_with("{\"provider\":\"opencode\",\"model\":\"opencode-go/deepseek-v4.1-flash\"}");
        assert_eq!(a.opencode_model.as_deref(), Some("opencode-go/deepseek-v4.1-flash"));
        assert!(a.model.is_none() && a.claude_model.is_none() && a.openai.model.is_empty());

        let b = load_with("{\"provider\":\"claude\",\"model\":\"sonnet\"}");
        assert_eq!(b.claude_model.as_deref(), Some("sonnet"));
        assert!(b.model.is_none());

        let c = load_with("{\"provider\":\"openai\",\"model\":\"gpt-4.1\"}");
        assert_eq!(c.openai.model, "gpt-4.1");
        assert!(c.model.is_none());

        let d = load_with("{\"provider\":\"openai_compatible\",\"model\":\"llama3\"}");
        assert_eq!(d.openai_compatible.model, "llama3");
        assert!(d.model.is_none());
    }

    #[test]
    fn none_provider_does_not_migrate_legacy_model_to_claude() {
        let a = load_with("{\"provider\":\"none\",\"model\":\"sonnet\"}");
        assert_eq!(a.provider, "none");
        assert!(a.model.is_none() && a.claude_model.is_none());
    }

    #[test]
    fn explicit_provider_model_wins_over_legacy() {
        let a = load_with("{\"provider\":\"opencode\",\"model\":\"old/model\",\"opencode_model\":\"new/model\"}");
        assert_eq!(a.opencode_model.as_deref(), Some("new/model"));
        assert!(a.model.is_none());
    }

    #[test]
    fn legacy_model_is_not_serialized_after_load() {
        let a = load_with("{\"provider\":\"openai\",\"model\":\"gpt-4.1\"}");
        let v = serde_json::to_value(&a).unwrap();
        assert!(v.get("model").is_none(), "legacy model is not written back: {v}");
        assert_eq!(v["openai"]["model"], "gpt-4.1");
    }

    #[test]
    fn openai_settings_defaults_and_env_key() {
        let cfg = OpenAiSettings::default();
        assert_eq!(cfg.endpoint("https://api.openai.com/v1"), "https://api.openai.com/v1");
        let with_base = OpenAiSettings { base_url: "http://localhost:11434/v1/".into(), ..Default::default() };
        assert_eq!(with_base.endpoint("https://api.openai.com/v1"), "http://localhost:11434/v1");
    }
}
