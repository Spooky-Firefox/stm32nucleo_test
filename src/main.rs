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
    use defmt::{info, warn};
    use embedded_graphics::{
        pixelcolor::BinaryColor,
        prelude::Point,
        primitives::{PrimitiveStyle, StyledDrawable},
    };
    use ssd1306::prelude::I2CInterface;
    use stm32f4xx_hal::{
        Listen, gpio,
        i2c::Mode,
        pac::TIM3,
        prelude::*,
        rcc::Config,
        serial::{self},
        syscfg::SysCfgExt,
        timer::{C1, PwmChannel},
    };

    use rtic_monotonics::{
        fugit::{TimerDurationU64, TimerInstantU64},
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

        // system configuration
        let mut dp = ctx.device;
        let mut rcc_periph = dp.RCC;
        let mut syscfg = dp.SYSCFG.constrain(&mut rcc_periph);
        let mut rcc = rcc_periph
            .constrain()
            .freeze(Config::hsi().sysclk(84.MHz()));

        // split up and configure the GPIO ports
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

        // create serial interface for debugging and control
        let mut serial = dp
            .USART2
            .serial(
                (gpioa.pa2.into_alternate(), gpioa.pa3.into_alternate()),
                serial::config::Config::default().baudrate(115200.bps()),
                &mut rcc,
            )
            .unwrap();
        // enable interrupts
        serial.listen(serial::Event::RxNotEmpty);
        
        // create pwm channel for led2
        let (_, (pwm_ch1, ..)) = dp.TIM3.pwm_us(100u32.micros(), &mut rcc);
        let mut pwm_ch1: PwmChannel<TIM3, C1> = pwm_ch1.with(led2);
        pwm_ch1.set_duty(pwm_ch1.get_max_duty() / 2);
        pwm_ch1.enable();

        // create i2c interface for display
        let i2c = dp.I2C1.i2c(
            (
                stm32f4xx_hal::gpio::alt::i2c1::Scl::PB8(gpiob.pb8.into_alternate_open_drain()),
                stm32f4xx_hal::gpio::alt::i2c1::Sda::PB9(gpiob.pb9.into_alternate_open_drain()),
            ),
            Mode::fast(1200.kHz(), stm32f4xx_hal::i2c::DutyCycle::Ratio2to1),
            &mut rcc,
        );

        // init display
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
        display.flush().unwrap();

        delay(21_000_000); // Wait for the debugger to attach, around .25 seconds.

        // note that our wfi breaks this, so we only get hte "starting up", but its good enough for now
        // cpu clock is 84mhz
        Mono::start(84_000_000);
        
        // start our periodic tasks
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
            // 1 sec delay as to not spam the logs too much, since wfi is not working
            delay(84_000_000);
        }
    }

    /// this updates the display at 30hz, moving a circle around the screen and bouncing off the edges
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
            // update at ~30hz
            Mono::delay(33u64.millis()).await;
        }
    }
    /// this task toggles the led and pwm channel, and prints the time since the last toggle and the number of blinks to serial
    /// the period of the toggling is controlled by the period shared variable, which can be set via uart commands
    #[task(priority = 2,local = [led], shared = [period, serial, pwm_ch1])]
    async fn blink_led(mut ctx: blink_led::Context) -> ! {
        let mut toggle = false;
        let mut blink_count = 0;
        let mut previous_blink: TimerInstantU64<84_000_000> = Mono::now();
        loop {
            ctx.local.led.toggle();
            // enable or disable the pwm channel based, aka led2 on/off
            info!("Toggling pwm LED2");
            if toggle {
                toggle = false;
                ctx.shared.pwm_ch1.lock(|p| p.disable());
            } else {
                toggle = true;
                ctx.shared.pwm_ch1.lock(|p| p.enable());
            }

            
            info!("Toggling LED");
            let period = ctx.shared.period.lock(|p| *p);
            
            blink_count += 1;

            ctx.shared
            .serial
            .lock(|s| {
                writeln!(
                    s,
                    "blink period {} uS count {}",
                    (Mono::now() - previous_blink).ticks() / 84,
                    blink_count
                )
            })
            .unwrap();
            previous_blink = Mono::now();
            Mono::delay(period).await;
        }
    }

    /// draws a circle at the given position, inverting the display if the invert flag is set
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
        // note that we dont handle error, since its not critical if they fail, and we dont want to panic if they do
        // i do not like that we have to call Debug2Format, but ssd1306 does not implement defmt::Format for its errors
        if let Err(e) =  embedded_graphics::primitives::Circle::new(pos, 5)
            .draw_styled(&PrimitiveStyle::with_fill(BinaryColor::On), display)
        {
            warn!("Failed to draw circle: {:?}", defmt::Debug2Format(&e));
        }
        if let Err(e) = display.flush() {
            warn!("Failed to flush display: {:?}", defmt::Debug2Format(&e));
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

    #[task(binds = USART2, priority = 3, 
        local = [
            heapless_string : heapless::String<32> = heapless::String::new()
        ],
        shared = [
            serial, period, pwm_ch1
            ]
        )]
    fn on_uart(mut ctx: on_uart::Context) {
        let mut serial = ctx.shared.serial;
        let cmd_string = ctx.local.heapless_string;

        while let Ok(byte) = serial.lock(|s| s.read()) {
            info!("Received byte: {}", byte);
            
            if let Err(e) = cmd_string.push(byte as char) {
                warn!("Failed to push byte to command string: {:?}", e);
                continue;
            }
            if !cmd_string.ends_with('\n') {
                continue;
            }

            let command = cmd_string.trim();
            info!("Received command: {}", command);
            if let Some(freq_str) = command.strip_prefix("freq: ") {
                match freq_str.parse::<u64>() {
                    Ok(freq) => {
                        info!("Setting frequency to {}", freq);
                        ctx.shared.period.lock(|p| *p = freq.micros());
                    }
                    Err(e) => {
                        warn!("Invalid frequency: {:?}", defmt::Debug2Format(&e));
                    }
                }
            } else if let Some(duty_str) = command.strip_prefix("duty: ") {
                match duty_str.parse::<u64>() {
                    Ok(duty) => {
                        info!("Setting duty cycle to {}", duty);
                        ctx.shared.pwm_ch1.lock(|p| {
                            let max_duty = p.get_max_duty() as u64;
                            let duty = (duty * max_duty) / 100;
                            p.set_duty(duty as u16);
                        });
                    }
                    Err(e) => {
                        warn!("Invalid duty cycle: {:?}", defmt::Debug2Format(&e));
                    }
                }
            } else {
                warn!("Unknown command: {}", command);
            }
            cmd_string.clear();
        }
    }
}
