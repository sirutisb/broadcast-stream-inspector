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
    const TABS: [(Self, &'static str); 6] = [
        (Self::Services, "Services"),
        (Self::Packets, "Packets & PIDs"),
        (Self::Tables, "PSI / SI"),
        (Self::Guide, "Programme guide"),
        (Self::Network, "Networks"),
        (Self::Timing, "Timing"),
    ];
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
    packet_detail: Option<(usize, String)>,
    section: usize,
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
            let mut visuals = egui::Visuals::dark();
            visuals.panel_fill = Color32::from_rgb(20, 25, 35);
            visuals.selection.bg_fill = Color32::from_rgb(28, 86, 100);
            visuals.hyperlink_color = Color32::from_rgb(126, 220, 204);
            cc.egui_ctx.set_visuals(visuals);
            cc.egui_ctx.global_style_mut(|style| {
                style.spacing.item_spacing = egui::vec2(10.0, 8.0);
                style.spacing.interact_size.y = 25.0;
            });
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
        self.view = View::Packets;
    }

    fn select_pid(&mut self, capture: &Capture, pid: u16) {
        self.pid = Some(pid);
        self.select_packet(capture.pids.get(&pid).map_or(0, |p| p.packets[0]));
    }

    fn services(&mut self, ui: &mut Ui, capture: &Capture) {
        let services = &capture.signalling.services;
        ui.heading("Services");
        if services.is_empty() {
            ui.label("No service tables were found in this capture.");
            return;
        }
        ui.columns(2, |columns| {
            ScrollArea::vertical()
                .id_salt("service list")
                .show(&mut columns[0], |ui| {
                    for service in services {
                        if ui
                            .selectable_label(
                                self.service == Some(service.key),
                                format!("{}    {}", service.key.service, service.name),
                            )
                            .clicked()
                        {
                            self.service = Some(service.key);
                        }
                    }
                });
            ScrollArea::vertical()
                .id_salt("service detail")
                .show(&mut columns[1], |ui| {
                    let Some(service) = services.iter().find(|s| Some(s.key) == self.service)
                    else {
                        return;
                    };
                    ui.heading(&service.name);
                    if !service.provider.is_empty() {
                        ui.label(&service.provider);
                    }
                    if !service.kind.is_empty() {
                        ui.label(&service.kind);
                    }
                    let network = service
                        .key
                        .original_network
                        .map_or("unknown".into(), |id| format!("0x{id:04X}"));
                    ui.monospace(format!(
                        "ONID {}   TSID 0x{:04X}   SID {}",
                        network, service.key.transport_stream, service.key.service
                    ));
                    if service.scrambled {
                        ui.label("Conditional access signalled");
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("PAT").clicked() {
                            self.show_table(capture, 0, 0, Some(service.key.transport_stream));
                        }
                        if let Some(pid) = service.pmt_pid
                            && ui.button(format!("PMT on PID {pid}")).clicked()
                        {
                            self.show_table(capture, pid, 2, Some(service.key.service));
                        }
                        if let Some(pid) = service.pcr_pid
                            && ui.button(format!("PCR on PID {pid}")).clicked()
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
                    ui.separator();
                    for component in &service.components {
                        ui.horizontal_wrapped(|ui| {
                            if ui.link(format!("PID {}", component.pid)).clicked() {
                                self.select_pid(capture, component.pid);
                            }
                            ui.label(component.label);
                            if !component.languages.is_empty() {
                                ui.label(component.languages.join(", "));
                            }
                            ui.monospace(format!("0x{:02X}", component.stream_type));
                            if !component.descriptor_tags.is_empty() {
                                ui.label(format!("Descriptors {:02X?}", component.descriptor_tags));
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
        ui.heading("Packets & PIDs");
        let old_pid = self.pid;
        ui.horizontal(|ui| {
            self.pid_picker(ui, capture);
            ui.label("Packet");
            ui.add(
                egui::DragValue::new(&mut self.packet)
                    .range(0..=capture.packets.len().saturating_sub(1))
                    .speed(1.0),
            );
        });
        let filtered = self.pid.and_then(|pid| capture.pids.get(&pid));
        if self.pid != old_pid
            && let Some(pid) = filtered
        {
            self.packet = pid.packets[0];
        }
        if let Some(pid) = filtered {
            ui.horizontal_wrapped(|ui| {
                let fraction = pid.packets.len() as f64 / capture.packets.len() as f64;
                ui.label(format!("{:.2}% of packets · {} continuity errors · {} duplicates · {} TEI · {} scrambled",
                    fraction * 100.0, pid.continuity_errors, pid.duplicates, pid.transport_errors, pid.scrambled));
                if let Some(rate) = capture.bitrate { ui.label(format!("{:.3} Mbit/s", rate * fraction / 1e6)); }
                if ui.button("Next continuity error").clicked() {
                    let after = pid.packets.partition_point(|n| *n <= self.packet);
                    if let Some(&number) = pid.packets[after..].iter().chain(&pid.packets[..after])
                        .find(|&&n| capture.packets[n].continuity_error)
                    { self.packet = number; }
                }
                if ui.button("Inspect PES").clicked() { self.start_pes(ui.ctx(), capture); }
            });
        }
        ui.columns(2, |columns| {
            let count = filtered.map_or(capture.packets.len(), |p| p.packets.len());
            ScrollArea::vertical()
                .id_salt(("packets", self.pid))
                .max_height(540.0)
                .show_rows(&mut columns[0], 25.0, count, |ui, range| {
                    for row in range {
                        let index = filtered.map_or(row, |p| p.packets[row]);
                        let info = capture.packets[index];
                        let flags = match (info.transport_error, info.continuity_error, info.start)
                        {
                            (true, _, _) => "TEI",
                            (_, true, _) => "Gap",
                            (_, _, true) => "Start",
                            _ => "",
                        };
                        if ui
                            .selectable_label(
                                self.packet == index,
                                RichText::new(format!(
                                    "{index:>9}    PID {:>4}    CC {:>2}    {flags}",
                                    info.pid, info.continuity
                                ))
                                .monospace(),
                            )
                            .clicked()
                        {
                            self.packet = index;
                        }
                    }
                });
            let ui = &mut columns[1];
            if let Some(info) = capture.packets.get(self.packet) {
                ui.heading(format!("Packet {}", self.packet));
                ui.label(format!(
                    "File offset {} · PID {} · continuity {}",
                    info.offset, info.pid, info.continuity
                ));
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
                    let dump = capture
                        .packet_bytes(self.packet)
                        .map_or_else(|e| e.to_string(), |b| hex(&b));
                    self.packet_detail = Some((self.packet, dump));
                }
                ui.monospace(&self.packet_detail.as_ref().unwrap().1);
            }
            if capture.trailing_bytes != 0 || !capture.resyncs.is_empty() {
                columns[0].label(format!(
                    "{} sync recoveries · {} trailing bytes",
                    capture.resyncs.len(),
                    capture.trailing_bytes
                ));
            }
        });
    }

    fn tables(&mut self, ui: &mut Ui, capture: &Capture) {
        ui.heading("PSI / SI");
        let signalling = &capture.signalling;
        ui.label(format!(
            "{} distinct sections · {} CRC failures · {} malformed sections · {} interrupted · {} same-version changes",
            signalling.sections.len(),
            signalling.crc_errors,
            signalling.invalid_sections,
            signalling.interrupted_sections,
            signalling.unchanged_version_updates
        ));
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
        ui.columns(2, |columns| {
            ScrollArea::vertical()
                .id_salt(("section list", self.section_errors_only))
                .show_rows(&mut columns[0], 25.0, row_count, |ui, rows| {
                    for row in rows {
                        let index = errors.as_ref().map_or(row, |errors| errors[row]);
                        let section = &signalling.sections[index];
                        let version = section
                            .version
                            .map_or(String::new(), |v| format!(" · v{v}"));
                        if ui
                            .selectable_label(
                                self.section == index,
                                format!(
                                    "{} · PID {} · 0x{:02X}{}",
                                    section.name, section.pid, section.table_id, version
                                ),
                            )
                            .clicked()
                        {
                            self.section = index;
                        }
                    }
                });
            if let Some(s) = signalling.sections.get(self.section) {
                ScrollArea::both()
                    .id_salt("section bytes")
                    .show(&mut columns[1], |ui| {
                        ui.heading(&s.name);
                        if let (Some(extension), Some(number), Some(last), Some(version)) =
                            (s.extension, s.number, s.last_number, s.version)
                        {
                            let status = if s.current == Some(false) { "next" } else { "current at transmission" };
                            ui.monospace(format!("Extension 0x{extension:04X} · section {number}/{last} · v{version} · {status}"));
                        }
                        if let (Some(min), Some(max)) = (s.min_gap, s.max_gap) {
                            ui.label(format!("{} occurrences · {min}–{max} packets between starts", s.occurrences));
                        } else {
                            ui.label("One occurrence");
                        }
                        ui.label(format!("Section starts at file offset {}", s.first_offset));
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
                        ui.monospace(hex(&s.bytes));
                    });
            }
        });
    }

    fn guide(&mut self, ui: &mut Ui, capture: &Capture) {
        ui.heading("Programme guide");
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
            ui.label("No guide events for this selection.");
        }
        if let Some(event) = self.event.and_then(|i| events.get(i)) {
            ui.heading(&event.title);
            ui.label(format!(
                "{} · {} min · {}",
                names(event.service),
                event.duration.unwrap_or(0) / 60,
                event.language
            ));
            ui.label(&event.description);
        }
        ScrollArea::vertical().id_salt("guide events").show_rows(
            ui,
            25.0,
            range.len(),
            |ui, rows| {
                for row in rows {
                    let index = range.start + row;
                    let event = &events[index];
                    if ui
                        .selectable_label(
                            self.event == Some(index),
                            format!(
                                "{}   {}   {}",
                                event.start_utc.as_deref().unwrap_or("Unknown time"),
                                names(event.service),
                                event.title
                            ),
                        )
                        .clicked()
                    {
                        self.event = Some(index);
                    }
                }
            },
        );
    }

    fn networks(&mut self, ui: &mut Ui, capture: &Capture) {
        ui.heading("Networks");
        if capture.signalling.networks.is_empty() {
            ui.label("No network information was found.");
        }
        ScrollArea::vertical().show(ui, |ui| {
            for network in &capture.signalling.networks {
                ui.heading(format!("{}  ·  Network {}", network.name, network.id));
                for delivery in &network.deliveries {
                    ui.label(format!(
                        "{}  ·  ONID {} / TSID {}  ·  {}",
                        delivery.system,
                        delivery.original_network,
                        delivery.transport_stream,
                        delivery.parameters
                    ));
                }
                ui.separator();
            }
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
        ui.heading("Timing");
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
                        .radius(2.0),
                    );
                }
                if show_pes {
                    plot.points(
                        Points::new(
                            "PTS",
                            self.pes
                                .iter()
                                .filter_map(|p| Some([p.packet as f64, p.pts? as f64 / 90e3]))
                                .collect::<Vec<_>>(),
                        )
                        .radius(2.0),
                    );
                    plot.points(
                        Points::new(
                            "DTS",
                            self.pes
                                .iter()
                                .filter_map(|p| Some([p.packet as f64, p.dts? as f64 / 90e3]))
                                .collect::<Vec<_>>(),
                        )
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
            Plot::new(("bitrate", pid))
                .height(135.0)
                .x_axis_label("Packet number")
                .y_axis_label("Mbit/s")
                .show(ui, |plot| {
                    plot.line(Line::new("Estimated PID bitrate", buckets));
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
                ScrollArea::vertical().id_salt("pes rows").show_rows(
                    &mut columns[0],
                    25.0,
                    self.pes.len(),
                    |ui, rows| {
                        for row in rows {
                            let pes = &self.pes[row];
                            if ui
                                .selectable_label(
                                    self.pes_row == row,
                                    format!(
                                        "Packet {} · stream 0x{:02X} · {} bytes",
                                        pes.packet, pes.stream_id, pes.payload_bytes
                                    ),
                                )
                                .clicked()
                            {
                                self.pes_row = row;
                            }
                        }
                    },
                );
                if let Some(pes) = self.pes.get(self.pes_row) {
                    let number = pes.packet;
                    if columns[1]
                        .link(format!("Open TS packet {number}"))
                        .clicked()
                    {
                        self.select_packet(number);
                    }
                    if let Some(pes) = self.pes.get(self.pes_row) {
                        columns[1].label(format!(
                            "PTS {:?} · DTS {:?} (90 kHz ticks)",
                            pes.pts, pes.dts
                        ));
                        if let Some(missing) = pes.missing_bytes {
                            columns[1].colored_label(
                                Color32::LIGHT_RED,
                                format!("Truncated PES · {missing} declared bytes missing"),
                            );
                        } else if pes.interrupted {
                            columns[1].colored_label(
                                Color32::LIGHT_RED,
                                "PES interrupted by a transport error or discontinuity",
                            );
                        }
                        columns[1].monospace(hex(&pes.prefix));
                    }
                }
            });
        }
    }
}

impl eframe::App for Inspector {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.poll();
        let context = ui.ctx().clone();
        if let Some(path) =
            context.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone()))
        {
            self.open(path, &context);
        }
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading(RichText::new("DVB Transport Inspector").color(Color32::from_rgb(126, 220, 204)));
                if ui.add_enabled(self.pending.is_none(), egui::Button::new("Open capture…")).clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_file()
                { self.open(path, &context); }
            });
            if let Some(error) = &self.error { ui.colored_label(Color32::LIGHT_RED, error); }
            if self.pending.is_some() {
                let file = self.target.as_ref().and_then(|p| p.file_name()).unwrap_or_default().to_string_lossy();
                ui.add(egui::ProgressBar::new(self.loading).text(format!("Reading {file}")));
            }
            let Some(capture) = self.capture.clone() else {
                if self.pending.is_none() {
                    ui.add_space(28.0);
                    ui.label("Open or drop a DVB-T transport-stream recording to inspect its services and packets.");
                }
                return;
            };
            ui.horizontal_wrapped(|ui| {
                ui.strong(capture.path.file_name().unwrap_or_default().to_string_lossy());
                ui.label(format!("{} packets · {} PIDs · {}-byte framing",
                    capture.packets.len(), capture.pids.len(), capture.layout.stride));
                if let Some(rate) = capture.bitrate {
                    ui.label(format!("{:.2} Mbit/s TS", rate / 1e6));
                    if capture.layout.stride != dvbviewer::TS_SIZE && let Some(file_rate) = capture.capture_bitrate() {
                        ui.label(format!("{:.2} Mbit/s including framing", file_rate / 1e6));
                    }
                }
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                for (view, name) in View::TABS { ui.selectable_value(&mut self.view, view, name); }
            });
            ui.separator();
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

fn hex(data: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for (row, bytes) in data.chunks(16).enumerate() {
        let _ = write!(out, "{:04X}  ", row * 16);
        for byte in bytes {
            let _ = write!(out, "{byte:02X} ");
        }
        out.push('\n');
    }
    out
}
