# How Broadcast Stream Inspector reads a broadcast

Broadcast Stream Inspector starts with a recorded MPEG transport stream (TS). It answers two questions about the same bytes. **What did the broadcaster say was in this multiplex?** Signalling tables identify services, their components and their schedules. **What actually arrived?** A packet index records which packets appeared, in what order, on which packet identifiers (PIDs), and with which error and timing flags. Joining the two lets you follow a service name down to a particular audio packet, or work back from a packet error to the services it could affect.

## From aerial to transport stream

DVB-T and DVB-T2 describe how a terrestrial transmitter carries data over a radio channel. A receiver tunes the frequency, demodulates the signal and applies forward error correction. A **multiplex** can carry several TV, radio and data services together. Once the receiver delivers a TS, the inspector can read the same packet headers and service tables for either terrestrial system. The PMT tells you which codecs a service uses, so knowing that the transmission was DVB-T2 is insufficient to identify its video format. [DVB terrestrial implementation guide](https://dvb.org/?standard=implementation-guidelines-for-a-second-generation-digital-terrestrial-television-broadcasting-system-dvb-t2) · [MPEG Systems, ITU-T H.222.0](https://www.itu.int/rec/T-REC-H.222.0/en)

DVB-T2 can divide one radio channel into **physical layer pipes (PLPs)** with different levels of error protection. One PLP can carry several services. A tuner recording may expose only the TS recovered for the selected pipe. The inspector can read delivery descriptors advertising a T2 system ID or PLP ID when present. Those values describe the broadcast configuration. Signal strength and reception quality require measurements at the receiver. [DVB-T2 physical layer](https://dvb.org/?standard=frame-structure-channel-coding-and-modulation-for-a-second-generation-digital-terrestrial-television-broadcasting-system-dvb-t2)

## How the inspector reads the file

1. **Find packet boundaries.** An MPEG-TS packet is 188 bytes and starts with sync byte `0x47`. The reader looks for sync bytes repeated at a consistent spacing. It accepts 188-, 192-, 204- and 208-byte recording formats, including 192-byte AVCHD with an arrival-time prefix. If alignment breaks, it records a sync error and searches for the next boundary.
2. **Index and group packets.** The four-byte TS header contains a 13-bit PID, a payload-start flag, a continuity counter and flags for errors, scrambling, adaptation fields and payload. An optional adaptation field can carry timing or discontinuity information and reduces the space available for payload. The inspector indexes packet numbers, file positions, PIDs and selected flags. It keeps state per PID because packets for one service component may be separated by hundreds of packets belonging to others.
3. **Reassemble signalling sections during the scan.** On a PID carrying sections, the payload-start flag means the first payload byte is a pointer to the first new section. Bytes before that boundary can finish a previous section. The first three section bytes give the table ID and section length. The reader gathers the declared bytes across packets and can consume several sections from one payload. It dispatches a complete section using its PID, table ID and known signalling. For example, the normal PMT path expects a PID already advertised in the PAT.
4. **Build the service map.** Large tables can span numbered sections, and broadcasters repeat them so a receiver can join midstream. Long-form sections carry a version, current/next flag and section numbers. The inspector checks the CRC on tables such as PAT and PMT, tracks changed sections and records repetitions and their spacing. After scanning, it uses the tables together to label PIDs, associate shared components with their services and interpret stream types and descriptors.
5. **Read selected content on demand.** For a PID carrying a *packetized elementary stream* (PES), the payload-start flag marks a PES header beginning with `00 00 01`. There is no section pointer here. The inspector can revisit indexed packets for just the selected PIDs, assemble PES packets and expose their boundaries, timestamps and payload bytes. A PES packet can span many TS packets, and a codec frame can cross a PES boundary. This second pass makes packet-level navigation and service discovery available without first decoding every picture or audio frame.

The continuity counter advances modulo 16 for successive payload packets on a PID. Adaptation-only packets do not advance it. The inspector tracks duplicates, signalled discontinuities and unexpected counter jumps, and counts packets marked with a transport error. A gap can invalidate a partially assembled section. Repetition gives the reader another chance to acquire it. In a short or filtered recording, a PMT may advertise a component whose packets never appear, or an SDT may name a service whose PMT was missed.

## What the PAT tells you

The **Program Association Table (PAT)** is the starting point for finding a service's media. Its PID is always `0x0000`, so a receiver needs no prior knowledge of the broadcaster's PID assignments. The PAT identifies the transport stream and contains pairs of **program number → PMT PID**. In DVB that nonzero program number is the service ID. The special program-zero entry, when present, points to network information. The **Program Map Table (PMT)** then lists the service's component PIDs, stream types and descriptors, and identifies the PID carrying its program clock reference (PCR). A component PID can be shared by several services, and a video or audio PID can also carry PCR in its adaptation fields. [MPEG Systems, ITU-T H.222.0](https://www.itu.int/rec/T-REC-H.222.0/en)

MPEG calls the tables needed to locate and demultiplex programs **Program Specific Information (PSI)**. DVB adds **Service Information (SI)** for names, networks, events and civil time. A PID tells you *where* packets are. The table ID tells you *what* a reassembled section describes. This matters because several tables share PIDs. [DVB Service Information, EN 300 468](https://dvb.org/?standard=specification-for-service-information-si-in-dvb-systems)

| To find… | Read | Relationship |
| --- | --- | --- |
| Services carried in this TS | PAT, PID `0x0000` | Transport stream ID and program numbers lead to PMT PIDs. |
| Video, audio, subtitles and clock | PMT, on the PID advertised by the PAT | Each component has a stream type and PID. Descriptors can identify a language, teletext, DVB subtitles or a particular encoding on a private-data stream. |
| Service name and provider | Service Description Table (SDT), PID `0x0011` | Match the service ID in the actual transport stream. Across multiplexes, identify the service by the combination of original network ID, transport stream ID and service ID. |
| Networks, frequencies and channel numbering | Network Information Table (NIT), PID `0x0010`, and Bouquet Association Table (BAT), PID `0x0011` | The NIT lists transport streams and delivery parameters. A bouquet groups services across streams. A logical channel number, when signalled, comes from descriptors and can differ from the service ID. |
| What's on now, next or later | Event Information Table (EIT), PID `0x0012` | Present/following and schedule sections attach events to the full service identity. Event descriptors supply titles, synopses and languages. “Actual” and “other” identify which transport stream the listing describes. |
| Broadcast time and regional offsets | Time and Date Table (TDT) and Time Offset Table (TOT), PID `0x0014` | Both carry UTC. The TOT can also describe regional offsets and the next clock change. |
| Conditional access | Conditional Access Table (CAT), PID `0x0001`, and CA descriptors in the PMT | The CAT points to entitlement management messages. PMT descriptors point to entitlement control messages for a program or component. The inspector exposes these references and scrambling flags. |

## Worked example — find Nederland 1 and read its audio

This worked example uses zero-based packet numbers from a Digitenne DVB-T recording. All service and PID numbers below are decimal unless prefixed with `0x`.

| Look here | What the recording says |
| --- | --- |
| **SDT**, packet 15561, PID 17 | The section starts here. Its service descriptor names **Nederland 1**, supplied by **Digitenne**, with service ID **1101**. Its original network ID is `0x2210` and its transport stream ID is `0x08A6`. |
| **PAT**, packet 130, PID 0 | Entry bytes `04 4D FB 62` give program `0x044D` = **1101**. The lower 13 bits of `0xFB62` give **7010**, the PID to read for its PMT. |
| **PMT**, packet 421, PID 7010 | PID **7011** carries MPEG-2 video and PCR. PID **7012** carries MPEG audio. PID **7013** has private stream type `0x06`. Its descriptor identifies Dutch teletext. |
| **Audio PES**, packet 61, PID 7012 | Its payload begins `00 00 01 C0`, an audio PES start. To inspect the audio PES packets, select PID 7012 and choose **Inspect PES**. This packet precedes the first captured PAT, but the file index lets you revisit it after learning its role. |
| **EIT**, packet 4468, PID 18 | A following-event section for the same service triplet names **NOS Journaal**. The guide can show this listing without reading a single video frame. |

## What you can inspect

| Question | Feature |
| --- | --- |
| What services and components are present? | **Services** maps names to their PMT and component PIDs. The programme guide and network views show event and delivery metadata. |
| Where did the recording break? | **Packets & PIDs** shows file offsets, headers, raw bytes and continuity errors. **PSI / SI** shows section boundaries, CRC failures and repetition. |
| How do clock and media timing relate? | **Timing** plots PCR and estimated PID bitrate. **Inspect PES** exposes PTS and DTS where present, and reports the byte shortfall for truncated PES packets. |
| What was on a video PID? | The player can open a selected video component. The seek bar marks intervals for which that PID has recorded timestamp coverage. |

## Code structure

[The packet reader](src/framing.rs) normalizes recorded frames. [The scanner](src/lib.rs) builds the packet and PID index, records transport errors and clock samples, and forwards packets to a `SignallingParser`. [The section assembler](src/sections.rs) reassembles section bytes across packets. [The DVB parser](src/dvb.rs) interprets tables and descriptors and builds the service catalogue, guide and network information. The desktop and CLI share [the capture model and scanner](src/lib.rs).

The parser boundary lets future MPEG-TS standards reuse framing, packet navigation, clock analysis and PES inspection. See the [roadmap](README.md#future-work) for ISDB-T and ATSC 1.0.
