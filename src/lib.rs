#![no_std]

/// Logical power switch, initially enabled. Both press and release must settle
/// for debounce_ticks before being accepted; holding the button never repeats.
/// Call update with a wrapping monotonic clock, not the number of queued samples
/// processed, so draining a backlog cannot shorten the debounce interval.
pub struct PowerSwitch {
    debounce_ticks: u32,
    changed_at: u32,
    candidate: bool,
    pressed: bool,
    enabled: bool,
}

impl PowerSwitch {
    pub const fn new(debounce_ticks: u32) -> Self {
        assert!(debounce_ticks > 0);
        Self {
            debounce_ticks,
            changed_at: 0,
            candidate: false,
            pressed: false,
            enabled: true,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Returns the new enabled state only on a debounced press.
    pub fn update(&mut self, pressed: bool, now: u32) -> Option<bool> {
        if pressed != self.candidate {
            self.candidate = pressed;
            self.changed_at = now;
        } else if pressed != self.pressed
            && now.wrapping_sub(self.changed_at) >= self.debounce_ticks
        {
            self.pressed = pressed;
            if pressed {
                self.enabled = !self.enabled;
                return Some(self.enabled);
            }
        }
        None
    }
}

/// Three active-high pulses, each followed by an equally long silent interval.
/// Call tick once per acquired sample; start drives the first pulse immediately.
pub struct Alert {
    half_period: u32,
    remaining: u32,
    phases: u8,
}

impl Alert {
    pub const fn new(half_period: u32) -> Self {
        assert!(half_period > 0);
        Self {
            half_period,
            remaining: 0,
            phases: 0,
        }
    }

    pub fn start(&mut self) {
        if !self.is_active() {
            self.phases = 6;
            self.remaining = self.half_period;
        }
    }

    pub fn is_active(&self) -> bool {
        self.phases != 0
    }

    pub fn is_on(&self) -> bool {
        self.is_active() && self.phases % 2 == 0
    }

    pub fn tick(&mut self) {
        if self.is_active() {
            self.remaining -= 1;
            if self.remaining == 0 {
                self.phases -= 1;
                self.remaining = self.half_period;
            }
        }
    }

    pub fn stop(&mut self) {
        self.phases = 0;
        self.remaining = 0;
    }
}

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

    /// Drop queued history on a manual stop/resume without zeroing the buffer.
    pub fn clear(&mut self) {
        self.read = 0;
        self.len = 0;
        self.overruns = 0;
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
    fn power_switch_starts_enabled_and_toggles_once_per_press() {
        let mut switch = PowerSwitch::new(160);
        assert!(switch.is_enabled());
        assert_eq!(switch.update(false, 0), None);
        assert_eq!(switch.update(true, 1), None);
        assert_eq!(switch.update(true, 160), None);
        assert_eq!(switch.update(true, 161), Some(false));
        assert!(!switch.is_enabled());
        assert_eq!(switch.update(true, 80_000), None);
        assert_eq!(switch.update(false, 80_001), None);
        assert_eq!(switch.update(false, 80_161), None);
        assert_eq!(switch.update(true, 80_162), None);
        assert_eq!(switch.update(true, 80_322), Some(true));
        assert!(switch.is_enabled());
    }

    #[test]
    fn power_switch_debounces_press_and_release() {
        let mut switch = PowerSwitch::new(160);
        for now in (0..1_000).step_by(10) {
            assert_eq!(switch.update(now % 20 == 0, now), None);
        }
        assert!(switch.is_enabled());
        assert_eq!(switch.update(true, 1_000), None);
        assert_eq!(switch.update(true, 1_160), Some(false));
        // A short release must not arm another press.
        assert_eq!(switch.update(false, 1_170), None);
        assert_eq!(switch.update(false, 1_329), None);
        assert_eq!(switch.update(true, 1_330), None);
        assert_eq!(switch.update(true, 1_490), None);
        assert!(!switch.is_enabled());
        assert_eq!(switch.update(false, 1_500), None);
        assert_eq!(switch.update(false, 1_660), None);
        assert_eq!(switch.update(true, 1_670), None);
        assert_eq!(switch.update(true, 1_830), Some(true));
    }

    #[test]
    fn power_switch_uses_elapsed_time_even_across_clock_wrap() {
        let mut switch = PowerSwitch::new(160);
        let start = u32::MAX - 79;
        assert_eq!(switch.update(true, start), None);
        // Repeated calls while draining the queue do not advance the clock.
        for _ in 0..1_000 {
            assert_eq!(switch.update(true, start), None);
        }
        assert_eq!(switch.update(true, 79), None);
        assert_eq!(switch.update(true, 80), Some(false));
    }

    #[test]
    fn alert_has_three_half_second_pulses_and_final_silence() {
        let mut alert = Alert::new(4_000);
        assert!(!alert.is_on());
        assert!(!alert.is_active());
        alert.tick();
        alert.start();
        for sample in 0..24_000 {
            assert!(alert.is_active());
            assert_eq!(alert.is_on(), (sample / 4_000) % 2 == 0);
            alert.tick();
        }
        assert!(!alert.is_active());
        assert!(!alert.is_on());
        alert.tick();
        alert.start();
        assert!(alert.is_on());
    }

    #[test]
    fn alert_ignores_retrigger_and_can_be_stopped() {
        let mut alert = Alert::new(2);
        alert.start();
        alert.tick();
        alert.start();
        alert.tick();
        assert!(!alert.is_on());
        assert!(alert.is_active());
        alert.stop();
        assert!(!alert.is_active());
        assert!(!alert.is_on());
        alert.start();
        assert!(alert.is_on());
    }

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

    #[test]
    fn clear_discards_pending_samples_and_overruns() {
        let mut q = Samples::new();
        q.push(1);
        q.clear();
        assert_eq!(q.pop(), Ok(None));
        for n in 0..130 {
            q.push(n);
        }
        q.clear();
        assert_eq!(q.pop(), Ok(None));
        q.push(42);
        assert_eq!(q.pop(), Ok(Some(42)));
    }
}
