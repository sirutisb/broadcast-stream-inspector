#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ServiceKey {
    pub original_network: Option<u16>,
    pub transport_stream: u16,
    pub service: u16,
}

#[derive(Debug)]
pub struct Service {
    pub key: ServiceKey,
    pub name: String,
    pub provider: String,
    pub kind: String,
    pub scrambled: bool,
    pub pmt_pid: Option<u16>,
    pub pcr_pid: Option<u16>,
    pub components: Vec<Component>,
}

impl Service {
    pub fn new(key: ServiceKey) -> Self {
        Self {
            key,
            name: format!("Service {}", key.service),
            provider: String::new(),
            kind: String::new(),
            scrambled: false,
            pmt_pid: None,
            pcr_pid: None,
            components: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub struct Component {
    pub pid: u16,
    pub stream_type: u8,
    pub label: &'static str,
    pub descriptor_tags: Vec<u8>,
    pub languages: Vec<String>,
}

#[derive(Debug)]
pub struct Event {
    pub service: ServiceKey,
    pub id: u16,
    pub start_utc: Option<String>,
    pub duration: Option<u64>,
    pub title: String,
    pub description: String,
    pub language: String,
}

#[derive(Debug)]
pub struct Network {
    pub id: u16,
    pub name: String,
    pub deliveries: Vec<Delivery>,
}

#[derive(Debug)]
pub struct Delivery {
    pub transport_stream: u16,
    pub original_network: u16,
    pub system: &'static str,
    pub parameters: String,
}

#[derive(Debug)]
pub struct Section {
    pub pid: u16,
    pub table_id: u8,
    pub name: String,
    pub summary: Vec<String>,
    pub extension: Option<u16>,
    pub version: Option<u8>,
    pub number: Option<u8>,
    pub last_number: Option<u8>,
    pub current: Option<bool>,
    pub first_packet: usize,
    pub first_offset: u64,
    pub first_completed: usize,
    pub last_start: usize,
    pub issue: Option<SectionIssue>,
    pub active: bool,
    pub last_packet: usize,
    pub occurrences: u64,
    pub min_gap: Option<usize>,
    pub max_gap: Option<usize>,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SectionIssue {
    Crc,
    Syntax,
}

#[derive(Debug, Default)]
pub struct Signalling {
    pub transport_stream: Option<u16>,
    pub services: Vec<Service>,
    pub events: Vec<Event>,
    pub networks: Vec<Network>,
    pub sections: Vec<Section>,
    pub crc_errors: u64,
    pub invalid_sections: u64,
    pub interrupted_sections: u64,
    pub unchanged_version_updates: u64,
}
