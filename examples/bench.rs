//! Phase 1.1 benchmark harness.
//!
//! `bench cpu` — headless CPU timings for feed/snapshot/group-runs/all_text
//! under representative workloads. No display needed.
//!
//! `bench frames [cache|nocache]` — GTK probe widget under a real (virtual)
//! display: continuously damages and repaints, counts `after-paint`
//! callbacks over 3 s. On Xvfb there is no vsync or presentation feedback,
//! so this measures pipeline throughput (snapshot + paint CPU), NOT
//! display presentation latency. Presentation-timestamp counts are printed
//! so the caveat is data, not just prose.

use pibble::render::group_runs;
use pibble::terminal::new_pibble_engine;
use std::time::{Duration, Instant};

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn cpu_bench() {
    // 1. Scrolling simple lines: feed 1 line + snapshot + group all rows.
    for (label, make_line) in [("scroll_simple", 0u8), ("unicode_heavy", 1u8)] {
        let mut t = new_pibble_engine(80, 24, 20_000);
        for i in 0..1000 {
            let _ = t.feed(format!("{i:06} git status {}\r\n", "x".repeat(40)).as_bytes());
        }
        let iters = 300;
        let mut sink = 0usize;
        let start = Instant::now();
        for i in 0..iters {
            let line = if make_line == 0 {
                format!("{i:06} plain scrolling output abcdefghijklmnopqrstuvwxyz\r\n")
            } else {
                format!("{i:06} café 世界 😀 é こんにちは 한글 עברית text\r\n")
            };
            let _ = t.feed(line.as_bytes());
            let snap = t.snapshot(0);
            for row in &snap.lines {
                for run in group_runs(row) {
                    sink += run.text.len();
                }
            }
        }
        let el = start.elapsed();
        println!(
            "cpu workload={label} iters={iters} total_ms={:.2} per_iter_ms={:.3} sink={sink}",
            ms(el),
            ms(el) / iters as f64
        );
    }

    // 2. Large scrollback: feed cost, then projection costs at 20k lines.
    let mut t = new_pibble_engine(80, 24, 20_000);
    let start = Instant::now();
    for i in 0..100_000 {
        let _ =
            t.feed(format!("{i:06} sustained output abcdefghijklmnopqrstuvwxyz\r\n").as_bytes());
    }
    println!(
        "cpu workload=feed_100k_lines total_ms={:.2} history={}",
        ms(start.elapsed()),
        t.history_size()
    );
    let measure = |label: &str, iters: usize, mut f: Box<dyn FnMut() -> usize>| {
        let mut sink = 0usize;
        let start = Instant::now();
        for _ in 0..iters {
            sink += f();
        }
        println!(
            "cpu workload={label} iters={iters} per_iter_ms={:.3} sink={sink}",
            ms(start.elapsed()) / iters as f64
        );
    };
    measure(
        "snapshot_live_20k",
        50,
        Box::new(|| t.snapshot(0).lines.len()),
    );
    measure(
        "snapshot_scrolled_20k",
        50,
        Box::new(|| t.snapshot(10_000).lines.len()),
    );
    measure("all_text_20k", 20, Box::new(|| t.all_text().len()));
    measure("total_chars_20k", 50, Box::new(|| t.total_chars()));

    // 3. Resize storm while output arrives.
    let mut t = new_pibble_engine(80, 24, 20_000);
    let start = Instant::now();
    let mut sink = 0usize;
    for i in 0..200 {
        let (c, r) = if i % 2 == 0 {
            (40u16, 10u16)
        } else {
            (120u16, 40u16)
        };
        t.resize(c, r);
        let _ = t.feed(format!("storm line {i} with some text to reflow around\r\n").as_bytes());
        let snap = t.snapshot(0);
        for row in &snap.lines {
            sink += group_runs(row).len();
        }
    }
    println!(
        "cpu workload=resize_storm iters=200 total_ms={:.2} per_iter_ms={:.3} sink={sink}",
        ms(start.elapsed()),
        ms(start.elapsed()) / 200.0
    );
}

// ---- frames mode: probe widget painting real snapshots ----

mod frames {
    use gtk4::glib;
    use gtk4::prelude::*;
    use gtk4::subclass::prelude::*;
    use pibble::render::{self, LayoutCache};
    use pibble::terminal::{new_pibble_engine, TerminalEngine};
    use std::cell::{Cell, RefCell};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    pub struct Stats {
        pub paints: usize,
        pub intervals_ms: Vec<f64>,
        pub presentations: usize,
        last: Option<Instant>,
    }

    pub struct ProbeImp {
        state: RefCell<Box<dyn TerminalEngine>>,
        font: gtk4::pango::FontDescription,
        cell: RefCell<(f64, f64)>,
        cache: RefCell<LayoutCache>,
        use_cache: bool,
        frame: Cell<usize>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ProbeImp {
        const NAME: &'static str = "PibbleBenchProbe";
        type Type = Probe;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for ProbeImp {}

    impl WidgetImpl for ProbeImp {
        fn snapshot(&self, gtk_snapshot: &gtk4::Snapshot) {
            let frame = self.frame.get();
            self.frame.set(frame + 1);
            let mut cache = self.cache.borrow_mut();
            let mut state = self.state.borrow_mut();
            let glyph = if frame.is_multiple_of(3) {
                "café 世界 😀 é こんにちは"
            } else {
                "plain scrolling output"
            };
            let _ =
                state.feed(format!("{frame:06} {glyph} abcdefghijklmnopqrstuvwxyz\r\n").as_bytes());
            let snap = state.snapshot(0);
            let widget = self.obj().clone().upcast::<gtk4::Widget>();
            let (mut cw, mut ch) = *self.cell.borrow();
            if cw == 0.0 {
                let m = render::measure_cell(&widget, &self.font);
                cw = m.0;
                ch = m.1;
                *self.cell.borrow_mut() = m;
            }
            render::paint(
                gtk_snapshot,
                &widget,
                &snap,
                &self.font,
                cw,
                ch,
                None,
                false,
                true,
                self.use_cache.then_some(&mut *cache),
            );
        }

        fn measure(&self, orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let _ = orientation;
            (760, 480, 760, 480)
        }
    }

    glib::wrapper! {
        pub struct Probe(ObjectSubclass<ProbeImp>) @extends gtk4::Widget, gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
    }

    pub fn run(use_cache: bool) {
        let app = gtk4::Application::new(
            Some("org.pibble.BenchFrames"),
            gtk4::gio::ApplicationFlags::empty(),
        );
        let stats = Arc::new(Mutex::new(Stats {
            paints: 0,
            intervals_ms: Vec::new(),
            presentations: 0,
            last: None,
        }));
        app.connect_activate(move |app| {
            let window = gtk4::ApplicationWindow::new(app);
            window.set_title(Some("Pibble Bench"));
            let probe: Probe = glib::Object::new();
            {
                let imp = probe.imp();
                *imp.state.borrow_mut() = new_pibble_engine(80, 24, 20_000);
                // Replace imp fields that Object::new defaulted: font/cache usage
                // are already initialised in default via `new` below; cell starts 0.
            }
            // Direct paint-loop timing (isolates layout shaping from the
            // frame clock): 200 paints of a Unicode-heavy snapshot.
            {
                let imp = probe.imp();
                let snap = imp.state.borrow().snapshot(0);
                let widget = probe.clone().upcast::<gtk4::Widget>();
                let font = imp.font.clone();
                let (cw, ch) = render::measure_cell(&widget, &font);
                let start = Instant::now();
                for _ in 0..200 {
                    let snapshot = gtk4::Snapshot::new();
                    let mut cache = imp.cache.borrow_mut();
                    render::paint(
                        &snapshot,
                        &widget,
                        &snap,
                        &font,
                        cw,
                        ch,
                        None,
                        false,
                        true,
                        use_cache.then_some(&mut *cache),
                    );
                }
                println!(
                    "paint mode={} paints=200 per_paint_ms={:.3}",
                    if use_cache { "cache" } else { "nocache" },
                    start.elapsed().as_secs_f64() * 1000.0 / 200.0
                );
            }
            window.set_child(Some(probe.upcast_ref::<gtk4::Widget>()));
            window.set_layout_manager(Some(gtk4::BinLayout::new()));
            window.set_default_size(760, 480);
            window.present();

            let stats_q = Arc::clone(&stats);
            if let Some(clock) = window.frame_clock() {
                let stats_c = Arc::clone(&stats);
                clock.connect_after_paint(move |clock| {
                    let mut st = stats_c.lock().unwrap();
                    let now = Instant::now();
                    if let Some(last) = st.last {
                        st.intervals_ms.push(now.duration_since(last).as_secs_f64() * 1000.0);
                    }
                    st.last = Some(now);
                    st.paints += 1;
                    if let Some(timings) = clock.timings(clock.frame_counter() - 1) {
                        if timings.presentation_time() > 0 {
                            st.presentations += 1;
                        }
                    }
                });
            }
            let probe_q = probe.clone();
            glib::timeout_add_local(Duration::from_millis(1), move || {
                probe_q.queue_draw();
                glib::ControlFlow::Continue
            });
            let stats_t = Arc::clone(&stats_q);
            let app_t = app.clone();
            glib::timeout_add_local(Duration::from_millis(3000), move || {
                let st = stats_t.lock().unwrap();
                let mut iv = st.intervals_ms.clone();
                iv.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let p50 = if iv.is_empty() { 0.0 } else { iv[iv.len() / 2] };
                let p95 = if iv.is_empty() { 0.0 } else { iv[(iv.len() as f64 * 0.95) as usize].min(*iv.last().unwrap()) };
                println!(
                    "frames mode={} paints={} seconds=3 fps={:.1} interval_p50_ms={:.3} interval_p95_ms={:.3} presentations={}",
                    if use_cache { "cache" } else { "nocache" },
                    st.paints,
                    st.paints as f64 / 3.0,
                    p50,
                    p95,
                    st.presentations
                );
                app_t.quit();
                glib::ControlFlow::Break
            });
        });
        // ProbeImp construction hook: glib Object::new uses Default; we set
        // fields after creation in activate (state replaced there).
        app.run_with_args::<&str>(&[]);
    }

    impl Default for ProbeImp {
        fn default() -> Self {
            Self {
                state: RefCell::new(new_pibble_engine(80, 24, 20_000)),
                font: gtk4::pango::FontDescription::from_string("Monospace 11"),
                cell: RefCell::new((0.0, 0.0)),
                cache: RefCell::new(LayoutCache::default()),
                use_cache: std::env::var_os("PIBBLE_BENCH_NOCACHE").is_none(),
                frame: Cell::new(0),
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("cpu") => cpu_bench(),
        Some("frames") => {
            let mode = args.get(2).map(|s| s.as_str()).unwrap_or("cache");
            if mode == "nocache" {
                std::env::set_var("PIBBLE_BENCH_NOCACHE", "1");
            }
            frames::run(mode != "nocache");
        }
        _ => {
            eprintln!("usage: bench cpu | bench frames [cache|nocache]");
            std::process::exit(2);
        }
    }
}
