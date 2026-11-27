# Broadcast Stream Inspector

A Rust desktop inspector for DVB-T recordings. It also reads MPEG-TS files recovered from DVB-T2 by a tuner or demodulator.

## Run

Use Rust 1.95 or newer.

```sh
cargo run --release
cargo run --release -- "/path/to/recording.ts"
```

Open or drop a transport-stream file. The **Services** view links PAT and PMT sections to their component PIDs. **Packets & PIDs** shows offsets, header flags, continuity errors and raw bytes. **PSI / SI** shows assembled sections, exact start and end packets, file offsets, versions, repetition counts and CRC failures. **Programme guide** and **Networks** provide the DVB listings and advertised delivery parameters. Use **Inspect PES** on a component PID to see packet boundaries, payload bytes and PTS/DTS, including the declared shortfall for truncated units. The timing view also plots PCR and estimated PID bitrate.

In **Services → Elementary streams**, click the play control beside a video component to watch that PID in the detail pane. The seek bar shows the full recording duration. Green intervals mark timestamp coverage for the selected video PID. Click or drag within those intervals to seek. Replay starts at the first recorded interval. The player uses the first audio track it finds for that service. Playback requires a system installation of libmpv 0.42 or newer. The library is loaded when you start playback.

The headless entry point takes a file and an optional PID in decimal or hexadecimal.

```sh
cargo run --release --no-default-features -- --inspect "/path/to/recording.ts" 7012
```

Input can use 188-, 192-, 204- or 208-byte framing. The file loader extracts the 188-byte MPEG packet and retains its original sync-byte offset. RF demodulation, raw T2-MI extraction, teletext rendering and DSM-CC reconstruction are future work.

## Design

The [high-level design guide](DVB-INSPECTOR-DESIGN.md) explains the broadcast concepts, walks through a recording and maps the inspection workflow to the code.

The reader and packet/PID index are shared MPEG-TS infrastructure. The scanner provides normalized packets and diagnostic flags to a `SignallingParser`, which returns the service catalog, events and section observations. DVB-specific tables, joins and descriptor interpretation live in `src/dvb.rs`. An ISDB-T or ATSC 1.0 implementation can supply another parser to `Capture::scan` and reuse packet navigation, clock analysis and PES inspection. The desktop and CLI consume the same capture model. A selected PID is reread from the indexed offsets on demand.

Run `cargo test` for the standard suite. To run the recording regressions, set
`BSI_CLEAN_CAPTURE` and `BSI_DAMAGED_CAPTURE` to the matching clean and damaged
fixture paths, then run `cargo test capture_fixture -- --include-ignored`.

With FFmpeg and libmpv installed, run `cargo test playback_uses_the_requested_pid -- --ignored` to check playback of two video PIDs in one service.

## Future work

- **ISDB-T recordings.** Start with a Japanese ISDB-T MPEG-TS capture. Decode ARIB service names and descriptors, list services and their component PIDs, and link those PIDs to the packet inspector. Add programme guide decoding after that first pass.
- **ATSC 1.0 recordings.** Parse PSIP, link virtual channels to MPEG programmes, and retain major and minor channel numbers and source IDs so guide events can be associated with the right channel.
- **Shared MPEG-TS signalling.** When adding the second parser, share PAT/PMT handling and section tracking, let each parser supply table names and groups, and expose a standard selector in the desktop and CLI. Verify service discovery and packet navigation against real captures.
- **ATSC 3.0.** Native captures would require a separate input path for IP-based delivery and service signalling.
