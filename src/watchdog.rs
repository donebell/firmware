//! CH32V003 IWDG. This PAC revision does not expose the IWDG peripheral.
//!
//! Register addresses, keys and prescaler encoding follow WCH's ch32v00x.h,
//! ch32v00x_iwdg.c and IWDG example. All access belongs to main, never an ISR.

use core::ptr::{read_volatile, write_volatile};

const CTLR: *mut u32 = 0x4000_3000 as *mut u32;
const PSCR: *mut u32 = 0x4000_3004 as *mut u32;
const RLDR: *mut u32 = 0x4000_3008 as *mut u32;
const STATR: *const u32 = 0x4000_300c as *const u32;

pub struct Watchdog {
    progress: u8,
}

impl Watchdog {
    /// Start early so HAL initialization and ADC calibration are also covered.
    /// Nominal timeout: (999 + 1) * 128 / 128 kHz = 1 s. LSI is not precise.
    pub fn start() -> Self {
        // SAFETY: These are aligned CH32V003 MMIO registers. Main is the only
        // owner and no HAL driver accesses them. Enabling cannot be undone
        // without a reset; the first enable also starts the independent LSI.
        unsafe {
            write_volatile(CTLR, 0xcccc);
            write_volatile(CTLR, 0x5555);
            write_volatile(PSCR, 5); // divide by 128
            write_volatile(RLDR, 999);
            while read_volatile(STATR) & 3 != 0 {
                core::hint::spin_loop();
            }
            write_volatile(CTLR, 0xaaaa);
        }
        Self { progress: 0 }
    }

    /// Feed after 32 samples complete analysis, alert processing or paused drain.
    /// Empty queues, ADC failures, overruns and interrupt activity do not feed.
    pub fn processed_sample(&mut self) {
        self.progress += 1;
        if self.progress == 32 {
            self.progress = 0;
            // SAFETY: Same exclusive MMIO ownership as start().
            unsafe { write_volatile(CTLR, 0xaaaa) };
        }
    }
}
