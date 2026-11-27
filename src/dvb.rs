use std::collections::{BTreeMap, HashMap};

use dvb_si::{
    demux::{SiDemux, SiDemuxConfig},
    descriptors::{any::AnyDescriptor, extension::ExtensionBody},
    tables::AnyTableSection as Table,
};

use crate::{PacketInfo, SignallingParser, model::*};

pub(crate) struct Dvb {
    demux: SiDemux,
    seen: HashMap<u16, HashMap<Vec<u8>, usize>>,
    sections: Vec<Section>,
    invalid: u64,
}

impl Default for Dvb {
    fn default() -> Self {
        Self {
            demux: SiDemux::new(SiDemuxConfig::default().with_emit_repeats(true)),
            seen: HashMap::new(),
            sections: Vec::new(),
            invalid: 0,
        }
    }
}

impl SignallingParser for Dvb {
    fn packet(&mut self, number: usize, info: PacketInfo, packet: &[u8; 188]) {
        let unreadable = info.transport_error || info.malformed || info.scrambled;
        if unreadable || info.continuity_error || info.discontinuity {
            // SiDemux clears a pending section on a unit start with no payload.
            // Reset only this PID so unrelated tables keep assembling.
            let mut boundary = [0xff; 188];
            let [hi, lo] = info.pid.to_be_bytes();
            boundary[..6].copy_from_slice(&[
                0x47,
                0x40 | hi,
                lo,
                0x20 | info.continuity,
                183,
                0x80,
            ]);
            self.demux.feed(&boundary).for_each(drop);
            if !info.start {
                return;
            }
        }
        if unreadable || info.duplicate {
            return;
        }
        for event in self.demux.feed(packet) {
            let pid = event.pid().value();
            let seen = self.seen.entry(pid).or_default();
            if let Some(&index) = seen.get(event.bytes().as_ref()) {
                let section = &mut self.sections[index];
                let gap = number - section.last_packet;
                section.last_packet = number;
                section.occurrences += 1;
                section.min_gap = Some(section.min_gap.map_or(gap, |old| old.min(gap)));
                section.max_gap = Some(section.max_gap.map_or(gap, |old| old.max(gap)));
            } else {
                let table = event.table_section();
                self.invalid += u64::from(table.is_err());
                let (name, summary) = table.map_or_else(
                    |error| ("Invalid section", vec![error.to_string()]),
                    |table| (table.name(), section_summary(&table)),
                );
                let bytes = event.bytes().to_vec();
                seen.insert(bytes.clone(), self.sections.len());
                self.sections.push(Section {
                    pid,
                    table_id: event.table_id(),
                    name: name.into(),
                    summary,
                    extension: event.table_id_extension(),
                    version: event.version(),
                    number: event.section_number(),
                    first_packet: number,
                    last_packet: number,
                    occurrences: 1,
                    min_gap: None,
                    max_gap: None,
                    bytes,
                });
            }
        }
    }

    fn finish(self: Box<Self>) -> Signalling {
        let mut current = BTreeMap::new();
        let mut versions = BTreeMap::new();
        for section in &self.sections {
            if section.version.is_some() && section.bytes.get(5).is_some_and(|b| b & 1 == 0) {
                continue;
            }
            // SDT/EIT can describe multiple multiplexes on the same PID.
            let scope = match section.table_id {
                0x42 | 0x46 => section.bytes.get(8..10),
                0x4e..=0x6f => section.bytes.get(8..12),
                _ => None,
            };
            let key = (section.pid, section.table_id, section.extension, scope);
            let version = versions.entry(key).or_insert((None, 0));
            if section.first_packet >= version.1 {
                *version = (section.version, section.first_packet);
            }
            current.insert((key, section.version, section.number), section);
        }
        let mut catalog = Catalog::default();
        for ((key, version, _), section) in current {
            if versions[&key].0 == version
                && let Ok(table) = Table::parse(&section.bytes)
            {
                catalog.table(section.pid, table);
            }
        }
        catalog.finish(self.sections, self.demux.stats().crc_failures, self.invalid)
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
                let components = pmt.streams.iter().map(|es| {
                    let label = if es.es_info.contains_tag(0x56) {
                        "Teletext"
                    } else if es.es_info.contains_tag(0x59) {
                        "DVB subtitles"
                    } else if es.es_info.contains_tag(0x6a) {
                        "AC-3"
                    } else if es.es_info.contains_tag(0x7a) {
                        "E-AC-3"
                    } else {
                        es.stream_type.name()
                    };
                    Component {
                        pid: es.elementary_pid.value(),
                        stream_type: es.stream_type.to_u8(),
                        label,
                        descriptor_tags: es.es_info.raw_tags().map(|(tag, _)| tag).collect(),
                    }
                });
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
                    for descriptor in entry.descriptors.iter().flatten() {
                        if let AnyDescriptor::ShortEvent(d) = descriptor {
                            event.title = d.event_name.decode().into_owned();
                            event.description = d.text.decode().into_owned();
                            event.language =
                                String::from_utf8_lossy(&d.language_code.0).into_owned();
                            break;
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

    fn finish(
        mut self,
        sections: Vec<Section>,
        crc_errors: u64,
        invalid_sections: u64,
    ) -> Signalling {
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
        Signalling {
            transport_stream,
            services: self.services.into_values().collect(),
            events: self.events.into_values().collect(),
            networks: self.networks.into_values().collect(),
            sections,
            crc_errors,
            invalid_sections,
        }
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
