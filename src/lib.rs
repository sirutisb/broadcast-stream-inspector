mod dvb;
mod framing;
pub mod model;
mod sections;

use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use model::Signalling;
use mpeg_pes::{PesAssembler, PesPacket};
use mpeg_ts::{TsPacket, ts_dup};

pub use framing::{Layout, TS_SIZE};

/// Implementations decode one broadcast standard and return an owned catalog.
/// The scanner supplies MPEG-TS packets and their diagnostic flags in file order.
pub trait SignallingParser {
    fn packet(&mut self, number: usize, info: PacketInfo, packet: &[u8; TS_SIZE]);
    fn finish(self: Box<Self>) -> Signalling;

    fn sync_lost(&mut self) {}
}

#[derive(Clone, Copy, Debug)]
pub struct PacketInfo {
    pub offset: u64,
    pub pid: u16,
    pub continuity: u8,
    pub start: bool,
    pub payload: bool,
    pub adaptation: bool,
    pub scrambled: bool,
    pub transport_error: bool,
    pub malformed: bool,
    pub continuity_error: bool,
    pub duplicate: bool,
    pub discontinuity: bool,
}

#[derive(Debug, Default)]
pub struct PidInfo {
    pub packets: Vec<usize>,
    pub continuity_errors: u64,
    pub duplicates: u64,
    pub transport_errors: u64,
    pub scrambled: u64,
    pub clock: Vec<ClockSample>,
}

#[derive(Clone, Copy, Debug)]
pub struct ClockSample {
    pub packet: usize,
    pub ticks: u64,
    pub segment: usize,
}

#[derive(Debug)]
pub struct Capture {
    pub path: PathBuf,
    pub bytes: u64,
    pub layout: Layout,
    pub packets: Vec<PacketInfo>,
    pub pids: BTreeMap<u16, PidInfo>,
    pub resyncs: Vec<(usize, u64)>,
    pub trailing_bytes: u64,
    pub malformed_packets: u64,
    pub signalling: Signalling,
    /// MPEG-TS bitrate on 188-byte packets.
    pub bitrate: Option<f64>,
}

#[derive(Default)]
struct Continuity {
    previous: Option<[u8; TS_SIZE]>,
    duplicate_used: bool,
    clock_segment: usize,
}

impl Capture {
    pub fn open(path: impl AsRef<Path>, progress: impl FnMut(u64, u64)) -> io::Result<Self> {
        Self::scan(path, Box::<dvb::Dvb>::default(), progress)
    }

    pub fn scan(
        path: impl AsRef<Path>,
        mut signalling: Box<dyn SignallingParser>,
        mut progress: impl FnMut(u64, u64),
    ) -> io::Result<Self> {
        let path = path.as_ref();
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Select a transport-stream file",
            ));
        }
        let len = metadata.len();
        let mut reader = framing::PacketReader::new(file, len)?;
        let mut packets = Vec::new();
        let mut pids = BTreeMap::<u16, PidInfo>::new();
        let mut state = BTreeMap::<u16, Continuity>::new();
        let mut resyncs = Vec::new();
        let mut malformed_packets = 0;
        if reader.position > 0 {
            resyncs.push((0, reader.position));
        }

        while let Some(frame) = reader.next()? {
            let raw = &frame.bytes;
            let number = packets.len();
            if frame.skipped > 0 {
                resyncs.push((number, frame.skipped));
                signalling.sync_lost();
                for continuity in state.values_mut() {
                    continuity.clock_segment += 1;
                }
            }
            let pid = u16::from_be_bytes([raw[1], raw[2]]) & 0x1fff;
            let mut info = PacketInfo {
                offset: frame.offset,
                pid,
                continuity: raw[3] & 15,
                start: raw[1] & 0x40 != 0,
                payload: raw[3] & 0x10 != 0,
                adaptation: raw[3] & 0x20 != 0,
                scrambled: raw[3] & 0xc0 != 0,
                transport_error: raw[1] & 0x80 != 0,
                malformed: false,
                continuity_error: false,
                duplicate: false,
                discontinuity: false,
            };
            let pid_info = pids.entry(pid).or_default();
            pid_info.packets.push(number);
            pid_info.transport_errors += u64::from(info.transport_error);
            pid_info.scrambled += u64::from(info.scrambled);
            let continuity = state.entry(pid).or_default();
            let mut pcr = None;
            info.malformed = raw[3] & 0xc0 == 0x40
                || raw[3] & 0x30 == 0
                || (info.adaptation && (raw[4] > 183 || (!info.payload && raw[4] != 183)));
            match TsPacket::parse(raw) {
                Ok(packet) => match packet.adaptation_field() {
                    Some(Ok(field)) => {
                        info.discontinuity = field.discontinuity_indicator;
                        pcr = field.pcr.filter(|pcr| pcr.to_clock27().is_ok());
                    }
                    Some(Err(_)) => info.malformed = true,
                    None => {}
                },
                Err(_) => info.malformed = true,
            }
            if info.malformed {
                malformed_packets += 1;
            }
            if pid != 0x1fff {
                if info.transport_error || info.malformed {
                    continuity.previous = None;
                    continuity.duplicate_used = false;
                    continuity.clock_segment += 1;
                } else {
                    if !info.discontinuity
                        && let Some(previous) = &continuity.previous
                    {
                        let expected = ((previous[3] & 15) + u8::from(info.payload)) % 16;
                        if info.continuity != expected {
                            info.duplicate =
                                ts_dup::check_duplicate(previous, raw, continuity.duplicate_used)
                                    == ts_dup::DuplicateVerdict::Legal;
                            info.continuity_error = !info.duplicate;
                        }
                    }
                    pid_info.duplicates += u64::from(info.duplicate);
                    pid_info.continuity_errors += u64::from(info.continuity_error);
                    if info.discontinuity || info.continuity_error {
                        continuity.clock_segment += 1;
                    }
                    continuity.duplicate_used = info.duplicate;
                    continuity.previous = Some(*raw);
                    if let Some(pcr) = pcr
                        && !info.duplicate
                    {
                        pid_info.clock.push(ClockSample {
                            packet: number,
                            ticks: pcr.as_27mhz(),
                            segment: continuity.clock_segment,
                        });
                    }
                }
            }
            packets.push(info);
            signalling.packet(number, info, raw);
            if number % 16384 == 0 {
                progress(reader.position, len);
            }
        }
        let bitrate = estimate_bitrate(&pids);
        let result = Self {
            path: path.to_owned(),
            bytes: len,
            layout: reader.layout,
            packets,
            pids,
            resyncs,
            trailing_bytes: reader.trailing_bytes,
            malformed_packets,
            signalling: signalling.finish(),
            bitrate,
        };
        progress(len, len);
        Ok(result)
    }

    /// Estimated rate for the bytes actually written to this capture.
    pub fn capture_bitrate(&self) -> Option<f64> {
        self.bitrate
            .map(|rate| rate * self.layout.stride as f64 / TS_SIZE as f64)
    }

    pub fn packet_bytes(&self, packet: usize) -> io::Result<[u8; TS_SIZE]> {
        let info = self.packets.get(packet).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Packet number is outside the capture",
            )
        })?;
        read_packet(&mut File::open(&self.path)?, info.offset)
    }

    /// Visits PES units in capture order, keeping at most one assembled unit in memory.
    pub fn visit_pes(&self, pid: u16, mut visit: impl FnMut(PesInfo) -> bool) -> io::Result<()> {
        let pid_info = self.pids.get(&pid).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "PID is outside the capture")
        })?;
        let mut source = BufReader::with_capacity(64 * 1024, File::open(&self.path)?);
        let mut assembly = PesAssembler::new();
        let mut source_position = 0u64;
        let mut start = None;
        let mut header = [0; 6];
        let mut header_bytes = 0;
        let mut resyncs = self.resyncs.iter().peekable();
        for &number in &pid_info.packets {
            let info = self.packets[number];
            let mut lost_sync = false;
            while resyncs
                .next_if(|&&(first_packet, _)| first_packet <= number)
                .is_some()
            {
                lost_sync = true;
            }
            if (lost_sync
                || info.transport_error
                || info.malformed
                || info.scrambled
                || info.continuity_error
                || info.discontinuity)
                && let Some(first) = start.take()
                && let Some(bytes) = assembly.flush()
                && !emit_pes(first, &bytes, true, &mut visit)
            {
                return Ok(());
            }
            if info.duplicate
                || info.transport_error
                || info.malformed
                || info.scrambled
                || !info.payload
            {
                continue;
            }
            // Leave the read buffer intact when the next selected packet is nearby.
            source.seek_relative((info.offset - source_position) as i64)?;
            let mut raw = [0; TS_SIZE];
            source.read_exact(&mut raw)?;
            source_position = info.offset + TS_SIZE as u64;
            let Ok(packet) = TsPacket::parse(&raw) else {
                continue;
            };
            let Some(payload) = packet.payload else {
                continue;
            };
            if let Some(bytes) = assembly.feed(info.start, payload)
                && let Some(first) = start
                && !emit_pes(first, &bytes, false, &mut visit)
            {
                return Ok(());
            }
            if info.start {
                start = Some(number);
                header_bytes = 0;
            }
            if let Some(first) = start {
                let copy = (header.len() - header_bytes).min(payload.len());
                header[header_bytes..header_bytes + copy].copy_from_slice(&payload[..copy]);
                header_bytes += copy;
                if header_bytes == header.len() {
                    let declared = usize::from(u16::from_be_bytes([header[4], header[5]]));
                    if declared > 0
                        && assembly.len() >= header.len() + declared
                        && let Some(bytes) = assembly.flush()
                    {
                        start = None;
                        if !emit_pes(first, &bytes[..header.len() + declared], false, &mut visit) {
                            return Ok(());
                        }
                    }
                }
            }
        }
        if let Some(first) = start
            && let Some(bytes) = assembly.flush()
        {
            emit_pes(first, &bytes, false, &mut visit);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct PesInfo {
    pub packet: usize,
    pub stream_id: u8,
    pub pts: Option<u64>,
    pub dts: Option<u64>,
    pub payload_bytes: usize,
    pub missing_bytes: Option<usize>,
    pub interrupted: bool,
    pub prefix: Vec<u8>,
}

fn emit_pes(
    packet: usize,
    bytes: &[u8],
    interrupted: bool,
    visit: &mut impl FnMut(PesInfo) -> bool,
) -> bool {
    let Ok((pes, truncation)) = PesPacket::parse_unit(bytes) else {
        return true;
    };
    let header = pes.header.as_ref();
    visit(PesInfo {
        packet,
        stream_id: bytes[3],
        pts: header.and_then(|h| h.pts).map(|t| t.ticks()),
        dts: header.and_then(|h| h.dts).map(|t| t.ticks()),
        payload_bytes: pes.payload.len(),
        missing_bytes: truncation.map(|t| t.declared - t.available),
        interrupted,
        prefix: pes.payload.iter().copied().take(64).collect(),
    })
}

fn read_packet(source: &mut (impl Read + Seek), offset: u64) -> io::Result<[u8; TS_SIZE]> {
    source.seek(SeekFrom::Start(offset))?;
    let mut data = [0; TS_SIZE];
    source.read_exact(&mut data)?;
    Ok(data)
}

const PCR_WRAP: u64 = (1u64 << 33) * 300;

fn estimate_bitrate(pids: &BTreeMap<u16, PidInfo>) -> Option<f64> {
    let mut rates = Vec::new();
    for pid in pids.values() {
        let (mut packet_count, mut tick_count) = (0u64, 0u64);
        for pair in pid.clock.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let delta = (b.ticks + PCR_WRAP - a.ticks) % PCR_WRAP;
            if a.segment == b.segment && delta > 0 && delta < 27_000_000 * 10 {
                tick_count += delta;
                packet_count += (b.packet - a.packet) as u64;
            }
        }
        if tick_count > 0 {
            rates.push(
                packet_count as f64 * TS_SIZE as f64 * 8.0 * 27_000_000.0 / tick_count as f64,
            );
        }
    }
    rates.sort_by(f64::total_cmp);
    rates.get(rates.len() / 2).copied()
}
