use std::collections::{BTreeMap, HashMap};

use broadcast_common::crc32_mpeg2;
use dvb_si::{
    descriptors::{any::AnyDescriptor, extension::ExtensionBody},
    tables::AnyTableSection as Table,
};
use mpeg_ts::TsPacket;

use crate::{
    PacketInfo, SignallingParser,
    model::*,
    sections::{Assembled, Assembler},
};

pub(crate) struct Dvb {
    pids: BTreeMap<u16, Assembler>,
    seen: HashMap<u16, HashMap<Vec<u8>, usize>>,
    subtables: BTreeMap<SubtableKey, Subtable>,
    result: Signalling,
}

impl Default for Dvb {
    fn default() -> Self {
        Self {
            pids: [0, 1, 2, 0x10, 0x11, 0x12, 0x13, 0x14, 0x1f]
                .into_iter()
                .map(|pid| (pid, Assembler::default()))
                .collect(),
            seen: HashMap::new(),
            subtables: BTreeMap::new(),
            result: Signalling::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct SubtableKey {
    pid: u16,
    table_id: u8,
    extension: u16,
    // "Other" SDT and EIT can reuse the same service and TS IDs.
    scope: Option<u32>,
}

#[derive(Default)]
struct Subtable {
    pending: Option<Generation>,
    complete: Vec<usize>,
}

struct Generation {
    version: u8,
    last: u8,
    sections: BTreeMap<u8, usize>,
}

impl Subtable {
    fn observe(&mut self, version: u8, number: u8, last: u8, index: usize) -> bool {
        if self.pending.as_ref().is_none_or(|g| g.version != version) {
            self.pending = Some(Generation {
                version,
                last,
                sections: BTreeMap::new(),
            });
        }
        let generation = self.pending.as_mut().expect("there is an observed version");
        if last != generation.last {
            return false;
        }
        let previous = generation.sections.insert(number, index);
        if generation.sections.len() == usize::from(last) + 1 && previous != Some(index) {
            self.complete = generation.sections.values().copied().collect();
        }
        previous.is_some_and(|old| old != index)
    }

    fn catalog_sections(&self, table_id: u8) -> Vec<usize> {
        // EIT schedules can leave intentional gaps between eight-section segments.
        if !self.complete.is_empty() && !(0x4e..=0x6f).contains(&table_id) {
            return self.complete.clone();
        }
        self.pending
            .iter()
            .flat_map(|g| g.sections.values().copied())
            .collect()
    }
}

impl SignallingParser for Dvb {
    fn packet(&mut self, number: usize, info: PacketInfo, packet: &[u8; 188]) {
        let Some(assembler) = self.pids.get_mut(&info.pid) else {
            return;
        };
        let unreadable = info.transport_error || info.malformed || info.scrambled;
        if unreadable || info.continuity_error || info.discontinuity {
            self.result.interrupted_sections += u64::from(assembler.reset());
        }
        if unreadable || info.duplicate || !info.payload {
            return;
        }
        let Some(payload) = TsPacket::parse(packet).ok().and_then(|p| p.payload) else {
            return;
        };
        // A previously signalled section PID can be repurposed to carry PES.
        if info.start && payload.starts_with(&[0, 0, 1]) {
            self.result.interrupted_sections += u64::from(assembler.reset());
            return;
        }
        let mut completed = Vec::new();
        self.result.invalid_sections +=
            assembler.feed(number, info.offset, payload, info.start, |section| {
                completed.push(section)
            });
        for section in completed {
            self.observe(info.pid, number, section);
        }
    }

    fn sync_lost(&mut self) {
        for assembler in self.pids.values_mut() {
            self.result.interrupted_sections += u64::from(assembler.reset());
        }
    }

    fn finish(mut self: Box<Self>) -> Signalling {
        self.sync_lost();
        let mut catalog = Catalog::default();
        let mut selected = Vec::new();
        let active_pat = self
            .subtables
            .iter()
            .filter(|(key, _)| key.pid == 0 && key.table_id == 0)
            .max_by_key(|(_, state)| {
                state
                    .catalog_sections(0)
                    .iter()
                    .map(|&index| self.result.sections[index].last_packet)
                    .max()
            })
            .map(|(key, _)| *key);
        for (key, state) in self.subtables {
            if key.table_id == 0 && Some(key) != active_pat {
                continue;
            }
            selected.extend(state.catalog_sections(key.table_id));
        }
        // Prefer the actual SDT if an "other" section also names this service.
        selected.sort_by_key(|&index| match self.result.sections[index].table_id {
            0x46 => 0,
            0x42 => 1,
            _ => 2,
        });
        for index in selected {
            let section = &mut self.result.sections[index];
            section.active = true;
            if let Ok(table) = Table::parse(&section.bytes) {
                catalog.table(section.pid, table);
            }
        }
        catalog.finish(self.result)
    }
}

impl Dvb {
    fn observe(&mut self, pid: u16, completed: usize, assembled: Assembled) {
        let raw = assembled.bytes;
        let table_id = raw[0];
        let long = raw[1] & 0x80 != 0;
        let header = long.then(|| raw.get(3..8)).flatten();
        let version = header.map(|h| (h[2] >> 1) & 31);
        let extension = header.map(|h| u16::from_be_bytes([h[0], h[1]]));
        let current = header.map(|h| h[2] & 1 != 0);
        let number = header.map(|h| h[3]);
        let last = header.map(|h| h[4]);
        let seen = self.seen.entry(pid).or_default();
        let index = if let Some(&index) = seen.get(&raw) {
            let s = &mut self.result.sections[index];
            let gap = assembled.start_packet - s.last_start;
            s.last_start = assembled.start_packet;
            s.last_packet = completed;
            s.occurrences += 1;
            s.min_gap = Some(s.min_gap.map_or(gap, |old| old.min(gap)));
            s.max_gap = Some(s.max_gap.map_or(gap, |old| old.max(gap)));
            index
        } else {
            let (name, summary, issue) = if long && (raw.len() < 12 || number > last) {
                (
                    "Invalid section",
                    vec!["Invalid long-section header".into()],
                    Some(SectionIssue::Syntax),
                )
            } else if (long || table_id == 0x73) && crc32_mpeg2::compute(&raw) != 0 {
                (
                    "Failed CRC",
                    vec!["The received section failed its MPEG-2 CRC check".into()],
                    Some(SectionIssue::Crc),
                )
            } else {
                match Table::parse(&raw) {
                    Ok(table) => {
                        if current == Some(true) {
                            self.watch_references(pid, &table);
                        }
                        (table.name(), section_summary(&table), None)
                    }
                    Err(error) => (
                        "Invalid section",
                        vec![error.to_string()],
                        Some(SectionIssue::Syntax),
                    ),
                }
            };
            let index = self.result.sections.len();
            self.seen.entry(pid).or_default().insert(raw.clone(), index);
            self.result.sections.push(Section {
                pid,
                table_id,
                name: name.into(),
                summary,
                extension,
                version,
                number,
                last_number: last,
                current,
                first_packet: assembled.start_packet,
                first_offset: assembled.offset,
                first_completed: completed,
                last_start: assembled.start_packet,
                last_packet: completed,
                active: false,
                issue,
                occurrences: 1,
                min_gap: None,
                max_gap: None,
                bytes: raw,
            });
            index
        };
        let s = &self.result.sections[index];
        match s.issue {
            Some(SectionIssue::Crc) => self.result.crc_errors += 1,
            Some(SectionIssue::Syntax) => self.result.invalid_sections += 1,
            None => {
                if let (Some(extension), Some(version), Some(number), Some(last)) =
                    (extension, version, number, last)
                    && current == Some(true)
                {
                    let scope = match table_id {
                        0x42 | 0x46 => s
                            .bytes
                            .get(8..10)
                            .map(|b| u32::from(u16::from_be_bytes([b[0], b[1]]))),
                        0x4e..=0x6f => s
                            .bytes
                            .get(8..12)
                            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]])),
                        _ => None,
                    };
                    let key = SubtableKey {
                        pid,
                        table_id,
                        extension,
                        scope,
                    };
                    self.result.unchanged_version_updates += u64::from(
                        self.subtables
                            .entry(key)
                            .or_default()
                            .observe(version, number, last, index),
                    );
                }
            }
        }
    }

    fn watch_references(&mut self, pid: u16, table: &Table<'_>) {
        match (pid, table) {
            (0, Table::PatSection(pat)) => {
                for entry in &pat.entries {
                    self.pids.entry(entry.pid.value()).or_default();
                }
            }
            (_, Table::PmtSection(pmt)) => {
                for entry in &pmt.streams {
                    if entry.es_info.contains_tag(0x6f) {
                        self.pids.entry(entry.elementary_pid.value()).or_default();
                    }
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Catalog {
    stream: Option<u16>,
    programmes: BTreeMap<u16, u16>,
    maps: BTreeMap<(u16, u16), (u16, Vec<Component>)>,
    services: BTreeMap<ServiceKey, Service>,
    actual_networks: BTreeMap<u16, u16>,
    events: BTreeMap<(ServiceKey, Option<String>, u16), Event>,
    networks: BTreeMap<u16, Network>,
}

impl Catalog {
    fn table(&mut self, pid: u16, table: Table<'_>) {
        match table {
            Table::PatSection(pat) => {
                if self.stream != Some(pat.transport_stream_id) {
                    self.programmes.clear();
                }
                self.stream = Some(pat.transport_stream_id);
                self.programmes
                    .extend(pat.programmes().map(|p| (p.program_number, p.pid.value())));
            }
            Table::PmtSection(pmt) => {
                let components = pmt.streams.iter().map(component);
                self.maps
                    .entry((pid, pmt.program_number))
                    .or_insert_with(|| (pmt.pcr_pid.value(), Vec::new()))
                    .1
                    .extend(components);
            }
            Table::SdtSection(sdt) => {
                if matches!(sdt.kind, dvb_si::tables::sdt::SdtKind::Actual) {
                    self.actual_networks
                        .insert(sdt.transport_stream_id, sdt.original_network_id);
                }
                for entry in sdt.services {
                    let key = ServiceKey {
                        original_network: Some(sdt.original_network_id),
                        transport_stream: sdt.transport_stream_id,
                        service: entry.service_id,
                    };
                    let mut service = Service::new(key);
                    service.scrambled = entry.free_ca_mode;
                    for descriptor in entry.descriptors.iter().flatten() {
                        if let AnyDescriptor::Service(d) = descriptor {
                            service.name = d.service_name.decode().into_owned();
                            service.provider = d.provider_name.decode().into_owned();
                            service.kind = d.service_type.name().into();
                        }
                    }
                    self.services.insert(key, service);
                }
            }
            Table::EitSection(eit) => {
                let key = ServiceKey {
                    original_network: Some(eit.original_network_id),
                    transport_stream: eit.transport_stream_id,
                    service: eit.service_id,
                };
                for entry in eit.events {
                    let mut event = Event {
                        service: key,
                        id: entry.event_id,
                        start_utc: entry.start_time_utc().map(|t| t.to_string()),
                        duration: entry.duration().map(|d| d.as_secs()),
                        title: String::new(),
                        description: String::new(),
                        language: String::new(),
                    };
                    let mut long_text = BTreeMap::new();
                    let mut language = None;
                    for descriptor in entry.descriptors.iter().flatten() {
                        match descriptor {
                            AnyDescriptor::ShortEvent(d) if language.is_none() => {
                                language = Some(d.language_code.0);
                                event.title = d.event_name.decode().into_owned();
                                event.description = d.text.decode().into_owned();
                            }
                            AnyDescriptor::ExtendedEvent(d) => {
                                long_text.insert(
                                    (d.language_code.0, d.descriptor_number),
                                    d.text.decode().into_owned(),
                                );
                            }
                            _ => {}
                        }
                    }
                    if let Some(language) =
                        language.or_else(|| long_text.keys().next().map(|(lang, _)| *lang))
                    {
                        event.language = String::from_utf8_lossy(&language).into_owned();
                        let extended: String = long_text
                            .into_iter()
                            .filter_map(|((lang, _), text)| (lang == language).then_some(text))
                            .collect();
                        if !extended.is_empty() && extended != event.description {
                            if !event.description.is_empty() {
                                event.description.push_str("\n\n");
                            }
                            event.description.push_str(&extended);
                        }
                    }
                    let stored = self
                        .events
                        .entry((key, event.start_utc.clone(), event.id))
                        .or_insert_with(|| Event {
                            service: key,
                            id: event.id,
                            start_utc: event.start_utc.clone(),
                            duration: event.duration,
                            title: String::new(),
                            description: String::new(),
                            language: String::new(),
                        });
                    if stored.title.is_empty() || event.description.len() > stored.description.len()
                    {
                        *stored = event;
                    }
                }
            }
            Table::NitSection(nit) => {
                let network = self
                    .networks
                    .entry(nit.network_id)
                    .or_insert_with(|| Network {
                        id: nit.network_id,
                        name: String::new(),
                        deliveries: Vec::new(),
                    });
                for d in nit.network_descriptors.iter().flatten() {
                    if let AnyDescriptor::NetworkName(d) = d {
                        network.name = d.network_name.decode().into_owned();
                    }
                }
                for ts in nit.transport_streams {
                    for d in ts.descriptors.iter().flatten() {
                        let (system, parameters) = match d {
                            AnyDescriptor::TerrestrialDeliverySystem(d) => (
                                "DVB-T",
                                format!(
                                    "{:.3} MHz · {} · {} · {} · guard {}",
                                    d.centre_frequency_hz() as f64 / 1e6,
                                    d.bandwidth.name(),
                                    d.constellation.name(),
                                    d.transmission_mode.name(),
                                    d.guard_interval.name()
                                ),
                            ),
                            AnyDescriptor::Extension(d) => match d.body {
                                ExtensionBody::T2DeliverySystem(d) => (
                                    "DVB-T2",
                                    format!("System {} · PLP {}", d.t2_system_id, d.plp_id),
                                ),
                                _ => continue,
                            },
                            _ => continue,
                        };
                        network.deliveries.push(Delivery {
                            transport_stream: ts.transport_stream_id,
                            original_network: ts.original_network_id,
                            system,
                            parameters,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    fn finish(mut self, mut result: Signalling) -> Signalling {
        let transport_stream = self
            .stream
            .or_else(|| self.actual_networks.keys().next().copied());
        if let Some(ts) = transport_stream {
            let original_network = self.actual_networks.get(&ts).copied();
            for (id, pmt_pid) in self.programmes {
                let key = ServiceKey {
                    original_network,
                    transport_stream: ts,
                    service: id,
                };
                let service = self
                    .services
                    .entry(key)
                    .or_insert_with(|| Service::new(key));
                service.pmt_pid = Some(pmt_pid);
                if let Some((pcr_pid, components)) = self.maps.remove(&(pmt_pid, id)) {
                    service.pcr_pid = (pcr_pid != 0x1fff).then_some(pcr_pid);
                    service.components = components;
                }
            }
        }
        result.transport_stream = transport_stream;
        result.services = self.services.into_values().collect();
        result.events = self.events.into_values().collect();
        result.networks = self.networks.into_values().collect();
        result
    }
}

fn component(es: &dvb_si::tables::pmt::PmtStream<'_>) -> Component {
    let mut label = es.stream_type.name();
    let mut languages = std::collections::BTreeSet::new();
    for descriptor in es.es_info.iter().flatten() {
        match descriptor {
            AnyDescriptor::Iso639Language(d) => {
                languages.extend(d.entries.into_iter().map(|e| e.language_code.0));
            }
            AnyDescriptor::Teletext(d) => {
                label = "Teletext";
                languages.extend(d.entries.into_iter().map(|e| e.language_code.0));
            }
            AnyDescriptor::Subtitling(d) => {
                label = "DVB subtitles";
                languages.extend(d.entries.into_iter().map(|e| e.language_code.0));
            }
            AnyDescriptor::Ac3(_) => label = "AC-3",
            AnyDescriptor::EnhancedAc3(_) => label = "E-AC-3",
            AnyDescriptor::Extension(d) => match d.body {
                ExtensionBody::Ac4(_) => label = "AC-4",
                ExtensionBody::TtmlSubtitling(_) => label = "TTML subtitles",
                _ => {}
            },
            _ => {}
        }
    }
    Component {
        pid: es.elementary_pid.value(),
        stream_type: es.stream_type.to_u8(),
        label,
        descriptor_tags: es.es_info.raw_tags().map(|(tag, _)| tag).collect(),
        languages: languages
            .into_iter()
            .map(|code| String::from_utf8_lossy(&code).into_owned())
            .collect(),
    }
}

fn section_summary(table: &Table<'_>) -> Vec<String> {
    match table {
        Table::PatSection(pat) => pat
            .entries
            .iter()
            .map(|entry| {
                if entry.program_number == 0 {
                    format!("Network information on PID {}", entry.pid.value())
                } else {
                    format!(
                        "Service {} → PMT PID {}",
                        entry.program_number,
                        entry.pid.value()
                    )
                }
            })
            .collect(),
        Table::PmtSection(pmt) => {
            let mut lines = vec![format!(
                "Service {} · PCR PID {}",
                pmt.program_number,
                pmt.pcr_pid.value()
            )];
            lines.extend(pmt.streams.iter().map(|stream| {
                format!(
                    "PID {} · {} · type 0x{:02X}",
                    stream.elementary_pid.value(),
                    stream.stream_type.name(),
                    stream.stream_type.to_u8()
                )
            }));
            lines
        }
        Table::CatSection(cat) => cat
            .ca_descriptors()
            .unwrap_or_default()
            .into_iter()
            .map(|entry| {
                format!(
                    "CA system 0x{:04X} · EMM PID {}",
                    entry.ca_system_id,
                    entry.ca_pid.value()
                )
            })
            .collect(),
        Table::SdtSection(sdt) => vec![format!(
            "Original network {} · TS {} · {} services",
            sdt.original_network_id,
            sdt.transport_stream_id,
            sdt.services.len()
        )],
        Table::EitSection(eit) => vec![format!(
            "Service {} · {} events",
            eit.service_id,
            eit.events.len()
        )],
        Table::NitSection(nit) => vec![format!(
            "Network {} · {} transport streams",
            nit.network_id,
            nit.transport_streams.len()
        )],
        Table::TdtSection(tdt) => tdt
            .utc_time()
            .map(|time| format!("UTC {time}"))
            .into_iter()
            .collect(),
        Table::TotSection(tot) => tot
            .utc_time()
            .map(|time| format!("UTC {time}"))
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_crc(mut bytes: Vec<u8>, corrupt: bool) -> Vec<u8> {
        let crc = broadcast_common::crc32_mpeg2::compute(&bytes) ^ u32::from(corrupt);
        bytes.extend(crc.to_be_bytes());
        bytes
    }

    #[test]
    fn incomplete_new_pat_and_bad_crc_cannot_replace_the_complete_catalog() {
        let mut dvb = Box::<Dvb>::default();
        let pat = |version: u8, section, last, programme, corrupt| {
            with_crc(
                vec![
                    0,
                    0xb0,
                    13,
                    0,
                    8,
                    0xc1 | (version << 1),
                    section,
                    last,
                    0,
                    programme,
                    0xe0,
                    programme,
                ],
                corrupt,
            )
        };
        for (packet, bytes) in [
            (0, pat(31, 0, 0, 40, false)),
            (1, pat(0, 0, 1, 41, false)),
            (2, pat(0, 1, 1, 42, true)),
        ] {
            dvb.observe(
                0,
                packet,
                Assembled {
                    start_packet: packet,
                    offset: (packet * 188 + 5) as u64,
                    bytes,
                },
            );
        }
        let result = dvb.finish();
        assert_eq!(result.services.len(), 1);
        assert_eq!(result.services[0].key.service, 40);
        assert!(result.sections[0].active);
        assert!(!result.sections[1].active);
        assert_eq!(result.sections[2].issue, Some(SectionIssue::Crc));
        assert_eq!(result.crc_errors, 1);
    }

    #[test]
    fn checks_crc_on_short_form_time_offset_table() {
        let mut dvb = Box::<Dvb>::default();
        let tot = vec![0x73, 0x70, 11, 0xd6, 0xe4, 0x12, 0x34, 0x56, 0xf0, 0];
        for corrupt in [false, true] {
            dvb.observe(
                0x14,
                0,
                Assembled {
                    start_packet: 0,
                    offset: 5,
                    bytes: with_crc(tot.clone(), corrupt),
                },
            );
        }
        let result = dvb.finish();
        assert_eq!(result.sections[0].issue, None);
        assert_eq!(result.sections[1].issue, Some(SectionIssue::Crc));
    }
}
