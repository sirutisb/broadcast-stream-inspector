use std::collections::{BTreeMap, HashSet};

use broadcast_stream_inspector::{Capture, model::Section};
use eframe::egui::{self, Button, Key, Modifiers, ScrollArea, Ui};

use super::{
    design::{ROW, field, heading, list_row, split},
    details::{PacketDetail, packet_detail, pid_diagnostics, section_detail},
};

const PACKETS_PER_FOLDER: usize = 1_000;
const DISCLOSURE_WIDTH: f32 = 22.0;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Node {
    Capture,
    Tables,
    Table(u8),
    Section(usize),
    Pids,
    // Range and packet positions index either the full capture or a PID's packet list.
    Packets(Option<u16>),
    Range(Option<u16>, usize),
    Packet(Option<u16>, usize),
}

impl Node {
    fn is_folder(self) -> bool {
        !matches!(self, Self::Section(_) | Self::Packet(..))
    }

    fn parent(self, capture: &Capture) -> Option<Self> {
        Some(match self {
            Self::Capture => return None,
            Self::Tables | Self::Pids | Self::Packets(None) => Self::Capture,
            Self::Table(_) => Self::Tables,
            Self::Section(index) => {
                Self::Table(table_family(capture.signalling.sections[index].table_id))
            }
            Self::Packets(Some(_)) => Self::Pids,
            Self::Range(pid, _) => Self::Packets(pid),
            Self::Packet(pid, position) => Self::Range(pid, range_start(position)),
        })
    }
}

pub(super) struct Explorer {
    tables: BTreeMap<u8, Vec<usize>>,
    expanded: HashSet<Node>,
    rows: TreeRows,
    selected: Node,
    detail_node: Option<Node>,
    packet_bytes: PacketDetail,
    scroll_top: f32,
    viewport_height: f32,
    reveal_selection: bool,
}

impl Explorer {
    pub(super) fn new(capture: &Capture) -> Self {
        let mut tables = BTreeMap::<_, Vec<_>>::new();
        for (index, section) in capture.signalling.sections.iter().enumerate() {
            tables
                .entry(table_family(section.table_id))
                .or_default()
                .push(index);
        }
        let mut explorer = Self {
            tables,
            expanded: HashSet::from([Node::Capture]),
            rows: TreeRows::default(),
            selected: Node::Capture,
            detail_node: None,
            packet_bytes: None,
            scroll_top: 0.0,
            viewport_height: 0.0,
            reveal_selection: false,
        };
        explorer.rebuild_rows(capture);
        explorer
    }

    pub(super) fn show(&mut self, ui: &mut Ui, capture: &Capture) {
        split(ui, 0.37, |list, detail| {
            self.tree(list, capture);
            let mut scroll = ScrollArea::vertical().id_salt("explorer detail");
            if self.detail_node != Some(self.selected) {
                scroll = scroll.vertical_scroll_offset(0.0);
                self.detail_node = Some(self.selected);
            }
            scroll.show(detail, |ui| self.detail(ui, capture));
        });
    }

    fn tree(&mut self, ui: &mut Ui, capture: &Capture) {
        let reveal = std::mem::take(&mut self.reveal_selection);
        let row_height = ROW + ui.spacing().item_spacing.y;
        if reveal && let Some(index) = self.rows.index_of(self.selected) {
            let top = index as f32 * row_height;
            self.scroll_top = self.scroll_top.clamp(
                (top + row_height - self.viewport_height.max(row_height)).max(0.0),
                top,
            );
        }

        let (mut selected, mut toggle, mut focused) = (None, None, None);
        let output = ScrollArea::vertical()
            .id_salt("explorer tree")
            .vertical_scroll_offset(self.scroll_top)
            .show_rows(ui, ROW, self.rows.len, |ui, range| {
                for index in range {
                    let (node, depth) = self.rows.at(index);
                    ui.push_id(node, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            ui.add_space(f32::from(depth) * 14.0);
                            let (label, hint) = self.label(capture, node);
                            let open = self.expanded.contains(&node);
                            let disclosure_clicked = if node.is_folder() {
                                disclosure(ui, open, &label)
                            } else {
                                ui.allocate_space(egui::vec2(DISCLOSURE_WIDTH, ROW));
                                false
                            };
                            let response = list_row(ui, self.selected == node, &label, &hint)
                                .on_hover_text(label);
                            let clicked = disclosure_clicked || response.clicked();
                            if clicked || (reveal && self.selected == node) {
                                response.request_focus();
                            }
                            if response.has_focus() {
                                focused = Some(node);
                                ui.memory_mut(|memory| {
                                    memory.set_focus_lock_filter(
                                        response.id,
                                        egui::EventFilter {
                                            horizontal_arrows: true,
                                            vertical_arrows: true,
                                            ..Default::default()
                                        },
                                    );
                                });
                            }
                            if clicked {
                                selected = Some(node);
                            }
                            if disclosure_clicked || (node.is_folder() && response.double_clicked())
                            {
                                toggle = Some(node);
                            }
                        });
                    });
                }
            });
        self.scroll_top = output.state.offset.y;
        self.viewport_height = output.inner_rect.height();

        if let Some(node) = selected {
            self.selected = node;
        }
        if let Some(node) = toggle {
            self.toggle(capture, node);
            ui.ctx().request_repaint();
        }
        if let Some(node) = focused {
            self.keyboard(ui, capture, node);
        }
    }

    fn keyboard(&mut self, ui: &Ui, capture: &Capture, node: Node) {
        let key = ui.input_mut(|input| {
            [
                Key::ArrowUp,
                Key::ArrowDown,
                Key::ArrowLeft,
                Key::ArrowRight,
            ]
            .into_iter()
            .find(|&key| input.consume_key(Modifiers::NONE, key))
        });
        let Some(key) = key else { return };
        let Some(index) = self.rows.index_of(node) else {
            return;
        };
        let adjacent = |index| (index < self.rows.len).then(|| self.rows.at(index).0);
        let open = self.expanded.contains(&node);
        let target = match key {
            Key::ArrowUp => index.checked_sub(1).and_then(adjacent),
            Key::ArrowDown => adjacent(index + 1),
            Key::ArrowLeft if open => {
                self.toggle(capture, node);
                Some(node)
            }
            Key::ArrowLeft => node.parent(capture),
            Key::ArrowRight if node.is_folder() && !open => {
                self.toggle(capture, node);
                Some(node)
            }
            Key::ArrowRight if open => {
                adjacent(index + 1).filter(|child| child.parent(capture) == Some(node))
            }
            _ => None,
        };
        if let Some(node) = target {
            self.selected = node;
            self.reveal_selection = true;
            ui.ctx().request_repaint();
        }
    }

    fn toggle(&mut self, capture: &Capture, node: Node) {
        if !self.expanded.remove(&node) {
            self.expanded.insert(node);
        }
        self.rebuild_rows(capture);
    }

    fn rebuild_rows(&mut self, capture: &Capture) {
        let rows = &mut self.rows;
        rows.clear();
        rows.push(0, Node::Capture);
        if !self.expanded.contains(&Node::Capture) {
            return;
        }
        rows.push(1, Node::Tables);
        if self.expanded.contains(&Node::Tables) {
            for (&family, sections) in &self.tables {
                let folder = Node::Table(family);
                rows.push(2, folder);
                if self.expanded.contains(&folder) {
                    for &section in sections {
                        rows.push(3, Node::Section(section));
                    }
                }
            }
        }
        rows.push(1, Node::Pids);
        if self.expanded.contains(&Node::Pids) {
            for (&pid, stats) in &capture.pids {
                rows.packet_branch(&self.expanded, 2, Some(pid), stats.packets.len());
            }
        }
        rows.packet_branch(&self.expanded, 1, None, capture.packets.len());
    }

    fn show_packet(&mut self, capture: &Capture, packet: usize) {
        self.expanded.extend([
            Node::Capture,
            Node::Packets(None),
            Node::Range(None, range_start(packet)),
        ]);
        self.selected = Node::Packet(None, packet);
        self.rebuild_rows(capture);
        self.reveal_selection = true;
    }

    fn label(&self, capture: &Capture, node: Node) -> (String, String) {
        match node {
            Node::Capture => (
                capture
                    .path
                    .file_name()
                    .unwrap_or(capture.path.as_os_str())
                    .to_string_lossy()
                    .into_owned(),
                String::new(),
            ),
            Node::Tables => (
                "PSI / SI".into(),
                capture.signalling.sections.len().to_string(),
            ),
            Node::Table(family) => {
                let sections = &self.tables[&family];
                (
                    table_name(family, &capture.signalling.sections[sections[0]]).into(),
                    sections.len().to_string(),
                )
            }
            Node::Section(index) => {
                let s = &capture.signalling.sections[index];
                let label = match (s.number, s.version) {
                    (Some(number), Some(version)) => format!("Section {number} · v{version}"),
                    _ => s.name.clone(),
                };
                (label, format!("PID {}", s.pid))
            }
            Node::Pids => ("PIDs".into(), capture.pids.len().to_string()),
            Node::Packets(Some(pid)) => (
                format!("PID {pid}"),
                packet_count(capture, Some(pid)).to_string(),
            ),
            Node::Packets(None) => (
                "Transport packets".into(),
                capture.packets.len().to_string(),
            ),
            Node::Range(pid, start) => (range_label(capture, pid, start), String::new()),
            Node::Packet(pid, position) => {
                let packet = packet_number(capture, pid, position);
                let hint = if pid.is_none() {
                    format!("PID {}", capture.packets[packet].pid)
                } else {
                    String::new()
                };
                (format!("Packet {packet}"), hint)
            }
        }
    }

    fn detail(&mut self, ui: &mut Ui, capture: &Capture) {
        match self.selected {
            Node::Capture => capture_detail(ui, capture),
            Node::Tables if self.tables.is_empty() => {
                heading(ui, "PSI / SI");
                ui.weak("No sections captured.");
            }
            Node::Tables | Node::Table(_) | Node::Pids | Node::Packets(None) | Node::Range(..) => {
                let (label, count) = self.label(capture, self.selected);
                heading(ui, &label);
                let field_name = match self.selected {
                    Node::Tables | Node::Table(_) => "Sections",
                    Node::Pids => "PIDs",
                    _ => "Packets",
                };
                if let Node::Range(pid, start) = self.selected {
                    field(ui, field_name, range_end(capture, pid, start) - start);
                } else {
                    field(ui, field_name, count);
                }
            }
            Node::Section(index) => {
                let mut target = None;
                section_detail(ui, &capture.signalling.sections[index], |packet| {
                    target = Some(packet)
                });
                if let Some(packet) = target {
                    self.show_packet(capture, packet);
                    ui.ctx().request_repaint();
                }
            }
            Node::Packets(Some(pid)) => {
                let stats = &capture.pids[&pid];
                heading(ui, &format!("PID {pid}"));
                ui.columns_const(|[id, count]| {
                    field(id, "Hexadecimal PID", format!("0x{pid:04X}"));
                    field(count, "Packets", stats.packets.len());
                });
                ui.separator();
                ui.horizontal_wrapped(|ui| pid_diagnostics(ui, capture, stats));
            }
            Node::Packet(pid, position) => {
                packet_detail(
                    ui,
                    capture,
                    packet_number(capture, pid, position),
                    &mut self.packet_bytes,
                );
            }
        }
    }
}

fn disclosure(ui: &mut Ui, open: bool, label: &str) -> bool {
    let action = if open { "Collapse" } else { "Expand" };
    let response = ui.add_sized(
        [DISCLOSURE_WIDTH, ROW],
        Button::new("").frame_when_inactive(false),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{action} {label}"))
    });
    let center = response.rect.center();
    let points = if open {
        [(-4.0, -2.0), (0.0, 2.0), (4.0, -2.0)]
    } else {
        [(-2.0, -4.0), (2.0, 0.0), (-2.0, 4.0)]
    }
    .map(|(x, y)| center + egui::vec2(x, y));
    let stroke = ui.style().interact(&response).fg_stroke;
    ui.painter().line_segment([points[0], points[1]], stroke);
    ui.painter().line_segment([points[1], points[2]], stroke);
    response.on_hover_text(action).clicked()
}

#[derive(Default)]
struct TreeRows {
    spans: Vec<RowSpan>,
    len: usize,
}

// An expanded packet folder contributes one span. Packet rows are resolved from
// the capture index only when they are displayed or selected.
struct RowSpan {
    row: usize,
    len: usize,
    depth: u8,
    node: Node,
}

impl TreeRows {
    fn clear(&mut self) {
        self.spans.clear();
        self.len = 0;
    }

    fn push(&mut self, depth: u8, node: Node) {
        self.push_span(depth, node, 1);
    }

    fn push_span(&mut self, depth: u8, node: Node, len: usize) {
        self.spans.push(RowSpan {
            row: self.len,
            len,
            depth,
            node,
        });
        self.len += len;
    }

    fn packet_branch(
        &mut self,
        expanded: &HashSet<Node>,
        depth: u8,
        pid: Option<u16>,
        count: usize,
    ) {
        let folder = Node::Packets(pid);
        self.push(depth, folder);
        if expanded.contains(&folder) {
            for start in (0..count).step_by(PACKETS_PER_FOLDER) {
                let range = Node::Range(pid, start);
                self.push(depth + 1, range);
                if expanded.contains(&range) {
                    self.push_span(
                        depth + 2,
                        Node::Packet(pid, start),
                        (count - start).min(PACKETS_PER_FOLDER),
                    );
                }
            }
        }
    }

    fn at(&self, index: usize) -> (Node, u8) {
        let span = &self.spans[self.spans.partition_point(|span| span.row <= index) - 1];
        let node = match span.node {
            Node::Packet(pid, start) => Node::Packet(pid, start + index - span.row),
            node => node,
        };
        (node, span.depth)
    }

    fn index_of(&self, node: Node) -> Option<usize> {
        self.spans.iter().find_map(|span| match (span.node, node) {
            (Node::Packet(branch, start), Node::Packet(pid, position))
                if branch == pid && (start..start + span.len).contains(&position) =>
            {
                Some(span.row + position - start)
            }
            _ if span.node == node => Some(span.row),
            _ => None,
        })
    }
}

fn range_start(position: usize) -> usize {
    position / PACKETS_PER_FOLDER * PACKETS_PER_FOLDER
}

fn packet_count(capture: &Capture, pid: Option<u16>) -> usize {
    pid.map_or(capture.packets.len(), |pid| {
        capture.pids[&pid].packets.len()
    })
}

fn packet_number(capture: &Capture, pid: Option<u16>, position: usize) -> usize {
    pid.map_or(position, |pid| capture.pids[&pid].packets[position])
}

fn range_end(capture: &Capture, pid: Option<u16>, start: usize) -> usize {
    (start + PACKETS_PER_FOLDER).min(packet_count(capture, pid))
}

fn range_label(capture: &Capture, pid: Option<u16>, start: usize) -> String {
    let first = packet_number(capture, pid, start);
    let last = packet_number(capture, pid, range_end(capture, pid, start) - 1);
    if first == last {
        format!("Packet {first}")
    } else {
        format!("Packets {first}–{last}")
    }
}

fn table_family(id: u8) -> u8 {
    match id {
        0x41 => 0x40,
        0x46 => 0x42,
        0x4e..=0x6f => 0x4e,
        _ => id,
    }
}

fn table_name(family: u8, section: &Section) -> &str {
    match family {
        0x00 => "PAT",
        0x01 => "CAT",
        0x02 => "PMT",
        0x40 => "NIT",
        0x42 => "SDT",
        0x4a => "BAT",
        0x4e => "EIT",
        0x70 => "TDT",
        0x73 => "TOT",
        0x74 => "AIT",
        _ if section.issue.is_some() => "Unknown table",
        _ => &section.name,
    }
}

fn capture_detail(ui: &mut Ui, capture: &Capture) {
    let title = capture.signalling.transport_stream.map_or_else(
        || "Transport stream".into(),
        |id| format!("Transport stream {id}"),
    );
    heading(ui, &title);
    field(ui, "File", capture.path.display());
    ui.separator();
    ui.columns_const(|[size, framing]| {
        field(size, "File size", format!("{} bytes", capture.bytes));
        field(
            framing,
            "Framing",
            format!("{} bytes", capture.layout.stride),
        );
    });
    ui.add_space(6.0);
    ui.columns_const(|[packet, pid]| {
        field(packet, "Packets", capture.packets.len());
        field(pid, "PIDs", capture.pids.len());
    });
    if let Some(rate) = capture.bitrate {
        ui.add_space(6.0);
        field(
            ui,
            "Estimated bitrate",
            format!("{:.2} Mbit/s TS", rate / 1e6),
        );
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn packet_folders_index_only_expanded_ranges() {
        let mut rows = TreeRows::default();
        let expanded = HashSet::from([
            Node::Packets(None),
            Node::Range(None, 1_000),
            Node::Packets(Some(42)),
            Node::Range(Some(42), 0),
        ]);
        rows.packet_branch(&expanded, 1, None, 4_002);
        rows.packet_branch(&expanded, 2, Some(42), 2);

        assert_eq!(rows.len, 1_010);
        assert_eq!(rows.spans.len(), 10);
        for node in [
            Node::Packet(None, 1_000),
            Node::Packet(None, 1_999),
            Node::Packet(Some(42), 1),
        ] {
            let index = rows.index_of(node).unwrap();
            assert_eq!(rows.at(index).0, node);
        }
        assert_eq!(rows.index_of(Node::Packet(None, 0)), None);
        assert_eq!(rows.index_of(Node::Packet(None, 2_000)), None);
    }

    #[test]
    #[ignore = "requires BSI_DAMAGED_CAPTURE"]
    fn capture_fixture_section_packets_can_be_reached_in_both_packet_branches() {
        let path = std::env::var_os("BSI_DAMAGED_CAPTURE")
            .expect("Set BSI_DAMAGED_CAPTURE to the recording fixture path");
        let mut capture = Capture::open(path, |_, _| {}).unwrap();
        let mut explorer = Explorer::new(&capture);
        let index = explorer.tables[&0x00][0];
        let section = &capture.signalling.sections[index];
        let (number, pid) = (section.first_packet, section.pid);
        let pid_position = capture.pids[&pid].packets.binary_search(&number).unwrap();

        explorer.toggle(&capture, Node::Tables);
        explorer.toggle(&capture, Node::Table(0x00));
        explorer.show_packet(&capture, number);
        assert!(explorer.rows.index_of(Node::Section(index)).is_some());
        assert_eq!(explorer.selected, Node::Packet(None, number));
        assert!(explorer.rows.index_of(explorer.selected).is_some());

        explorer.toggle(&capture, Node::Pids);
        explorer.toggle(&capture, Node::Packets(Some(pid)));
        explorer.toggle(&capture, Node::Range(Some(pid), range_start(pid_position)));
        assert!(
            explorer
                .rows
                .index_of(Node::Packet(Some(pid), pid_position))
                .is_some()
        );
        assert_eq!(packet_number(&capture, Some(pid), pid_position), number);
        let offset_in_packet = section.first_offset - capture.packets[number].offset;
        assert_eq!(
            capture.packet_bytes(number).unwrap()[offset_in_packet as usize],
            section.table_id
        );

        capture.signalling.sections.clear();
        let mut replacement = Explorer::new(&capture);
        replacement.toggle(&capture, Node::Tables);
        assert_eq!(replacement.selected, Node::Capture);
        assert!(replacement.tables.is_empty());
        assert_eq!(replacement.rows.len, 4);
    }
}
