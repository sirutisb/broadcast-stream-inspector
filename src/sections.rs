use crate::TS_SIZE;

#[derive(Debug)]
pub(crate) struct Assembled {
    pub start_packet: usize,
    pub offset: u64,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Assembler {
    pending: Option<Assembled>,
}

impl Assembler {
    pub fn reset(&mut self) -> bool {
        self.pending.take().is_some()
    }

    /// Return complete sections and the number of abandoned or malformed fragments.
    pub fn feed(
        &mut self,
        packet: usize,
        packet_offset: u64,
        payload: &[u8],
        start: bool,
        mut emit: impl FnMut(Assembled),
    ) -> u64 {
        if !start {
            return u64::from(
                self.append(payload, &mut emit)
                    .is_some_and(|(_, valid)| !valid),
            );
        }
        let Some((&pointer, body)) = payload.split_first() else {
            self.reset();
            return 1;
        };
        let Some((tail, mut starts)) = body.split_at_checked(usize::from(pointer)) else {
            self.reset();
            return 1;
        };
        let mut errors = 0;
        if let Some((_, valid)) = self.append(tail, &mut emit) {
            errors += u64::from(!valid);
        }
        errors += u64::from(self.reset());

        while !starts.is_empty() && starts[0] != 0xff {
            self.pending = Some(Assembled {
                start_packet: packet,
                offset: packet_offset + (TS_SIZE - starts.len()) as u64,
                bytes: Vec::new(),
            });
            let Some((used, valid)) = self.append(starts, &mut emit) else {
                break;
            };
            if !valid {
                errors += 1;
                break;
            }
            starts = &starts[used..];
        }
        errors
    }

    /// Consume at most one section. A partial header or body stays pending.
    fn append(
        &mut self,
        mut data: &[u8],
        emit: &mut impl FnMut(Assembled),
    ) -> Option<(usize, bool)> {
        let pending = self.pending.as_mut()?;
        let header = 3usize.saturating_sub(pending.bytes.len()).min(data.len());
        pending.bytes.extend_from_slice(&data[..header]);
        data = &data[header..];
        if pending.bytes.len() < 3 {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([pending.bytes[1], pending.bytes[2]]) & 0x0fff);
        if length > 4093 {
            self.reset();
            return Some((header, false));
        }
        let remaining = length + 3 - pending.bytes.len();
        let taken = data.len().min(remaining);
        pending.bytes.extend_from_slice(&data[..taken]);
        if taken == remaining {
            emit(self.pending.take().expect("a section was being assembled"));
            Some((header + taken, true))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_finishes_the_previous_section_and_locates_each_new_one() {
        let mut assembler = Assembler::default();
        let mut sections = Vec::new();
        assert_eq!(
            assembler.feed(7, 1316, &[0, 0x70, 0x70], true, |s| sections.push(s)),
            0
        );
        let payload = [3, 2, 0xaa, 0xbb, 0x71, 0x70, 1, 0xcc, 0x72, 0x70, 0, 0xff];
        assert_eq!(
            assembler.feed(10, 1880, &payload, true, |s| sections.push(s)),
            0
        );
        assert_eq!(sections.len(), 3);
        assert_eq!(sections[0].start_packet, 7);
        assert_eq!(sections[0].offset, 1316 + 186);
        assert_eq!(sections[0].bytes, [0x70, 0x70, 2, 0xaa, 0xbb]);
        assert_eq!(sections[1].offset, 1880 + 180);
        assert_eq!(sections[2].offset, 1880 + 184);
    }

    #[test]
    fn a_short_pointer_cannot_join_the_previous_and_next_sections() {
        let mut assembler = Assembler::default();
        let mut sections = Vec::new();
        assembler.feed(0, 0, &[0, 0x70, 0x70, 4, 1], true, |s| sections.push(s));
        assert_eq!(
            assembler.feed(1, 188, &[1, 2, 0x72, 0x70, 0], true, |s| sections.push(s)),
            1
        );
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].bytes, [0x72, 0x70, 0]);
    }
}
