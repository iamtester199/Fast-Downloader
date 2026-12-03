use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chunk {
    pub id: usize,
    pub start: u64,
    pub end: u64,           // inclusive
    pub downloaded: u64,
    pub active: bool,
    pub completed: bool,
}

impl Chunk {
    #[allow(dead_code)]
    pub fn remaining(&self) -> u64 {
        let current = self.start + self.downloaded;
        if current <= self.end {
            self.end - current + 1
        } else {
            0
        }
    }
}

#[allow(dead_code)]
pub struct DynamicChunkManager {
    pub chunks: Vec<Chunk>,
    pub max_connections: usize,
    pub min_split_bytes: u64, // Default 1MB
}

#[allow(dead_code)]
impl DynamicChunkManager {
    pub fn new(total_size: u64, max_connections: usize) -> Self {
        let mut chunks = Vec::new();
        if total_size > 0 {
            // Start with initial chunk representing the whole file
            chunks.push(Chunk {
                id: 0,
                start: 0,
                end: total_size - 1,
                downloaded: 0,
                active: false,
                completed: false,
            });
        }
        Self {
            chunks,
            max_connections,
            min_split_bytes: 1024 * 1024, // 1 MB
        }
    }

    /// IDM Dynamic Bisection: Bisects the active chunk that has the largest remaining bytes
    pub fn try_bisect_largest_active_chunk(&mut self) -> Option<Chunk> {
        if self.chunks.iter().filter(|c| c.active && !c.completed).count() >= self.max_connections {
            return None;
        }

        let mut candidate_idx = None;
        let mut max_remaining = 0u64;

        for (i, chunk) in self.chunks.iter().enumerate() {
            if chunk.active && !chunk.completed {
                let rem = chunk.remaining();
                if rem >= self.min_split_bytes * 2 && rem > max_remaining {
                    max_remaining = rem;
                    candidate_idx = Some(i);
                }
            }
        }

        if let Some(idx) = candidate_idx {
            let target = &mut self.chunks[idx];
            let current_pos = target.start + target.downloaded;
            let original_end = target.end;
            let half = (original_end - current_pos) / 2;
            let new_mid = current_pos + half;

            // Shorten original chunk
            target.end = new_mid;

            // Spawn new chunk for the second half
            let new_id = self.chunks.len();
            let new_chunk = Chunk {
                id: new_id,
                start: new_mid + 1,
                end: original_end,
                downloaded: 0,
                active: true,
                completed: false,
            };

            self.chunks.push(new_chunk.clone());
            Some(new_chunk)
        } else {
            None
        }
    }
}

