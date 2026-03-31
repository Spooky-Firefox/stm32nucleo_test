#![no_std]
#![no_main]

use defmt_rtt as _;
use panic_probe as _;

// #[entry]
// fn main() -> ! {
//     info!("Starting up!");

//     let dp = pac::Peripherals::take().unwrap();
//     let cp = cortex_m::peripheral::Peripherals::take().unwrap();

//     let mut rcc = dp.RCC.freeze(Config::hsi().sysclk(84.MHz()));

//     let gpioa = dp.GPIOA.split(&mut rcc);
//     let mut led = gpioa.pa5.into_push_pull_output();
//     let mut delay = cp.SYST.delay(&rcc.clocks);

//     loop {
//         led.toggle();
//         info!("Toggled LED");
//         delay.delay_ms(1000_u32);
//     }
// }

use rtic::*;

#[app(device = stm32f4xx_hal::pac, peripherals = true, dispatchers = [TIM3, TIM4])]
mod app {
    use core::fmt::Write;
    use cortex_m::asm::delay;
    use defmt::{debug, info, warn};
    use embedded_graphics::{
        Drawable,
        mono_font::{MonoTextStyleBuilder, ascii::FONT_6X10},
        pixelcolor::BinaryColor,
        prelude::Point,
        primitives::{PrimitiveStyle, StyledDrawable},
        text::{Baseline, Text},
    };
    use embedded_io::Write as _;
    use ssd1306::prelude::I2CInterface;
    use stm32f4xx_hal::{
        Listen, gpio,
        hal::pwm,
        i2c::Mode,
        pac::{TIM2, TIM3, TIM4, tim3::RegisterBlock},
        prelude::*,
        rcc::Config,
        serial::{self, Tx},
        syscfg::SysCfgExt,
        timer::{C1, PwmChannel, PwmChannelDisabled},
    };

    use rtic_monotonics::{
        fugit::{TimerDurationU32, TimerDurationU64, TimerInstantU64},
        stm32::prelude::*,
        stm32_tim2_monotonic,
    };

    stm32_tim2_monotonic!(Mono, 84_000_000);

    #[shared]
    struct Shared {
        invert: bool,
        period: TimerDurationU64<84_000_000>,
        serial: Serial2,
        pwm_ch1: PwmChannel<TIM3, C1>,
    }

    #[local]
    struct Local {
        led: stm32f4xx_hal::gpio::gpioa::PA5<
            stm32f4xx_hal::gpio::Output<stm32f4xx_hal::gpio::PushPull>,
        >,
        display: Display,
        btn: stm32f4xx_hal::gpio::gpioc::PC13<stm32f4xx_hal::gpio::Input>,
    }

    type I2c = stm32f4xx_hal::i2c::I2c<stm32f4xx_hal::pac::I2C1>;
    type Serial2 = serial::Serial<stm32f4xx_hal::pac::USART2>;
    type Display = ssd1306::Ssd1306<
        I2CInterface<I2c>,
        ssd1306::prelude::DisplaySize128x32,
        ssd1306::mode::BufferedGraphicsMode<ssd1306::prelude::DisplaySize128x32>,
    >;

    #[init]
    fn init(ctx: init::Context) -> (Shared, Local) {
        info!("Starting up!");
        let mut dp = ctx.device;
        let mut rcc_periph = dp.RCC;
        let mut syscfg = dp.SYSCFG.constrain(&mut rcc_periph);
        let mut rcc = rcc_periph
            .constrain()
            .freeze(Config::hsi().sysclk(84.MHz()));
        let gpioa = dp.GPIOA.split(&mut rcc);
        let gpiob = dp.GPIOB.split(&mut rcc);
        let gpioc = dp.GPIOC.split(&mut rcc);
        let mut btn = gpioc.pc13.into_pull_up_input();
        btn.make_interrupt_source(&mut syscfg);
        btn.trigger_on_edge(&mut dp.EXTI, gpio::Edge::Falling);
        btn.enable_interrupt(&mut dp.EXTI);
        btn.clear_interrupt_pending_bit();
        let led = gpioa.pa5.into_push_pull_output();
        let led2 = gpioa.pa6.into_push_pull_output();
        let mut serial = dp
            .USART2
            .serial(
                (gpioa.pa2.into_alternate(), gpioa.pa3.into_alternate()),
                serial::config::Config::default().baudrate(115200.bps()),
                &mut rcc,
            )
            .unwrap();
        serial.listen(serial::Event::RxNotEmpty);
        let dur: TimerDurationU32<84_000_000> = 1u32.millis();
        let (pwm_manager, (pwm_ch1, pwm_ch2, ..)) = dp.TIM3.pwm_us(100u32.micros(), &mut rcc);
        let mut pwm_ch1 = pwm_ch1.with(led2);
        pwm_ch1.set_duty(pwm_ch1.get_max_duty() / 2);
        pwm_ch1.enable();
        let i2c = dp.I2C1.i2c(
            (
                stm32f4xx_hal::gpio::alt::i2c1::Scl::PB8(gpiob.pb8.into_alternate_open_drain()),
                stm32f4xx_hal::gpio::alt::i2c1::Sda::PB9(gpiob.pb9.into_alternate_open_drain()),
            ),
            Mode::fast(1200.kHz(), stm32f4xx_hal::i2c::DutyCycle::Ratio2to1),
            &mut rcc,
        );

        let display_interface = ssd1306::I2CDisplayInterface::new(i2c);
        let mut display = ssd1306::Ssd1306::new(
            display_interface,
            ssd1306::prelude::DisplaySize128x32,
            ssd1306::prelude::DisplayRotation::Rotate0,
        )
        .into_buffered_graphics_mode();
        display
            .init_with_addr_mode(ssd1306::command::AddrMode::Horizontal)
            .unwrap();
        display.clear_buffer();

        let text_style = MonoTextStyleBuilder::new()
            .font(&FONT_6X10)
            .text_color(BinaryColor::On)
            .build();

        Text::with_baseline("Hello world!", Point::zero(), text_style, Baseline::Top)
            .draw(&mut display)
            .unwrap();

        Text::with_baseline("Hello Rust!", Point::new(0, 16), text_style, Baseline::Top)
            .draw(&mut display)
            .unwrap();

        display.flush().unwrap();

        delay(21_000_000); // Wait for the debugger to attach
        // note that our wfi breaks this, so we only get hte "starting up", but its good enough for now
        Mono::start(84_000_000);
        blink_led::spawn().unwrap();
        update_loop::spawn().unwrap();
        (
            Shared {
                invert: false,
                period: 1u64.secs(),
                serial,
                pwm_ch1,
            },
            Local { led, display, btn },
        )
    }

    #[idle]
    fn idle(_: idle::Context) -> ! {
        loop {
            info!("Idle...");
            // wfi is commented out since it breaks rtt in this setup :(
            // cortex_m::asm::wfi();
            delay(84_000_000);
        }
    }

    #[task(priority = 2)]
    async fn update_loop(_: update_loop::Context) -> ! {
        let mut vel = (1, 1);
        let mut pos = (0, 0);
        loop {
            // info!("Updating...");
            pos.0 += vel.0;
            pos.1 += vel.1;
            if pos.0 > 128 - 5 || pos.0 < 0 {
                vel.0 = -vel.0;
            }
            if pos.1 > 32 - 5 || pos.1 < 0 {
                vel.1 = -vel.1;
            }
            if draw_screen::spawn(Point::new(pos.0, pos.1)).is_err() {
                warn!("Failed to spawn draw_screen task");
            }
            Mono::delay(33u64.millis()).await;
        }
    }

    #[task(priority = 2, local = [led, toggle: bool = false], shared = [period, serial, pwm_ch1])]
    async fn blink_led(mut ctx: blink_led::Context) -> ! {
        let mut count = 0;
        let mut previous_blink: TimerInstantU64<84_000_000> = Mono::now();
        loop {
            ctx.local.led.toggle();
            if *ctx.local.toggle {
                *ctx.local.toggle = false;
                ctx.shared.pwm_ch1.lock(|p| p.disable());
            } else {
                *ctx.local.toggle = true;
                ctx.shared.pwm_ch1.lock(|p| p.enable());
            }

            count = count + 1;
            ctx.shared.serial.lock(|s| s.write(b'a'));
            let period = ctx.shared.period.lock(|p| *p);
            info!("Toggled LED");
            Mono::delay(period).await;
            ctx.shared
                .serial
                .lock(|s| {
                    writeln!(
                        s,
                        "blink period {} uS count {}",
                        (Mono::now() - previous_blink).ticks() / 84,
                        count
                    )
                })
                .unwrap();
            previous_blink = Mono::now();
        }
    }

    #[task(priority = 1, local = [display], shared = [invert])]
    async fn draw_screen(mut ctx: draw_screen::Context, pos: Point) {
        let display = ctx.local.display;
        let inv = ctx.shared.invert.lock(|i| *i);

        if inv {
            let _ = display.set_invert(true);
        } else {
            let _ = display.set_invert(false);
        }
        display.clear_buffer();
        // note that we discard the result of draws, since its not critical if they fail, and we dont want to panic if they do
        if embedded_graphics::primitives::Circle::new(pos, 5)
            .draw_styled(&PrimitiveStyle::with_fill(BinaryColor::On), display)
            .is_err()
        {
            warn!("Failed to draw circle");
        }
        if display.flush().is_err() {
            warn!("Failed to flush display");
        }
    }

    #[task(binds = EXTI15_10, priority = 3, local = [btn, pressed:u32 = 0], shared = [invert, serial])]
    fn on_button_press(mut ctx: on_button_press::Context) {
        let btn = ctx.local.btn;
        if btn.check_interrupt() {
            btn.clear_interrupt_pending_bit();
            info!("Button pressed");
            *ctx.local.pressed += 1;
            ctx.shared.invert.lock(|i| *i = !*i);
            if let Err(_e) = ctx
                .shared
                .serial
                .lock(|s| writeln!(s, "btn pressed {} times", ctx.local.pressed))
            {
                warn!("Failed to write to serial");
            }
        }
    }

    #[task(binds = USART2, priority = 3, local = [heapless_string : heapless::String<32> = heapless::String::new()], shared = [serial, period, pwm_ch1])]
    fn on_uart(mut ctx: on_uart::Context) {
        let mut serial = ctx.shared.serial;
        if let Ok(byte) = serial.lock(|s| s.read()) {
            info!("Received byte: {}", byte);
            ctx.local.heapless_string.push(byte as char).ok();
        }
        if ctx.local.heapless_string.ends_with('\n') {
            let command = ctx.local.heapless_string.trim();
            warn!("Received command: {}", command);
            if let Some(freq_str) = command.strip_prefix("freq: ") {
                if let Ok(freq) = freq_str.parse::<u64>() {
                    info!("Setting frequency to {}", freq);
                    ctx.shared.period.lock(|p| *p = freq.micros());
                } else {
                    warn!("Invalid frequency: {}", freq_str);
                }
            } else if let Some(duty_str) = command.strip_prefix("duty: ") {
                if let Ok(duty) = duty_str.parse::<u64>() {
                    info!("Setting duty cycle to {}", duty);
                    ctx.shared.pwm_ch1.lock(|p| {
                        let max_duty = p.get_max_duty() as u64;
                        let duty = (duty * max_duty) / 100;
                        p.set_duty(duty as u16);
                    });
                } else {
                    warn!("Invalid duty cycle: {}", duty_str);
                }
            } else {
                warn!("Unknown command: {}", command);
            }
            ctx.local.heapless_string.clear();
        }
    }
}
