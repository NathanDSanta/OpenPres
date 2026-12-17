//! The audio mixer is 16 stereo buses. Each bus mixes any number of input devices (a channel
//! or a channel pair each) and plays on any number of output devices (the same). Media players
//! and the stream encoder attach to buses too.
//!
//! * each input's `gain_db`    - how loud that input goes into the bus (-20 .. +40 dB)
//! * each output's `volume_db` - how loud the bus plays on that device, -100 (= -inf) .. +10 dB
//! * the bus' `muted`          - silences everything that leaves the bus (devices and stream)
//!
//! Devices can have nicknames (`device_names`, by device id), shown in place of their names.
//!
//! Besides devices, a bus' outputs can be the app's own destinations (the stream, the
//! recording, the phones listening) and its inputs the media player. Each has its level like a
//! device does, and a destination only gets the buses that list it: the stream and the
//! recording take the one bus that has them, phones hear the buses that have a Phones output,
//! and media only sounds on buses that have a Media input.

use crate::{error::AppError, storage};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub const BUSES: u8 = 16;
/// Output devices per bus.
pub const MAX_OUTPUTS: usize = 8;
/// Input devices per bus.
pub const MAX_INPUTS: usize = 8;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelMode {
    #[default]
    Mono,
    Stereo,
}

impl ChannelMode {
    pub fn channel_count(self) -> usize {
        match self {
            ChannelMode::Mono => 1,
            ChannelMode::Stereo => 2,
        }
    }
}

/// A device channel (mono) or channel pair (stereo).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceTap {
    /// Device id as returned by `/devices/audio` (empty for the app's own inputs and outputs).
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub mode: ChannelMode,
    /// 0-based device channels: one for mono, two for stereo.
    #[serde(default)]
    pub channels: Vec<u16>,
}

/// What a bus input is: a device, or the media player (videos and audio from Media).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    #[default]
    Device,
    Media,
}

/// Where a bus output goes: a device, or one of the app's own destinations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputKind {
    #[default]
    Device,
    Stream,
    Recording,
    /// Listening on phones (the viewers and the translation channels).
    Phones,
}

impl InputKind {
    fn is_device(&self) -> bool {
        *self == InputKind::Device
    }
}

impl OutputKind {
    fn is_device(&self) -> bool {
        *self == OutputKind::Device
    }
}

/// One input of a bus: a device channel or pair, with its gain and an optional name
/// ("Pulpit mic").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BusInput {
    #[serde(flatten)]
    pub tap: DeviceTap,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "InputKind::is_device")]
    pub kind: InputKind,
}

/// One output of a bus: a device channel or pair, with its volume.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BusOutput {
    #[serde(flatten)]
    pub tap: DeviceTap,
    #[serde(default)]
    pub volume_db: f32,
    #[serde(default, skip_serializing_if = "OutputKind::is_device")]
    pub kind: OutputKind,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BusConfig {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub muted: bool,
    /// Everything that goes into the bus, each with its own gain.
    #[serde(default)]
    pub inputs: Vec<BusInput>,
    /// Where the bus plays: several devices can get the same mix (the PA and a recorder…),
    /// each at its own volume.
    #[serde(default)]
    pub outputs: Vec<BusOutput>,
    // Before several inputs (saved files and older Managers): one input with the bus' gain,
    // and one fader for every output. Moved into `inputs` and `outputs` (validate).
    #[serde(default, rename = "input", deserialize_with = "present", skip_serializing)]
    legacy_input: Option<Option<DeviceTap>>,
    #[serde(default, rename = "gain_db", skip_serializing)]
    legacy_gain: Option<f32>,
    #[serde(default, rename = "volume_db", skip_serializing)]
    legacy_volume: Option<f32>,
    /// Before several outputs: the one output.
    #[serde(default, rename = "output", skip_serializing)]
    legacy_output: Option<DeviceTap>,
    /// The bus fader of a file from before several outputs (for the app's outputs, once).
    #[serde(skip)]
    old_fader: Option<f32>,
    /// Sent in an older format: by a Manager that doesn't know the app's inputs and outputs.
    #[serde(skip)]
    from_older: bool,
}

/// Tells a field that was sent as `null` from one that wasn't sent.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Ok(Some(Option::deserialize(d)?))
}

impl BusConfig {
    fn new(number: u8) -> Self {
        Self {
            name: format!("Bus {number}"),
            ..Default::default()
        }
    }

    /// The fields Managers before several inputs read: the first input and its gain, and the
    /// first output's volume as the bus fader.
    pub fn legacy_view(&self) -> Value {
        let mut v = serde_json::to_value(self).unwrap_or_default();
        let first = self.inputs.iter().find(|i| i.kind.is_device());
        v["input"] = serde_json::to_value(first.map(|i| &i.tap)).unwrap_or_default();
        v["gain_db"] = first.map(|i| i.gain_db).unwrap_or(0.0).into();
        v["volume_db"] = self.outputs.iter().find(|o| o.kind.is_device()).map(|o| o.volume_db).unwrap_or(0.0).into();
        v
    }

    pub fn media(&self) -> Option<&BusInput> {
        self.inputs.iter().find(|i| i.kind == InputKind::Media)
    }

    pub fn output(&self, kind: OutputKind) -> Option<&BusOutput> {
        self.outputs.iter().find(|o| o.kind == kind)
    }

    /// Moves the fields of the older formats into `inputs` and `outputs`.
    fn upgrade(&mut self) {
        if let Some(tap) = self.legacy_output.take() {
            if self.outputs.is_empty() {
                self.outputs.push(BusOutput { tap, volume_db: 0.0, kind: OutputKind::Device });
            }
        }
        self.from_older |= self.legacy_input.is_some() || self.legacy_gain.is_some() || self.legacy_volume.is_some();
        let gain = self.legacy_gain.take();
        // The one input an older Manager edits is the first device.
        let at = self.inputs.iter().position(|i| i.kind.is_device());
        match (self.legacy_input.take(), at) {
            (Some(Some(tap)), _) => {
                let old = at.map(|k| &self.inputs[k]);
                let gain_db = gain.or(old.map(|i| i.gain_db)).unwrap_or(0.0);
                let name = old.map(|i| i.name.clone()).unwrap_or_default();
                let first = BusInput { tap, gain_db, name, kind: InputKind::Device };
                match at {
                    Some(k) => self.inputs[k] = first,
                    None => self.inputs.insert(0, first),
                }
            }
            (Some(None), Some(k)) => {
                self.inputs.remove(k);
            }
            (_, at) => {
                if let (Some(g), Some(k)) = (gain, at) {
                    self.inputs[k].gain_db = g;
                }
            }
        }
        if let Some(v) = self.legacy_volume.take() {
            self.old_fader = Some(v);
            for o in self.outputs.iter_mut() {
                o.volume_db = v;
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioConfig {
    pub buses: Vec<BusConfig>,
    /// Nicknames of devices, by device id ("Sound desk" for "USB Audio CODEC").
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub device_names: BTreeMap<String, String>,
    /// The app's inputs and outputs were added to the buses (see `route_apps`).
    #[serde(default)]
    pub app_routes: bool,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            buses: (1..=BUSES).map(BusConfig::new).collect(),
            device_names: BTreeMap::new(),
            app_routes: false,
        }
    }
}

/// Fixed ids of the graph nodes that belong to a bus' devices: the `index`th input of a bus
/// (the first has the id the only input used to have).
pub fn input_node_id(bus: u8, index: usize) -> Uuid {
    Uuid::from_u128(0x0a0d_10_00 + bus as u128 + ((index as u128) << 16))
}
/// The `index`th output of a bus (the first has the id the only output used to have).
pub fn output_node_id(bus: u8, index: usize) -> Uuid {
    Uuid::from_u128(0x0a0d_20_00 + bus as u128 + ((index as u128) << 16))
}

fn check_tap(bus: usize, what: &str, tap: &DeviceTap) -> Result<(), AppError> {
    if tap.device_id.trim().is_empty() {
        return Err(AppError::BadRequest(format!("bus {bus}: choose an {what} device")));
    }
    if tap.channels.len() != tap.mode.channel_count() {
        return Err(AppError::BadRequest(format!(
            "bus {bus}: a {} {what} needs {} channel(s)",
            if tap.mode == ChannelMode::Mono { "mono" } else { "stereo" },
            tap.mode.channel_count()
        )));
    }
    if tap.channels.iter().any(|c| *c >= 256) {
        return Err(AppError::BadRequest(format!("bus {bus}: channel out of range")));
    }
    Ok(())
}

fn check_db(bus: usize, label: &str, value: f32, min: f32, max: f32) -> Result<(), AppError> {
    if !value.is_finite() || value < min || value > max {
        return Err(AppError::BadRequest(format!(
            "bus {bus}: {label} must be between {min} and {max} dB"
        )));
    }
    Ok(())
}

impl AudioConfig {
    pub fn validate(&mut self) -> Result<(), AppError> {
        self.buses.truncate(BUSES as usize);
        while self.buses.len() < BUSES as usize {
            let n = self.buses.len() as u8 + 1;
            self.buses.push(BusConfig::new(n));
        }
        for (i, bus) in self.buses.iter_mut().enumerate() {
            let n = i + 1;
            let trimmed = bus.name.trim();
            bus.name = if trimmed.is_empty() {
                format!("Bus {n}")
            } else {
                trimmed.chars().take(40).collect()
            };
            bus.upgrade();
            if bus.inputs.len() > MAX_INPUTS {
                return Err(AppError::BadRequest(format!("bus {n}: up to {MAX_INPUTS} inputs")));
            }
            if bus.inputs.iter().filter(|i| i.kind == InputKind::Media).count() > 1 {
                return Err(AppError::BadRequest(format!("bus {n}: media is already an input")));
            }
            for input in bus.inputs.iter_mut() {
                if input.kind != InputKind::Device {
                    input.tap = DeviceTap::default();
                    check_db(n, "gain", input.gain_db, -20.0, 40.0)?;
                    input.name.clear();
                    continue;
                }
                check_tap(n, "input", &input.tap)?;
                check_db(n, "gain", input.gain_db, -20.0, 40.0)?;
                input.name = input.name.trim().chars().take(40).collect();
            }
            if bus.outputs.len() > MAX_OUTPUTS {
                return Err(AppError::BadRequest(format!("bus {n}: up to {MAX_OUTPUTS} outputs")));
            }
            if bus.outputs.iter().filter(|o| o.kind == OutputKind::Phones).count() > 1 {
                return Err(AppError::BadRequest(format!("bus {n}: the phones are already an output")));
            }
            for output in bus.outputs.iter_mut() {
                if output.kind != OutputKind::Device {
                    output.tap = DeviceTap::default();
                } else {
                    check_tap(n, "output", &output.tap)?;
                }
                check_db(n, "volume", output.volume_db, -100.0, 10.0)?;
            }
        }
        // One stream and one recording: they take one bus.
        for (kind, what) in [(OutputKind::Stream, "the stream"), (OutputKind::Recording, "the recording")] {
            if self.buses.iter().flat_map(|b| &b.outputs).filter(|o| o.kind == kind).count() > 1 {
                return Err(AppError::BadRequest(format!("{what} can be the output of one bus only")));
            }
        }
        self.device_names = std::mem::take(&mut self.device_names)
            .into_iter()
            .map(|(id, name)| (id, name.trim().chars().take(40).collect::<String>()))
            .filter(|(id, name)| !id.is_empty() && !name.is_empty())
            .take(200)
            .collect();
        Ok(())
    }

    pub fn bus(&self, number: u8) -> Option<&BusConfig> {
        self.buses.get(number.checked_sub(1)? as usize)
    }

    fn bus_mut(&mut self, number: u8) -> Option<&mut BusConfig> {
        self.buses.get_mut(number.checked_sub(1)? as usize)
    }

    /// The bus that has the stream (or the recording) as an output, and its volume.
    pub fn app_output(&self, kind: OutputKind) -> Option<(u8, f32)> {
        self.buses.iter().enumerate().find_map(|(i, b)| b.output(kind).map(|o| (i as u8 + 1, o.volume_db)))
    }

    /// Gives bus `bus` a Media input (at 0 dB) if it hasn't one. True if it was added.
    pub fn ensure_media(&mut self, bus: u8) -> bool {
        match self.bus_mut(bus) {
            Some(b) if b.media().is_none() && b.inputs.len() < MAX_INPUTS => {
                b.inputs.push(BusInput { tap: DeviceTap::default(), gain_db: 0.0, name: String::new(), kind: InputKind::Media });
                true
            }
            _ => false,
        }
    }

    /// Gives bus `bus` a Phones output (at `volume_db`) if it hasn't one. True if it was added.
    pub fn ensure_phones(&mut self, bus: u8, volume_db: f32) -> bool {
        match self.bus_mut(bus) {
            Some(b) if b.output(OutputKind::Phones).is_none() && b.outputs.len() < MAX_OUTPUTS => {
                b.outputs.push(BusOutput { tap: DeviceTap::default(), volume_db, kind: OutputKind::Phones });
                true
            }
            _ => false,
        }
    }

    /// Moves the stream (or the recording) output to bus `bus`, keeping its volume; adds it at
    /// 0 dB if no bus had it. True if anything changed.
    pub fn move_app_output(&mut self, kind: OutputKind, bus: u8) -> bool {
        let old = self.app_output(kind);
        if old.map(|(b, _)| b) == Some(bus) || self.bus(bus).is_none_or(|b| b.outputs.len() >= MAX_OUTPUTS) {
            return false;
        }
        for b in self.buses.iter_mut() {
            b.outputs.retain(|o| o.kind != kind);
        }
        let volume_db = old.map(|(_, v)| v).unwrap_or(0.0);
        if let Some(b) = self.bus_mut(bus) {
            b.outputs.push(BusOutput { tap: DeviceTap::default(), volume_db, kind });
        }
        true
    }

    /// A Manager that doesn't know the app's inputs and outputs sends buses without them:
    /// those buses keep the ones they had.
    pub fn keep_app_routes(&mut self, old: &AudioConfig) {
        for (bus, before) in self.buses.iter_mut().zip(&old.buses) {
            if !bus.from_older {
                continue;
            }
            if !bus.inputs.iter().any(|i| i.kind != InputKind::Device) {
                bus.inputs.extend(before.inputs.iter().filter(|i| i.kind != InputKind::Device).cloned());
            }
            if !bus.outputs.iter().any(|o| o.kind != OutputKind::Device) {
                bus.outputs.extend(before.outputs.iter().filter(|o| o.kind != OutputKind::Device).cloned());
            }
        }
        self.app_routes |= old.app_routes;
    }

    /// Once, for a file from before the app's inputs and outputs: adds them where the sound
    /// went before, so nothing changes. The stream and the recording on the stream's bus,
    /// media on the buses the media playlists play on, and phones on every bus with something
    /// in it or that a translation channel uses, all at the bus' old fader. True if changed.
    pub fn route_apps(&mut self, stream_bus: u8, media_buses: &[u8], phone_buses: &[u8]) -> bool {
        if self.app_routes {
            return false;
        }
        self.app_routes = true;
        let fader = |c: &Self, bus: u8| c.bus(bus).and_then(|b| b.old_fader).unwrap_or(0.0);
        for kind in [OutputKind::Stream, OutputKind::Recording] {
            if self.app_output(kind).is_none() {
                let v = fader(self, stream_bus);
                if self.move_app_output(kind, stream_bus) {
                    if let Some(o) = self.bus_mut(stream_bus).and_then(|b| b.outputs.iter_mut().find(|o| o.kind == kind)) {
                        o.volume_db = v;
                    }
                }
            }
        }
        for &bus in media_buses {
            self.ensure_media(bus);
        }
        for n in 1..=BUSES {
            let used = self.bus(n).is_some_and(|b| !b.inputs.is_empty()) || phone_buses.contains(&n);
            if used {
                let v = fader(self, n);
                self.ensure_phones(n, v);
            }
        }
        true
    }

    /// audio.json in the bus format, or one of the older formats (input/output strips,
    /// then audio_routing.json) converted the first time.
    pub fn load(path: &Path, legacy: &Path) -> Result<Self, AppError> {
        let mut config = if path.exists() {
            let raw: Value = storage::read_json(path)?;
            if raw.get("buses").is_some() {
                serde_json::from_value(raw).unwrap_or_default()
            } else {
                Self::from_strips(&raw)
            }
        } else if legacy.exists() {
            Self::from_routing(&storage::read_json(legacy).unwrap_or(Value::Null))
        } else {
            AudioConfig::default()
        };
        if let Err(e) = config.validate() {
            tracing::warn!("audio.json has invalid entries ({e}); resetting them");
            for bus in config.buses.iter_mut() {
                bus.upgrade();
                bus.inputs.retain(|i| i.tap.channels.len() == i.tap.mode.channel_count());
                bus.inputs.truncate(MAX_INPUTS);
                for i in bus.inputs.iter_mut() {
                    i.gain_db = if i.gain_db.is_finite() { i.gain_db.clamp(-20.0, 40.0) } else { 0.0 };
                }
                bus.outputs.retain(|o| o.tap.channels.len() == o.tap.mode.channel_count());
                bus.outputs.truncate(MAX_OUTPUTS);
                for o in bus.outputs.iter_mut() {
                    o.volume_db = if o.volume_db.is_finite() { o.volume_db.clamp(-100.0, 10.0) } else { 0.0 };
                }
            }
            let _ = config.validate();
        }
        Ok(config)
    }

    /// Version 0.2: lists of input and output strips that each picked a bus. They become the
    /// inputs and outputs of their bus.
    fn from_strips(raw: &Value) -> Self {
        let mut config = AudioConfig::default();
        if let Some(names) = raw.get("bus_names").and_then(Value::as_array) {
            for (bus, name) in config.buses.iter_mut().zip(names) {
                if let Some(name) = name.as_str() {
                    bus.name = name.to_string();
                }
            }
        }
        fn tap(strip: &Value) -> Option<(usize, DeviceTap, &Value)> {
            let bus = strip.get("bus")?.as_u64()? as usize;
            let tap = DeviceTap {
                device_id: strip.get("device_id")?.as_str()?.to_string(),
                mode: serde_json::from_value(strip.get("mode")?.clone()).ok()?,
                channels: serde_json::from_value(strip.get("channels")?.clone()).ok()?,
            };
            (1..=BUSES as usize).contains(&bus).then_some((bus, tap, strip))
        }
        for strip in raw.get("inputs").and_then(Value::as_array).into_iter().flatten() {
            if let Some((bus, t, strip)) = tap(strip) {
                let b = &mut config.buses[bus - 1];
                if b.inputs.len() < MAX_INPUTS {
                    let gain_db = strip.get("gain_db").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                    let name = strip.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
                    b.inputs.push(BusInput { tap: t, gain_db, name, kind: InputKind::Device });
                }
            }
        }
        for strip in raw.get("outputs").and_then(Value::as_array).into_iter().flatten() {
            if let Some((bus, t, strip)) = tap(strip) {
                let b = &mut config.buses[bus - 1];
                if b.outputs.is_empty() {
                    b.muted = strip.get("muted").and_then(Value::as_bool).unwrap_or(false);
                }
                if b.outputs.len() < MAX_OUTPUTS {
                    let volume_db = strip.get("volume_db").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                    b.outputs.push(BusOutput { tap: t, volume_db, kind: OutputKind::Device });
                }
            }
        }
        config
    }

    /// Version 0.1: audio_routing.json with one mono input per mapping.
    fn from_routing(raw: &Value) -> Self {
        let mut config = AudioConfig::default();
        for m in raw.get("channels").and_then(Value::as_array).into_iter().flatten() {
            let (Some(index), Some(device), Some(channel)) = (
                m.get("index").and_then(Value::as_u64),
                m.get("source_device").and_then(Value::as_str),
                m.get("source_channel").and_then(Value::as_u64),
            ) else {
                continue;
            };
            let bus = &mut config.buses[(index % BUSES as u64) as usize];
            if bus.inputs.is_empty() {
                let tap = DeviceTap {
                    device_id: device.to_string(),
                    mode: ChannelMode::Mono,
                    channels: vec![channel as u16],
                };
                bus.inputs.push(BusInput { tap, gain_db: 0.0, name: String::new(), kind: InputKind::Device });
                if let Some(label) = m.get("label").and_then(Value::as_str).filter(|l| !l.is_empty()) {
                    bus.name = label.to_string();
                }
            }
        }
        config
    }

    pub fn save(&self, path: &PathBuf) -> Result<(), AppError> {
        storage::write_json(path, self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn migrates_strips_to_buses() {
        let raw = json!({
            "inputs": [{"name": "Mic", "device_id": "cpal:Wing", "mode": "mono", "channels": [3], "bus": 2, "gain_db": 6.0}],
            "outputs": [{"name": "PA", "device_id": "cpal:Out", "mode": "stereo", "channels": [0, 1], "bus": 2, "volume_db": -3.0}],
            "bus_names": ["Music", "Voice"]
        });
        let mut c = AudioConfig::from_strips(&raw);
        c.validate().unwrap();
        assert_eq!(c.buses.len(), 16);
        assert_eq!(c.buses[1].name, "Voice");
        assert_eq!(c.buses[1].inputs[0].tap.channels, vec![3]);
        assert_eq!(c.buses[1].inputs[0].gain_db, 6.0);
        assert_eq!(c.buses[1].inputs[0].name, "Mic");
        assert_eq!(c.buses[1].outputs[0].tap.channels, vec![0, 1]);
        assert_eq!(c.buses[1].outputs[0].volume_db, -3.0);
        assert!(c.buses[0].inputs.is_empty());
    }

    #[test]
    fn one_output_from_before_becomes_the_first_of_the_list() {
        let raw = json!({"buses": [{"name": "Main", "output": {"device_id": "cpal:Out", "mode": "stereo", "channels": [0, 1]}}]});
        let mut c: AudioConfig = serde_json::from_value(raw).unwrap();
        c.validate().unwrap();
        assert_eq!(c.buses[0].outputs.len(), 1);
        assert_eq!(c.buses[0].outputs[0].tap.device_id, "cpal:Out");
        let saved = serde_json::to_value(&c).unwrap();
        assert!(saved["buses"][0].get("output").is_none(), "saved as outputs only");
        assert_eq!(saved["buses"][0]["outputs"][0]["channels"], json!([0, 1]));
    }

    #[test]
    fn several_outputs_each_get_a_node() {
        assert_eq!(output_node_id(3, 0), Uuid::from_u128(0x0a0d_20_03));
        assert_ne!(output_node_id(3, 1), output_node_id(3, 0));
        assert_ne!(output_node_id(3, 1), output_node_id(4, 0));
        assert_eq!(input_node_id(3, 0), Uuid::from_u128(0x0a0d_10_03));
        assert_ne!(input_node_id(3, 1), input_node_id(3, 0));
        assert_ne!(input_node_id(3, 1), output_node_id(3, 1));
    }

    #[test]
    fn one_input_and_one_fader_from_before_become_lists() {
        let raw = json!({"buses": [{"name": "Main", "gain_db": 6.0, "volume_db": -4.0, "muted": true,
            "input": {"device_id": "cpal:Mic", "mode": "mono", "channels": [2]},
            "outputs": [{"device_id": "cpal:A", "mode": "stereo", "channels": [0, 1]}, {"device_id": "cpal:B", "mode": "mono", "channels": [0]}]}]});
        let mut c: AudioConfig = serde_json::from_value(raw).unwrap();
        c.validate().unwrap();
        let b = &c.buses[0];
        assert_eq!(b.inputs.len(), 1);
        assert_eq!(b.inputs[0].tap.channels, vec![2]);
        assert_eq!(b.inputs[0].gain_db, 6.0);
        assert!(b.muted);
        assert_eq!(b.outputs.iter().map(|o| o.volume_db).collect::<Vec<_>>(), vec![-4.0, -4.0]);
        let saved = serde_json::to_value(&c).unwrap();
        for old in ["input", "gain_db", "volume_db"] {
            assert!(saved["buses"][0].get(old).is_none(), "{old} not saved");
        }
        assert_eq!(saved["buses"][0]["inputs"][0], json!({"device_id": "cpal:Mic", "mode": "mono", "channels": [2], "gain_db": 6.0}));
        // Saved again, it reads back the same.
        let mut again: AudioConfig = serde_json::from_value(saved.clone()).unwrap();
        again.validate().unwrap();
        assert_eq!(serde_json::to_value(&again).unwrap(), saved);
    }

    #[test]
    fn an_older_manager_edits_the_first_input_only() {
        let mut bus: BusConfig = serde_json::from_value(json!({
            "inputs": [{"device_id": "a", "mode": "mono", "channels": [0], "gain_db": 3.0, "name": "Pulpit"},
                       {"device_id": "b", "mode": "mono", "channels": [1], "gain_db": -2.0}],
            "outputs": [{"device_id": "o", "mode": "mono", "channels": [0], "volume_db": -6.0}]
        }))
        .unwrap();
        // What such a Manager sends back: the view plus its change to `input`.
        let mut sent = bus.legacy_view();
        sent["input"] = json!({"device_id": "c", "mode": "mono", "channels": [4]});
        bus = serde_json::from_value(sent).unwrap();
        bus.upgrade();
        assert_eq!(bus.inputs.len(), 2);
        assert_eq!((bus.inputs[0].tap.device_id.as_str(), bus.inputs[0].gain_db, bus.inputs[0].name.as_str()), ("c", 3.0, "Pulpit"));
        assert_eq!(bus.inputs[1].tap.device_id, "b");
        assert_eq!(bus.outputs[0].volume_db, -6.0);
        // "None" as its input removes the first.
        let mut sent = bus.legacy_view();
        sent["input"] = Value::Null;
        bus = serde_json::from_value(sent).unwrap();
        bus.upgrade();
        assert_eq!(bus.inputs.len(), 1);
        assert_eq!(bus.inputs[0].tap.device_id, "b");
    }

    #[test]
    fn the_app_routes_go_where_the_sound_went_before() {
        // A file from before: bus 2 has the microphone and a -6 dB fader, the stream takes bus 2,
        // media plays on bus 3, a translation channel uses bus 9.
        let raw = json!({"buses": [
            {"name": "Music"},
            {"name": "Voice", "volume_db": -6.0, "input": {"device_id": "mic", "mode": "mono", "channels": [0]},
             "outputs": [{"device_id": "pa", "mode": "stereo", "channels": [0, 1]}]},
        ]});
        let mut c: AudioConfig = serde_json::from_value(raw).unwrap();
        c.validate().unwrap();
        assert!(c.route_apps(2, &[3, 1], &[9]));
        c.validate().unwrap();
        assert_eq!(c.app_output(OutputKind::Stream), Some((2, -6.0)));
        assert_eq!(c.app_output(OutputKind::Recording), Some((2, -6.0)));
        assert_eq!(c.buses[1].output(OutputKind::Phones).map(|o| o.volume_db), Some(-6.0));
        assert!(c.buses[8].output(OutputKind::Phones).is_some(), "the channel's bus");
        assert!(c.buses[3].output(OutputKind::Phones).is_none(), "nothing on bus 4");
        assert!(c.buses[2].media().is_some() && c.buses[0].media().is_some());
        // Once only.
        assert!(!c.route_apps(5, &[], &[]));
        // Saved and read back the same, kinds included.
        let saved = serde_json::to_value(&c).unwrap();
        assert_eq!(saved["buses"][1]["outputs"][1], json!({"device_id": "", "mode": "mono", "channels": [], "volume_db": -6.0, "kind": "stream"}));
        let mut again: AudioConfig = serde_json::from_value(saved.clone()).unwrap();
        again.validate().unwrap();
        assert_eq!(serde_json::to_value(&again).unwrap(), saved);
    }

    #[test]
    fn one_stream_and_one_recording_and_moving_them_keeps_their_volume() {
        let mut c = AudioConfig::default();
        assert!(c.move_app_output(OutputKind::Stream, 4));
        c.buses[3].outputs[0].volume_db = -3.0;
        assert!(!c.move_app_output(OutputKind::Stream, 4));
        assert!(c.move_app_output(OutputKind::Stream, 7));
        assert_eq!(c.app_output(OutputKind::Stream), Some((7, -3.0)));
        assert!(c.buses[3].outputs.is_empty());
        c.buses[0].outputs.push(BusOutput { tap: DeviceTap::default(), volume_db: 0.0, kind: OutputKind::Stream });
        assert!(c.validate().is_err(), "two streams");
        c.buses[0].outputs.clear();
        // An app output needs no device.
        c.validate().unwrap();
        assert!(c.ensure_phones(1, 0.0) && !c.ensure_phones(1, 0.0));
        c.buses[0].outputs.push(BusOutput { tap: DeviceTap::default(), volume_db: 0.0, kind: OutputKind::Phones });
        assert!(c.validate().is_err(), "phones twice on a bus");
    }

    #[test]
    fn an_older_manager_keeps_the_app_routes() {
        let mut old = AudioConfig::default();
        old.app_routes = true;
        old.move_app_output(OutputKind::Stream, 1);
        old.ensure_media(1);
        old.ensure_phones(1, -2.0);
        // What it sends for bus 1: the view, without inputs and outputs it doesn't know.
        let mut sent = old.buses[0].legacy_view();
        sent["inputs"] = json!([]);
        sent["outputs"] = json!([{"device_id": "pa", "mode": "mono", "channels": [0]}]);
        sent["volume_db"] = json!(-4.0);
        let mut new = AudioConfig::default();
        new.buses[0] = serde_json::from_value(sent).unwrap();
        new.validate().unwrap();
        new.keep_app_routes(&old);
        new.validate().unwrap();
        let b = &new.buses[0];
        assert_eq!(b.outputs.iter().map(|o| o.kind).collect::<Vec<_>>(), vec![OutputKind::Device, OutputKind::Stream, OutputKind::Phones]);
        assert!(b.media().is_some());
        assert_eq!(b.outputs[0].volume_db, -4.0, "its fader is for the devices");
        assert!(new.app_routes);
        assert_eq!(old.buses[0].legacy_view()["volume_db"], json!(0.0), "the devices' volume, not the phones'");
    }

    #[test]
    fn levels_and_nicknames_are_checked() {
        let mut c = AudioConfig::default();
        c.buses[0].inputs.push(BusInput { tap: DeviceTap { device_id: "a".into(), mode: ChannelMode::Mono, channels: vec![0] }, gain_db: 50.0, name: String::new(), kind: InputKind::Device });
        assert!(c.validate().is_err());
        c.buses[0].inputs[0].gain_db = 0.0;
        c.buses[0].outputs.push(BusOutput { tap: DeviceTap { device_id: "o".into(), mode: ChannelMode::Mono, channels: vec![0] }, volume_db: 20.0, kind: OutputKind::Device });
        assert!(c.validate().is_err());
        c.buses[0].outputs[0].volume_db = -100.0;
        c.device_names.insert("a".into(), "  Sound desk  ".into());
        c.device_names.insert("b".into(), " ".into());
        c.validate().unwrap();
        assert_eq!(c.device_names.len(), 1);
        assert_eq!(c.device_names["a"], "Sound desk");
    }
}
