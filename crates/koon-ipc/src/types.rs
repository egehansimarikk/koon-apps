//! Shared state types exchanged over the `org.koon.*` D-Bus interfaces.
//!
//! Enums travel as D-Bus strings (signature `s`) using the same spelling as the
//! underlying system tools (`powerprofilesctl`, `supergfxctl`), so the wire
//! format stays readable from `busctl` and shell scripts.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zbus::zvariant::{self, OwnedValue, Type, Value};

/// Error returned when parsing a [`PowerProfile`] or [`GpuMode`] from text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown {kind}: {value:?}")]
pub struct ParseStateError {
    kind: &'static str,
    value: String,
}

/// Implements string-based serde, zvariant `Value` conversions and `Type`
/// (signature `s`) for a type that already implements `Display` + `FromStr`.
macro_rules! string_wire_type {
    ($ty:ty) => {
        impl Serialize for $ty {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(&self.to_string())
            }
        }

        impl<'de> Deserialize<'de> for $ty {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let raw = <std::borrow::Cow<'de, str>>::deserialize(d)?;
                raw.parse().map_err(serde::de::Error::custom)
            }
        }

        impl Type for $ty {
            const SIGNATURE: &'static zvariant::Signature = &zvariant::Signature::Str;
        }

        impl From<$ty> for Value<'static> {
            fn from(v: $ty) -> Self {
                Value::from(v.to_string())
            }
        }

        impl TryFrom<OwnedValue> for $ty {
            type Error = zvariant::Error;

            fn try_from(v: OwnedValue) -> Result<Self, Self::Error> {
                let s: String = v.try_into()?;
                s.parse().map_err(|e: ParseStateError| zvariant::Error::Message(e.to_string()))
            }
        }

        impl<'a> TryFrom<Value<'a>> for $ty {
            type Error = zvariant::Error;

            fn try_from(v: Value<'a>) -> Result<Self, Self::Error> {
                let s: &str = v.downcast_ref()?;
                s.parse().map_err(|e: ParseStateError| zvariant::Error::Message(e.to_string()))
            }
        }
    };
}

/// A `power-profiles-daemon` profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PowerProfile {
    PowerSaver,
    #[default]
    Balanced,
    Performance,
}

impl PowerProfile {
    pub const ALL: [PowerProfile; 3] = [Self::PowerSaver, Self::Balanced, Self::Performance];

    /// The identifier used by `powerprofilesctl` and the D-Bus API.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PowerSaver => "power-saver",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }

    /// A human-friendly label for UIs.
    pub const fn label(self) -> &'static str {
        match self {
            Self::PowerSaver => "Power Saver",
            Self::Balanced => "Balanced",
            Self::Performance => "Performance",
        }
    }
}

impl fmt::Display for PowerProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PowerProfile {
    type Err = ParseStateError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "power-saver" | "powersaver" | "power saver" => Ok(Self::PowerSaver),
            "balanced" => Ok(Self::Balanced),
            "performance" => Ok(Self::Performance),
            _ => Err(ParseStateError { kind: "power profile", value: s.to_owned() }),
        }
    }
}

string_wire_type!(PowerProfile);

/// A `supergfxctl` graphics mode.
///
/// `Dedicated` is supergfxd's `AsusMuxDgpu` (MUX switched to the dGPU).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum GpuMode {
    Integrated,
    Hybrid,
    Dedicated,
    Vfio,
    AsusEgpu,
    NvidiaNoModeset,
    #[default]
    Unknown,
}

impl GpuMode {
    /// The identifier understood by `supergfxctl -m`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Integrated => "Integrated",
            Self::Hybrid => "Hybrid",
            Self::Dedicated => "AsusMuxDgpu",
            Self::Vfio => "Vfio",
            Self::AsusEgpu => "AsusEgpu",
            Self::NvidiaNoModeset => "NvidiaNoModeset",
            Self::Unknown => "Unknown",
        }
    }

    /// A human-friendly label for UIs.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Integrated => "Integrated",
            Self::Hybrid => "Hybrid",
            Self::Dedicated => "Dedicated",
            Self::Vfio => "VFIO",
            Self::AsusEgpu => "eGPU",
            Self::NvidiaNoModeset => "NVIDIA (no modeset)",
            Self::Unknown => "Unknown",
        }
    }
}

impl fmt::Display for GpuMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GpuMode {
    type Err = ParseStateError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let norm: String =
            s.trim().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        match norm.as_str() {
            "integrated" => Ok(Self::Integrated),
            "hybrid" => Ok(Self::Hybrid),
            "dedicated" | "asusmuxdgpu" | "dgpu" | "asusmuxdiscreet" => Ok(Self::Dedicated),
            "vfio" => Ok(Self::Vfio),
            "asusegpu" | "egpu" => Ok(Self::AsusEgpu),
            "nvidianomodeset" => Ok(Self::NvidiaNoModeset),
            "unknown" | "none" => Ok(Self::Unknown),
            _ => Err(ParseStateError { kind: "GPU mode", value: s.to_owned() }),
        }
    }
}

string_wire_type!(GpuMode);

/// Pending OS / application update summary published by `koon-hub`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type, Value, OwnedValue)]
pub struct SystemStatus {
    /// Number of pending OS (rpm-ostree) updates; `0` or `1` for image-based systems.
    pub pending_os_updates: u32,
    /// Number of pending Flatpak app/runtime updates.
    pub pending_flatpak_updates: u32,
    /// A staged deployment is waiting for a reboot.
    pub reboot_required: bool,
    /// Unix timestamp (seconds) of the last successful check; `0` if never.
    pub last_checked_unix: u64,
    /// Version string of the booted deployment, if known.
    pub booted_version: String,
}

impl SystemStatus {
    /// Total pending updates across OS and Flatpak.
    pub fn total_pending(&self) -> u32 {
        self.pending_os_updates.saturating_add(self.pending_flatpak_updates)
    }
}

/// Snapshot of everything `org.koon.Perf` exposes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PerfState {
    pub profile: PowerProfile,
    pub gpu_mode: GpuMode,
    /// A GPU mode switch is pending a logout or reboot.
    pub action_required: bool,
}

/// Default-sink audio state published by `koon-audio` (`org.koon.Audio`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type, Value, OwnedValue)]
pub struct AudioState {
    /// Human-readable name of the default output (e.g. `"FiiO K7"`).
    pub sink_name: String,
    /// Volume of the default sink in percent (may exceed 100).
    pub volume_percent: u32,
    pub muted: bool,
    /// The Kōon system-wide equalizer is active (and not bypassed).
    pub eq_enabled: bool,
}

/// Replay-buffer state published by `koon-capture` (`org.koon.Capture`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type, Value, OwnedValue)]
pub struct ReplayStatus {
    /// The replay buffer is recording.
    pub active: bool,
    /// Length of the buffer in seconds.
    pub seconds: u32,
    /// Recorder backend (`"gpu-screen-recorder"`, `"wf-recorder"`, or empty).
    pub backend: String,
    /// Path of the most recently saved clip; empty if none.
    pub last_clip: String,
}

/// Accent palette published by `koon-wall` (`org.koon.Wall`) and stored in
/// `~/.config/koon/theme.json`. Colours are `#rrggbb` strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, Value, OwnedValue)]
pub struct ThemePalette {
    pub accent_hex: String,
    pub surface_hex: String,
    pub bg_hex: String,
    /// Wallpaper the palette was extracted from; empty for the default palette.
    #[serde(default)]
    pub wallpaper: String,
}

impl ThemePalette {
    /// Kōon Sky Blue accent.
    pub const DEFAULT_ACCENT: &'static str = "#38bdf8";
    pub const DEFAULT_SURFACE: &'static str = "#0f172a";
    pub const DEFAULT_BG: &'static str = "#0b0f19";

    /// The stock Kōon palette, keeping `wallpaper`.
    pub fn koon_default(wallpaper: impl Into<String>) -> Self {
        Self {
            accent_hex: Self::DEFAULT_ACCENT.into(),
            surface_hex: Self::DEFAULT_SURFACE.into(),
            bg_hex: Self::DEFAULT_BG.into(),
            wallpaper: wallpaper.into(),
        }
    }

    /// Whether the colours are the stock Kōon palette (wallpaper ignored).
    pub fn is_koon_default(&self) -> bool {
        self.accent_hex.eq_ignore_ascii_case(Self::DEFAULT_ACCENT)
            && self.surface_hex.eq_ignore_ascii_case(Self::DEFAULT_SURFACE)
            && self.bg_hex.eq_ignore_ascii_case(Self::DEFAULT_BG)
    }
}

impl Default for ThemePalette {
    fn default() -> Self {
        Self::koon_default("")
    }
}

/// Control request received over `org.koon.Clip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipRequest {
    /// Open the popup if closed, close it if open.
    Toggle,
    Show,
    Hide,
}

/// Control request received over `org.koon.Hub`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubRequest {
    /// Show the System & Maintenance tab.
    ShowMaintenance,
}

/// Control request received over `org.koon.Audio`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioRequest {
    SetVolume(u32),
    SetMuted(bool),
    SetEqEnabled(bool),
}

/// Control request received over `org.koon.Capture`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureRequest {
    SaveReplay,
    StartReplay(u32),
    StopReplay,
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::{LE, serialized::Context, to_bytes};

    fn dbus_roundtrip<T>(value: &T) -> T
    where
        T: Serialize + for<'de> Deserialize<'de> + Type,
    {
        let ctxt = Context::new_dbus(LE, 0);
        let encoded = to_bytes(ctxt, value).expect("encode");
        encoded.deserialize().expect("decode").0
    }

    #[test]
    fn power_profile_strings_roundtrip() {
        for p in PowerProfile::ALL {
            assert_eq!(p.to_string().parse::<PowerProfile>().unwrap(), p);
        }
        assert_eq!("power_saver".parse::<PowerProfile>().unwrap(), PowerProfile::PowerSaver);
        assert_eq!(" Performance\n".parse::<PowerProfile>().unwrap(), PowerProfile::Performance);
        assert!("turbo".parse::<PowerProfile>().is_err());
    }

    #[test]
    fn gpu_mode_strings_roundtrip() {
        for m in [
            GpuMode::Integrated,
            GpuMode::Hybrid,
            GpuMode::Dedicated,
            GpuMode::Vfio,
            GpuMode::AsusEgpu,
            GpuMode::NvidiaNoModeset,
            GpuMode::Unknown,
        ] {
            assert_eq!(m.to_string().parse::<GpuMode>().unwrap(), m);
        }
        assert_eq!("AsusMuxDgpu".parse::<GpuMode>().unwrap(), GpuMode::Dedicated);
        assert_eq!("dedicated".parse::<GpuMode>().unwrap(), GpuMode::Dedicated);
        assert!("quantum".parse::<GpuMode>().is_err());
    }

    #[test]
    fn signatures() {
        assert_eq!(PowerProfile::SIGNATURE, "s");
        assert_eq!(GpuMode::SIGNATURE, "s");
        assert_eq!(SystemStatus::SIGNATURE, "(uubts)");
        assert_eq!(PerfState::SIGNATURE, "(ssb)");
        assert_eq!(AudioState::SIGNATURE, "(subb)");
        assert_eq!(ReplayStatus::SIGNATURE, "(buss)");
        assert_eq!(ThemePalette::SIGNATURE, "(ssss)");
    }

    #[test]
    fn dbus_wire_roundtrip() {
        assert_eq!(dbus_roundtrip(&PowerProfile::PowerSaver), PowerProfile::PowerSaver);
        assert_eq!(dbus_roundtrip(&GpuMode::Dedicated), GpuMode::Dedicated);

        let status = SystemStatus {
            pending_os_updates: 1,
            pending_flatpak_updates: 7,
            reboot_required: true,
            last_checked_unix: 1_764_000_000,
            booted_version: "42.20261201.0".into(),
        };
        assert_eq!(dbus_roundtrip(&status), status);

        let state = PerfState {
            profile: PowerProfile::Performance,
            gpu_mode: GpuMode::Hybrid,
            action_required: true,
        };
        assert_eq!(dbus_roundtrip(&state), state);

        let audio =
            AudioState { sink_name: "USB DAC".into(), volume_percent: 42, muted: true, eq_enabled: true };
        assert_eq!(dbus_roundtrip(&audio), audio);
        let replay = ReplayStatus {
            active: true,
            seconds: 30,
            backend: "gpu-screen-recorder".into(),
            last_clip: "".into(),
        };
        assert_eq!(dbus_roundtrip(&replay), replay);
        let palette = ThemePalette::koon_default("/usr/share/wallpapers/koon/dunes.png");
        assert_eq!(dbus_roundtrip(&palette), palette);
    }

    #[test]
    fn theme_palette_json() {
        let palette: ThemePalette =
            serde_json::from_str(r##"{"accent_hex":"#ff8800","surface_hex":"#111111","bg_hex":"#000000"}"##)
                .unwrap();
        assert_eq!(palette.wallpaper, "");
        assert!(!palette.is_koon_default());
        assert!(ThemePalette::default().is_koon_default());
        assert!(ThemePalette { accent_hex: "#38BDF8".into(), ..ThemePalette::default() }.is_koon_default());
    }

    #[test]
    fn value_conversions() {
        let v: Value<'static> = GpuMode::Integrated.into();
        assert_eq!(GpuMode::try_from(v).unwrap(), GpuMode::Integrated);

        let owned = OwnedValue::try_from(Value::from(PowerProfile::Balanced)).unwrap();
        assert_eq!(PowerProfile::try_from(owned).unwrap(), PowerProfile::Balanced);

        let bad = OwnedValue::try_from(Value::from("ludicrous")).unwrap();
        assert!(PowerProfile::try_from(bad).is_err());

        let status = SystemStatus { pending_flatpak_updates: 3, ..Default::default() };
        let owned = OwnedValue::try_from(Value::from(status.clone())).unwrap();
        assert_eq!(SystemStatus::try_from(owned).unwrap(), status);
    }

    #[test]
    fn json_roundtrip() {
        let status = SystemStatus {
            pending_os_updates: 1,
            pending_flatpak_updates: 2,
            reboot_required: false,
            last_checked_unix: 42,
            booted_version: String::new(),
        };
        let json = serde_json::to_string(&status).unwrap();
        assert_eq!(serde_json::from_str::<SystemStatus>(&json).unwrap(), status);
        assert_eq!(serde_json::to_string(&PowerProfile::PowerSaver).unwrap(), "\"power-saver\"");
        assert_eq!(serde_json::from_str::<GpuMode>("\"Hybrid\"").unwrap(), GpuMode::Hybrid);
        assert_eq!(status.total_pending(), 3);
    }
}
