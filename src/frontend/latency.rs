use std::io::{self, BufRead, Write};
use std::time::{Duration, Instant};

const WARMUP: usize = 20;
const SAMPLES: usize = 200;
const READY: &str = "PIBBLE_LATENCY_READY";

pub struct Benchmark {
    expected: String,
    sent: Option<Instant>,
    received: Option<Instant>,
    deadline: Instant,
    completed: usize,
    round_trips: Vec<Duration>,
    presented: Vec<Duration>,
}

impl Benchmark {
    pub fn new() -> Self {
        Self {
            expected: READY.into(),
            sent: None,
            received: None,
            deadline: Instant::now() + Duration::from_secs(10),
            completed: 0,
            round_trips: Vec::with_capacity(SAMPLES),
            presented: Vec::with_capacity(SAMPLES),
        }
    }

    pub fn timed_out(&self) -> bool {
        Instant::now() >= self.deadline
    }

    pub fn observe(&mut self, text: &str) {
        if self.received.is_none() && text.contains(&self.expected) {
            self.received = Some(Instant::now());
        }
    }

    /// Call only after presenting a frame containing the observed response.
    pub fn after_present(&mut self) -> Option<String> {
        let received = self.received.take()?;
        if let Some(sent) = self.sent.take() {
            if self.completed >= WARMUP {
                self.round_trips.push(received.duration_since(sent));
                self.presented.push(sent.elapsed());
            }
            self.completed += 1;
        }
        if self.finished() {
            return None;
        }
        let token = format!("{:06}", self.completed);
        self.expected = format!("PIBBLE_LATENCY_{token}");
        self.deadline = Instant::now() + Duration::from_secs(10);
        self.sent = Some(Instant::now());
        Some(format!("{token}\n"))
    }

    pub fn finished(&self) -> bool {
        self.presented.len() == SAMPLES
    }

    pub fn report(&self) {
        println!("Pibble PTY latency — {SAMPLES} samples after {WARMUP} warmup samples");
        for (label, samples) in [
            ("PTY response processed", &self.round_trips),
            ("Echo frame presented", &self.presented),
        ] {
            let mut sorted = samples.clone();
            sorted.sort_unstable();
            println!(
                "{label}: median {:.3} ms, p95 {:.3} ms, max {:.3} ms",
                percentile(&sorted, 50),
                percentile(&sorted, 95),
                sorted.last().unwrap().as_secs_f64() * 1000.0
            );
        }
        println!("Measured from PTY input queueing through present(). Physical keyboard and display scanout are excluded. Direct PTY, without tmux.");
    }
}

fn percentile(sorted: &[Duration], percent: usize) -> f64 {
    sorted[(sorted.len() * percent).div_ceil(100).saturating_sub(1)].as_secs_f64() * 1000.0
}

/// The benchmark child uses a raw PTY so only its response can satisfy a probe.
pub fn echo() -> io::Result<()> {
    let mut termios = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: stdin is the PTY slave, and tcgetattr initializes termios on success.
    if unsafe { libc::tcgetattr(0, termios.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: initialized above, used only for this dedicated child process.
    let mut termios = unsafe { termios.assume_init() };
    unsafe { libc::cfmakeraw(&mut termios) };
    if unsafe { libc::tcsetattr(0, libc::TCSANOW, &termios) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut output = io::stdout().lock();
    write!(output, "\x1b[2J\x1b[H{READY}")?;
    output.flush()?;
    for line in io::stdin().lock().lines() {
        write!(output, "\x1b[2J\x1b[HPIBBLE_LATENCY_{}", line?)?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_response_and_discards_warmup() {
        let mut benchmark = Benchmark::new();
        assert!(benchmark.after_present().is_none());
        benchmark.observe(READY);
        assert_eq!(benchmark.after_present().as_deref(), Some("000000\n"));
        benchmark.observe("unrelated output");
        assert!(benchmark.after_present().is_none());
        for _ in 0..WARMUP + SAMPLES {
            let expected = benchmark.expected.clone();
            benchmark.observe(&expected);
            benchmark.after_present();
        }
        assert!(benchmark.finished());
        assert_eq!(benchmark.round_trips.len(), SAMPLES);
        assert_eq!(
            percentile(&[Duration::from_millis(1), Duration::from_millis(2)], 95),
            2.0
        );
    }
}
