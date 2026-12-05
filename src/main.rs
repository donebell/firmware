#![no_std]
#![no_main]

mod watchdog;

#[cfg(any(
    all(
        feature = "watchdog-test-main-hang",
        feature = "watchdog-test-adc-stop"
    ),
    all(feature = "watchdog-test-main-hang", feature = "watchdog-test-alert"),
    all(feature = "watchdog-test-adc-stop", feature = "watchdog-test-alert"),
))]
compile_error!("enable at most one watchdog test feature");

use ch32_hal as hal;
use core::cell::{Cell, RefCell};
use core::fmt::Write;
use critical_section::Mutex;
use firmware::{Alert, PowerSwitch, Samples};
use hal::adc::{Adc, SampleTime};
use hal::delay::Delay;
use hal::gpio::{Input, Level, Output, Pull};
use hal::interrupt::InterruptExt;
use hal::pac;
use hal::time::Hertz;
use hal::timer::low_level::Timer;
use panic_halt as _;
use rtt_target::{ChannelMode::NoBlockSkip, rtt_init};
use sense::{Detector, Event};

static SAMPLES: Mutex<RefCell<Samples>> = Mutex::new(RefCell::new(Samples::new()));
static ADC_TIMEOUTS: Mutex<RefCell<u32>> = Mutex::new(RefCell::new(0));
// Real 8 kHz timer ticks, independent of queue backlogs and ADC timeouts.
static TICKS: Mutex<Cell<u32>> = Mutex::new(Cell::new(0));
#[inline(never)]
fn reset_detector(detector: &mut Detector) {
    *detector = Detector::new();
}

#[inline(never)]
fn analyze(detector: &mut Detector, sample: i16) -> Option<sense::Frame> {
    detector.push(sample)
}

#[inline(never)]
fn log_waiting(log: &mut rtt_target::UpChannel) {
    let count = critical_section::with(|cs| *ADC_TIMEOUTS.borrow(cs).borrow());
    let _ = writeln!(log, "waiting: adc_timeouts={}", count);
    let _ = writeln!(log, "adc_ctl={}", pac::ADC1.ctlr2().read().0);
    let _ = writeln!(log, "adc_clk={}", pac::RCC.apb2pcenr().read().0);
}

#[inline(never)]
fn log_boot(log: &mut rtt_target::UpChannel, reset: pac::rcc::regs::Rstsckr) {
    let _ = writeln!(
        log,
        "boot: reset=0x{:08x} iwdg={}; watchdog ~1s",
        reset.0,
        u8::from(reset.iwdgrstf()),
    );
}

// Keep formatting's temporary arguments off main's persistent stack frame.
#[inline(never)]
fn log_diagnostic(log: &mut rtt_target::UpChannel, frame: &sense::Frame, min: i16, max: i16) {
    let _ = writeln!(
        log,
        "n={} adc={}:{} z={} p={} b={} s={} h={} r={} t={} c={} m={}",
        frame.end_sample,
        min,
        max,
        frame.zero,
        frame.power,
        frame.background,
        frame.start_threshold,
        frame.hold_threshold,
        u8::from(frame.ready),
        u8::from(frame.tone_on),
        frame.cooking_pulses,
        frame.reminder_pulses,
    );
}

// TIM2 and ADC1 belong exclusively to this handler after initialization.
#[hal::interrupt]
fn TIM2() {
    pac::TIM2.intfr().modify(|r| r.set_uif(false));
    critical_section::with(|cs| {
        let ticks = TICKS.borrow(cs);
        ticks.set(ticks.get().wrapping_add(1));
    });
    pac::ADC1.ctlr2().modify(|r| r.set_swstart(true));
    let mut remaining = 256_u32;
    while !pac::ADC1.statr().read().eoc() {
        remaining -= 1;
        if remaining == 0 {
            critical_section::with(|cs| {
                let mut count = ADC_TIMEOUTS.borrow(cs).borrow_mut();
                *count = count.wrapping_add(1);
            });
            return;
        }
    }
    let sample = pac::ADC1.rdatar().read().data() as i16;
    critical_section::with(|cs| SAMPLES.borrow(cs).borrow_mut().push(sample));
}

#[qingke_rt::entry]
fn main() -> ! {
    let reset = pac::RCC.rstsckr().read();
    pac::RCC.rstsckr().modify(|r| r.set_rmvf(true));
    let mut watchdog = watchdog::Watchdog::start();
    // The default RTT buffer (1024 bytes) is too large for this 2 KB device.
    let channels = rtt_init! { up: { 0: { size: 128, mode: NoBlockSkip, name: "Terminal" } } };
    // Own the channel here rather than using rprintln!, whose global lock masks
    // interrupts throughout formatting and can disturb the 125 us sample period.
    let mut log = channels.up.0;
    log_boot(&mut log, reset);
    let config = hal::Config {
        rcc: hal::rcc::Config::SYSCLK_FREQ_48MHZ_HSI,
        ..Default::default()
    };
    let p = hal::init(config);
    let mut buzzer = Output::new(p.PC1, Level::Low, Default::default());
    let button = Input::new(p.PC2, Pull::Up);
    let mut power_switch = PowerSwitch::new(sense::SAMPLE_RATE / 50); // 20 ms
    let mut power_led = Output::new(p.PA2, Level::High, Default::default());
    // Scope pin: high while Detector::push executes, including preempting ADC IRQs.
    let mut busy = Output::new(p.PC4, Level::Low, Default::default());

    // J4M6 bonds PA1/PD6 to pin 1 and PD1/PD4/PD5 to pin 8.
    // Leave PD6, PD4 and PD5 at reset (floating input); keep PD1 as SWIO.

    // This HAL revision does not apply Config::clkdiv on ADC v0.
    pac::RCC
        .cfgr0()
        .modify(|r| r.set_adcpre(pac::rcc::vals::Adcpre::DIV8));
    let mut adc = Adc::new(p.ADC1, Default::default());
    let mut microphone = p.PA1;
    adc.configure_channel(&mut microphone, 1, SampleTime::CYCLES73);
    let mut delay = Delay;
    delay.delay_us(20);
    pac::ADC1.ctlr2().modify(|r| r.set_rstcal(true));
    while pac::ADC1.ctlr2().read().rstcal() {}
    pac::ADC1.ctlr2().modify(|r| r.set_cal(true));
    while pac::ADC1.ctlr2().read().cal() {}

    let timer = Timer::new(p.TIM2);
    timer.set_frequency(Hertz(sense::SAMPLE_RATE));
    timer.clear_update_interrupt();
    timer.enable_update_interrupt(true);
    let mut detector = Detector::new();
    let mut alert = Alert::new(sense::SAMPLE_RATE / 2);
    let mut elapsed = 0_u32;
    let mut adc_min = i16::MAX;
    let mut adc_max = i16::MIN;
    let mut diagnostic_samples = 0_u32;
    let mut last_state = (false, false, 0_u8, 0_u8);
    let _ = writeln!(log, "donebell: 8kHz PA1; warmup 0.5s");
    hal::interrupt::TIM2.unpend();
    unsafe { hal::interrupt::TIM2.enable() };
    timer.start();
    let mut idle = 0_u32;

    loop {
        let (now, next) = critical_section::with(|cs| {
            (
                TICKS.borrow(cs).get(),
                SAMPLES.borrow(cs).borrow_mut().pop(),
            )
        });
        // Poll even when the queue is empty or overrun, and during notifications.
        if let Some(enabled) = power_switch.update(button.is_low(), now) {
            buzzer.set_low();
            alert.stop();
            power_led.set_level(enabled.into());
            reset_detector(&mut detector);
            elapsed = 0;
            adc_min = i16::MAX;
            adc_max = i16::MIN;
            diagnostic_samples = 0;
            last_state = (false, false, 0, 0);
            idle = 0;
            // Resume from fresh audio, never from pre-stop or paused history.
            critical_section::with(|cs| SAMPLES.borrow(cs).borrow_mut().clear());
            if enabled {
                let _ = writeln!(log, "power: on; warmup 0.5s");
            } else {
                let _ = writeln!(log, "power: off");
            }
            continue;
        }
        let sample = match next {
            Ok(Some(sample)) => {
                idle = 0;
                sample
            }
            Ok(None) => {
                idle += 1;
                if idle == 100_000 {
                    idle = 0;
                    log_waiting(&mut log);
                }
                core::hint::spin_loop();
                continue;
            }
            Err(count) => {
                reset_detector(&mut detector);
                elapsed = 0;
                alert.stop();
                adc_min = i16::MAX;
                adc_max = i16::MIN;
                diagnostic_samples = 0;
                last_state = (false, false, 0, 0);
                buzzer.set_low();
                let _ = writeln!(log, "overrun: {}; detector reset", count);
                continue;
            }
        };
        if !power_switch.is_enabled() {
            // Keep sampling and draining while paused. Only actual main-loop
            // progress feeds IWDG; a hang or acquisition failure still resets.
            watchdog.processed_sample();
            continue;
        }
        // Reset well before sense's prototype u32 sample clock overflows (~149 h).
        // This causes a short blind interval and a new background calibration daily.
        if elapsed == 24 * 60 * 60 * sense::SAMPLE_RATE {
            reset_detector(&mut detector);
            elapsed = 0;
            adc_min = i16::MAX;
            adc_max = i16::MIN;
            diagnostic_samples = 0;
            last_state = (false, false, 0, 0);
        }
        elapsed += 1;
        adc_min = adc_min.min(sample);
        adc_max = adc_max.max(sample);
        diagnostic_samples += 1;
        // Test images deliberately fail after two seconds of valid samples.
        // Main-hang leaves TIM2 interrupts running; ADC-stop leaves main alive.
        #[cfg(feature = "watchdog-test-main-hang")]
        if elapsed == 2 * sense::SAMPLE_RATE {
            let _ = writeln!(log, "TEST: main hang; IRQs still enabled");
            loop {
                core::hint::spin_loop();
            }
        }
        #[cfg(feature = "watchdog-test-adc-stop")]
        if elapsed == 2 * sense::SAMPLE_RATE {
            let _ = writeln!(log, "TEST: stop ADC sampling timer; main still running");
            timer.stop();
        }
        #[cfg(feature = "watchdog-test-alert")]
        if elapsed == 2 * sense::SAMPLE_RATE && !alert.is_active() {
            let _ = writeln!(log, "TEST: start normal 3s alert");
            alert.start();
            buzzer.set_high();
        }
        if alert.is_active() {
            // Drain the ADC queue throughout all three ON/OFF cycles, but do
            // not let the microphone recognize our own buzzer as a new event.
            let was_on = alert.is_on();
            alert.tick();
            if alert.is_on() != was_on {
                buzzer.set_level(if alert.is_on() {
                    Level::High
                } else {
                    Level::Low
                });
            }
            if !alert.is_active() {
                reset_detector(&mut detector);
                elapsed = 0;
                adc_min = i16::MAX;
                adc_max = i16::MIN;
                diagnostic_samples = 0;
                last_state = (false, false, 0, 0);
                let _ = writeln!(log, "alert done; warmup 0.5s");
            }
            watchdog.processed_sample();
            continue;
        }
        busy.set_high();
        let frame = analyze(&mut detector, sample);
        busy.set_low();
        watchdog.processed_sample();
        let Some(frame) = frame else {
            continue;
        };
        if let Some(event) = frame.event {
            alert.start();
            buzzer.set_high();
            let _ = writeln!(
                log,
                "{} sample={}",
                match event {
                    Event::Cooking => "cooking",
                    Event::Reminder => "reminder",
                },
                frame.end_sample
            );
        }
        let state = (
            frame.ready,
            frame.tone_on,
            frame.cooking_pulses,
            frame.reminder_pulses,
        );
        if diagnostic_samples >= sense::SAMPLE_RATE / 4 || state != last_state {
            // Keep logging out of the ISR and non-blocking. The ADC range covers
            // samples since the previous diagnostic, not just the latest frame.
            log_diagnostic(&mut log, &frame, adc_min, adc_max);
            adc_min = i16::MAX;
            adc_max = i16::MIN;
            diagnostic_samples = 0;
            last_state = state;
        }
    }
}
