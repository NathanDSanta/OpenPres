//! Opens the audio devices used by the buses and connects them to the routing graph.
//! cpal streams are not `Send` on every platform, so they all live on one dedicated
//! thread; the rest of the app talks to it through a channel.
//!
//! Devices are only opened while a bus uses them and are released (stream dropped) as soon
//! as no bus does. A change reopens only the devices it has to: one already open with the
//! channels needed carries on, and its running stream is handed the new routing, so the
//! other buses (and this one) don't drop out for the second a device takes to open.
//!
//! On Linux the PulseAudio host is used (also served by PipeWire), so devices stay shared
//! with the rest of the system instead of being taken over through raw ALSA.

use super::{
    config::{input_node_id, output_node_id, AudioConfig, ChannelMode, DeviceTap, InputKind, OutputKind},
    db_to_gain,
    graph::{AppOutput, Graph, Node},
    listen::Feeds,
    resample::Resampler,
    ENGINE_RATE,
};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, SampleFormat, SizedSample, StreamConfig,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
};

#[derive(Debug, Clone, Default, Serialize)]
pub struct EngineStatus {
    /// Problems per bus number ("1".."16"): device missing, channel out of range...
    pub input_errors: HashMap<u8, String>,
    pub output_errors: HashMap<u8, String>,
    /// The same problems by device id, to tell which input or output of a bus has them.
    pub input_device_errors: HashMap<String, String>,
    pub output_device_errors: HashMap<String, String>,
    /// Device ids with an open stream.
    pub open_devices: Vec<String>,
    /// The cpal host in use (e.g. PulseAudio, ALSA, WASAPI, CoreAudio).
    pub host: String,
}

enum Command {
    /// The configuration; `true` reopens every device.
    Apply(AudioConfig, bool),
    Shutdown,
}

/// Which side of a bus a stream serves.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Side {
    Input,
    Output,
}

type Topology = Vec<(u8, Side, DeviceTap)>;

pub struct AudioEngine {
    pub graph: Arc<Graph>,
    /// Listening to the buses over the network.
    pub feeds: Arc<Feeds>,
    tx: Mutex<mpsc::Sender<Command>>,
    status: Arc<Mutex<EngineStatus>>,
    /// The devices that streams were last built for.
    built: Mutex<Option<Topology>>,
}

/// The audio host used everywhere (device lists and streams).
pub fn host() -> cpal::Host {
    cpal::default_host()
}

/// Display name of a device.
pub fn device_name(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|d| d.name().to_string())
}

/// Stable id of a device, saved in audio.json.
pub fn device_id(device: &cpal::Device) -> Option<String> {
    device.id().ok().map(|id| id.to_string())
}

/// Finds a device by its saved id; falls back to the name (ids saved by older versions
/// were `cpal:<name>`, and a device may get a new id after a host change).
pub fn find_device(host: &cpal::Host, saved: &str, input: bool) -> Option<cpal::Device> {
    let bare = saved.strip_prefix("cpal:").unwrap_or(saved);
    if let Ok(id) = bare.parse::<cpal::DeviceId>() {
        if let Some(d) = host.device_by_id(&id) {
            return Some(d);
        }
    }
    let matches = |d: &cpal::Device| {
        device_id(d).as_deref() == Some(bare) || device_name(d).as_deref() == Some(bare)
    };
    if input {
        host.input_devices().ok()?.find(matches)
    } else {
        host.output_devices().ok()?.find(matches)
    }
}

impl AudioEngine {
    pub fn start() -> Arc<Self> {
        let graph = Arc::new(Graph::default());
        let status = Arc::new(Mutex::new(EngineStatus::default()));
        let (tx, rx) = mpsc::channel::<Command>();
        {
            let graph = graph.clone();
            let status = status.clone();
            thread::Builder::new()
                .name("audio-engine".into())
                .spawn(move || engine_thread(rx, graph, status))
                .expect("cannot start audio thread");
        }
        Arc::new(Self {
            feeds: Feeds::new(graph.clone()),
            graph,
            tx: Mutex::new(tx),
            status,
            built: Mutex::new(None),
        })
    }

    pub fn status(&self) -> EngineStatus {
        self.status.lock().unwrap().clone()
    }

    fn topology(config: &AudioConfig) -> Topology {
        let mut t = Vec::new();
        for (i, bus) in config.buses.iter().enumerate() {
            let n = i as u8 + 1;
            for input in bus.inputs.iter().filter(|i| i.kind == InputKind::Device) {
                t.push((n, Side::Input, input.tap.clone()));
            }
            for output in bus.outputs.iter().filter(|o| o.kind == OutputKind::Device) {
                t.push((n, Side::Output, output.tap.clone()));
            }
        }
        t
    }

    fn apply_levels(&self, config: &AudioConfig) {
        for (kind, which) in [(OutputKind::Stream, AppOutput::Stream), (OutputKind::Recording, AppOutput::Recording)] {
            self.graph.buses.set_app(which, config.app_output(kind).map(|(bus, v)| (bus, db_to_gain(v))));
        }
        for (i, bus) in config.buses.iter().enumerate() {
            let n = i as u8 + 1;
            // The bus itself only mutes; inputs and outputs have their own levels.
            self.graph.buses.set(n, 1.0, bus.muted);
            // The app's own inputs and outputs.
            self.graph.buses.set_media(n, bus.media().map(|i| db_to_gain(i.gain_db)));
            self.graph.buses.set_phones(n, bus.output(OutputKind::Phones).map(|o| db_to_gain(o.volume_db)));
            for (k, input) in bus.inputs.iter().enumerate() {
                if let Some(node) = self.graph.producer(input_node_id(n, k)) {
                    node.set_gain(db_to_gain(input.gain_db));
                }
            }
            for (k, output) in bus.outputs.iter().enumerate() {
                if let Some(node) = self.graph.consumer(output_node_id(n, k)) {
                    node.set_gain(db_to_gain(output.volume_db));
                }
            }
        }
    }

    /// Applies a configuration. Level and mute changes are applied live; device or
    /// channel changes reopen only the devices that need it (on the engine thread);
    /// `force_rebuild` reopens them all.
    pub fn apply(&self, config: &AudioConfig, force_rebuild: bool) {
        self.apply_levels(config);
        let topology = Self::topology(config);
        let mut built = self.built.lock().unwrap();
        if !force_rebuild && built.as_ref() == Some(&topology) {
            return;
        }
        *built = Some(topology);
        let _ = self.tx.lock().unwrap().send(Command::Apply(config.clone(), force_rebuild));
    }

    /// Closes every audio device (the server is asleep); `apply(config, true)` reopens them.
    pub fn suspend(&self) {
        *self.built.lock().unwrap() = None;
        let _ = self.tx.lock().unwrap().send(Command::Apply(AudioConfig { buses: Vec::new(), ..Default::default() }, true));
    }

    pub fn shutdown(&self) {
        let _ = self.tx.lock().unwrap().send(Command::Shutdown);
    }
}

// ---------- the engine thread ----------

struct InputTap {
    node: Arc<Node>,
    channels: Vec<usize>,
    resampler: Resampler,
    raw: Vec<f32>,
    out: Vec<f32>,
}

struct OutputTap {
    node: Arc<Node>,
    channels: Vec<usize>,
    mono: bool,
    resampler: Resampler,
    chunk: Vec<f32>,
    resampled: Vec<f32>,
    fifo: VecDeque<f32>,
}

/// A device the engine has open, for one side.
struct OpenDevice {
    /// Dropping it closes the device.
    _stream: cpal::Stream,
    /// Channels it was opened with.
    channels: usize,
    rate: u32,
    /// The stream reported an error: opened again on the next change.
    failed: Arc<AtomicBool>,
    /// New routing for the running stream.
    taps: TapSender,
}

enum TapSender {
    Input(mpsc::Sender<Vec<InputTap>>),
    Output(mpsc::Sender<Vec<OutputTap>>),
}

/// What the buses want of one device on one side: (bus, input or output index, tap).
type Wanted<'a> = BTreeMap<(Side, String), Vec<(u8, usize, &'a DeviceTap)>>;

fn engine_thread(rx: mpsc::Receiver<Command>, graph: Arc<Graph>, status: Arc<Mutex<EngineStatus>>) {
    let mut open: HashMap<(Side, String), OpenDevice> = HashMap::new();
    let mut node_ids: HashSet<uuid::Uuid> = HashSet::new();
    while let Ok(command) = rx.recv() {
        match command {
            Command::Shutdown => break,
            Command::Apply(config, reopen_all) => {
                if reopen_all {
                    // Dropping a stream closes the device right away.
                    open.clear();
                }
                let host = host();
                let mut new_status = EngineStatus {
                    host: host.id().name().to_string(),
                    ..Default::default()
                };
                apply_config(&config, &graph, &mut open, &mut node_ids, &mut new_status, &status);
                *status.lock().unwrap() = new_status;
            }
        }
    }
    drop(open);
}

/// Brings the open devices and the graph's nodes in line with `config`, reopening only the
/// devices that must be: new ones, ones that need more channels, and ones that failed.
fn apply_config(
    config: &AudioConfig,
    graph: &Arc<Graph>,
    open: &mut HashMap<(Side, String), OpenDevice>,
    node_ids: &mut HashSet<uuid::Uuid>,
    status: &mut EngineStatus,
    shared_status: &Arc<Mutex<EngineStatus>>,
) {
    // The nodes: kept when they're still used (their sound carries on), added when new.
    let mut wanted: Wanted = BTreeMap::new();
    let mut ids = HashSet::new();
    for (i, bus) in config.buses.iter().enumerate() {
        let n = i as u8 + 1;
        // Each input is its own producer (with its gain): the bus adds them up.
        for (k, input) in bus.inputs.iter().enumerate().filter(|(_, i)| i.kind == InputKind::Device) {
            let id = input_node_id(n, k);
            if graph.producer(id).is_none() {
                graph.add_producer(Node::new(id, n, db_to_gain(input.gain_db), false));
            }
            ids.insert(id);
            wanted.entry((Side::Input, input.tap.device_id.clone())).or_default().push((n, k, &input.tap));
        }
        // Each output of the bus is its own consumer: every one gets the whole mix, at its volume.
        for (k, output) in bus.outputs.iter().enumerate().filter(|(_, o)| o.kind == OutputKind::Device) {
            let id = output_node_id(n, k);
            if graph.consumer(id).is_none() {
                graph.add_consumer(Node::new(id, n, db_to_gain(output.volume_db), false));
            }
            ids.insert(id);
            wanted.entry((Side::Output, output.tap.device_id.clone())).or_default().push((n, k, &output.tap));
        }
    }

    // Devices no bus uses any more, or that failed, close.
    open.retain(|key, device| wanted.contains_key(key) && !device.failed.load(Ordering::Relaxed));

    for ((side, device_id), taps) in &wanted {
        let key = (*side, device_id.clone());
        let need = taps.iter().flat_map(|(_, _, t)| t.channels.iter()).copied().max().unwrap_or(0) as usize + 1;
        // Open with enough channels: the running stream takes the new routing.
        if let Some(device) = open.get(&key) {
            if device.channels >= need && hand_over(device, *side, taps, graph, status) {
                status.open_devices.push(device_id.clone());
                continue;
            }
            open.remove(&key);
        }
        match open_device(*side, device_id, taps, graph, status, shared_status) {
            Ok(device) => {
                status.open_devices.push(device_id.clone());
                open.insert(key, device);
            }
            Err(message) => {
                for (n, _, _) in taps {
                    errors(status, *side).insert(*n, message.clone());
                }
                device_errors(status, *side).insert(device_id.clone(), message);
            }
        }
    }

    // Nodes nobody uses any more leave the graph (after the streams stopped using them).
    for id in node_ids.difference(&ids) {
        graph.remove(*id);
    }
    *node_ids = ids;
}

fn errors(status: &mut EngineStatus, side: Side) -> &mut HashMap<u8, String> {
    match side {
        Side::Input => &mut status.input_errors,
        Side::Output => &mut status.output_errors,
    }
}

fn device_errors(status: &mut EngineStatus, side: Side) -> &mut HashMap<String, String> {
    match side {
        Side::Input => &mut status.input_device_errors,
        Side::Output => &mut status.output_device_errors,
    }
}

/// Gives an open device's running stream its new taps. False if the stream is gone.
fn hand_over(device: &OpenDevice, side: Side, taps: &[(u8, usize, &DeviceTap)], graph: &Graph, status: &mut EngineStatus) -> bool {
    match (&device.taps, side) {
        (TapSender::Input(tx), Side::Input) => tx.send(input_taps(taps, device.channels, device.rate, graph, status)).is_ok(),
        (TapSender::Output(tx), Side::Output) => tx.send(output_taps(taps, device.channels, device.rate, graph, status)).is_ok(),
        _ => false,
    }
}

fn input_taps(taps: &[(u8, usize, &DeviceTap)], dev_channels: usize, rate: u32, graph: &Graph, status: &mut EngineStatus) -> Vec<InputTap> {
    let mut out = Vec::new();
    for (n, k, tap) in taps {
        if tap.channels.iter().any(|c| *c as usize >= dev_channels) {
            let message = format!("the device has only {dev_channels} input channels");
            status.input_device_errors.insert(tap.device_id.clone(), message.clone());
            status.input_errors.insert(*n, message);
            continue;
        }
        if let Some(node) = graph.producer(input_node_id(*n, *k)) {
            out.push(InputTap {
                node,
                channels: tap.channels.iter().map(|c| *c as usize).collect(),
                resampler: Resampler::new(rate, ENGINE_RATE),
                raw: Vec::new(),
                out: Vec::new(),
            });
        }
    }
    out
}

fn output_taps(taps: &[(u8, usize, &DeviceTap)], dev_channels: usize, rate: u32, graph: &Graph, status: &mut EngineStatus) -> Vec<OutputTap> {
    let mut out = Vec::new();
    for (n, k, tap) in taps {
        if tap.channels.iter().any(|c| *c as usize >= dev_channels) {
            let message = format!("the device has only {dev_channels} output channels");
            status.output_device_errors.insert(tap.device_id.clone(), message.clone());
            status.output_errors.insert(*n, message);
            continue;
        }
        if let Some(node) = graph.consumer(output_node_id(*n, *k)) {
            out.push(OutputTap {
                node,
                channels: tap.channels.iter().map(|c| *c as usize).collect(),
                mono: tap.mode == ChannelMode::Mono,
                resampler: Resampler::new(ENGINE_RATE, rate),
                chunk: vec![0.0; 256 * 2],
                resampled: Vec::new(),
                fifo: VecDeque::new(),
            });
        }
    }
    out
}

/// Opens a device for the buses that use it (on one side), with enough channels for all.
fn open_device(
    side: Side,
    device_id: &str,
    taps: &[(u8, usize, &DeviceTap)],
    graph: &Graph,
    status: &mut EngineStatus,
    shared_status: &Arc<Mutex<EngineStatus>>,
) -> Result<OpenDevice, String> {
    let input = side == Side::Input;
    let what = if input { "input" } else { "output" };
    // Through a host of its own: on PulseAudio a second stream on one connection fails
    // ("Invalid argument").
    let device = find_device(&self::host(), device_id, input).ok_or_else(|| format!("{what} device not found (unplugged?)"))?;
    let need = taps.iter().flat_map(|(_, _, t)| t.channels.iter()).copied().max().unwrap_or(0) + 1;
    let config = if input {
        pick_config(device.supported_input_configs().ok().map(|c| c.collect()), device.default_input_config().ok(), need)
    } else {
        pick_config(device.supported_output_configs().ok().map(|c| c.collect()), device.default_output_config().ok(), need)
    }
    .ok_or_else(|| format!("the device has no {what} format with {need} channels"))?;
    let format = config.sample_format();
    let stream_config: StreamConfig = config.into();
    let channels = stream_config.channels as usize;
    let rate = stream_config.sample_rate;
    let mut numbers: Vec<u8> = taps.iter().map(|(n, _, _)| *n).collect();
    numbers.dedup();
    let failed = Arc::new(AtomicBool::new(false));
    let id = device_id.to_string();
    let on_error = {
        let status = shared_status.clone();
        let failed = failed.clone();
        move |e: cpal::Error| {
            // A glitch isn't a reason to reopen it; a device gone or invalidated is.
            if !matches!(e.kind(), cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged) {
                failed.store(true, Ordering::Relaxed);
            }
            report(&status, &numbers, &id, input, format!("{what} stream error: {e}"));
        }
    };
    let (stream, taps) = if input {
        let (tx, rx) = mpsc::channel();
        let first = input_taps(taps, channels, rate, graph, status);
        let stream = match format {
            SampleFormat::F32 => build_input::<f32>(&device, stream_config, first, rx, on_error),
            SampleFormat::I16 => build_input::<i16>(&device, stream_config, first, rx, on_error),
            SampleFormat::U16 => build_input::<u16>(&device, stream_config, first, rx, on_error),
            SampleFormat::I32 => build_input::<i32>(&device, stream_config, first, rx, on_error),
            SampleFormat::F64 => build_input::<f64>(&device, stream_config, first, rx, on_error),
            SampleFormat::U8 => build_input::<u8>(&device, stream_config, first, rx, on_error),
            other => Err(format!("unsupported sample format {other:?}")),
        }?;
        (stream, TapSender::Input(tx))
    } else {
        let (tx, rx) = mpsc::channel();
        let first = output_taps(taps, channels, rate, graph, status);
        let stream = match format {
            SampleFormat::F32 => build_output::<f32>(&device, stream_config, first, rx, on_error),
            SampleFormat::I16 => build_output::<i16>(&device, stream_config, first, rx, on_error),
            SampleFormat::U16 => build_output::<u16>(&device, stream_config, first, rx, on_error),
            SampleFormat::I32 => build_output::<i32>(&device, stream_config, first, rx, on_error),
            SampleFormat::F64 => build_output::<f64>(&device, stream_config, first, rx, on_error),
            SampleFormat::U8 => build_output::<u8>(&device, stream_config, first, rx, on_error),
            other => Err(format!("unsupported sample format {other:?}")),
        }?;
        (stream, TapSender::Output(tx))
    };
    Ok(OpenDevice { _stream: stream, channels, rate, failed, taps })
}

/// Prefers 48 kHz and enough channels; falls back to the device default.
fn pick_config(
    supported: Option<Vec<cpal::SupportedStreamConfigRange>>,
    default: Option<cpal::SupportedStreamConfig>,
    need_channels: u16,
) -> Option<cpal::SupportedStreamConfig> {
    let ranges = supported.unwrap_or_default();
    let usable = |r: &&cpal::SupportedStreamConfigRange| {
        r.channels() >= need_channels
            && matches!(
                r.sample_format(),
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16 | SampleFormat::I32 | SampleFormat::F64 | SampleFormat::U8
            )
    };
    if let Some(default) = &default {
        if default.channels() >= need_channels && default.sample_rate() == ENGINE_RATE {
            return Some(default.clone());
        }
    }
    let mut candidates: Vec<&cpal::SupportedStreamConfigRange> = ranges.iter().filter(usable).collect();
    candidates.sort_by_key(|r| (r.sample_format() != SampleFormat::F32, r.channels()));
    for range in &candidates {
        if range.min_sample_rate() <= ENGINE_RATE && ENGINE_RATE <= range.max_sample_rate() {
            return Some((*range).clone().with_sample_rate(ENGINE_RATE));
        }
    }
    if let Some(default) = default {
        if default.channels() >= need_channels {
            return Some(default);
        }
    }
    candidates.first().map(|r| (*r).clone().with_max_sample_rate())
}

fn report(status: &Arc<Mutex<EngineStatus>>, buses: &[u8], device_id: &str, input: bool, message: String) {
    if let Ok(mut s) = status.lock() {
        let side = if input { Side::Input } else { Side::Output };
        for n in buses {
            errors(&mut s, side).insert(*n, message.clone());
        }
        device_errors(&mut s, side).insert(device_id.to_string(), message);
    }
}

fn build_input<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut taps: Vec<InputTap>,
    updates: mpsc::Receiver<Vec<InputTap>>,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let dev_channels = config.channels as usize;
    let stream = device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                // New routing: taps that stay keep their resampler (no click).
                while let Ok(mut next) = updates.try_recv() {
                    for tap in next.iter_mut() {
                        if let Some(old) = taps.iter_mut().find(|old| Arc::ptr_eq(&old.node, &tap.node)) {
                            std::mem::swap(&mut tap.resampler, &mut old.resampler);
                        }
                    }
                    taps = next;
                }
                let frames = data.len() / dev_channels;
                for tap in taps.iter_mut() {
                    tap.raw.clear();
                    for f in 0..frames {
                        let base = f * dev_channels;
                        let l: f32 = data[base + tap.channels[0]].to_sample();
                        let r: f32 = match tap.channels.get(1) {
                            Some(c) => data[base + c].to_sample(),
                            None => l,
                        };
                        tap.raw.push(l);
                        tap.raw.push(r);
                    }
                    tap.out.clear();
                    let InputTap { resampler, raw, out, node, .. } = tap;
                    resampler.process(raw, out);
                    node.produce(out);
                }
            },
            on_error,
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

fn build_output<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut taps: Vec<OutputTap>,
    updates: mpsc::Receiver<Vec<OutputTap>>,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let dev_channels = config.channels as usize;
    let mut mix: Vec<f32> = Vec::new();
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                // New routing: taps that stay keep what they had buffered (no gap).
                while let Ok(mut next) = updates.try_recv() {
                    for tap in next.iter_mut() {
                        if let Some(old) = taps.iter_mut().find(|old| Arc::ptr_eq(&old.node, &tap.node)) {
                            std::mem::swap(&mut tap.resampler, &mut old.resampler);
                            std::mem::swap(&mut tap.fifo, &mut old.fifo);
                        }
                    }
                    taps = next;
                }
                let frames = data.len() / dev_channels;
                mix.clear();
                mix.resize(data.len(), 0.0);
                for tap in taps.iter_mut() {
                    // Pull 48 kHz blocks through the resampler until we have enough frames.
                    while tap.fifo.len() < frames * 2 {
                        let OutputTap { node, chunk, resampled, resampler, fifo, .. } = tap;
                        node.consume(chunk);
                        resampled.clear();
                        resampler.process(chunk, resampled);
                        fifo.extend(resampled.iter().copied());
                    }
                    for f in 0..frames {
                        let l = tap.fifo.pop_front().unwrap_or(0.0);
                        let r = tap.fifo.pop_front().unwrap_or(0.0);
                        let base = f * dev_channels;
                        if tap.mono {
                            mix[base + tap.channels[0]] += (l + r) * 0.5;
                        } else {
                            mix[base + tap.channels[0]] += l;
                            mix[base + tap.channels[1]] += r;
                        }
                    }
                }
                for (out, value) in data.iter_mut().zip(mix.iter()) {
                    *out = T::from_sample(value.clamp(-1.0, 1.0));
                }
            },
            on_error,
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::config::{BusConfig, BusOutput};
    use std::{process::Command as Shell, time::Duration};

    fn tap(device_id: &str, channels: &[u16]) -> DeviceTap {
        DeviceTap { device_id: device_id.into(), mode: if channels.len() == 1 { ChannelMode::Mono } else { ChannelMode::Stereo }, channels: channels.to_vec() }
    }

    fn out(tap: DeviceTap) -> BusOutput {
        BusOutput { tap, volume_db: 0.0, kind: Default::default() }
    }

    /// PulseAudio's playback streams: the sink each plays on, by stream index.
    fn playing() -> Vec<(u32, String)> {
        let out = Shell::new("pactl").args(["list", "short", "sink-inputs"]).output().unwrap();
        let mut list: Vec<(u32, String)> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| {
                let mut f = l.split('\t');
                Some((f.next()?.parse().ok()?, f.next()?.to_string()))
            })
            .collect();
        list.sort();
        list
    }

    fn sink_number(name: &str) -> String {
        let out = Shell::new("pactl").args(["list", "short", "sinks"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).lines().find(|l| l.contains(name)).and_then(|l| l.split('\t').next()).unwrap().to_string()
    }

    fn device(name: &str) -> String {
        host().output_devices().unwrap().find(|d| device_name(d).as_deref() == Some(name)).and_then(|d| device_id(&d)).unwrap_or_else(|| panic!("no device {name}"))
    }

    fn settle(engine: &AudioEngine, config: &AudioConfig, force: bool) {
        engine.apply(config, force);
        std::thread::sleep(Duration::from_millis(700));
    }

    /// Needs PulseAudio with two null sinks, PA_A and REC_B (`pulseaudio -D -n
    /// --load=module-native-protocol-unix --load="module-null-sink sink_name=pa_a
    /// sink_properties=device.description=PA_A rate=48000"`, the same for rec_b), then
    /// `cargo test --lib audio::engine -- --ignored`.
    #[test]
    #[ignore]
    fn every_device_a_bus_uses_opens() {
        let id = |name: &str| host().output_devices().unwrap().find(|d| device_name(d).as_deref() == Some(name)).and_then(|d| device_id(&d)).unwrap();
        let tap = |device: String| DeviceTap { device_id: device, mode: ChannelMode::Stereo, channels: vec![0, 1] };
        let mut config = AudioConfig { buses: (1..=2).map(|_| serde_json::from_str::<BusConfig>("{}").unwrap()).collect(), ..Default::default() };
        config.buses[0].outputs = vec![out(tap(id("PA_A")))];
        config.buses[1].outputs = vec![out(tap(id("REC_B")))];
        let engine = AudioEngine::start();
        engine.apply(&config, true);
        std::thread::sleep(Duration::from_millis(500));
        let status = engine.status();
        assert!(status.output_errors.is_empty(), "{status:?}");
        assert_eq!(status.open_devices.len(), 2, "{status:?}");
        engine.shutdown();
    }

    /// Needs PulseAudio with null sinks PA_A, REC_B and DESK_C (2 channels each):
    /// `pulseaudio -D -n --load=module-native-protocol-unix --load="module-null-sink
    /// sink_name=pa_a sink_properties=device.description=PA_A channels=2"` (and the others),
    /// then `cargo test --lib audio::engine -- --ignored`.
    #[test]
    #[ignore]
    fn changing_a_bus_reopens_only_the_devices_it_has_to() {
        let (pa, rec, desk) = (device("PA_A"), device("REC_B"), device("DESK_C"));
        let (pa_n, rec_n, desk_n) = (sink_number("pa_a"), sink_number("rec_b"), sink_number("desk_c"));
        let engine = AudioEngine::start();
        let mut config = AudioConfig { buses: (1..=2).map(|_| serde_json::from_str::<BusConfig>("{}").unwrap()).collect(), ..Default::default() };
        config.buses[0].outputs = vec![out(tap(&pa, &[0, 1]))];
        config.buses[1].outputs = vec![out(tap(&rec, &[0, 1]))];
        settle(&engine, &config, true);
        let first = playing();
        let mut sinks: Vec<String> = first.iter().map(|(_, s)| s.clone()).collect();
        sinks.sort();
        let mut expected = vec![pa_n.clone(), rec_n.clone()];
        expected.sort();
        assert_eq!(sinks, expected, "{first:?}");
        let pa_stream = first.iter().find(|(_, s)| *s == pa_n).unwrap().0;

        // Other channels of the same device: nothing reopens.
        config.buses[1].outputs = vec![out(tap(&rec, &[1]))];
        settle(&engine, &config, false);
        assert_eq!(playing(), first, "REC_B was reopened, or PA_A");
        assert!(engine.status().output_errors.is_empty(), "{:?}", engine.status());

        // A second output on another device: only that one opens.
        config.buses[1].outputs.push(out(tap(&desk, &[0])));
        settle(&engine, &config, false);
        let now = playing();
        assert!(first.iter().all(|f| now.contains(f)), "{now:?}");
        assert!(now.iter().any(|(_, s)| *s == desk_n), "{now:?}");

        // A device no bus uses closes; the others carry on.
        config.buses[1].outputs = vec![out(tap(&desk, &[0, 1]))];
        settle(&engine, &config, false);
        let now = playing();
        assert!(now.iter().any(|(i, _)| *i == pa_stream), "PA_A was reopened: {now:?}");
        assert!(!now.iter().any(|(_, s)| *s == rec_n), "REC_B still open: {now:?}");

        // Restart (devices plugged in): everything reopens.
        settle(&engine, &config, true);
        assert!(!playing().iter().any(|(i, _)| *i == pa_stream), "PA_A wasn't reopened");
        engine.shutdown();
    }
}
