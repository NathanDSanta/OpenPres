//! The audio mixer is 16 stereo buses. Each bus mixes any number of input devices (a channel
//! or a channel pair each) and plays on any number of output devices (the same). Media players
//! and the stream encoder attach to buses too.
//!
//! * each input's `gain_db`    - how loud that input goes into the bus (-20 .. +40 dB)
//! * each output's `volume_db` - how loud the bus plays on that device, -100 (= -inf) .. +10 dB
//! * the bus' `muted`          - silences everything that leaves the bus (devices and stream)
//!
//! Devices can have nicknames (`device_names`, by device id), shown in place of their names.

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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceTap {
    /// Device id as returned by `/devices/audio`.
    pub device_id: String,
    #[serde(default)]
    pub mode: ChannelMode,
    /// 0-based device channels: one for mono, two for stereo.
    pub channels: Vec<u16>,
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
}

/// One output of a bus: a device channel or pair, with its volume.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BusOutput {
    #[serde(flatten)]
    pub tap: DeviceTap,
    #[serde(default)]
    pub volume_db: f32,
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
        v["input"] = serde_json::to_value(self.inputs.first().map(|i| &i.tap)).unwrap_or_default();
        v["gain_db"] = self.inputs.first().map(|i| i.gain_db).unwrap_or(0.0).into();
        v["volume_db"] = self.outputs.first().map(|o| o.volume_db).unwrap_or(0.0).into();
        v
    }

    /// Moves the fields of the older formats into `inputs` and `outputs`.
    fn upgrade(&mut self) {
        if let Some(tap) = self.legacy_output.take() {
            if self.outputs.is_empty() {
                self.outputs.push(BusOutput { tap, volume_db: 0.0 });
            }
        }
        let gain = self.legacy_gain.take();
        match self.legacy_input.take() {
            // The one input an older Manager edits is the first.
            Some(Some(tap)) => {
                let gain_db = gain.or(self.inputs.first().map(|i| i.gain_db)).unwrap_or(0.0);
                let name = self.inputs.first().map(|i| i.name.clone()).unwrap_or_default();
                let first = BusInput { tap, gain_db, name };
                if self.inputs.is_empty() {
                    self.inputs.push(first);
                } else {
                    self.inputs[0] = first;
                }
            }
            Some(None) if !self.inputs.is_empty() => {
                self.inputs.remove(0);
            }
            _ => {
                if let (Some(g), Some(first)) = (gain, self.inputs.first_mut()) {
                    first.gain_db = g;
                }
            }
        }
        if let Some(v) = self.legacy_volume.take() {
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
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            buses: (1..=BUSES).map(BusConfig::new).collect(),
            device_names: BTreeMap::new(),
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
            for input in bus.inputs.iter_mut() {
                check_tap(n, "input", &input.tap)?;
                check_db(n, "gain", input.gain_db, -20.0, 40.0)?;
                input.name = input.name.trim().chars().take(40).collect();
            }
            if bus.outputs.len() > MAX_OUTPUTS {
                return Err(AppError::BadRequest(format!("bus {n}: up to {MAX_OUTPUTS} outputs")));
            }
            for output in &bus.outputs {
                check_tap(n, "output", &output.tap)?;
                check_db(n, "volume", output.volume_db, -100.0, 10.0)?;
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
                    b.inputs.push(BusInput { tap: t, gain_db, name });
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
                    b.outputs.push(BusOutput { tap: t, volume_db });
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
                bus.inputs.push(BusInput { tap, gain_db: 0.0, name: String::new() });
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
    fn levels_and_nicknames_are_checked() {
        let mut c = AudioConfig::default();
        c.buses[0].inputs.push(BusInput { tap: DeviceTap { device_id: "a".into(), mode: ChannelMode::Mono, channels: vec![0] }, gain_db: 50.0, name: String::new() });
        assert!(c.validate().is_err());
        c.buses[0].inputs[0].gain_db = 0.0;
        c.buses[0].outputs.push(BusOutput { tap: DeviceTap { device_id: "o".into(), mode: ChannelMode::Mono, channels: vec![0] }, volume_db: 20.0 });
        assert!(c.validate().is_err());
        c.buses[0].outputs[0].volume_db = -100.0;
        c.device_names.insert("a".into(), "  Sound desk  ".into());
        c.device_names.insert("b".into(), " ".into());
        c.validate().unwrap();
        assert_eq!(c.device_names.len(), 1);
        assert_eq!(c.device_names["a"], "Sound desk");
    }
}
