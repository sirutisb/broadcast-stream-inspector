mod design;

use design::{
    ALERT, INK, MUTED, PAPER, ROW, SURFACE, TEAL, byte_dump, caption, diagnostic, field, heading,
    list_row, mono, semibold, split,
};
use std::{
    io,
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
};

use dvbviewer::{Capture, PesInfo, model::ServiceKey};
use eframe::egui::{self, Color32, RichText, ScrollArea, Ui};
use egui_plot::{Line, Plot, Points};

#[derive(Clone, Copy, Default, PartialEq)]
enum View {
    #[default]
    Services,
    Packets,
    Tables,
    Guide,
    Network,
    Timing,
}

impl View {
    const TABS: [Self; 6] = [
        Self::Services,
        Self::Packets,
        Self::Tables,
        Self::Guide,
        Self::Network,
        Self::Timing,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Services => "Services",
            Self::Packets => "Packets & PIDs",
            Self::Tables => "PSI / SI tables",
            Self::Guide => "Programme guide",
            Self::Network => "Networks",
            Self::Timing => "Timing",
        }
    }
}

enum ScanMessage {
    Progress(u64, u64),
    Loaded(io::Result<Arc<Capture>>),
}

type PesResult = io::Result<(Vec<PesInfo>, bool)>;

#[derive(Default)]
struct Inspector {
    capture: Option<Arc<Capture>>,
    pending: Option<mpsc::Receiver<ScanMessage>>,
    pes_job: Option<mpsc::Receiver<PesResult>>,
    target: Option<PathBuf>,
    loading: f32,
    error: Option<String>,
    view: View,
    service: Option<ServiceKey>,
    pid: Option<u16>,
    packet: usize,
    packet_detail: Option<(usize, io::Result<[u8; dvbviewer::TS_SIZE]>)>,
    reveal_packet: bool,
    section: usize,
    network: usize,
    section_errors_only: bool,
    event: Option<usize>,
    guide_filter: Option<ServiceKey>,
    pes: Vec<PesInfo>,
    pes_limited: bool,
    pes_pid: Option<u16>,
    pes_row: usize,
}

pub fn run(path: Option<PathBuf>) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 820.0])
            .with_min_inner_size([760.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "DVB Transport Inspector",
        options,
        Box::new(move |cc| {
            let mut app = Inspector::default();
            design::install(&cc.egui_ctx);
            if let Some(path) = path {
                app.open(path, &cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )
}

impl Inspector {
    fn open(&mut self, path: PathBuf, context: &egui::Context) {
        if self.pending.is_some() {
            return;
        }
        let (send, receive) = mpsc::channel();
        self.target = Some(path.clone());
        self.pending = Some(receive);
        self.loading = 0.0;
        self.error = None;
        let context = context.clone();
        thread::spawn(move || {
            let capture = Capture::open(path, |current, total| {
                let _ = send.send(ScanMessage::Progress(current, total));
                context.request_repaint();
            });
            let _ = send.send(ScanMessage::Loaded(capture.map(Arc::new)));
            context.request_repaint();
        });
    }

    fn poll(&mut self) {
        if let Some(pending) = &self.pending {
            loop {
                match pending.try_recv() {
                    Ok(ScanMessage::Progress(done, total)) => {
                        self.loading = done as f32 / total.max(1) as f32
                    }
                    Ok(ScanMessage::Loaded(Ok(capture))) => {
                        let service = capture
                            .signalling
                            .services
                            .iter()
                            .find(|s| s.pmt_pid.is_some())
                            .or(capture.signalling.services.first())
                            .map(|s| s.key);
                        *self = Self {
                            service,
                            capture: Some(capture),
                            ..Self::default()
                        };
                        break;
                    }
                    Ok(ScanMessage::Loaded(Err(error))) => {
                        self.pending = None;
                        self.error = Some(error.to_string());
                        break;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.pending = None;
                        self.error = Some("The file reader stopped unexpectedly.".into());
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
        }
        if let Some(job) = &self.pes_job {
            match job.try_recv() {
                Ok(result) => {
                    self.pes_job = None;
                    match result {
                        Ok((rows, limited)) => {
                            self.pes = rows;
                            self.pes_limited = limited;
                        }
                        Err(error) => self.error = Some(error.to_string()),
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pes_job = None;
                    self.error = Some("The PES reader stopped unexpectedly.".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    fn select_packet(&mut self, packet: usize) {
        self.packet = packet;
        self.reveal_packet = true;
        self.view = View::Packets;
    }

    fn select_pid(&mut self, capture: &Capture, pid: u16) {
        self.pid = Some(pid);
        self.select_packet(capture.pids.get(&pid).map_or(0, |p| p.packets[0]));
    }

    fn services(&mut self, ui: &mut Ui, capture: &Capture) {
        let services = &capture.signalling.services;
        if services.is_empty() {
            ui.label("No service tables were found in this capture.");
            return;
        }
        split(ui, 0.34, |list, detail| {
            list.horizontal(|ui| {
                caption(ui, &format!("{} services", services.len()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    caption(ui, "SID")
                });
            });
            ScrollArea::vertical()
                .id_salt("service list")
                .show(list, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for service in services {
                        if list_row(
                            ui,
                            self.service == Some(service.key),
                            &service.name,
                            &service.key.service.to_string(),
                        )
                        .on_hover_text(&service.name)
                        .clicked()
                        {
                            self.service = Some(service.key);
                        }
                    }
                });
            let Some(service) = services.iter().find(|s| Some(s.key) == self.service) else {
                return;
            };
            ScrollArea::vertical()
                .id_salt(("service detail", service.key.service))
                .show(detail, |ui| {
                    heading(ui, &service.name);
                    let subtitle = [&service.provider, &service.kind]
                        .into_iter()
                        .map(String::as_str)
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("  ·  ");
                    if !subtitle.is_empty() {
                        ui.weak(subtitle);
                    }
                    ui.add_space(6.0);
                    ui.columns_const(|[network, stream, id]| {
                        field(
                            network,
                            "Original network",
                            service
                                .key
                                .original_network
                                .map_or_else(|| "Unknown".into(), |id| format!("0x{id:04X}")),
                        );
                        field(
                            stream,
                            "Transport stream",
                            format!("0x{:04X}", service.key.transport_stream),
                        );
                        field(id, "Service ID", service.key.service);
                    });
                    if service.scrambled {
                        ui.label("Conditional access signalled");
                    }
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("PAT").clicked() {
                            self.show_table(capture, 0, 0, Some(service.key.transport_stream));
                        }
                        if let Some(pid) = service.pmt_pid
                            && ui.button(format!("PMT · PID {pid}")).clicked()
                        {
                            self.show_table(capture, pid, 2, Some(service.key.service));
                        }
                        if let Some(pid) = service.pcr_pid
                            && ui.button(format!("PCR · PID {pid}")).clicked()
                        {
                            self.pid = Some(pid);
                            self.view = View::Timing;
                        }
                        if ui.button("Programme guide").clicked() {
                            self.guide_filter = Some(service.key);
                            self.event = None;
                            self.view = View::Guide;
                        }
                    });
                    ui.add_space(10.0);
                    ui.separator();
                    ui.label(semibold("Elementary streams").size(16.0));
                    if service.components.is_empty() {
                        ui.weak("No components listed.");
                    } else {
                        let width = ui.available_width() - 60.0;
                        egui::Grid::new("components")
                            .spacing([12.0, 10.0])
                            .max_col_width((width * 0.32).max(72.0))
                            .show(ui, |ui| {
                                for (title, fraction) in [
                                    ("PID", 0.13),
                                    ("Component", 0.34),
                                    ("Type", 0.12),
                                    ("Lang.", 0.13),
                                    ("Descriptors", 0.22),
                                ] {
                                    ui.vertical(|ui| {
                                        ui.set_min_width(width * fraction);
                                        caption(ui, title);
                                    });
                                }
                                ui.end_row();
                                for component in &service.components {
                                    if ui.link(mono(component.pid.to_string())).clicked() {
                                        self.select_pid(capture, component.pid);
                                    }
                                    ui.label(component.label);
                                    ui.label(mono(format!("0x{:02X}", component.stream_type)));
                                    ui.label(mono(if component.languages.is_empty() {
                                        "–".into()
                                    } else {
                                        component.languages.join(", ")
                                    }));
                                    let tags = component
                                        .descriptor_tags
                                        .iter()
                                        .map(|tag| format!("0x{tag:02X}"))
                                        .collect::<Vec<_>>();
                                    ui.label(mono(if tags.is_empty() {
                                        "–".into()
                                    } else {
                                        tags.join(", ")
                                    }));
                                    ui.end_row();
                                }
                            });
                    }
                });
        });
    }

    fn show_table(&mut self, capture: &Capture, pid: u16, table_id: u8, extension: Option<u16>) {
        if let Some(index) = capture
            .signalling
            .sections
            .iter()
            .enumerate()
            .filter(|(_, s)| s.pid == pid && s.table_id == table_id && s.extension == extension)
            .filter(|(_, s)| s.issue.is_none())
            .max_by_key(|(_, s)| (s.active, s.last_packet))
            .map(|(index, _)| index)
        {
            self.section = index;
        }
        self.section_errors_only = false;
        self.view = View::Tables;
    }

    fn pid_picker(&mut self, ui: &mut Ui, capture: &Capture) {
        egui::ComboBox::from_id_salt("pid filter")
            .selected_text(
                self.pid
                    .map_or("All PIDs".into(), |p| format!("PID {p} (0x{p:04X})")),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.pid, None, "All PIDs");
                for (&pid, stats) in &capture.pids {
                    ui.selectable_value(
                        &mut self.pid,
                        Some(pid),
                        format!("{pid:>4}   {} packets", stats.packets.len()),
                    );
                }
            });
    }

    fn packets(&mut self, ui: &mut Ui, capture: &Capture) {
        let old_pid = self.pid;
        ui.horizontal(|ui| {
            self.pid_picker(ui, capture);
            ui.label("Packet");
            self.reveal_packet |= ui
                .add(
                    egui::DragValue::new(&mut self.packet)
                        .range(0..=capture.packets.len().saturating_sub(1))
                        .speed(1.0),
                )
                .changed();
        });
        let filtered = self.pid.and_then(|pid| capture.pids.get(&pid));
        if self.pid.is_some() && filtered.is_none() {
            ui.weak("No packets captured on this PID.");
            return;
        }
        if self.pid != old_pid
            && let Some(pid) = filtered
        {
            self.select_packet(pid.packets[0]);
        }
        if let Some(pid) = filtered {
            ui.horizontal_wrapped(|ui| {
                let fraction = pid.packets.len() as f64 / capture.packets.len() as f64;
                ui.label(format!("{:.2}% of packets", fraction * 100.0));
                diagnostic(ui, pid.continuity_errors, "continuity errors");
                diagnostic(ui, pid.duplicates, "duplicates");
                diagnostic(ui, pid.transport_errors, "TEI");
                ui.weak(format!("{} scrambled", pid.scrambled));
                if let Some(rate) = capture.bitrate {
                    ui.label(format!("{:.3} Mbit/s", rate * fraction / 1e6));
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        pid.continuity_errors > 0,
                        egui::Button::new("Next continuity error"),
                    )
                    .clicked()
                {
                    let after = pid.packets.partition_point(|n| *n <= self.packet);
                    if let Some(&number) = pid.packets[after..]
                        .iter()
                        .chain(&pid.packets[..after])
                        .find(|&&n| capture.packets[n].continuity_error)
                    {
                        self.select_packet(number);
                    }
                }
                if ui.button("Inspect PES").clicked() {
                    self.start_pes(ui.ctx(), capture);
                }
            });
        }
        split(ui, 0.39, |list, detail| {
            let count = filtered.map_or(capture.packets.len(), |p| p.packets.len());
            list.horizontal(|ui| {
                ui.add_space(ui.spacing().button_padding.x);
                ui.label(
                    mono(format!(
                        "{:<8} {:<5} {:<3} {}",
                        "Packet", "PID", "CC", "Flag"
                    ))
                    .color(MUTED),
                );
            });
            if capture.trailing_bytes != 0 || !capture.resyncs.is_empty() {
                list.colored_label(
                    ALERT,
                    format!(
                        "{} sync recoveries · {} trailing bytes",
                        capture.resyncs.len(),
                        capture.trailing_bytes
                    ),
                );
            }
            let mut scroll = ScrollArea::vertical().id_salt(("packets", self.pid));
            if std::mem::take(&mut self.reveal_packet) {
                let row = filtered.map_or(self.packet, |pid| {
                    pid.packets.partition_point(|&n| n < self.packet)
                });
                scroll = scroll
                    .vertical_scroll_offset(row as f32 * (ROW + list.spacing().item_spacing.y));
            }
            scroll.show_rows(list, ROW, count, |ui, range| {
                for row in range {
                    let index = filtered.map_or(row, |p| p.packets[row]);
                    let info = capture.packets[index];
                    let flags = match (info.transport_error, info.continuity_error, info.start) {
                        (true, _, _) => "TEI",
                        (_, true, _) => "Gap",
                        (_, _, true) => "Start",
                        _ => "",
                    };
                    let label = mono(format!(
                        "{index:<8} {:<5} {:<3} {flags}",
                        info.pid, info.continuity
                    ));
                    if list_row(ui, self.packet == index, label, "").clicked() {
                        self.packet = index;
                    }
                }
            });
            ScrollArea::vertical()
                .id_salt("packet detail")
                .show(detail, |ui| {
                    if let Some(info) = capture.packets.get(self.packet) {
                        heading(ui, &format!("Packet {}", self.packet));
                        ui.columns_const(|[offset, pid, cc]| {
                            field(offset, "File offset", info.offset);
                            field(pid, "PID", info.pid);
                            field(cc, "Continuity", info.continuity);
                        });
                        let mut flags = Vec::new();
                        if info.start {
                            flags.push("Payload start");
                        }
                        if info.payload {
                            flags.push("Payload");
                        }
                        if info.adaptation {
                            flags.push("Adaptation");
                        }
                        if info.scrambled {
                            flags.push("Scrambled");
                        }
                        if info.transport_error {
                            flags.push("Transport error");
                        }
                        if info.malformed {
                            flags.push("Malformed");
                        }
                        if info.continuity_error {
                            flags.push("Continuity error");
                        }
                        if info.duplicate {
                            flags.push("Duplicate");
                        }
                        if info.discontinuity {
                            flags.push("Discontinuity signalled");
                        }
                        ui.label(flags.join(" · "));
                        if self
                            .packet_detail
                            .as_ref()
                            .is_none_or(|(n, _)| *n != self.packet)
                        {
                            self.packet_detail =
                                Some((self.packet, capture.packet_bytes(self.packet)));
                        }
                        ui.separator();
                        match &self.packet_detail.as_ref().unwrap().1 {
                            Ok(bytes) => byte_dump(ui, bytes),
                            Err(error) => {
                                ui.colored_label(ALERT, error.to_string());
                            }
                        }
                    }
                });
        });
    }

    fn tables(&mut self, ui: &mut Ui, capture: &Capture) {
        let signalling = &capture.signalling;
        ui.horizontal_wrapped(|ui| {
            diagnostic(ui, signalling.crc_errors, "CRC failures");
            diagnostic(ui, signalling.invalid_sections, "malformed");
            diagnostic(ui, signalling.interrupted_sections, "interrupted");
            diagnostic(
                ui,
                signalling.unchanged_version_updates,
                "same-version changes",
            );
        });
        ui.checkbox(&mut self.section_errors_only, "Show invalid sections only");
        let errors = self.section_errors_only.then(|| {
            signalling
                .sections
                .iter()
                .enumerate()
                .filter_map(|(index, section)| section.issue.map(|_| index))
                .collect::<Vec<_>>()
        });
        let row_count = errors.as_ref().map_or(signalling.sections.len(), Vec::len);
        if row_count == 0 {
            ui.label(if self.section_errors_only {
                "No invalid sections with captured bytes."
            } else {
                "No sections captured."
            });
            return;
        }
        if let Some(errors) = &errors
            && signalling
                .sections
                .get(self.section)
                .is_none_or(|s| s.issue.is_none())
        {
            self.section = errors[0];
        }
        split(ui, 0.37, |list, detail| {
            caption(list, &format!("{row_count} sections"));
            ScrollArea::vertical()
                .id_salt(("section list", self.section_errors_only))
                .show_rows(list, ROW, row_count, |ui, rows| {
                    for row in rows {
                        let index = errors.as_ref().map_or(row, |errors| errors[row]);
                        let section = &signalling.sections[index];
                        let version = section
                            .version
                            .map_or(String::new(), |v| format!(" · v{v}"));
                        let label =
                            format!("{} · 0x{:02X}{version}", section.name, section.table_id);
                        if list_row(
                            ui,
                            self.section == index,
                            &label,
                            &format!("PID {}", section.pid),
                        )
                        .on_hover_text(label)
                        .clicked()
                        {
                            self.section = index;
                        }
                    }
                });
            if let Some(s) = signalling.sections.get(self.section) {
                ScrollArea::vertical()
                    .id_salt(("section bytes", self.section))
                    .show(detail, |ui| {
                        heading(ui, &s.name);
                        if let Some(issue) = s.issue {
                            ui.colored_label(ALERT, format!("Invalid section · {issue:?}"));
                        }
                        if let (Some(extension), Some(number), Some(last), Some(version)) =
                            (s.extension, s.number, s.last_number, s.version)
                        {
                            ui.columns_const(|[ext, section, ver]| {
                                field(ext, "Extension", format!("0x{extension:04X}"));
                                field(section, "Section / last", format!("{number} / {last}"));
                                field(ver, "Version", version);
                            });
                            ui.weak(if s.current == Some(false) {
                                "Next at transmission"
                            } else {
                                "Current at transmission"
                            });
                        }
                        if let (Some(min), Some(max)) = (s.min_gap, s.max_gap) {
                            let repeats = format!(
                                "{} occurrences · {min}–{max} packets between starts",
                                s.occurrences
                            );
                            ui.label(repeats);
                        } else {
                            ui.label("One occurrence");
                        }
                        ui.label(format!("File offset {}", s.first_offset));
                        ui.horizontal_wrapped(|ui| {
                            for (label, packet) in [
                                ("Start", s.first_packet),
                                ("End", s.first_completed),
                                ("Last repeat", s.last_start),
                            ] {
                                if label == "Last repeat" && s.occurrences == 1 {
                                    continue;
                                }
                                if ui.link(format!("{label} packet {packet}")).clicked() {
                                    self.pid = Some(s.pid);
                                    self.select_packet(packet);
                                }
                            }
                        });
                        for line in &s.summary {
                            ui.label(line);
                        }
                        ui.separator();
                        byte_dump(ui, &s.bytes);
                    });
            }
        });
    }

    fn guide(&mut self, ui: &mut Ui, capture: &Capture) {
        let names = |key| {
            capture
                .signalling
                .services
                .iter()
                .find(|s| s.key == key)
                .map_or_else(|| format!("Service {}", key.service), |s| s.name.clone())
        };
        let filter = self.guide_filter.map_or("All services".into(), names);
        egui::ComboBox::from_id_salt("guide filter")
            .selected_text(filter)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_value(&mut self.guide_filter, None, "All services")
                    .changed()
                {
                    self.event = None;
                }
                for service in &capture.signalling.services {
                    if ui
                        .selectable_value(&mut self.guide_filter, Some(service.key), &service.name)
                        .changed()
                    {
                        self.event = None;
                    }
                }
            });
        let events = &capture.signalling.events;
        let range = self.guide_filter.map_or(0..events.len(), |key| {
            events.partition_point(|e| e.service < key)
                ..events.partition_point(|e| e.service <= key)
        });
        if range.is_empty() {
            ui.weak("No guide events for this selection.");
            return;
        }
        let selected = *self.event.get_or_insert(range.start);
        split(ui, 0.52, |list, detail| {
            caption(list, &format!("{} events", range.len()));
            ScrollArea::vertical()
                .id_salt((
                    "guide events",
                    self.guide_filter
                        .map(|s| (s.original_network, s.transport_stream, s.service)),
                ))
                .show_rows(list, ROW, range.len(), |ui, rows| {
                    for row in rows {
                        let index = range.start + row;
                        let event = &events[index];
                        let time = event.start_utc.as_deref().unwrap_or("Unknown time");
                        let label = if event.title.is_empty() {
                            "Untitled event"
                        } else {
                            &event.title
                        };
                        let listing = if self.guide_filter.is_none() {
                            format!("{label}  ·  {}", names(event.service))
                        } else {
                            label.to_owned()
                        };
                        if list_row(
                            ui,
                            selected == index,
                            &listing,
                            &time.trim_end_matches('Z').replace('T', " "),
                        )
                        .on_hover_text(listing)
                        .clicked()
                        {
                            self.event = Some(index);
                        }
                    }
                });
            if let Some(event) = self.event.and_then(|i| events.get(i)) {
                ScrollArea::vertical()
                    .id_salt(("guide detail", self.event))
                    .show(detail, |ui| {
                        caption(ui, &names(event.service));
                        heading(
                            ui,
                            if event.title.is_empty() {
                                "Untitled event"
                            } else {
                                &event.title
                            },
                        );
                        ui.add_space(4.0);
                        field(
                            ui,
                            "Start (UTC)",
                            event.start_utc.as_deref().unwrap_or("Unknown"),
                        );
                        ui.horizontal_wrapped(|ui| {
                            if let Some(seconds) = event.duration {
                                ui.label(format!("{} min", seconds / 60));
                            }
                            if !event.language.is_empty() {
                                ui.weak(&event.language);
                            }
                        });
                        if !event.description.is_empty() {
                            ui.separator();
                            ui.label(&event.description);
                        }
                    });
            }
        });
    }

    fn networks(&mut self, ui: &mut Ui, capture: &Capture) {
        let networks = &capture.signalling.networks;
        if networks.is_empty() {
            ui.weak("No network information was found.");
            return;
        }
        split(ui, 0.34, |list, detail| {
            caption(list, &format!("Networks ({})", networks.len()));
            ScrollArea::vertical().id_salt("networks").show(list, |ui| {
                for (index, network) in networks.iter().enumerate() {
                    let name = if network.name.is_empty() {
                        "Unnamed network"
                    } else {
                        &network.name
                    };
                    if list_row(ui, self.network == index, name, &network.id.to_string()).clicked()
                    {
                        self.network = index;
                    }
                }
            });
            let network = &networks[self.network];
            ScrollArea::vertical()
                .id_salt(("deliveries", self.network))
                .show(detail, |ui| {
                    heading(
                        ui,
                        if network.name.is_empty() {
                            "Unnamed network"
                        } else {
                            &network.name
                        },
                    );
                    ui.weak(format!(
                        "Network {} · {} delivery entries",
                        network.id,
                        network.deliveries.len()
                    ));
                    for delivery in &network.deliveries {
                        ui.separator();
                        ui.strong(delivery.system);
                        ui.label(mono(format!(
                            "ONID {}    TSID {}",
                            delivery.original_network, delivery.transport_stream
                        )));
                        ui.label(&delivery.parameters);
                    }
                });
        });
    }

    fn start_pes(&mut self, context: &egui::Context, capture: &Capture) {
        let Some(pid) = self.pid else {
            return;
        };
        if !capture.pids.contains_key(&pid) || self.pes_job.is_some() {
            return;
        }
        self.pes.clear();
        self.pes_pid = Some(pid);
        self.pes_row = 0;
        self.pes_limited = false;
        self.view = View::Timing;
        let source = Arc::clone(self.capture.as_ref().unwrap());
        let (send, receive) = mpsc::channel();
        self.pes_job = Some(receive);
        let context = context.clone();
        thread::spawn(move || {
            const LIMIT: usize = 20_000;
            let mut rows = Vec::new();
            let mut limited = false;
            let result = source.visit_pes(pid, |row| {
                if rows.len() == LIMIT {
                    limited = true;
                    return false;
                }
                rows.push(row);
                true
            });
            let _ = send.send(result.map(|_| (rows, limited)));
            context.request_repaint();
        });
    }

    fn timing(&mut self, ui: &mut Ui, capture: &Capture) {
        ui.horizontal(|ui| {
            self.pid_picker(ui, capture);
            if ui
                .add_enabled(
                    self.pid.is_some_and(|pid| capture.pids.contains_key(&pid))
                        && self.pes_job.is_none(),
                    egui::Button::new("Inspect PES"),
                )
                .clicked()
            {
                self.start_pes(ui.ctx(), capture);
            }
            if self.pes_job.is_some() {
                ui.spinner();
            }
        });
        let Some(pid) = self.pid else {
            ui.label("Select a PID to inspect its timing.");
            return;
        };
        let Some(stats) = capture.pids.get(&pid) else {
            ui.label("No packets captured on this PID.");
            return;
        };
        let show_pes = self.pes_pid == Some(pid);
        let clock_pid = if stats.clock.is_empty() {
            capture
                .signalling
                .services
                .iter()
                .filter(|service| {
                    service
                        .components
                        .iter()
                        .any(|component| component.pid == pid)
                })
                .filter_map(|service| service.pcr_pid)
                .find(|pcr_pid| {
                    capture
                        .pids
                        .get(pcr_pid)
                        .is_some_and(|p| !p.clock.is_empty())
                })
                .unwrap_or(pid)
        } else {
            pid
        };
        let clock = &capture.pids[&clock_pid].clock;
        ScrollArea::vertical()
            .id_salt(("timing detail", pid))
            .show(ui, |ui| {
                caption(ui, "Clock timestamps");
                Plot::new(("timing", pid))
                    .height(255.0)
                    .x_axis_label("Packet number")
                    .y_axis_label("Clock seconds (wire values)")
                    .legend(egui_plot::Legend::default())
                    .show(ui, |plot| {
                        if !clock.is_empty() {
                            let step = clock.len().div_ceil(20_000);
                            plot.points(
                                Points::new(
                                    format!("PCR · PID {clock_pid}"),
                                    clock
                                        .iter()
                                        .step_by(step)
                                        .map(|p| [p.packet as f64, p.ticks as f64 / 27e6])
                                        .collect::<Vec<_>>(),
                                )
                                .color(TEAL)
                                .radius(2.0),
                            );
                        }
                        if show_pes {
                            plot.points(
                                Points::new(
                                    "PTS",
                                    self.pes
                                        .iter()
                                        .filter_map(|p| {
                                            Some([p.packet as f64, p.pts? as f64 / 90e3])
                                        })
                                        .collect::<Vec<_>>(),
                                )
                                .color(Color32::from_rgb(45, 86, 157))
                                .radius(2.0),
                            );
                            plot.points(
                                Points::new(
                                    "DTS",
                                    self.pes
                                        .iter()
                                        .filter_map(|p| {
                                            Some([p.packet as f64, p.dts? as f64 / 90e3])
                                        })
                                        .collect::<Vec<_>>(),
                                )
                                .color(Color32::from_rgb(160, 87, 34))
                                .radius(2.0),
                            );
                        }
                    });
                if let Some(rate) = capture.bitrate {
                    let width = capture.packets.len().div_ceil(160).max(1);
                    let buckets: Vec<_> = (0..capture.packets.len())
                        .step_by(width)
                        .map(|start| {
                            let end = (start + width).min(capture.packets.len());
                            let first = stats.packets.partition_point(|n| *n < start);
                            let last = stats.packets.partition_point(|n| *n < end);
                            let rate = rate / 1e6 * (last - first) as f64 / (end - start) as f64;
                            [start as f64, rate]
                        })
                        .collect();
                    caption(ui, "Estimated PID bitrate");
                    Plot::new(("bitrate", pid))
                        .height(135.0)
                        .x_axis_label("Packet number")
                        .y_axis_label("Mbit/s")
                        .show(ui, |plot| {
                            plot.line(Line::new("Estimated PID bitrate", buckets).color(TEAL));
                        });
                }
                if show_pes && self.pes_job.is_none() {
                    ui.label(format!(
                        "{} PES units{}",
                        self.pes.len(),
                        if self.pes_limited {
                            " (first 20,000 shown)"
                        } else {
                            ""
                        }
                    ));
                    ui.columns(2, |columns| {
                        ScrollArea::vertical()
                            .max_height(300.0)
                            .id_salt("pes rows")
                            .show_rows(&mut columns[0], ROW, self.pes.len(), |ui, rows| {
                                for row in rows {
                                    let pes = &self.pes[row];
                                    if list_row(
                                        ui,
                                        self.pes_row == row,
                                        format!("Packet {} · 0x{:02X}", pes.packet, pes.stream_id),
                                        &format!("{} bytes", pes.payload_bytes),
                                    )
                                    .clicked()
                                    {
                                        self.pes_row = row;
                                    }
                                }
                            });
                        if let Some(pes) = self.pes.get(self.pes_row) {
                            let number = pes.packet;
                            let ui = &mut columns[1];
                            let jump = ui.link(format!("Open TS packet {number}")).clicked();
                            for (label, value) in [("PTS", pes.pts), ("DTS", pes.dts)] {
                                if let Some(ticks) = value {
                                    ui.label(mono(format!("{label}   {ticks} ticks (90 kHz)")));
                                }
                            }
                            if let Some(missing) = pes.missing_bytes {
                                ui.colored_label(
                                    ALERT,
                                    format!("Truncated PES · {missing} declared bytes missing"),
                                );
                            } else if pes.interrupted {
                                ui.colored_label(
                                    ALERT,
                                    "PES interrupted by a transport error or discontinuity",
                                );
                            }
                            byte_dump(ui, &pes.prefix);
                            if jump {
                                self.select_packet(number);
                            }
                        }
                    });
                }
            });
    }
}

impl Inspector {
    fn pick_capture(&mut self, ctx: &egui::Context) {
        if let Some(path) = rfd::FileDialog::new().pick_file() {
            self.open(path, ctx);
        }
    }

    fn masthead(&mut self, ui: &mut Ui) {
        egui::Frame::new()
            .fill(INK)
            .inner_margin(egui::Margin::symmetric(22, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    design::signal_mark(ui);
                    ui.add_space(4.0);
                    ui.label(semibold("DVB Transport Inspector").size(19.0).color(PAPER));
                    if self.capture.is_some() || self.pending.is_some() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    self.pending.is_none(),
                                    egui::Button::new("Open capture…"),
                                )
                                .clicked()
                            {
                                self.pick_capture(ui.ctx());
                            }
                            if let Some(capture) = &self.capture {
                                let file = capture
                                    .path
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy();
                                ui.add(
                                    egui::Label::new(RichText::new(file).color(PAPER)).truncate(),
                                )
                                .on_hover_text(capture.path.display().to_string());
                            }
                        });
                    }
                });
            });
    }

    fn navigation(&mut self, ui: &mut Ui) {
        egui::Frame::new()
            .fill(SURFACE)
            .inner_margin(egui::Margin::symmetric(18, 0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for view in View::TABS {
                        let active = self.view == view;
                        let text =
                            RichText::new(view.title()).color(if active { TEAL } else { INK });
                        let response = ui.add(
                            egui::Button::selectable(active, text)
                                .frame_when_inactive(false)
                                .min_size(egui::vec2(0.0, 40.0)),
                        );
                        if active {
                            ui.painter().hline(
                                response.rect.x_range().shrink(5.0),
                                response.rect.bottom() - 1.0,
                                egui::Stroke::new(2.5, TEAL),
                            );
                        }
                        if response.clicked() {
                            self.view = view;
                        }
                    }
                });
            });
    }

    fn welcome(&mut self, ui: &mut Ui) {
        let width = ui.available_width().min(474.0);
        ui.add_space(((ui.available_height() - 260.0) * 0.45).max(12.0));
        ui.vertical_centered(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    design::packet_diagram(ui);
                    ui.add_space(18.0);
                    ui.label(semibold("Open a transport stream").size(32.0).color(INK));
                    ui.label(
                        RichText::new(
                            "Drop a recording here to inspect its services, packets and timing.",
                        )
                        .color(MUTED),
                    );
                    ui.add_space(9.0);
                    ui.horizontal(|ui| {
                        let button = egui::Button::new(semibold("Open capture…").color(PAPER))
                            .fill(TEAL)
                            .min_size(egui::vec2(126.0, 34.0));
                        if ui.add(button).clicked() {
                            self.pick_capture(ui.ctx());
                        }
                        ui.weak(ui.ctx().format_shortcut(&OPEN_CAPTURE));
                    });
                },
            );
        });
    }
}

const OPEN_CAPTURE: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::O);

impl eframe::App for Inspector {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.poll();
        let ctx = ui.ctx().clone();
        if let Some(path) = ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone())) {
            self.open(path, &ctx);
        }
        if self.pending.is_none() && ctx.input_mut(|i| i.consume_shortcut(&OPEN_CAPTURE)) {
            self.pick_capture(&ctx);
        }
        let capture = self.capture.clone();
        egui::Panel::top("toolbar")
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::NONE)
            .show_inside(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                self.masthead(ui);
                if capture.is_some() {
                    self.navigation(ui);
                }
            });
        egui::Panel::bottom("capture status")
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(SURFACE)
                    .inner_margin(egui::Margin::symmetric(22, 5)),
            )
            .show_inside(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    if let Some(c) = &capture {
                        for value in [
                            format!("{} packets", c.packets.len()),
                            format!("{} PIDs", c.pids.len()),
                            format!("{}-byte framing", c.layout.stride),
                        ] {
                            ui.label(mono(value).color(MUTED));
                        }
                        if let Some(rate) = c.bitrate {
                            ui.label(mono(format!("{:.2} Mbit/s TS", rate / 1e6)).color(MUTED));
                            if c.layout.stride != dvbviewer::TS_SIZE
                                && let Some(rate) = c.capture_bitrate()
                            {
                                ui.label(
                                    mono(format!("{:.2} Mbit/s with framing", rate / 1e6))
                                        .color(MUTED),
                                );
                            }
                        }
                    } else {
                        ui.weak("Supported framing");
                        ui.label(mono("188 / 192 / 204 / 208 bytes").color(MUTED));
                    }
                });
            });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(PAPER)
                    .inner_margin(egui::Margin::symmetric(22, 16)),
            )
            .show_inside(ui, |ui| {
                if let Some(error) = &self.error {
                    ui.colored_label(ALERT, error);
                }
                if self.pending.is_some() {
                    let file = self
                        .target
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .unwrap_or_default()
                        .to_string_lossy();
                    ui.label(format!("Reading {file}"));
                    ui.add(
                        egui::ProgressBar::new(self.loading)
                            .show_percentage()
                            .fill(TEAL),
                    );
                }
                let Some(capture) = capture else {
                    if self.pending.is_none() {
                        self.welcome(ui);
                    }
                    return;
                };
                ui.heading(self.view.title());
                ui.add_space(3.0);
                match self.view {
                    View::Services => self.services(ui, &capture),
                    View::Packets => self.packets(ui, &capture),
                    View::Tables => self.tables(ui, &capture),
                    View::Guide => self.guide(ui, &capture),
                    View::Network => self.networks(ui, &capture),
                    View::Timing => self.timing(ui, &capture),
                }
            });
    }
}
