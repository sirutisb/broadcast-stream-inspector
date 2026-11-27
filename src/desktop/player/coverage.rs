//! Recorded presentation timestamps on mpv's file-relative time axis.
use std::{io, ops::RangeInclusive, sync::Arc};

use broadcast_stream_inspector::Capture;

pub(super) type Ranges = Arc<[RangeInclusive<f64>]>;

pub(super) fn recorded_ranges(
    capture: &Capture,
    pid: u16,
    origin: f64,
    cancelled: impl Fn() -> bool,
) -> io::Result<Ranges> {
    let mut coverage = Coverage::default();
    capture.visit_pes(pid, |pes| {
        if pes.interrupted || pes.missing_bytes.is_some() {
            coverage.finish_interval();
        } else if let Some(pts) = pes.pts {
            coverage.record(pts, origin);
        }
        !cancelled()
    })?;
    coverage.finish_interval();
    coverage
        .ranges
        .sort_by(|a, b| a.start().total_cmp(b.start()));
    Ok(coverage.ranges.into())
}

#[derive(Default)]
struct Coverage {
    ranges: Vec<RangeInclusive<f64>>,
    current: Option<RangeInclusive<f64>>,
    previous: Option<f64>,
}

impl Coverage {
    fn finish_interval(&mut self) {
        if let Some(range) = self.current.take()
            && *range.end() > range.start().max(0.0)
        {
            self.ranges.push(range.start().max(0.0)..=*range.end());
        }
    }

    fn record(&mut self, pts: u64, origin: f64) {
        const WRAP: f64 = (1u64 << 33) as f64 / 90_000.0;
        let raw = pts as f64 / 90_000.0 - origin;
        // Choose the PTS wrap nearest the previous sample (or the file start).
        let time = raw + ((self.previous.unwrap_or(0.0) - raw) / WRAP).round() * WRAP;
        // Allow sparse PES headers and out-of-order B pictures. Avoid filling
        // long holes just because both ends have valid timestamps.
        if self.previous.is_some_and(|prev| (time - prev).abs() > 1.0) {
            self.finish_interval();
        }
        self.previous = Some(time);
        self.current = Some(match self.current.take() {
            Some(range) => range.start().min(time)..=range.end().max(time),
            None => time..=time,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_preserves_offset_gaps_reordering_and_clock_wrap() {
        let origin = ((1u64 << 33) - 180_000) as f64 / 90_000.0;
        let mut coverage = Coverage::default();
        for pts in [(1u64 << 33) - 45_000, 0, 9000, 4500, 900_000, 945_000] {
            coverage.record(pts, origin);
        }
        coverage.finish_interval();
        assert_eq!(coverage.ranges.len(), 2);
        for (range, (start, end)) in coverage.ranges.iter().zip([(1.5, 2.1), (12.0, 12.5)]) {
            assert!((range.start() - start).abs() < 0.000001);
            assert!((range.end() - end).abs() < 0.000001);
        }
    }
}
