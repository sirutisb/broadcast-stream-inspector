use std::io;

use broadcast_stream_inspector::{Capture, PidInfo, TS_SIZE, model::Section};
use eframe::egui::Ui;

use super::design::{ALERT, byte_dump, diagnostic, field, heading};

pub(super) type PacketDetail = Option<(usize, io::Result<[u8; TS_SIZE]>)>;

pub(super) fn packet_detail(
    ui: &mut Ui,
    capture: &Capture,
    packet: usize,
    cache: &mut PacketDetail,
) {
    if let Some(info) = capture.packets.get(packet) {
        heading(ui, &format!("Packet {}", packet));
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
        if cache.as_ref().is_none_or(|(n, _)| *n != packet) {
            *cache = Some((packet, capture.packet_bytes(packet)));
        }
        ui.separator();
        match &cache.as_ref().unwrap().1 {
            Ok(bytes) => byte_dump(ui, bytes),
            Err(error) => {
                ui.colored_label(ALERT, error.to_string());
            }
        }
    }
}

pub(super) fn section_detail(ui: &mut Ui, s: &Section, mut open_packet: impl FnMut(usize)) {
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
                open_packet(packet);
            }
        }
    });
    for line in &s.summary {
        ui.label(line);
    }
    ui.separator();
    byte_dump(ui, &s.bytes);
}

pub(super) fn pid_diagnostics(ui: &mut Ui, capture: &Capture, pid: &PidInfo) {
    let fraction = pid.packets.len() as f64 / capture.packets.len() as f64;
    ui.label(format!("{:.2}% of packets", fraction * 100.0));
    diagnostic(ui, pid.continuity_errors, "continuity errors");
    diagnostic(ui, pid.duplicates, "duplicates");
    diagnostic(ui, pid.transport_errors, "TEI");
    ui.weak(format!("{} scrambled", pid.scrambled));
    if let Some(rate) = capture.bitrate {
        ui.label(format!("{:.3} Mbit/s", rate * fraction / 1e6));
    }
}
