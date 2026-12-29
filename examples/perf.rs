//! Measures the editor without a window: CPU time per frame and memory. Run with `make bench`.

#![expect(clippy::unwrap_used, reason = "a failing measurement should just stop")]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use delta_editor::core::settings::Paths;
use delta_editor::ui::{App, Launch};
use egui::{Event, Key, Modifiers, MouseWheelUnit, Pos2, RawInput, Rect, TouchPhase, vec2};

struct Bench {
    ctx: egui::Context,
    app: App,
    started: Instant,
    width: f32,
}

impl Bench {
    fn new(dir: &Path, folder: &Path, file: Option<PathBuf>) -> Self {
        let ctx = egui::Context::default();
        let launch = Launch {
            folder: Some(folder.to_path_buf()),
            files: file.into_iter().map(|f| (f, None)).collect(),
            fresh: false,
            paths: Paths::inside(dir),
        };
        let app = App::new(&ctx, launch);
        Self {
            ctx,
            app,
            started: Instant::now(),
            width: 1600.0,
        }
    }

    /// Runs one frame, up to the triangles that would go to the graphics card.
    fn frame(&mut self, events: Vec<Event>) -> Duration {
        let started = Instant::now();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.width, 1000.0))),
            time: Some(self.started.elapsed().as_secs_f64()),
            focused: true,
            events,
            ..Default::default()
        };
        let out = self.ctx.run_ui(input, |ui| self.app.frame(ui));
        let triangles = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        std::hint::black_box(triangles);
        started.elapsed()
    }

    /// Lets background work finish.
    fn settle(&mut self, time: Duration) {
        let until = Instant::now() + time;
        while Instant::now() < until {
            self.frame(Vec::new());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) -> Duration {
        self.frame(vec![Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }])
    }
}

fn report(what: &str, mut times: Vec<Duration>) {
    times.sort();
    let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize].as_secs_f64() * 1e3;
    println!(
        "{what:34} median {:6.2} ms   p99 {:6.2} ms",
        at(0.5),
        at(0.99)
    );
}

fn memory(what: &str) {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        // Only Linux tells it like this.
        return;
    };
    let field = |name: &str| {
        let line = status.lines().find(|l| l.starts_with(name))?;
        line.split_whitespace().nth(1)?.parse::<u64>().ok()
    };
    let mb = |name| field(name).unwrap_or(0) / 1024;
    println!(
        "{what:34} memory {:4} MB  (peak {} MB)",
        mb("RssAnon:"),
        mb("VmHWM:")
    );
}

fn main() {
    let dir = std::env::temp_dir().join(format!("delta-perf-{}", std::process::id()));
    let project = dir.join("project");
    // A login shell may load anything, which would be measured along with Delta.
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("settings.json"),
        r#"{ "terminal.integrated.shell": "sh" }"#,
    )
    .unwrap();
    for folder in 0..200 {
        let folder = project.join(format!("folder{folder:03}"));
        std::fs::create_dir_all(&folder).unwrap();
        for file in 0..50 {
            std::fs::write(folder.join(format!("file{file}.rs")), "fn main() {}\n").unwrap();
        }
    }
    let mut big = String::new();
    for i in 0..10_000 {
        write!(
            big,
            "/// Number {i}.\npub fn function_{i}(value: &str) -> Option<usize> {{\n    let \
             count = value.len() + {i};\n    (count > 10).then(|| count * 2) // comment\n}}\n\n"
        )
        .unwrap();
    }
    let file = project.join("big.rs");
    std::fs::write(&file, &big).unwrap();
    let small = project.join("small.rs");
    std::fs::write(&small, &big[..6_000]).unwrap();

    let started = Instant::now();
    let mut bench = Bench::new(&dir, &project, Some(small));
    bench.frame(Vec::new());
    println!(
        "{:34} {:.0} ms",
        "first frame",
        started.elapsed().as_secs_f64() * 1e3
    );
    bench.settle(Duration::from_secs(3));
    memory("small file, 10k file folder");
    report(
        "idle frame",
        (0..200).map(|_| bench.frame(Vec::new())).collect(),
    );
    drop(bench);

    let mut bench = Bench::new(&dir, &project, Some(file));
    bench.settle(Duration::from_secs(4));
    memory("60k line file");
    report(
        "idle frame, big file",
        (0..200).map(|_| bench.frame(Vec::new())).collect(),
    );
    bench.key(Key::End, Modifiers::NONE);
    let typed = (0..300).map(|i| {
        let text = if i % 8 == 7 { " " } else { "a" };
        bench.frame(vec![Event::Text(text.into())])
    });
    report("typing at the top", typed.collect());
    let pointer = Event::PointerMoved(Pos2::new(700.0, 500.0));
    bench.frame(vec![pointer]);
    let wheel = |y: f32| Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0.0, y),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    };
    let scrolled = (0..400).map(|_| bench.frame(vec![wheel(-9.0)])).collect();
    report("scrolling", scrolled);
    let jump = bench.key(Key::End, Modifiers::CTRL);
    bench.settle(Duration::from_secs(5));
    println!(
        "{:34} {:.2} ms",
        "jump to the end",
        jump.as_secs_f64() * 1e3
    );
    let typed = (0..200).map(|_| bench.frame(vec![Event::Text("b".into())]));
    report("typing at the end", typed.collect());
    memory("60k line file, all visited");

    let wrap = bench.key(Key::Z, Modifiers::ALT);
    println!(
        "{:34} {:.2} ms",
        "turning on word wrap",
        (wrap + bench.frame(Vec::new())).as_secs_f64() * 1e3
    );
    let typed = (0..200).map(|_| bench.frame(vec![Event::Text("b".into())]));
    report("typing, wrapped", typed.collect());
    let pointer = Event::PointerMoved(Pos2::new(700.0, 500.0));
    bench.frame(vec![pointer]);
    let scrolled = (0..200).map(|_| bench.frame(vec![wheel(9.0)])).collect();
    report("scrolling, wrapped", scrolled);
    let resized = (0..60).map(|i| {
        bench.width = 1600.0 - 10.0 * i as f32;
        bench.frame(Vec::new())
    });
    let resized = resized.collect();
    bench.width = 1600.0;
    report("changing the width, wrapped", resized);
    memory("60k line file, wrapped");
    bench.key(Key::Z, Modifiers::ALT);

    // The integrated terminal under a flood of output.
    let marker = dir.join("done");
    bench.key(Key::Backtick, Modifiers::CTRL);
    bench.settle(Duration::from_millis(1500));
    let line = format!("seq 1 2000000; touch '{}'", marker.display());
    bench.frame(vec![Event::Text(line)]);
    bench.key(Key::Enter, Modifiers::NONE);
    let started = Instant::now();
    let mut frames = Vec::new();
    while !marker.exists() && started.elapsed() < Duration::from_secs(30) {
        frames.push(bench.frame(Vec::new()));
        std::thread::sleep(Duration::from_millis(12));
    }
    println!(
        "{:34} {:.2} s",
        "2M lines in the terminal",
        started.elapsed().as_secs_f64()
    );
    report("frame during the flood", frames);
    memory("after the flood");
    drop(bench);
    std::fs::remove_dir_all(&dir).unwrap();
}
