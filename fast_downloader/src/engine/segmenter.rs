//! IDM-style dynamic segmentation planner.
//!
//! The file starts split into N equal segments, one connection each. When a
//! connection finishes its segment early it *steals* the second half of the
//! largest remaining segment, so every connection stays busy until the very
//! end (static splitting leaves fast connections idle while the slowest
//! segment finishes alone).

/// One byte range being downloaded by one connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub id: usize,
    pub start: u64,
    /// Inclusive end. May shrink while running when another worker steals the tail.
    pub end: u64,
    /// Next byte to fetch (`start..=end` done when `pos > end`).
    pub pos: u64,
    /// A worker currently owns this segment.
    pub active: bool,
    /// Connection (worker / UI row) working on this segment.
    pub owner: usize,
}

impl Segment {
    pub fn remaining(&self) -> u64 {
        if self.pos > self.end { 0 } else { self.end - self.pos + 1 }
    }
    pub fn done(&self) -> bool {
        self.pos > self.end
    }
    pub fn size(&self) -> u64 {
        self.end + 1 - self.start
    }
    pub fn downloaded(&self) -> u64 {
        self.pos.min(self.end + 1) - self.start
    }
}

/// Split `total` bytes into `n` contiguous segments (fewer for tiny files).
pub fn initial_segments(total: u64, n: usize, min_segment: u64) -> Vec<Segment> {
    if total == 0 {
        return Vec::new();
    }
    let by_size = (total / min_segment.max(1)).max(1) as usize;
    let n = n.clamp(1, 64).min(by_size);
    let part = total / n as u64;
    (0..n)
        .map(|i| {
            let start = i as u64 * part;
            let end = if i == n - 1 { total - 1 } else { (i as u64 + 1) * part - 1 };
            Segment { id: i, start, end, pos: start, active: true, owner: i }
        })
        .collect()
}

/// Split the largest unfinished segment's remaining range in half and return
/// the new tail segment (already pushed, marked active). `None` when nothing
/// left is worth splitting (remaining < 2 × `min_split`).
pub fn steal(segs: &mut Vec<Segment>, min_split: u64) -> Option<usize> {
    let (idx, rem) = segs
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.done())
        .map(|(i, s)| (i, s.remaining()))
        .max_by_key(|&(_, r)| r)?;
    if rem < 2 * min_split.max(1) {
        return None;
    }
    let victim = &mut segs[idx];
    let mid = victim.pos + rem / 2;
    let tail_end = victim.end;
    victim.end = mid - 1;
    let id = segs.len();
    // Owner is set by the caller (the worker that takes the new segment).
    segs.push(Segment { id, start: mid, end: tail_end, pos: mid, active: true, owner: usize::MAX });
    Some(id)
}

/// Smallest range worth stealing for a file of `total` bytes on `n` connections.
/// Too small and the tail turns into a storm of tiny requests (each a new
/// connection + handshake) that is slower than letting a segment finish.
pub fn steal_min_split(total: u64, _n: usize) -> u64 {
    const MB: u64 = 1024 * 1024;
    (total / 64).clamp(MB, 16 * MB)
}

/// End (inclusive) of the next HTTP request for a worker at `pos`, honouring an
/// optional per-request cap (YouTube throttles / rejects very large ranges).
pub fn request_end(pos: u64, end: u64, max_request: Option<u64>) -> u64 {
    match max_request {
        Some(cap) if cap > 0 => end.min(pos.saturating_add(cap) - 1),
        _ => end,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn initial_split_covers_file_exactly() {
        let segs = initial_segments(10 * MB + 3, 4, MB);
        assert_eq!(segs.len(), 4);
        assert_eq!(segs[0].start, 0);
        assert_eq!(segs[3].end, 10 * MB + 2);
        for w in segs.windows(2) {
            assert_eq!(w[0].end + 1, w[1].start, "contiguous, no gaps/overlap");
        }
        assert!(segs.iter().all(|s| s.pos == s.start && s.active));
        // Tiny files get fewer segments (each ≥ min_segment), never zero.
        assert_eq!(initial_segments(3 * MB, 16, MB).len(), 3);
        assert_eq!(initial_segments(100, 8, MB).len(), 1);
        assert!(initial_segments(0, 8, MB).is_empty());
    }

    #[test]
    fn steal_takes_half_of_largest_remaining() {
        let mut segs = initial_segments(40 * MB, 2, MB);
        // seg0 finished, seg1 has downloaded 4 MB of its 20 MB.
        segs[0].pos = segs[0].end + 1;
        segs[0].active = false;
        segs[1].pos = segs[1].start + 4 * MB;
        let new = steal(&mut segs, MB).expect("split");
        assert_eq!(new, 2);
        let (a, b) = (&segs[1], &segs[2]);
        assert_eq!(a.end + 1, b.start);
        assert_eq!(b.end, 40 * MB - 1);
        assert_eq!(a.remaining(), 8 * MB);
        assert_eq!(b.remaining(), 8 * MB);
        assert!(b.active && b.pos == b.start);
    }

    #[test]
    fn steal_refuses_small_tails_and_prefers_biggest() {
        let mut segs = initial_segments(4 * MB, 2, MB);
        segs[0].pos = segs[0].end - MB / 2; // 0.5 MB left
        segs[1].pos = segs[1].end - MB; // ~1 MB left
        assert_eq!(steal(&mut segs, MB), None, "nothing ≥ 2 MB remaining");
        let mut segs = initial_segments(30 * MB, 3, MB);
        segs[0].pos = segs[0].start + 9 * MB; // 1 MB left
        segs[2].pos = segs[2].start + 2 * MB; // 8 MB left (largest)
        segs[1].pos = segs[1].start + 5 * MB; // 5 MB left
        let n = steal(&mut segs, MB).unwrap();
        assert_eq!(segs[n].end, 30 * MB - 1, "split came from the last (largest) segment");
    }

    #[test]
    fn steal_min_split_scales_with_file() {
        assert_eq!(steal_min_split(8 * MB, 4), MB, "floor 1 MB");
        assert_eq!(steal_min_split(512 * MB, 8), 8 * MB, "1/64 of the file");
        assert_eq!(steal_min_split(4096 * MB, 8), 16 * MB, "ceiling 16 MB");
        assert_eq!(steal_min_split(0, 0), MB);
    }

    #[test]
    fn request_end_respects_cap() {
        assert_eq!(request_end(0, 99, None), 99);
        assert_eq!(request_end(0, 99, Some(10)), 9);
        assert_eq!(request_end(95, 99, Some(10)), 99);
        assert_eq!(request_end(5, 99, Some(0)), 99, "0 = no cap");
    }

    #[test]
    fn segment_accounting() {
        let s = Segment { id: 0, start: 10, end: 19, pos: 15, active: true, owner: 0 };
        assert_eq!(s.size(), 10);
        assert_eq!(s.downloaded(), 5);
        assert_eq!(s.remaining(), 5);
        let done = Segment { pos: 20, ..s };
        assert!(done.done());
        assert_eq!(done.downloaded(), 10);
    }
}
