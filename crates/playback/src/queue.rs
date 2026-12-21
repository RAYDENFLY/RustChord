use bitchord_streaming::SourceTrack;

/// Bounded playback queue managing track order and cursor.
#[derive(Debug, Clone, Default)]
pub struct PlaybackQueue {
    items: Vec<SourceTrack>,
    cursor: Option<usize>,
}

impl PlaybackQueue {
    pub fn set_items(&mut self, items: Vec<SourceTrack>, start_index: usize) {
        self.items = items;
        if start_index < self.items.len() {
            self.cursor = Some(start_index);
        } else {
            self.cursor = None;
        }
    }

    pub fn enqueue(&mut self, track: SourceTrack) {
        self.items.push(track);
        if self.cursor.is_none() {
            self.cursor = Some(0);
        }
    }

    pub fn insert_after_current(&mut self, track: SourceTrack) {
        match self.cursor {
            Some(c) if c < self.items.len() => self.items.insert(c + 1, track),
            _ => self.enqueue(track),
        }
    }

    pub fn append_and_advance(&mut self, track: SourceTrack) -> Option<&SourceTrack> {
        self.items.push(track);
        self.cursor = Some(self.items.len() - 1);
        self.current()
    }

    pub fn remove_at(&mut self, index: usize) -> Option<SourceTrack> {
        if index >= self.items.len() {
            return None;
        }
        let removed = self.items.remove(index);
        if self.items.is_empty() {
            self.cursor = None;
        } else if let Some(c) = self.cursor {
            if index < c {
                self.cursor = Some(c - 1);
            } else if index == c {
                self.cursor = Some(c.min(self.items.len() - 1));
            }
        }
        Some(removed)
    }

    pub fn move_item(&mut self, from: usize, to: usize) -> bool {
        if from >= self.items.len() || to >= self.items.len() || from == to {
            return false;
        }
        let item = self.items.remove(from);
        self.items.insert(to, item);
        if let Some(c) = self.cursor {
            if c == from {
                self.cursor = Some(to);
            } else if from < c && to >= c {
                self.cursor = Some(c - 1);
            } else if from > c && to <= c {
                self.cursor = Some(c + 1);
            }
        }
        true
    }

    pub fn current(&self) -> Option<&SourceTrack> {
        self.cursor.and_then(|i| self.items.get(i))
    }

    pub fn advance_next(&mut self) -> Option<&SourceTrack> {
        let cur = self.cursor?;
        if cur + 1 < self.items.len() {
            self.cursor = Some(cur + 1);
            self.current()
        } else {
            None
        }
    }

    pub fn move_previous(&mut self) -> Option<&SourceTrack> {
        let cur = self.cursor?;
        if cur > 0 {
            self.cursor = Some(cur - 1);
            self.current()
        } else {
            None
        }
    }

    pub fn items(&self) -> &[SourceTrack] {
        &self.items
    }

    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    pub fn jump_to(&mut self, index: usize) -> Option<&SourceTrack> {
        if index < self.items.len() {
            self.cursor = Some(index);
            self.current()
        } else {
            None
        }
    }

    pub fn advance_with_repeat(&mut self, repeat_mode: i32, shuffle: bool) -> Option<&SourceTrack> {
        if self.items.is_empty() {
            return None;
        }
        // repeat_mode: 0 = Off, 1 = RepeatAll, 2 = RepeatOne
        if repeat_mode == 2 {
            return self.current();
        }
        let cur = self.cursor.unwrap_or(0);
        if shuffle && self.items.len() > 1 {
            // Deterministic pseudo-random hop avoiding current index without extra RNG dependency
            let next = (cur.wrapping_mul(7).wrapping_add(3)) % self.items.len();
            self.cursor = Some(if next == cur {
                (cur + 1) % self.items.len()
            } else {
                next
            });
            return self.current();
        }
        if cur + 1 < self.items.len() {
            self.cursor = Some(cur + 1);
            self.current()
        } else if repeat_mode == 1 {
            self.cursor = Some(0);
            self.current()
        } else {
            None
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.cursor = None;
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}
