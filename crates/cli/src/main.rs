//! Test tool for the engine. Prints numbers only; never saves the picture.
//!
//!   phone-cli stats [seconds]          fps, bitrate, keyframes, audio packets
//!   phone-cli button home|lock|volup|voldown|mute
//!   phone-cli swipe left|right
//!   phone-cli type "text"
//!   phone-cli tap X Y                  normalised 0..1, (0,0) top-left
//!   phone-cli wifi-pair                pair over USB for later Wi-Fi use
//!   phone-cli ddi                      developer services and installed disk image/cryptex
//!   phone-cli watch [seconds]          lock/screen notifications and fps
//!
//! Put `--wifi` first to run any command over Wi-Fi instead of USB.

use std::time::{Duration, Instant};

use phone_engine::{Button, Command, Engine, Event, State, SwipeDir, TouchPhase, Transport};

fn usage() -> ! {
    eprintln!("usage: phone-cli [--wifi] stats [secs] | button home|lock|volup|voldown|mute | swipe left|right | type TEXT | tap X Y | wifi-pair");
    std::process::exit(2)
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let wifi = args.first().is_some_and(|a| a == "--wifi");
    if wifi {
        args.remove(0);
    }
    let Some(cmd) = args.first().map(String::as_str) else { usage() };
    let pairing = phone_engine::default_wifi_pairing_path();

    if cmd == "ddi" {
        match phone_engine::diagnose(&pairing) {
            Ok(r) => print!("{r}"),
            Err(e) => println!("diagnose failed: {e}"),
        }
        return;
    }

    if cmd == "wifi-pair" {
        let t = Instant::now();
        match phone_engine::pair_wifi(&pairing) {
            Ok(name) => println!("paired {name:?} for Wi-Fi in {:.2}s; saved {}", t.elapsed().as_secs_f32(), pairing.display()),
            Err(e) => println!("pairing failed: {e}"),
        }
        return;
    }

    let engine = Engine::start_with(if wifi { Transport::Wifi(pairing) } else { Transport::Usb });
    let t0 = Instant::now();
    // Wait for streaming (or give up after 20 s).
    loop {
        match engine.recv_timeout(Duration::from_millis(200)) {
            Some(Event::State(s)) => {
                println!("[{:>5.2}s] state {s:?}", t0.elapsed().as_secs_f32());
                if s == State::Streaming {
                    break;
                }
            }
            Some(Event::Device(d)) => println!("[{:>5.2}s] device {:?} {} iOS {}", t0.elapsed().as_secs_f32(), d.name, d.product_type, d.ios_version),
            Some(Event::Error(e)) => println!("[{:>5.2}s] error {e}", t0.elapsed().as_secs_f32()),
            _ => {}
        }
        if t0.elapsed() > Duration::from_secs(20) {
            println!("gave up: not streaming after 20 s");
            return;
        }
    }

    let run_for = |secs: u64| {
        let end = Instant::now() + Duration::from_secs(secs);
        let mut first_frame: Option<f32> = None;
        let mut per_sec = Vec::new();
        while Instant::now() < end {
            match engine.recv_timeout(Duration::from_millis(100)) {
                Some(Event::Video { .. }) if first_frame.is_none() => first_frame = Some(t0.elapsed().as_secs_f32()),
                Some(Event::Stats(s)) => per_sec.push((s.fps, s.video_kbps, s.keyframes, s.audio_packets)),
                Some(Event::Error(e)) => println!("error {e}"),
                Some(Event::State(s)) => println!("state {s:?}"),
                _ => {}
            }
        }
        if let Some(f) = first_frame {
            println!("first frame at {f:.2}s after start");
        }
        per_sec
    };

    match cmd {
        "stats" => {
            let secs = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10);
            let per = run_for(secs);
            let fps: Vec<u32> = per.iter().map(|p| p.0).collect();
            println!("fps per second: {fps:?}");
            println!("kbps per second: {:?}", per.iter().map(|p| p.1).collect::<Vec<_>>());
            println!("keyframes: {}, audio packets/s: {:?}", per.iter().map(|p| p.2).sum::<u32>(), per.iter().map(|p| p.3).collect::<Vec<_>>());
        }
        "watch" => {
            let secs = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(60u64);
            let end = Instant::now() + Duration::from_secs(secs);
            println!("watching for {secs}s: lock, unlock, turn the screen off and on");
            while Instant::now() < end {
                match engine.recv_timeout(Duration::from_millis(100)) {
                    Some(Event::Notice(n)) => println!("[{:>6.2}s] notice {n}", t0.elapsed().as_secs_f32()),
                    Some(Event::Locked(l)) => println!("[{:>6.2}s] => {}", t0.elapsed().as_secs_f32(), if l { "LOCKED" } else { "UNLOCKED" }),
                    Some(Event::Stats(s)) => println!("[{:>6.2}s] fps {} rx {} quiet {}ms", t0.elapsed().as_secs_f32(), s.fps, s.rx_packets, s.quiet_ms),
                    Some(Event::Stalled(s)) => println!("[{:>6.2}s] stalled {s}", t0.elapsed().as_secs_f32()),
                    Some(Event::State(s)) => println!("[{:>6.2}s] state {s:?}", t0.elapsed().as_secs_f32()),
                    Some(Event::Error(e)) => println!("[{:>6.2}s] error {e}", t0.elapsed().as_secs_f32()),
                    _ => {}
                }
            }
        }
        "button" => {
            let b = match args.get(1).map(String::as_str) {
                Some("home") => Button::Home,
                Some("lock") => Button::Lock,
                Some("volup") => Button::VolumeUp,
                Some("voldown") => Button::VolumeDown,
                Some("mute") => Button::Mute,
                _ => usage(),
            };
            engine.send(Command::Button(b));
            run_for(2);
            println!("sent {b:?}");
        }
        "swipe" => {
            let d = match args.get(1).map(String::as_str) {
                Some("left") => SwipeDir::Left,
                Some("right") => SwipeDir::Right,
                _ => usage(),
            };
            engine.send(Command::Swipe(d));
            run_for(2);
            println!("sent swipe {d:?}");
        }
        "type" => {
            let text = args.get(1).cloned().unwrap_or_else(|| usage());
            engine.send(Command::Type(text.clone()));
            run_for(2 + text.len() as u64 / 20);
            println!("typed {} chars", text.len());
        }
        "tap" => {
            let x: f32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or_else(|| usage());
            let y: f32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or_else(|| usage());
            engine.send(Command::Touch { phase: TouchPhase::Down, x, y });
            std::thread::sleep(Duration::from_millis(60));
            engine.send(Command::Touch { phase: TouchPhase::Up, x, y });
            run_for(1);
            println!("tapped {x},{y}");
        }
        _ => usage(),
    }
}
