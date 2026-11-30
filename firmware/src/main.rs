#![no_std]
#![no_main]

use arduino_hal::hal::port::{PD3, PD5, PD6};
use arduino_hal::port::{Pin, mode::PwmOutput};
use arduino_hal::simple_pwm::{IntoPwmPin, Prescaler, Timer0Pwm, Timer2Pwm};
use arduino_hal::prelude::*;
use panic_halt as _;

/// Fading time between colors, in milliseconds.
const DELAY_TIME: u32 = 3000;

enum Color {
    Red,
    Yellow,
    Green
}

/// Each field's type says which physical pin it is (PD6 = D6, etc.)
/// and which timer drives its PWM.
struct RGBPins {
    red: Pin<PwmOutput<Timer0Pwm>, PD6>,   // D6
    green: Pin<PwmOutput<Timer0Pwm>, PD5>, // D5
    blue: Pin<PwmOutput<Timer2Pwm>, PD3>,  // D3
}

fn set_color(pins: &mut RGBPins, color: Color) {
    match color {
        Color::Red => {
            pins.red.set_duty(255);
            pins.green.set_duty(0);
            pins.blue.set_duty(0);
        }
        Color::Yellow => {
            pins.red.set_duty(255);
            pins.green.set_duty(255);
            pins.blue.set_duty(255);
        }
        Color::Green => {
            pins.red.set_duty(0);
            pins.green.set_duty(255);
            pins.blue.set_duty(0);
        }
    }
}

#[arduino_hal::entry]
fn main() -> ! {
    let dp = arduino_hal::Peripherals::take().unwrap();
    let pins = arduino_hal::pins!(dp);

    let mut serial = arduino_hal::default_serial!(dp, pins, 57600);
    ufmt::uwriteln!(&mut serial, "booted\r").unwrap_infallible();

    // On the Uno, PWM ("analogWrite") is driven by hardware timers:
    //   D5 and D6 -> Timer0
    //   D3        -> Timer2
    let timer0 = Timer0Pwm::new(dp.TC0, Prescaler::Prescale64);
    let timer2 = Timer2Pwm::new(dp.TC2, Prescaler::Prescale64);

    // Equivalent of pinMode(..., OUTPUT) + enabling PWM on each pin.
    let mut blue = pins.d3.into_output().into_pwm(&timer2);
    let mut green = pins.d5.into_output().into_pwm(&timer0);
    let mut red = pins.d6.into_output().into_pwm(&timer0);

    blue.enable();
    green.enable();
    red.enable();

    let mut rgb_pins = RGBPins {
        red,
        green,
        blue,
    };

    loop {
        match serial.read_byte() {
            b'\n' | b'\r' => (),
            b'r' => {
                ufmt::uwriteln!(&mut serial, "Setting red!\r").unwrap_infallible();
                set_color(&mut rgb_pins, Color::Red);
            }
            b'y' => {
                ufmt::uwriteln!(&mut serial, "Setting yellow!\r").unwrap_infallible();
                set_color(&mut rgb_pins, Color::Yellow);
            }
            b'g' => {
                ufmt::uwriteln!(&mut serial, "Setting green!\r").unwrap_infallible();
                set_color(&mut rgb_pins, Color::Green);
            }
            byte => {
                ufmt::uwriteln!(&mut serial, "received other byte:{}\r", byte).unwrap_infallible();
            }
        }
    }
}
