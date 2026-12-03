//! 10-band parametric EQ model and PipeWire `filter-chain` config generator.
//!
//! The EQ is a chain of biquads (`preamp → eq_band_1 … eq_band_10`) loaded by
//! `libpipewire-module-filter-chain` as a virtual sink (`koon_eq_input`) whose
//! output feeds the chosen hardware device. Frequency, Q and gain are runtime
//! controls, so most edits are applied live with `pw-cli set-param`; only
//! changing filter types or the output device needs a PipeWire restart.

use serde::{Deserialize, Serialize};

use crate::parsers::{EQ_OUTPUT_NAME, EQ_SINK_NAME};

pub const BANDS: usize = 10;
/// ISO octave band centres.
pub const ISO_FREQS: [f32; BANDS] =
    [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];

pub const FREQ_RANGE: (f32, f32) = (20.0, 20_000.0);
pub const GAIN_RANGE: (f32, f32) = (-24.0, 24.0);
pub const Q_RANGE: (f32, f32) = (0.1, 10.0);
pub const PREAMP_RANGE: (f32, f32) = (-24.0, 12.0);

/// Biquad type of a band.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterKind {
    LowShelf,
    Peaking,
    HighShelf,
}

impl FilterKind {
    /// The filter-chain builtin plugin label.
    pub const fn builtin(self) -> &'static str {
        match self {
            Self::LowShelf => "bq_lowshelf",
            Self::Peaking => "bq_peaking",
            Self::HighShelf => "bq_highshelf",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::LowShelf => "LS",
            Self::Peaking => "PK",
            Self::HighShelf => "HS",
        }
    }

    /// Next type, for a click-to-cycle control.
    pub fn next(self) -> Self {
        match self {
            Self::LowShelf => Self::Peaking,
            Self::Peaking => Self::HighShelf,
            Self::HighShelf => Self::LowShelf,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Band {
    pub kind: FilterKind,
    pub freq: f32,
    pub gain_db: f32,
    pub q: f32,
}

impl Band {
    fn clamped(self) -> Self {
        let fix = |v: f32, (lo, hi): (f32, f32), default: f32| {
            if v.is_finite() { v.clamp(lo, hi) } else { default }
        };
        Self {
            kind: self.kind,
            freq: fix(self.freq, FREQ_RANGE, 1000.0),
            gain_db: fix(self.gain_db, GAIN_RANGE, 0.0),
            q: fix(self.q, Q_RANGE, 1.0),
        }
    }
}

fn default_bands() -> [Band; BANDS] {
    std::array::from_fn(|i| {
        let kind = match i {
            0 => FilterKind::LowShelf,
            i if i == BANDS - 1 => FilterKind::HighShelf,
            _ => FilterKind::Peaking,
        };
        let q = if kind == FilterKind::Peaking { 1.0 } else { 0.7 };
        Band { kind, freq: ISO_FREQS[i], gain_db: 0.0, q }
    })
}

/// Built-in presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Preset {
    Flat,
    BassBoost,
    Vocal,
    GamingFootsteps,
}

impl Preset {
    pub const ALL: [Preset; 4] = [Self::Flat, Self::BassBoost, Self::Vocal, Self::GamingFootsteps];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::BassBoost => "Bass Boost",
            Self::Vocal => "Vocal",
            Self::GamingFootsteps => "Footsteps",
        }
    }

    /// `(preamp, per-band gains)` on the ISO bands.
    const fn curve(self) -> (f32, [f32; BANDS]) {
        match self {
            Self::Flat => (0.0, [0.0; BANDS]),
            Self::BassBoost => (-6.0, [6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
            Self::Vocal => (-4.0, [-2.0, -2.0, -1.0, 0.0, 2.0, 3.0, 4.0, 3.0, 1.0, 0.0]),
            // Cut rumble/explosions, lift the 2–8 kHz band where footsteps live.
            Self::GamingFootsteps => (-5.0, [-4.0, -3.0, -2.0, -1.0, 0.0, 2.0, 4.0, 5.0, 3.0, 0.0]),
        }
    }
}

/// Everything the user configures; persisted as JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EqConfig {
    /// The filter-chain sink is installed.
    pub enabled: bool,
    /// Installed but passing audio through unchanged.
    pub bypass: bool,
    pub preamp_db: f32,
    pub bands: [Band; BANDS],
    /// `node.name` of the hardware sink the EQ plays into (`None` = default).
    pub output: Option<String>,
}

impl Default for EqConfig {
    fn default() -> Self {
        Self { enabled: false, bypass: false, preamp_db: 0.0, bands: default_bands(), output: None }
    }
}

impl EqConfig {
    /// Resets band types/frequencies/Q and applies a preset's gains.
    pub fn apply_preset(&mut self, preset: Preset) {
        let (preamp, gains) = preset.curve();
        self.preamp_db = preamp;
        self.bands = default_bands();
        for (band, gain) in self.bands.iter_mut().zip(gains) {
            band.gain_db = gain;
        }
    }

    /// The preset this configuration currently matches, if any.
    pub fn matching_preset(&self) -> Option<Preset> {
        Preset::ALL.into_iter().find(|&p| {
            let mut probe = self.clone();
            probe.apply_preset(p);
            probe.bands == self.bands && probe.preamp_db == self.preamp_db
        })
    }

    /// All values within safe ranges; non-finite values reset to defaults.
    pub fn clamped(&self) -> Self {
        let preamp = if self.preamp_db.is_finite() {
            self.preamp_db.clamp(PREAMP_RANGE.0, PREAMP_RANGE.1)
        } else {
            0.0
        };
        Self {
            preamp_db: preamp,
            bands: self.bands.map(Band::clamped),
            output: self.output.clone().filter(|o| is_safe_node_name(o)),
            ..self.clone()
        }
    }

    /// EQ is processing audio (installed and not bypassed).
    pub fn is_active(&self) -> bool {
        self.enabled && !self.bypass
    }

    /// The values to load into PipeWire: zero gain everywhere when bypassed.
    fn effective(&self) -> Self {
        let mut eff = self.clamped();
        if eff.bypass {
            eff.preamp_db = 0.0;
            for b in &mut eff.bands {
                b.gain_db = 0.0;
            }
        }
        eff
    }

    /// Settings that cannot change at runtime.
    fn topology(&self) -> ([FilterKind; BANDS], Option<&str>) {
        (self.bands.map(|b| b.kind), self.output.as_deref())
    }
}

/// Node names go into a quoted SPA-JSON string; refuse anything odd.
fn is_safe_node_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_graphic() && c != '"' && c != '\\')
}

/// Whether moving from the applied config to `new` requires restarting
/// PipeWire (as opposed to a live `pw-cli` update).
pub fn needs_restart(applied: Option<&EqConfig>, new: &EqConfig, node_present: bool) -> bool {
    match applied {
        _ if !node_present => true,
        None => true,
        Some(old) => old.topology() != new.topology(),
    }
}

fn node_name(i: usize) -> String {
    format!("eq_band_{}", i + 1)
}

/// Renders the drop-in for `~/.config/pipewire/pipewire.conf.d/90-koon-eq.conf`.
pub fn render_filter_chain(cfg: &EqConfig) -> String {
    let cfg = cfg.effective();
    let mut nodes = String::new();
    nodes.push_str(&format!(
        "                    {{ type = builtin name = preamp label = bq_highshelf control = {{ \"Freq\" = 0.0 \"Q\" = 1.0 \"Gain\" = {:.2} }} }}\n",
        cfg.preamp_db
    ));
    for (i, b) in cfg.bands.iter().enumerate() {
        nodes.push_str(&format!(
            "                    {{ type = builtin name = {} label = {} control = {{ \"Freq\" = {:.1} \"Q\" = {:.3} \"Gain\" = {:.2} }} }}\n",
            node_name(i),
            b.kind.builtin(),
            b.freq,
            b.q,
            b.gain_db
        ));
    }
    let mut links =
        format!("                    {{ output = \"preamp:Out\" input = \"{}:In\" }}\n", node_name(0));
    for i in 0..BANDS - 1 {
        links.push_str(&format!(
            "                    {{ output = \"{}:Out\" input = \"{}:In\" }}\n",
            node_name(i),
            node_name(i + 1)
        ));
    }
    let target = cfg
        .output
        .as_deref()
        .map(|o| format!("\n                target.object = \"{o}\""))
        .unwrap_or_default();

    format!(
        r#"# Managed by koon-audio. Changes made here are overwritten.
# Kōon system-wide parametric equalizer ({BANDS} bands + preamp).
context.modules = [
    {{ name = libpipewire-module-filter-chain
        flags = [ nofail ]
        args = {{
            node.description = "Kōon Equalizer"
            media.name       = "Kōon Equalizer"
            filter.graph = {{
                nodes = [
{nodes}                ]
                links = [
{links}                ]
            }}
            audio.channels = 2
            audio.position = [ FL FR ]
            capture.props = {{
                node.name   = "{EQ_SINK_NAME}"
                media.class = Audio/Sink
            }}
            playback.props = {{
                node.name    = "{EQ_OUTPUT_NAME}"
                node.passive = true{target}
            }}
        }}
    }}
]
"#
    )
}

/// The `Props` pod for `pw-cli set-param <eq-node> Props '<…>'` that loads
/// every runtime control at once.
pub fn live_params(cfg: &EqConfig) -> String {
    let cfg = cfg.effective();
    let mut params = vec![format!("\"preamp:Gain\" {:.2}", cfg.preamp_db)];
    for (i, b) in cfg.bands.iter().enumerate() {
        let n = node_name(i);
        params.push(format!("\"{n}:Freq\" {:.1} \"{n}:Q\" {:.3} \"{n}:Gain\" {:.2}", b.freq, b.q, b.gain_db));
    }
    format!("{{ params = [ {} ] }}", params.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_apply_and_match() {
        let mut cfg = EqConfig::default();
        assert_eq!(cfg.matching_preset(), Some(Preset::Flat));
        for p in Preset::ALL {
            cfg.apply_preset(p);
            assert_eq!(cfg.matching_preset(), Some(p), "{p:?}");
        }
        cfg.apply_preset(Preset::BassBoost);
        assert_eq!(cfg.preamp_db, -6.0);
        assert_eq!(cfg.bands[0].gain_db, 6.0);
        assert_eq!(cfg.bands[0].kind, FilterKind::LowShelf);
        assert_eq!(cfg.bands[9].kind, FilterKind::HighShelf);
        cfg.bands[3].gain_db = 1.5;
        assert_eq!(cfg.matching_preset(), None);
    }

    #[test]
    fn clamping() {
        let mut cfg = EqConfig { preamp_db: -99.0, ..Default::default() };
        cfg.bands[0] = Band { kind: FilterKind::Peaking, freq: 5.0, gain_db: 40.0, q: 0.0 };
        cfg.bands[1] = Band { kind: FilterKind::Peaking, freq: f32::NAN, gain_db: f32::INFINITY, q: 50.0 };
        cfg.output = Some("evil\" } ]".into());
        let c = cfg.clamped();
        assert_eq!(c.preamp_db, -24.0);
        assert_eq!((c.bands[0].freq, c.bands[0].gain_db, c.bands[0].q), (20.0, 24.0, 0.1));
        assert_eq!((c.bands[1].freq, c.bands[1].gain_db, c.bands[1].q), (1000.0, 0.0, 10.0));
        assert_eq!(c.output, None);
    }

    #[test]
    fn render_structure() {
        let mut cfg = EqConfig { enabled: true, ..Default::default() };
        cfg.apply_preset(Preset::BassBoost);
        cfg.output = Some("alsa_output.usb-FiiO_K7-00.analog-stereo".into());
        let conf = render_filter_chain(&cfg);

        assert!(conf.contains("name = libpipewire-module-filter-chain"));
        assert_eq!(conf.matches("type = builtin").count(), 11);
        assert_eq!(conf.matches("output = \"").count(), 10);
        assert!(conf.contains(r#"{ output = "preamp:Out" input = "eq_band_1:In" }"#));
        assert!(conf.contains(r#"{ output = "eq_band_9:Out" input = "eq_band_10:In" }"#));
        assert!(conf.contains(
            r#"name = eq_band_1 label = bq_lowshelf control = { "Freq" = 31.0 "Q" = 0.700 "Gain" = 6.00 }"#
        ));
        assert!(conf.contains(r#"name = eq_band_10 label = bq_highshelf"#));
        assert!(conf.contains(r#"label = bq_highshelf control = { "Freq" = 0.0 "Q" = 1.0 "Gain" = -6.00 }"#));
        assert!(conf.contains(&format!("node.name   = \"{EQ_SINK_NAME}\"")));
        assert!(conf.contains("media.class = Audio/Sink"));
        assert!(conf.contains("target.object = \"alsa_output.usb-FiiO_K7-00.analog-stereo\""));
        // Balanced braces / brackets.
        assert_eq!(conf.matches('{').count(), conf.matches('}').count());
        assert_eq!(conf.matches('[').count(), conf.matches(']').count());

        cfg.output = None;
        assert!(!render_filter_chain(&cfg).contains("target.object"));
    }

    #[test]
    fn bypass_zeroes_gains() {
        let mut cfg = EqConfig { enabled: true, ..Default::default() };
        cfg.apply_preset(Preset::GamingFootsteps);
        let live = live_params(&cfg);
        assert!(live.starts_with("{ params = [ \"preamp:Gain\" -5.00 "));
        assert!(live.contains("\"eq_band_8:Gain\" 5.00"));
        assert!(live.ends_with(" ] }"));

        cfg.bypass = true;
        assert!(!cfg.is_active());
        let live = live_params(&cfg);
        assert!(live.contains("\"preamp:Gain\" 0.00"));
        assert!(live.contains("\"eq_band_8:Freq\" 4000.0"));
        assert!(live.contains("\"eq_band_8:Gain\" 0.00"));
        assert!(!live.contains("Gain\" 5.00"));
        assert!(render_filter_chain(&cfg).contains("\"Gain\" = 0.00 }"));
        assert!(!render_filter_chain(&cfg).contains("\"Gain\" = 5.00"));
    }

    #[test]
    fn restart_rules() {
        let a = EqConfig { enabled: true, ..Default::default() };
        assert!(needs_restart(None, &a, true));
        assert!(needs_restart(Some(&a), &a, false));
        let mut b = a.clone();
        b.bands[4].gain_db = 3.0;
        b.bands[4].freq = 600.0;
        b.bands[4].q = 2.0;
        b.preamp_db = -3.0;
        b.bypass = true;
        assert!(!needs_restart(Some(&a), &b, true));
        b.bands[4].kind = FilterKind::HighShelf;
        assert!(needs_restart(Some(&a), &b, true));
        let c = EqConfig { output: Some("dac".into()), ..a.clone() };
        assert!(needs_restart(Some(&a), &c, true));
    }

    #[test]
    fn settings_json_roundtrip() {
        let mut cfg = EqConfig { enabled: true, output: Some("dac".into()), ..Default::default() };
        cfg.apply_preset(Preset::Vocal);
        let json = serde_json::to_string(&cfg).unwrap();
        assert_eq!(serde_json::from_str::<EqConfig>(&json).unwrap(), cfg);
        // Missing fields fall back to defaults.
        assert_eq!(serde_json::from_str::<EqConfig>("{}").unwrap(), EqConfig::default());
    }

    #[test]
    fn filter_kind_cycle() {
        for k in [FilterKind::LowShelf, FilterKind::Peaking, FilterKind::HighShelf] {
            assert_eq!(k.next().next().next(), k);
        }
    }
}
