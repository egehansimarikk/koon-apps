//! Pure parsers for PipeWire tool output (`pw-dump`, `wpctl`).

use serde_json::Value;

/// `node.name` of the Kōon equalizer sink (filter-chain capture side).
pub const EQ_SINK_NAME: &str = "koon_eq_input";
/// `node.name` of the Kōon equalizer output (filter-chain playback side).
pub const EQ_OUTPUT_NAME: &str = "koon_eq_output";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot parse {what}: {reason}")]
pub struct ParseError {
    what: &'static str,
    reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeKind {
    Sink,
    Source,
    /// An application playback stream (`Stream/Output/Audio`).
    Stream,
}

/// Sample encoding of a PCM format such as `S24LE` or `F32LE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleFormat {
    pub bits: u8,
    pub float: bool,
}

/// Negotiated (active) or best supported (idle) audio format of a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AudioFormat {
    pub sample: Option<SampleFormat>,
    pub rate: Option<u32>,
    pub channels: Option<u32>,
    /// `true` when this is the format currently negotiated (node running);
    /// `false` when derived from `EnumFormat` (node suspended/idle).
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioNode {
    pub id: u32,
    /// `node.name`, the stable identifier used by metadata and `target.object`.
    pub name: String,
    /// Human-readable description (or application name for streams).
    pub description: String,
    pub kind: NodeKind,
    /// `application.name` for streams.
    pub app_name: Option<String>,
    /// Volume in percent on wpctl's (cubic) scale.
    pub volume_percent: Option<u32>,
    pub muted: bool,
    pub format: Option<AudioFormat>,
    /// `running`, `idle`, `suspended`, …
    pub state: Option<String>,
}

impl AudioNode {
    /// The Kōon EQ virtual sink.
    pub fn is_eq(&self) -> bool {
        self.name == EQ_SINK_NAME
    }
}

/// Audio part of the PipeWire graph.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Graph {
    pub sinks: Vec<AudioNode>,
    pub sources: Vec<AudioNode>,
    pub streams: Vec<AudioNode>,
    /// `node.name` of the default sink/source.
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
}

impl Graph {
    pub fn default_sink_node(&self) -> Option<&AudioNode> {
        let name = self.default_sink.as_deref()?;
        self.sinks.iter().find(|n| n.name == name)
    }

    pub fn default_source_node(&self) -> Option<&AudioNode> {
        let name = self.default_source.as_deref()?;
        self.sources.iter().find(|n| n.name == name)
    }

    /// The Kōon EQ sink, if loaded.
    pub fn eq_sink(&self) -> Option<&AudioNode> {
        self.sinks.iter().find(|n| n.is_eq())
    }

    /// Real output devices (everything but the EQ sink).
    pub fn hardware_sinks(&self) -> impl Iterator<Item = &AudioNode> {
        self.sinks.iter().filter(|n| !n.is_eq())
    }
}

/// Maps a SPA sample format name to its bit depth.
pub fn parse_sample_format(name: &str) -> Option<SampleFormat> {
    let upper = name.trim().to_ascii_uppercase();
    // Strip endianness / planar suffixes: S24_32LE, F32P, S16BE …
    let core =
        upper.trim_end_matches('P').trim_end_matches("LE").trim_end_matches("BE").trim_end_matches("OE");
    let (float, digits) = match core.as_bytes().first()? {
        b'S' | b'U' => (false, &core[1..]),
        b'F' => (true, &core[1..]),
        _ => return None,
    };
    // `24_32` = 24 significant bits in a 32-bit container.
    let bits: u8 = digits.split('_').next()?.parse().ok()?;
    matches!(bits, 8 | 16 | 20 | 24 | 32 | 64).then_some(SampleFormat { bits, float })
}

/// Picks a scalar from a SPA pod value that may be a plain value or a choice
/// (`{ "default": …, "min": …, "max": …, "alt1": … }`).
fn choice_default(v: &Value) -> Option<&Value> {
    match v {
        Value::Object(map) => map.get("default"),
        other => Some(other),
    }
}

fn choice_max_u32(v: &Value) -> Option<u32> {
    match v {
        Value::Object(map) => {
            let max = map.get("max").and_then(Value::as_u64);
            let alts = map.iter().filter(|(k, _)| k.starts_with("alt")).filter_map(|(_, v)| v.as_u64()).max();
            let default = map.get("default").and_then(Value::as_u64);
            [max, alts, default].into_iter().flatten().max()
        }
        other => other.as_u64(),
    }
    .and_then(|n| u32::try_from(n).ok())
}

/// Highest-resolution sample format offered by a choice.
fn choice_best_format(v: &Value) -> Option<SampleFormat> {
    let candidates: Vec<&str> = match v {
        Value::Object(map) => map.values().filter_map(Value::as_str).collect(),
        Value::String(s) => vec![s.as_str()],
        _ => return None,
    };
    candidates.into_iter().filter_map(parse_sample_format).max_by_key(|f| (f.bits, f.float))
}

fn parse_format(params: &Value) -> Option<AudioFormat> {
    if let Some(f) = params.get("Format").and_then(|v| v.get(0)) {
        let sample =
            f.get("format").and_then(choice_default).and_then(Value::as_str).and_then(parse_sample_format);
        let rate = f
            .get("rate")
            .and_then(choice_default)
            .and_then(Value::as_u64)
            .and_then(|r| u32::try_from(r).ok());
        let channels = f.get("channels").and_then(choice_default).and_then(Value::as_u64).map(|c| c as u32);
        if sample.is_some() || rate.is_some() {
            return Some(AudioFormat { sample, rate, channels, active: true });
        }
    }
    let f = params.get("EnumFormat").and_then(|v| v.get(0))?;
    let sample = f.get("format").and_then(choice_best_format);
    let rate = f.get("rate").and_then(choice_max_u32);
    let channels = f.get("channels").and_then(choice_default).and_then(Value::as_u64).map(|c| c as u32);
    (sample.is_some() || rate.is_some()).then_some(AudioFormat { sample, rate, channels, active: false })
}

/// Converts a PipeWire linear channel volume to wpctl's cubic percentage.
pub fn linear_to_percent(linear: f64) -> u32 {
    (linear.max(0.0).cbrt() * 100.0).round() as u32
}

fn parse_volume(params: &Value) -> (Option<u32>, bool) {
    let Some(props) = params.get("Props").and_then(|v| v.get(0)) else { return (None, false) };
    let muted = props.get("mute").and_then(Value::as_bool).unwrap_or(false);
    let volume = props
        .get("channelVolumes")
        .and_then(Value::as_array)
        .map(|vols| vols.iter().filter_map(Value::as_f64).collect::<Vec<_>>())
        .filter(|v| !v.is_empty())
        .map(|v| v.iter().sum::<f64>() / v.len() as f64)
        .or_else(|| props.get("volume").and_then(Value::as_f64))
        .map(linear_to_percent);
    (volume, muted)
}

fn metadata_name(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => map.get("name").and_then(Value::as_str).map(str::to_owned),
        // Older WirePlumber stores the JSON as a string.
        Value::String(s) => serde_json::from_str::<Value>(s).ok().as_ref().and_then(metadata_name),
        _ => None,
    }
}

/// Parses `pw-dump` JSON into the audio [`Graph`].
pub fn parse_pw_dump(json: &str) -> Result<Graph, ParseError> {
    let root: Value =
        serde_json::from_str(json).map_err(|e| ParseError { what: "pw-dump", reason: e.to_string() })?;
    let objects =
        root.as_array().ok_or(ParseError { what: "pw-dump", reason: "expected an array".into() })?;

    let mut graph = Graph::default();
    for obj in objects {
        let ty = obj.get("type").and_then(Value::as_str).unwrap_or("");
        if ty.ends_with(":Metadata") {
            if obj.pointer("/props/metadata.name").and_then(Value::as_str) != Some("default") {
                continue;
            }
            for entry in obj.get("metadata").and_then(Value::as_array).into_iter().flatten() {
                let key = entry.get("key").and_then(Value::as_str).unwrap_or("");
                let value = entry.get("value").and_then(metadata_name);
                match key {
                    "default.audio.sink" => graph.default_sink = value,
                    "default.audio.source" => graph.default_source = value,
                    _ => {}
                }
            }
            continue;
        }
        if !ty.ends_with(":Node") {
            continue;
        }
        let Some(info) = obj.get("info") else { continue };
        let props = info.get("props").cloned().unwrap_or(Value::Null);
        let prop = |k: &str| props.get(k).and_then(Value::as_str).map(str::to_owned);
        let kind = match prop("media.class").as_deref() {
            Some("Audio/Sink") => NodeKind::Sink,
            Some("Audio/Source") => NodeKind::Source,
            Some("Stream/Output/Audio") => NodeKind::Stream,
            _ => continue,
        };
        let Some(id) = obj.get("id").and_then(Value::as_u64).and_then(|i| u32::try_from(i).ok()) else {
            continue;
        };
        let name = prop("node.name").unwrap_or_default();
        let app_name = prop("application.name");
        let description = match kind {
            NodeKind::Stream => {
                app_name.clone().or_else(|| prop("node.description")).or_else(|| prop("media.name"))
            }
            _ => prop("node.description").or_else(|| prop("node.nick")),
        }
        .unwrap_or_else(|| name.clone());
        let params = info.get("params").cloned().unwrap_or(Value::Null);
        let (volume_percent, muted) = parse_volume(&params);
        let node = AudioNode {
            id,
            name,
            description,
            kind,
            app_name,
            volume_percent,
            muted,
            format: parse_format(&params),
            state: info.get("state").and_then(Value::as_str).map(str::to_owned),
        };
        match kind {
            NodeKind::Sink => graph.sinks.push(node),
            NodeKind::Source => graph.sources.push(node),
            NodeKind::Stream => graph.streams.push(node),
        }
    }
    Ok(graph)
}

/// `44100` → `"44.1 kHz"`, `192000` → `"192 kHz"`.
pub fn format_rate(rate: u32) -> String {
    if rate.is_multiple_of(1000) {
        format!("{} kHz", rate / 1000)
    } else {
        format!("{:.1} kHz", f64::from(rate) / 1000.0)
    }
}

/// e.g. `"24-bit / 192 kHz"`, `"32-bit float / 48 kHz"`, `"Idle · up to 48 kHz"`.
pub fn format_label(format: &AudioFormat) -> String {
    let bits = format
        .sample
        .map(|s| if s.float { format!("{}-bit float", s.bits) } else { format!("{}-bit", s.bits) });
    let rate = format.rate.map(format_rate);
    let body = match (bits, rate) {
        (Some(b), Some(r)) => format!("{b} / {r}"),
        (Some(b), None) => b,
        (None, Some(r)) => r,
        (None, None) => return "Unknown format".into(),
    };
    if format.active { body } else { format!("Idle · up to {body}") }
}

/// Parses `wpctl get-volume` output (`Volume: 0.40 [MUTED]`) into
/// `(percent, muted)`.
pub fn parse_wpctl_volume(text: &str) -> Option<(u32, bool)> {
    let rest = text.trim().strip_prefix("Volume:")?.trim();
    let number = rest.split_whitespace().next()?;
    let value: f64 = number.parse().ok()?;
    Some(((value * 100.0).round() as u32, rest.contains("[MUTED]")))
}

/// Parses the `Audio` section of `wpctl status` (fallback when `pw-dump`
/// is unavailable). Formats are not available from this output.
pub fn parse_wpctl_status(text: &str) -> Graph {
    #[derive(PartialEq)]
    enum Section {
        None,
        Sinks,
        Sources,
        Streams,
        Other,
    }

    let mut graph = Graph::default();
    let mut in_audio = false;
    let mut section = Section::None;

    for raw in text.lines() {
        if !raw.starts_with([' ', '│', '├', '└']) && !raw.trim().is_empty() {
            in_audio = raw.trim() == "Audio";
            section = Section::None;
            continue;
        }
        if !in_audio {
            continue;
        }
        let line = raw.trim_start_matches(|c: char| c.is_whitespace() || "│├└─".contains(c));
        if let Some(header) = line.strip_suffix(':') {
            section = match header.trim() {
                "Sinks" => Section::Sinks,
                "Sources" => Section::Sources,
                "Streams" => Section::Streams,
                _ => Section::Other,
            };
            continue;
        }
        if matches!(section, Section::None | Section::Other) || line.is_empty() {
            continue;
        }
        // Stream port lines look like `  73. output_FL  > Device:playback_FL`.
        if line.contains(" > ") || line.contains(" < ") {
            continue;
        }
        let (is_default, line) = match line.strip_prefix('*') {
            Some(rest) => (true, rest.trim_start()),
            None => (false, line),
        };
        let Some((id, rest)) = line.split_once(". ") else { continue };
        let Ok(id) = id.trim().parse::<u32>() else { continue };
        let (name_part, attrs) = match rest.find('[') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let description = name_part.trim().to_owned();
        let volume_percent = attrs
            .split("vol:")
            .nth(1)
            .and_then(|s| s.split(|c: char| c == ']' || c.is_whitespace()).find(|t| !t.is_empty()))
            .and_then(|v| v.parse::<f64>().ok())
            .map(|v| (v * 100.0).round() as u32);
        let muted = attrs.contains("MUTED");
        let kind = match section {
            Section::Sinks => NodeKind::Sink,
            Section::Sources => NodeKind::Source,
            _ => NodeKind::Stream,
        };
        let node = AudioNode {
            id,
            // wpctl does not print node.name; the id keeps it unique.
            name: format!("#{id}"),
            description: description.clone(),
            kind,
            app_name: (kind == NodeKind::Stream).then_some(description),
            volume_percent,
            muted,
            format: None,
            state: None,
        };
        match kind {
            NodeKind::Sink => {
                if is_default {
                    graph.default_sink = Some(node.name.clone());
                }
                graph.sinks.push(node);
            }
            NodeKind::Source => {
                if is_default {
                    graph.default_source = Some(node.name.clone());
                }
                graph.sources.push(node);
            }
            NodeKind::Stream => graph.streams.push(node),
        }
    }
    graph
}

#[cfg(test)]
mod tests {
    use super::*;

    const PW_DUMP: &str = r#"[
      { "id": 0, "type": "PipeWire:Interface:Core", "info": {} },
      { "id": 41, "type": "PipeWire:Interface:Metadata",
        "props": { "metadata.name": "default" },
        "metadata": [
          { "subject": 0, "key": "default.configured.audio.sink", "type": "Spa:String:JSON", "value": { "name": "old" } },
          { "subject": 0, "key": "default.audio.sink", "type": "Spa:String:JSON", "value": { "name": "alsa_output.usb-FiiO_K7-00.analog-stereo" } },
          { "subject": 0, "key": "default.audio.source", "type": "Spa:String:JSON", "value": "{\"name\":\"alsa_input.pci-0000_00_1f.3.analog-stereo\"}" }
        ] },
      { "id": 42, "type": "PipeWire:Interface:Metadata", "props": { "metadata.name": "settings" }, "metadata": [] },
      { "id": 60, "type": "PipeWire:Interface:Node",
        "info": { "state": "running",
          "props": { "media.class": "Audio/Sink", "node.name": "alsa_output.usb-FiiO_K7-00.analog-stereo", "node.description": "FiiO K7" },
          "params": {
            "Format": [ { "mediaType": "audio", "mediaSubtype": "raw", "format": "S24LE", "rate": 192000, "channels": 2 } ],
            "Props": [ { "volume": 1.0, "mute": false, "channelVolumes": [ 0.125, 0.125 ] }, { "params": [] } ]
          } } },
      { "id": 61, "type": "PipeWire:Interface:Node",
        "info": { "state": "suspended",
          "props": { "media.class": "Audio/Sink", "node.name": "alsa_output.pci-0000_00_1f.3.analog-stereo", "node.description": "Built-in Audio" },
          "params": {
            "Format": [],
            "EnumFormat": [ { "mediaType": "audio", "format": { "default": "S32LE", "alt1": "S32LE", "alt2": "S16LE" },
                              "rate": { "default": 48000, "min": 44100, "max": 48000 }, "channels": 2 } ],
            "Props": [ { "mute": true, "channelVolumes": [ 0.064, 0.064 ] } ]
          } } },
      { "id": 62, "type": "PipeWire:Interface:Node",
        "info": { "props": { "media.class": "Audio/Source", "node.name": "alsa_input.pci-0000_00_1f.3.analog-stereo", "node.description": "Built-in Mic" },
          "params": { "Format": [ { "format": "F32LE", "rate": 44100, "channels": 1 } ] } } },
      { "id": 70, "type": "PipeWire:Interface:Node",
        "info": { "state": "running",
          "props": { "media.class": "Stream/Output/Audio", "node.name": "Firefox", "application.name": "Firefox", "media.name": "YouTube" },
          "params": { "Props": [ { "mute": false, "channelVolumes": [ 1.0, 1.0 ] } ] } } },
      { "id": 71, "type": "PipeWire:Interface:Node",
        "info": { "props": { "media.class": "Audio/Sink", "node.name": "koon_eq_input", "node.description": "Kōon Equalizer" }, "params": {} } },
      { "id": 72, "type": "PipeWire:Interface:Node",
        "info": { "props": { "media.class": "Video/Source", "node.name": "cam" } } }
    ]"#;

    #[test]
    fn pw_dump_graph() {
        let g = parse_pw_dump(PW_DUMP).unwrap();
        assert_eq!(g.sinks.len(), 3);
        assert_eq!(g.sources.len(), 1);
        assert_eq!(g.streams.len(), 1);

        let dac = g.default_sink_node().unwrap();
        assert_eq!(dac.id, 60);
        assert_eq!(dac.description, "FiiO K7");
        assert_eq!(dac.volume_percent, Some(50));
        assert!(!dac.muted);
        let fmt = dac.format.unwrap();
        assert_eq!(fmt.sample, Some(SampleFormat { bits: 24, float: false }));
        assert_eq!(fmt.rate, Some(192_000));
        assert_eq!(format_label(&fmt), "24-bit / 192 kHz");

        let builtin = &g.sinks[1];
        assert!(builtin.muted);
        assert_eq!(builtin.volume_percent, Some(40));
        assert_eq!(format_label(&builtin.format.unwrap()), "Idle · up to 32-bit / 48 kHz");

        // Metadata stored as a JSON string is understood too.
        let mic = g.default_source_node().unwrap();
        assert_eq!(format_label(&mic.format.unwrap()), "32-bit float / 44.1 kHz");

        let ff = &g.streams[0];
        assert_eq!((ff.id, ff.description.as_str(), ff.volume_percent), (70, "Firefox", Some(100)));

        assert_eq!(g.eq_sink().map(|n| n.id), Some(71));
        assert_eq!(g.hardware_sinks().count(), 2);
    }

    #[test]
    fn pw_dump_rejects_garbage() {
        assert!(parse_pw_dump("not json").is_err());
        assert!(parse_pw_dump("{}").is_err());
        assert_eq!(parse_pw_dump("[]").unwrap(), Graph::default());
    }

    #[test]
    fn sample_formats() {
        let f = |s| parse_sample_format(s).map(|f| (f.bits, f.float));
        assert_eq!(f("S16LE"), Some((16, false)));
        assert_eq!(f("S24LE"), Some((24, false)));
        assert_eq!(f("S24_32LE"), Some((24, false)));
        assert_eq!(f("S32BE"), Some((32, false)));
        assert_eq!(f("F32LE"), Some((32, true)));
        assert_eq!(f("F32P"), Some((32, true)));
        assert_eq!(f("F64LE"), Some((64, true)));
        assert_eq!(f("U8"), Some((8, false)));
        assert_eq!(f("ENCODED"), None);
        assert_eq!(f(""), None);
    }

    #[test]
    fn rate_labels() {
        assert_eq!(format_rate(48_000), "48 kHz");
        assert_eq!(format_rate(44_100), "44.1 kHz");
        assert_eq!(format_rate(88_200), "88.2 kHz");
        assert_eq!(format_label(&AudioFormat::default()), "Unknown format");
    }

    #[test]
    fn volume_scale() {
        assert_eq!(linear_to_percent(0.064), 40);
        assert_eq!(linear_to_percent(1.0), 100);
        assert_eq!(linear_to_percent(-1.0), 0);
    }

    #[test]
    fn wpctl_volume() {
        assert_eq!(parse_wpctl_volume("Volume: 0.40\n"), Some((40, false)));
        assert_eq!(parse_wpctl_volume("Volume: 1.25 [MUTED]"), Some((125, true)));
        assert_eq!(parse_wpctl_volume("garbage"), None);
    }

    const WPCTL_STATUS: &str = "\
PipeWire 'pipewire-0' [1.6.12, user@host, cookie:1]
 └─ Clients:
        33. WirePlumber                         [1.6.12, user@host, pid:1]

Audio
 ├─ Devices:
 │      49. GB206 High Definition Audio Controller [alsa]
 │      50. Built-in Audio                      [alsa]
 │
 ├─ Sinks:
 │  *   60. FiiO K7                             [vol: 0.50]
 │      61. Built-in Audio Analog Stereo        [vol: 0.40 MUTED]
 │
 ├─ Sources:
 │  *   62. Built-in Audio Analog Stereo        [vol: 1.00]
 │
 ├─ Filters:
 │
 └─ Streams:
        70. Firefox
             71. output_FL       > FiiO K7:playback_FL	[active]
             72. output_FR       > FiiO K7:playback_FR	[active]

Video
 ├─ Devices:
 │      80. Camera                              [v4l2]
 └─ Sinks:
 │  *   81. Not audio
";

    #[test]
    fn wpctl_status_fallback() {
        let g = parse_wpctl_status(WPCTL_STATUS);
        assert_eq!(g.sinks.iter().map(|n| n.id).collect::<Vec<_>>(), [60, 61]);
        assert_eq!(g.default_sink_node().unwrap().description, "FiiO K7");
        assert_eq!(g.sinks[0].volume_percent, Some(50));
        assert!(g.sinks[1].muted);
        assert_eq!(g.sinks[1].volume_percent, Some(40));
        assert_eq!(g.default_source_node().unwrap().id, 62);
        assert_eq!(g.streams.len(), 1);
        assert_eq!(g.streams[0].app_name.as_deref(), Some("Firefox"));
    }
}
