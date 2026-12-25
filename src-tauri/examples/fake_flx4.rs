//! Dev tool: pretend to be a DDJ-FLX4 via a virtual CoreMIDI port.
//!   cargo run --example fake_flx4 -- "90 0B 7F" "90 0B 00"
#[cfg(unix)]
use midir::os::unix::VirtualOutput;
#[cfg(unix)]
use midir::MidiOutput;
#[cfg(unix)]
use std::{thread::sleep, time::Duration};

#[cfg(not(unix))]
fn main() {
    eprintln!("fake_flx4 needs a unix virtual MIDI port");
}

#[cfg(unix)]
fn main() {
    let out = MidiOutput::new("fake-flx4").unwrap();
    let mut port = out.create_virtual("DDJ-FLX4 (virtual)").unwrap();
    println!("virtual DDJ-FLX4 up; waiting for Waddle to connect…");
    sleep(Duration::from_secs(4));
    for arg in std::env::args().skip(1) {
        if let Some(ms) = arg.strip_prefix("wait:") {
            sleep(Duration::from_millis(ms.parse().unwrap()));
            continue;
        }
        let bytes: Vec<u8> = arg.split_whitespace().map(|h| u8::from_str_radix(h, 16).unwrap()).collect();
        port.send(&bytes).unwrap();
        println!("sent {arg}");
        sleep(Duration::from_millis(150));
    }
    sleep(Duration::from_secs(1));
}
