//! Capture session: a background thread that owns the packet source (live
//! pktmon, or a recording) and a `Pipeline`, and reports over a channel.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Context, Result};
use hollow_proto::fixture::{self, Packet};
use hollow_proto::model::PlayerData;
use hollow_proto::pipeline::Stats;
use hollow_proto::{Direction, Event, Pipeline};

use crate::datafiles::DataSet;

/// What the capture thread tells the UI.
#[derive(Debug)]
pub enum CaptureEvent {
    /// Packet source is open and listening.
    Listening,
    /// First game datagram seen.
    GameTrafficSeen,
    Pipeline(Event),
    /// Periodic counter update.
    Progress(Diagnostics),
    /// A diagnostic line about the packet source, for the log.
    Note(String),
    /// Recording written (when `--record` / "Save capture" was requested).
    Recorded(PathBuf),
    Error(String),
    /// Thread finished (after stop, fixture end, or error).
    Stopped,
}

/// Counters for the capture log. Holds no packet contents, keys or addresses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Diagnostics {
    /// Game datagrams fed to the pipeline. With pktmon this counts every
    /// component's copy, so the same datagram can be counted more than once.
    pub datagrams: u64,
    /// Datagrams from the game server.
    pub incoming: u64,
    /// Datagrams to the game server.
    pub outgoing: u64,
    pub pipeline: Stats,
}

impl Diagnostics {
    /// One line: where packets went missing or failed to decode.
    pub fn summary(&self) -> String {
        let p = &self.pipeline;
        format!(
            "{} datagrams ({} in, {} out), {} game connections, {} messages, {} undecodable, {} kcp gaps, {} segments waiting on a lost packet, {} late messages",
            self.datagrams,
            self.incoming,
            self.outgoing,
            p.kcp_conversations,
            p.messages,
            p.undecodable,
            p.kcp_gaps,
            p.kcp_pending,
            p.kcp_late
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, serde::Serialize, serde::Deserialize)]
pub enum Backend {
    /// Windows built-in packet monitor; no driver install needed.
    Pktmon,
    /// libpcap / Npcap (requires the `pcap` build feature and Npcap installed).
    Pcap,
}

#[derive(Debug, Clone)]
pub enum Source {
    Live(Backend),
    Fixture(PathBuf),
}

pub struct CaptureConfig {
    pub region: String,
    pub source: Source,
    /// Write every game datagram seen to this pcapng when the session ends.
    pub record_to: Option<PathBuf>,
    pub data: Arc<DataSet>,
}

pub struct CaptureSession {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub events: Receiver<CaptureEvent>,
}

impl CaptureSession {
    pub fn start(config: CaptureConfig) -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let thread = std::thread::Builder::new()
            .name("capture".into())
            .spawn(move || {
                if let Err(e) = run(config, &tx, &stop2) {
                    let _ = tx.send(CaptureEvent::Error(format!("{e:#}")));
                }
                let _ = tx.send(CaptureEvent::Stopped);
            })
            .expect("spawn capture thread");
        Self {
            stop,
            thread: Some(thread),
            events: rx,
        }
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(config: CaptureConfig, tx: &Sender<CaptureEvent>, stop: &AtomicBool) -> Result<()> {
    let seed = config.data.datamine.region_seed(&config.region)?;
    let mut pipeline = Pipeline::new(seed, config.data.datamine.clone(), config.data.schema()?);
    let mut recorded: Vec<Packet> = Vec::new();
    let mut diag = Diagnostics::default();
    let mut seen_game = false;

    // Coalescing can make pktmon drop game packets, so record its state.
    if matches!(config.source, Source::Live(_)) {
        let note = match crate::coalescing::query() {
            Ok(state) => state.describe(),
            Err(e) => format!("packet coalescing: could not read ({e:#})"),
        };
        let _ = tx.send(CaptureEvent::Note(note));
    }

    let mut on_packet = |payload: &[u8], dir: Direction, ts: Duration| -> bool {
        diag.datagrams += 1;
        match dir {
            Direction::Incoming => diag.incoming += 1,
            Direction::Outgoing => diag.outgoing += 1,
        }
        if !seen_game {
            seen_game = true;
            let _ = tx.send(CaptureEvent::GameTrafficSeen);
        }
        if config.record_to.is_some() {
            recorded.push(Packet {
                timestamp: ts,
                direction: dir,
                payload: payload.to_vec(),
            });
        }
        for ev in pipeline.feed(payload, dir, ts.as_secs() as i64) {
            if tx.send(CaptureEvent::Pipeline(ev)).is_err() {
                return false;
            }
        }
        if diag.datagrams.is_multiple_of(50) {
            diag.pipeline = pipeline.stats();
            let _ = tx.send(CaptureEvent::Progress(diag));
        }
        true
    };

    match &config.source {
        Source::Fixture(path) => {
            let packets = fixture::read(path).with_context(|| format!("reading {}", path.display()))?;
            let _ = tx.send(CaptureEvent::Listening);
            for p in &packets {
                if stop.load(Ordering::Relaxed) || !on_packet(&p.payload, p.direction, p.timestamp) {
                    break;
                }
            }
        }
        Source::Live(Backend::Pktmon) => {
            #[cfg(windows)]
            live_pktmon(tx, stop, &mut on_packet)?;
            #[cfg(not(windows))]
            anyhow::bail!("pktmon is Windows-only; use --capture-backend pcap");
        }
        Source::Live(Backend::Pcap) => {
            #[cfg(feature = "pcap")]
            live_pcap(tx, stop, &mut on_packet)?;
            #[cfg(not(feature = "pcap"))]
            anyhow::bail!("this build has no pcap support (build with --features pcap)");
        }
    }

    diag.pipeline = pipeline.stats();
    let _ = tx.send(CaptureEvent::Progress(diag));
    if let Some(path) = &config.record_to {
        fixture::write_pcapng(path, &recorded).with_context(|| format!("writing {}", path.display()))?;
        let _ = tx.send(CaptureEvent::Recorded(path.clone()));
    }
    Ok(())
}

#[cfg(windows)]
fn live_pktmon(
    tx: &Sender<CaptureEvent>,
    stop: &AtomicBool,
    on_packet: &mut dyn FnMut(&[u8], Direction, Duration) -> bool,
) -> Result<()> {
    use hollow_proto::frame;
    use pktmon::filter::{PktMonFilter, TransportProtocol};
    use pktmon::{Capture, PacketPayload};

    let mut capture =
        Capture::new().map_err(|e| anyhow!("opening pktmon: {e} (is Hollow Archive running as administrator?)"))?;
    capture
        .add_filter(PktMonFilter {
            name: "Hollow Archive ZZZ".into(),
            transport_protocol: Some(TransportProtocol::UDP),
            port: hollow_proto::GAME_PORT.into(),
            ..PktMonFilter::default()
        })
        .map_err(|e| anyhow!("adding pktmon filter: {e}"))?;
    capture.start().map_err(|e| anyhow!("starting pktmon capture: {e}"))?;
    let _ = tx.send(CaptureEvent::Listening);

    // pktmon reports the same packet once per NDIS component it crosses, and
    // the components don't always agree. On Windows 11 24H2+ a NIC can coalesce
    // incoming UDP datagrams (URO), so the lower components see a few large
    // units that pktmon clips at 9000 bytes, losing the rest of each unit, while
    // the components above see every datagram. Reading only one component can
    // leave holes that stall the KCP stream (issue #3). So feed every copy: the
    // KCP reassembler drops segments it already has, and one component's copy
    // fills another's holes.
    let mut announced = false;
    // Per component: game packets in, out, unparsed, clipped.
    let mut seen: std::collections::BTreeMap<u16, [u64; 4]> = Default::default();
    let result = (|| -> Result<()> {
        while !stop.load(Ordering::Relaxed) {
            let pkt = match capture.next_packet_timeout(Duration::from_millis(200)) {
                Ok(p) => p,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => anyhow::bail!("pktmon capture closed"),
            };
            if !announced {
                announced = true;
                let _ = tx.send(CaptureEvent::Note(
                    "pktmon: reading every network component, merging their copies".into(),
                ));
            }
            let counts = seen.entry(pkt.component_id).or_default();
            let udp = match &pkt.payload {
                PacketPayload::Ethernet(b) => frame::ethernet(b),
                PacketPayload::IP(b) => frame::ip(b),
                PacketPayload::UDP(b) => frame::udp(b),
                PacketPayload::Unknown(b) => frame::ethernet(b).or_else(|| frame::ip(b)),
                _ => None,
            };
            let Some(udp) = udp else {
                counts[2] += 1;
                continue;
            };
            let Some(dir) = Direction::from_ports(udp.src_port, udp.dst_port) else {
                counts[2] += 1;
                continue;
            };
            match dir {
                Direction::Incoming => counts[0] += 1,
                Direction::Outgoing => counts[1] += 1,
            }
            if udp.clipped {
                counts[3] += 1;
            }
            let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
            if !on_packet(udp.payload, dir, ts) {
                break;
            }
        }
        Ok(())
    })();

    let per_component: Vec<String> = seen
        .iter()
        .map(|(id, [i, o, u, c])| format!("#{id} {i} in / {o} out / {u} unparsed / {c} clipped"))
        .collect();
    if !per_component.is_empty() {
        let _ = tx.send(CaptureEvent::Note(format!(
            "pktmon components: {}",
            per_component.join("; ")
        )));
    }

    let _ = capture.stop();
    let _ = capture.unload();
    result
}

#[cfg(feature = "pcap")]
fn live_pcap(
    tx: &Sender<CaptureEvent>,
    stop: &AtomicBool,
    on_packet: &mut dyn FnMut(&[u8], Direction, Duration) -> bool,
) -> Result<()> {
    use hollow_proto::frame;

    let device = pcap::Device::lookup()
        .map_err(|e| anyhow!("pcap: {e} (is Npcap installed?)"))?
        .ok_or_else(|| anyhow!("pcap: no capture device found (is Npcap installed?)"))?;
    let mut cap = pcap::Capture::from_device(device)
        .map_err(|e| anyhow!("pcap: {e}"))?
        .immediate_mode(true)
        .timeout(200)
        .open()
        .map_err(|e| anyhow!("pcap: opening device: {e}"))?;
    cap.filter(&format!("udp port {}", hollow_proto::GAME_PORT), true)
        .map_err(|e| anyhow!("pcap filter: {e}"))?;
    let link = cap.get_datalink();
    let _ = tx.send(CaptureEvent::Listening);

    while !stop.load(Ordering::Relaxed) {
        let pkt = match cap.next_packet() {
            Ok(p) => p,
            Err(pcap::Error::TimeoutExpired) => continue,
            Err(e) => anyhow::bail!("pcap: {e}"),
        };
        let udp = match link {
            pcap::Linktype::ETHERNET => frame::ethernet(pkt.data),
            pcap::Linktype::NULL | pcap::Linktype::LOOP => pkt.data.get(4..).and_then(frame::ip),
            _ => frame::ip(pkt.data),
        };
        let Some(udp) = udp else { continue };
        let Some(dir) = Direction::from_ports(udp.src_port, udp.dst_port) else {
            continue;
        };
        let ts = Duration::new(pkt.header.ts.tv_sec as u64, (pkt.header.ts.tv_usec as u32) * 1000);
        if !on_packet(udp.payload, dir, ts) {
            break;
        }
    }
    Ok(())
}

/// Accumulates pipeline data events into player data (shared by CLI and UI).
#[derive(Default)]
pub struct Accumulator {
    pub data: PlayerData,
}

impl Accumulator {
    /// Returns true if the event carried inventory data.
    pub fn absorb(&mut self, ev: &Event) -> bool {
        match ev {
            Event::Agents(v) => self.data.agents.extend(v.iter().cloned()),
            Event::WEngines(v) => self.data.wengines.extend(v.iter().cloned()),
            Event::Discs(v) => self.data.discs.extend(v.iter().cloned()),
            Event::Materials(v) => self.data.materials.extend(v.iter().cloned()),
            _ => return false,
        }
        true
    }

    pub fn complete(&self) -> bool {
        !self.data.agents.is_empty() && !self.data.wengines.is_empty() && !self.data.discs.is_empty()
    }
}
