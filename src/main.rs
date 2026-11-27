#![no_std]
#![no_main]

use ch32_hal as hal;
use core::cell::RefCell;
use core::fmt::Write;
use critical_section::Mutex;
use firmware::Samples;
use hal::adc::{Adc, SampleTime};
use hal::delay::Delay;
use hal::gpio::{Level, Output};
use hal::interrupt::InterruptExt;
use hal::pac;
use hal::time::Hertz;
use hal::timer::low_level::Timer;
use panic_halt as _;
use rtt_target::{ChannelMode::NoBlockSkip, rtt_init};
use sense::{Detector, Event};

static SAMPLES: Mutex<RefCell<Samples>> = Mutex::new(RefCell::new(Samples::new()));

// TIM2 and ADC1 belong exclusively to this handler after initialization.
#[hal::interrupt]
fn TIM2() {
    pac::TIM2.intfr().modify(|r| r.set_uif(false));
    pac::ADC1.ctlr2().modify(|r| r.set_swstart(true));
    while !pac::ADC1.statr().read().eoc() {}
    let sample = pac::ADC1.rdatar().read().data() as i16 - 512;
    critical_section::with(|cs| SAMPLES.borrow(cs).borrow_mut().push(sample));
}

#[qingke_rt::entry]
fn main() -> ! {
    // The default RTT buffer (1024 bytes) is too large for this 2 KB device.
    let channels = rtt_init! { up: { 0: { size: 128, mode: NoBlockSkip, name: "Terminal" } } };
    // Own the channel here rather than using rprintln!, whose global lock masks
    // interrupts throughout formatting and can disturb the 125 us sample period.
    let mut log = channels.up.0;
    let config = hal::Config {
        rcc: hal::rcc::Config::SYSCLK_FREQ_48MHZ_HSI,
        ..Default::default()
    };
    let p = hal::init(config);
    let mut cooking = Output::new(p.PC1, Level::Low, Default::default());
    let mut reminder = Output::new(p.PC2, Level::Low, Default::default());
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
    let mut led_samples = 0_u32;
    let mut elapsed = 0_u32;
    let _ = writeln!(log, "donebell: 8kHz PA1; warmup 0.5s");
    hal::interrupt::TIM2.unpend();
    unsafe { hal::interrupt::TIM2.enable() };
    timer.start();

    loop {
        let next = critical_section::with(|cs| SAMPLES.borrow(cs).borrow_mut().pop());
        let sample = match next {
            Ok(Some(sample)) => sample,
            Ok(None) => {
                core::hint::spin_loop();
                continue;
            }
            Err(count) => {
                detector = Detector::new();
                elapsed = 0;
                led_samples = 0;
                cooking.set_low();
                reminder.set_low();
                let _ = writeln!(log, "overrun: {}; detector reset", count);
                continue;
            }
        };
        // Reset well before sense's prototype u32 sample clock overflows (~149 h).
        // This causes a short blind interval and a new background calibration daily.
        if elapsed == 24 * 60 * 60 * sense::SAMPLE_RATE {
            detector = Detector::new();
            elapsed = 0;
        }
        elapsed += 1;
        if led_samples > 0 {
            led_samples -= 1;
            if led_samples == 0 {
                cooking.set_low();
                reminder.set_low();
            }
        }
        busy.set_high();
        let frame = detector.push(sample);
        busy.set_low();
        if let Some(frame) = frame
            && let Some(event) = frame.event
        {
            cooking.set_level(if event == Event::Cooking {
                Level::High
            } else {
                Level::Low
            });
            reminder.set_level(if event == Event::Reminder {
                Level::High
            } else {
                Level::Low
            });
            led_samples = sense::SAMPLE_RATE;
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
    }
}
