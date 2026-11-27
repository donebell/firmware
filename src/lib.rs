#![no_std]

/// Single-context queue; the application protects all access with a critical section.
pub struct Samples {
    data: [i16; 128],
    read: usize,
    len: usize,
    overruns: u32,
}

impl Samples {
    pub const fn new() -> Self {
        Self {
            data: [0; 128],
            read: 0,
            len: 0,
            overruns: 0,
        }
    }

    pub fn push(&mut self, sample: i16) {
        if self.len == self.data.len() {
            self.overruns = self.overruns.wrapping_add(1);
        } else {
            self.data[(self.read + self.len) % self.data.len()] = sample;
            self.len += 1;
        }
    }

    /// A discontinuity invalidates all queued samples and the detector's history.
    pub fn pop(&mut self) -> Result<Option<i16>, u32> {
        if self.overruns != 0 {
            let count = self.overruns;
            self.overruns = 0;
            self.len = 0;
            self.read = 0;
            return Err(count);
        }
        if self.len == 0 {
            return Ok(None);
        }
        let sample = self.data[self.read];
        self.read = (self.read + 1) % self.data.len();
        self.len -= 1;
        Ok(Some(sample))
    }
}

impl Default for Samples {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifo_wraps() {
        let mut q = Samples::new();
        assert_eq!(q.pop(), Ok(None));
        for _ in 0..4 {
            for n in 0..100 {
                q.push(n);
            }
            for n in 0..100 {
                assert_eq!(q.pop(), Ok(Some(n)));
            }
        }
    }

    #[test]
    fn overrun_discards_history_and_recovers() {
        let mut q = Samples::new();
        for n in 0..130 {
            q.push(n);
        }
        assert_eq!(q.pop(), Err(2));
        assert_eq!(q.pop(), Ok(None));
        q.push(42);
        assert_eq!(q.pop(), Ok(Some(42)));
    }
}
