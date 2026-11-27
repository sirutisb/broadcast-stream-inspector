use std::path::PathBuf;

use dvbviewer::Capture;

fn fixture(variable: &str) -> PathBuf {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("Set {variable} to the recording fixture path"))
}

#[test]
#[ignore = "requires BSI_CLEAN_CAPTURE"]
fn capture_fixture_links_a_service_to_its_audio_and_guide() {
    let capture = Capture::open(fixture("BSI_CLEAN_CAPTURE"), |_, _| {}).unwrap();
    assert_eq!(capture.layout.stride, 188);
    assert_eq!(capture.packets.len(), 343_552);
    assert_eq!(capture.pids.len(), 43);
    assert!(capture.resyncs.is_empty());
    assert!((capture.bitrate.unwrap() - 14_929_413.0).abs() < 15_000.0);

    let service = capture
        .signalling
        .services
        .iter()
        .find(|s| s.key.service == 1101)
        .unwrap();
    assert_eq!(service.name, "Nederland 1");
    assert_eq!(service.pmt_pid, Some(7010));
    assert_eq!(service.pcr_pid, Some(7011));
    assert_eq!(
        service.components.iter().map(|c| c.pid).collect::<Vec<_>>(),
        [7011, 7012, 7013]
    );
    assert!(
        capture
            .signalling
            .events
            .iter()
            .any(|e| e.service == service.key && e.title == "NOS Journaal")
    );

    let pat = capture
        .signalling
        .sections
        .iter()
        .find(|s| s.pid == 0 && s.table_id == 0)
        .unwrap();
    assert_eq!(pat.first_packet, 130);
    assert!(pat.occurrences > 1);
    assert!(pat.min_gap.is_some());

    let sdt = capture
        .signalling
        .sections
        .iter()
        .find(|s| s.pid == 0x11 && s.table_id == 0x42)
        .unwrap();
    assert_eq!((sdt.first_packet, sdt.first_completed), (15_561, 15_567));
    let packet = capture.packet_bytes(sdt.first_packet).unwrap();
    assert_eq!(
        packet[(sdt.first_offset - capture.packets[sdt.first_packet].offset) as usize],
        0x42
    );
    assert_eq!(service.components[2].languages, ["dut"]);

    let mut first_pes = None;
    capture
        .visit_pes(7012, |pes| {
            first_pes = Some(pes);
            false
        })
        .unwrap();
    let pes = first_pes.unwrap();
    let mut pes_count = 0;
    let mut tail = None;
    capture
        .visit_pes(7012, |pes| {
            pes_count += 1;
            tail = Some(pes);
            true
        })
        .unwrap();
    assert_eq!(pes_count, 241);
    let tail = tail.unwrap();
    assert_eq!(tail.pts, Some(1_975_268_760));
    assert!(tail.missing_bytes.is_some());

    assert_eq!(pes.packet, 61);
    assert_eq!(pes.stream_id, 0xc0);
    assert_eq!(pes.payload_bytes, 2880);
    assert_eq!(pes.pts, Some(1_972_158_360));
    assert_eq!(capture.packets[61].offset, 61 * 188);
    assert_eq!(&capture.packet_bytes(61).unwrap()[4..8], &[0, 0, 1, 0xc0]);
}

#[test]
#[ignore = "requires BSI_DAMAGED_CAPTURE"]
fn capture_fixture_retains_file_offsets_and_service_catalog_after_damage() {
    let capture = Capture::open(
        fixture("BSI_DAMAGED_CAPTURE"),
        |_, _| {},
    )
    .unwrap();
    assert!(!capture.resyncs.is_empty());
    assert!(capture.pids.values().any(|pid| pid.continuity_errors > 0));
    for &(packet, _) in &capture.resyncs {
        assert_eq!(capture.packet_bytes(packet).unwrap()[0], 0x47);
    }
    assert!(
        capture
            .signalling
            .services
            .iter()
            .any(|s| s.name == "Nederland 1" && s.pmt_pid == Some(7010))
    );
}
