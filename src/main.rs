#[cfg(feature = "desktop")]
mod desktop;

use std::{
    env,
    error::Error,
    io::{self, Write},
    path::PathBuf,
};

use broadcast_stream_inspector::Capture;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let first = args.next();
    if first
        .as_deref()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        println!(
            "broadcast-stream-inspector [FILE]\nbroadcast-stream-inspector --inspect FILE [PID]"
        );
        return Ok(());
    }
    if first.as_deref().is_some_and(|arg| arg == "--inspect") {
        let file = args.next().ok_or("Expected --inspect FILE [PID]")?;
        let pid = args
            .next()
            .map(|pid| {
                let pid = pid.to_str().ok_or("Invalid PID")?;
                match pid.strip_prefix("0x") {
                    Some(hex) => u16::from_str_radix(hex, 16),
                    None => pid.parse(),
                }
                .map_err(|_| "PID must be decimal or begin with 0x")
            })
            .transpose()?;
        if args.next().is_some() {
            return Err("Expected --inspect FILE [PID]".into());
        }
        return Ok(ignore_broken_pipe(inspect(PathBuf::from(file), pid))?);
    }
    if args.next().is_some() {
        return Err("Expected at most one capture path".into());
    }
    #[cfg(feature = "desktop")]
    return desktop::run(first.map(PathBuf::from)).map_err(|err| err.to_string().into());
    #[cfg(not(feature = "desktop"))]
    match first {
        Some(path) => Ok(ignore_broken_pipe(inspect(PathBuf::from(path), None))?),
        None => Err("Usage: broadcast-stream-inspector --inspect FILE [PID]".into()),
    }
}

fn ignore_broken_pipe(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

fn inspect(path: PathBuf, pid: Option<u16>) -> io::Result<()> {
    let capture = Capture::open(path, |_, _| {})?;
    let mut output = io::BufWriter::new(io::stdout().lock());
    writeln!(
        output,
        "{} bytes · {} packets · {}-byte framing · {} PIDs",
        capture.bytes,
        capture.packets.len(),
        capture.layout.stride,
        capture.pids.len()
    )?;
    if let Some(bitrate) = capture.bitrate {
        writeln!(output, "PCR estimate {:.3} Mbit/s TS", bitrate / 1e6)?;
        if capture.layout.stride != broadcast_stream_inspector::TS_SIZE
            && let Some(file_rate) = capture.capture_bitrate()
        {
            writeln!(
                output,
                "Capture rate {:.3} Mbit/s including framing",
                file_rate / 1e6
            )?;
        }
    }
    writeln!(
        output,
        "{} resyncs · {} malformed packets · {} continuity errors · {} section CRC failures · {} guide events",
        capture.resyncs.len(),
        capture.malformed_packets,
        capture
            .pids
            .values()
            .map(|p| p.continuity_errors)
            .sum::<u64>(),
        capture.signalling.crc_errors,
        capture.signalling.events.len()
    )?;
    for service in &capture.signalling.services {
        writeln!(output, "{}  {}", service.key.service, service.name)?;
        if let Some(pmt) = service.pmt_pid {
            writeln!(output, "  PMT PID {pmt}")?;
        }
        for component in &service.components {
            if component.languages.is_empty() {
                writeln!(output, "  PID {:4}  {}", component.pid, component.label)?;
            } else {
                writeln!(
                    output,
                    "  PID {:4}  {} ({})",
                    component.pid,
                    component.label,
                    component.languages.join(", ")
                )?;
            }
        }
    }
    if let Some(pid) = pid {
        let mut count = 0;
        let mut write_result = Ok(());
        capture.visit_pes(pid, |pes| {
            write_result = writeln!(output,
                "PID {pid} · PES at packet {} · stream 0x{:02X} · {} payload bytes · PTS {:?} · DTS {:?}{}",
                pes.packet, pes.stream_id, pes.payload_bytes, pes.pts, pes.dts,
                pes.missing_bytes.map_or_else(|| if pes.interrupted { " · interrupted".into() } else { String::new() },
                    |missing| format!(" · truncated ({missing} bytes missing)")));
            count += 1;
            write_result.is_ok() && count < 10
        })?;
        write_result?;
        if count == 0 {
            writeln!(output, "PID {pid} has no readable PES units")?;
        }
    }
    output.flush()
}
