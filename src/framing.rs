use std::io::{self, BufReader, Read, Seek, SeekFrom};

pub const TS_SIZE: usize = 188;
const PROBE_SIZE: usize = 64 * 1024;
const CONFIRM: usize = 5;
const OVERLAP: usize = CONFIRM * 208;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout {
    pub stride: usize,
    pub prefix: usize,
}

const LAYOUTS: [Layout; 4] = [
    Layout {
        stride: 188,
        prefix: 0,
    },
    Layout {
        stride: 192,
        prefix: 4,
    },
    Layout {
        stride: 204,
        prefix: 0,
    },
    Layout {
        stride: 208,
        prefix: 0,
    },
];

pub(crate) struct FramedPacket {
    pub offset: u64,
    pub bytes: [u8; TS_SIZE],
    pub skipped: u64,
}

pub(crate) struct PacketReader<R> {
    source: BufReader<R>,
    pub layout: Layout,
    pub position: u64,
    pub trailing_bytes: u64,
    len: u64,
}

impl<R: Read + Seek> PacketReader<R> {
    pub fn new(source: R, len: u64) -> io::Result<Self> {
        let mut source = BufReader::with_capacity(PROBE_SIZE, source);
        let (position, layout) = locate(&mut source, len, 0, &LAYOUTS)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "No MPEG transport packet alignment found",
            )
        })?;
        Ok(Self {
            source,
            layout,
            position,
            trailing_bytes: 0,
            len,
        })
    }

    pub fn next(&mut self) -> io::Result<Option<FramedPacket>> {
        let start = self.position;
        let mut skipped = 0;
        loop {
            if self.len.saturating_sub(self.position) < self.layout.stride as u64 {
                self.trailing_bytes = self.len.saturating_sub(self.position);
                return Ok(None);
            }
            let mut frame = [0; 208];
            self.source.read_exact(&mut frame[..self.layout.stride])?;
            if frame[self.layout.prefix] == 0x47 {
                let offset = self.position + self.layout.prefix as u64;
                let bytes = frame[self.layout.prefix..self.layout.prefix + TS_SIZE]
                    .try_into()
                    .expect("a layout always contains 188 bytes");
                self.position += self.layout.stride as u64;
                return Ok(Some(FramedPacket {
                    offset,
                    bytes,
                    skipped,
                }));
            }
            let Some((next, _)) = locate(
                &mut self.source,
                self.len,
                self.position + 1,
                &[self.layout],
            )?
            else {
                self.trailing_bytes = self.len - self.position;
                self.position = self.len;
                return Ok(None);
            };
            self.position = next;
            skipped = next - start;
        }
    }
}

fn locate<R: Read + Seek>(
    reader: &mut R,
    len: u64,
    mut position: u64,
    layouts: &[Layout],
) -> io::Result<Option<(u64, Layout)>> {
    let mut probe = vec![0; PROBE_SIZE];
    while position + TS_SIZE as u64 <= len {
        reader.seek(SeekFrom::Start(position))?;
        let size = (len - position).min(PROBE_SIZE as u64) as usize;
        reader.read_exact(&mut probe[..size])?;
        let last = size < PROBE_SIZE || position + size as u64 == len;
        let limit = if last { size } else { size - OVERLAP };
        let mut best = None;
        for start in 0..limit {
            for &layout in layouts {
                let sync = start + layout.prefix;
                let run = (0..CONFIRM)
                    .take_while(|i| {
                        let next = sync + i * layout.stride;
                        next + TS_SIZE <= size && probe[next] == 0x47
                    })
                    .count();
                if run == CONFIRM {
                    let offset = position + start as u64;
                    reader.seek(SeekFrom::Start(offset))?;
                    return Ok(Some((offset, layout)));
                }
                if last
                    && start + layout.stride <= size
                    && (size - start) / layout.stride == run
                    && (run >= 2 || (position == 0 && start == 0 && size == layout.stride))
                    && best.is_none_or(|(_, _, best_run)| run > best_run)
                {
                    best = Some((start, layout, run));
                }
            }
        }
        if let Some((start, layout, _)) = best {
            let offset = position + start as u64;
            reader.seek(SeekFrom::Start(offset))?;
            return Ok(Some((offset, layout)));
        }
        if last {
            break;
        }
        position += limit as u64;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn detects_wrapped_packets_and_recovers_after_inserted_bytes() {
        for layout in LAYOUTS {
            let mut record = vec![0; layout.stride];
            record[layout.prefix] = 0x47;
            let mut data = record.repeat(5);
            data.extend([0xab, 0xcd, 0xef]);
            data.extend(record.repeat(5));
            let len = data.len() as u64;
            let mut reader = PacketReader::new(Cursor::new(data), len).unwrap();
            assert_eq!(reader.layout, layout);
            for index in 0..10 {
                let frame = reader.next().unwrap().unwrap();
                assert_eq!(frame.bytes[0], 0x47);
                let shift = if index >= 5 { 3 } else { 0 };
                assert_eq!(
                    frame.offset,
                    (index * layout.stride + layout.prefix + shift) as u64
                );
                assert_eq!(frame.skipped, if index == 5 { 3 } else { 0 });
            }
            assert!(reader.next().unwrap().is_none());
        }
    }

    #[test]
    fn rejects_input_without_transport_alignment() {
        assert!(PacketReader::new(Cursor::new([0; 1024]), 1024).is_err());
    }
}
