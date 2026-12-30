use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use clap::{Parser, ValueEnum};
use virtax_vmm::vm::rewind::fuzz::{Crash, Ended, Guest, Rig, Took, Way};

use crate::engine::{Corpus, Rng, Seen, Shape};
use crate::exits::{Exits, Sum, is_fault};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Reset {
    /// Rewind the machine in place.
    Rewind,
    /// Rewind only after an input that wrote to the target's data.
    Lazy,
    /// Start another machine from the point.
    Start,
    /// Leave the guest as the last input left it.
    Keep,
    /// Run each input both by a rewind and in a started machine, and fail if
    /// the two ever differ in one counter or one byte of memory.
    Compare,
    /// The same with the rewinds of `lazy`.
    CompareLazy,
    /// Run each input in two started machines: how often a guest differs from
    /// itself, without a rewind.
    CompareStart,
    /// Run each file of `--seeds` once, from the point, and say how it ended.
    Replay,
    /// The same, each file in a machine started for it.
    ReplayStart,
}

#[derive(Parser)]
struct Flags {
    /// The guest, an ELF file built with rewind-ci/fuzz/kit.c, or a Linux
    /// kernel with rewind-ci/fuzz/linux/fuzz.c in it.
    #[arg(long)]
    guest: PathBuf,
    /// The guest's memory in MiB.
    #[arg(long, default_value_t = 8)]
    memory: u64,
    /// The guest is a Linux kernel, started with this command line. Its clock
    /// goes on, so a comparison looks at the answers and the counters only.
    #[arg(long)]
    linux: Option<String>,
    #[arg(long, value_enum, default_value = "rewind")]
    reset: Reset,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Stop after this many executions.
    #[arg(long, default_value_t = u64::MAX)]
    executions: u64,
    /// Stop after this many seconds.
    #[arg(long, default_value_t = 60)]
    seconds: u64,
    /// Stop at the first crash that an input causes by itself.
    #[arg(long)]
    until_crash: bool,
    /// Ignore the counters: change only the seeds.
    #[arg(long)]
    blind: bool,
    /// A directory of inputs to begin with; eight zeros without one.
    #[arg(long)]
    seeds: Option<PathBuf>,
    /// A directory of inputs the guest runs, in the order of their names,
    /// before the point is taken.
    #[arg(long)]
    before: Option<PathBuf>,
    /// A file with one word on each line, in hexadecimal.
    #[arg(long)]
    words: Option<PathBuf>,
    /// The inputs are frames of a network, each after a head of two bytes.
    #[arg(long)]
    frames: bool,
    /// An input keeps the length of the one it is made from.
    #[arg(long)]
    same_length: bool,
    /// How long an input may run in a guest that was rewound; in a machine
    /// started for it five times that.
    #[arg(long, default_value_t = 200)]
    patience_ms: u64,
    /// Over how many inputs at most the pages the guest writes are gathered,
    /// before they are asked for and kept.
    #[arg(long, default_value_t = 1024)]
    gather: u32,
    /// Say how far it is twice a second, for one who watches.
    #[arg(long)]
    say: bool,
    /// Where the corpus, the crashes and the times go.
    #[arg(long)]
    out: PathBuf,
    /// Count the guests' exits to KVM and time them (needs the kernel's
    /// tracing, and costs every exit a little).
    #[arg(long)]
    exits: bool,
    /// How many executions to write the times of.
    #[arg(long, default_value_t = 5_000)]
    rows: u64,
}

fn paths(directory: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut paths = std::fs::read_dir(directory)
        .with_context(|| format!("cannot read {}", directory.display()))?
        .map(|entry| Ok(entry?.path()))
        .collect::<anyhow::Result<Vec<_>>>()?;
    paths.sort();
    Ok(paths)
}

fn files(directory: &Path) -> anyhow::Result<Vec<Vec<u8>>> {
    paths(directory)?
        .iter()
        .map(|path| std::fs::read(path).with_context(|| format!("cannot read {}", path.display())))
        .collect()
}

fn words(file: &Path) -> anyhow::Result<Vec<Vec<u8>>> {
    let byte = |pair: &[u8]| -> anyhow::Result<u8> {
        Ok(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?)
    };
    std::fs::read_to_string(file)?
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| line.as_bytes().chunks(2).map(byte).collect())
        .collect()
}

/// Where a crash happened: two inputs that crash the target at one place
/// count as one crash. The caller counts too: a copy is often made for it.
type Place = (u64, u64, Option<u64>);

fn place(crash: &Crash) -> Place {
    (crash.vector, crash.rip, crash.trace.first().copied())
}

struct Found {
    execution: u64,
    after: Duration,
    /// Whether the input crashes the target from the point as well, at the
    /// same place. Taken as so when the guest came back to it before.
    real: bool,
    input: Vec<u8>,
}

/// The time spent in each part of an execution, over all of them. Each part
/// has a clock of its own, so that what none of them saw can be told.
#[derive(Default)]
struct Spent {
    choose: Duration,
    back: Duration,
    run: Duration,
    read: Duration,
    clear: Duration,
    /// To look at what the input reached and to write it down; and, when the
    /// guest never goes back, to try a crash again from the point.
    judge: Duration,
    /// The part of `run` that went by waiting for inputs that hung.
    hung: Duration,
    /// The most that an input took which came to its end.
    longest: Duration,
}

/// How far a campaign is.
#[derive(Clone, Copy)]
struct Far {
    executions: u64,
    took: Duration,
    hangs: u64,
    hung: Duration,
}

impl Far {
    fn per_second(self) -> f64 {
        self.executions as f64 / self.took.as_secs_f64()
    }

    /// The same without the inputs that hung and the time they were waited
    /// for: how long that is was chosen, and longer for a started machine.
    fn ended_per_second(self) -> f64 {
        let took = self.took.saturating_sub(self.hung).as_secs_f64();
        (self.executions - self.hangs) as f64 / took
    }
}

/// A rate is told of these first seconds as well as of the whole campaign:
/// the longer it goes on, the more its inputs make the target do.
const FIRST: Duration = Duration::from_secs(10);

struct Campaign {
    flags: Flags,
    rig: Rig,
    seen: Seen,
    /// What the inputs reached that did not come to their end. How far such
    /// an input gets is the clock's doing, so it must not decide which inputs
    /// come after it: a seed stands for the same inputs every time.
    hung: Seen,
    corpus: Corpus,
    crashes: BTreeMap<Place, Found>,
    /// How many inputs crashed a target only because of those before them.
    false_crashes: u64,
    hangs: u64,
    executions: u64,
    began: Instant,
    rows: std::io::BufWriter<std::fs::File>,
    spent: Spent,
    /// How far it was after `FIRST`.
    first: Option<Far>,
    /// How far it was, once a second.
    progress: std::io::BufWriter<std::fs::File>,
    seconds: u64,
    /// What every input so far did, in one number, and that number after every
    /// thousandth: two campaigns of one seed that agree in it ran the same
    /// inputs, and each had the same counters and the same end in both.
    trail: u64,
    trails: std::io::BufWriter<std::fs::File>,
    /// When it last said how far it is (`--say`).
    said: Duration,
    pages: u64,
    copied: u64,
    /// How often the guest was rewound, for an input or to try one again.
    rewinds: u64,
}

pub fn main() -> anyhow::Result<()> {
    let flags = Flags::parse();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let _entered = runtime.enter();
    let before = flags
        .before
        .as_deref()
        .map_or_else(|| Ok(Vec::new()), files)?;
    let seeds = flags
        .seeds
        .as_deref()
        .map_or_else(|| Ok(vec![vec![0; 8]]), files)?;
    ensure!(!seeds.is_empty(), "no seeds");
    let words = flags
        .words
        .as_deref()
        .map_or_else(|| Ok(Vec::new()), words)?;
    std::fs::create_dir_all(&flags.out)?;
    let kernel = std::fs::canonicalize(&flags.guest)
        .with_context(|| format!("no guest at {}", flags.guest.display()))?;
    let guest = Guest {
        kernel: kernel.into(),
        command_line: flags.linux.clone().unwrap_or_default(),
        memory: flags.memory << 20,
        exact: flags.linux.is_none(),
    };
    let rig = Rig::new(
        guest,
        flags.gather,
        &before,
        Duration::from_millis(flags.patience_ms),
        runtime.handle().clone(),
    )?;
    let mut rows = std::io::BufWriter::new(std::fs::File::create(flags.out.join("times.csv"))?);
    writeln!(
        rows,
        "execution,back_ns,run_ns,read_ns,clear_ns,pause_ns,memory_ns,devices_ns,processors_ns,resume_ns,pages,copied"
    )?;
    let mut progress = std::fs::File::create(flags.out.join("progress.csv"))?;
    writeln!(progress, "seconds,executions,edges,corpus")?;
    let mut trails = std::fs::File::create(flags.out.join("trail.csv"))?;
    writeln!(trails, "executions,trail")?;
    let most = rig.most();
    let shape = match (flags.frames, flags.same_length) {
        (true, _) => Shape::Frames,
        (false, true) => Shape::Length,
        (false, false) => Shape::None,
    };
    let mut campaign = Campaign {
        flags,
        rig,
        seen: Seen::default(),
        hung: Seen::default(),
        corpus: Corpus::new(seeds, words, most, shape),
        crashes: BTreeMap::new(),
        false_crashes: 0,
        hangs: 0,
        executions: 0,
        began: Instant::now(),
        rows,
        spent: Spent::default(),
        first: None,
        progress: std::io::BufWriter::new(progress),
        seconds: 0,
        trail: 0,
        trails: std::io::BufWriter::new(trails),
        said: Duration::ZERO,
        pages: 0,
        copied: 0,
        rewinds: 0,
    };
    match campaign.flags.reset {
        Reset::Replay => campaign.replay(Way::Rewind)?,
        Reset::ReplayStart => campaign.replay(Way::Start)?,
        Reset::Compare => campaign.compare(Way::Rewind)?,
        Reset::CompareLazy => campaign.compare(Way::Lazy)?,
        Reset::CompareStart => campaign.compare(Way::Start)?,
        Reset::Lazy => campaign.run(Way::Lazy)?,
        Reset::Rewind => campaign.run(Way::Rewind)?,
        Reset::Start => campaign.run(Way::Start)?,
        Reset::Keep => campaign.run(Way::Keep)?,
    }
    campaign.rows.flush()?;
    campaign.progress.flush()?;
    campaign.trails.flush()?;
    campaign.rig.close()
}

impl Campaign {
    fn over(&self) -> bool {
        self.executions >= self.flags.executions
            || self.began.elapsed() >= Duration::from_secs(self.flags.seconds)
            || (self.flags.until_crash && self.crashes.values().any(|found| found.real))
    }

    /// The seeds as they are first, then inputs made from the corpus.
    fn input(&self, rng: &mut Rng, seeds: usize) -> Vec<u8> {
        usize::try_from(self.executions)
            .ok()
            .filter(|at| *at < seeds)
            .and_then(|at| self.corpus.inputs.get(at).cloned())
            .unwrap_or_else(|| self.corpus.next(rng))
    }

    fn run(&mut self, way: Way) -> anyhow::Result<()> {
        let mut rng = Rng::new(self.flags.seed);
        let seeds = self.corpus.inputs.len();
        let exits = self.flags.exits.then(Exits::watch).transpose()?;
        self.began = Instant::now();
        while !self.over() {
            let choosing = Instant::now();
            let input = self.input(&mut rng, seeds);
            self.spent.choose += choosing.elapsed();
            let ran = self.rig.run(way, &input);
            if let Err(error) = &ran {
                self.keep_file("lost", &input)?;
                println!(
                    "lost execution={} hangs={} seconds={:.3} {error:#}",
                    self.executions,
                    self.hangs,
                    self.began.elapsed().as_secs_f64()
                );
            }
            let (ended, took) = ran?;
            let judging = Instant::now();
            self.executions += 1;
            self.count(&took, &ended)?;
            self.follow(&ended)?;
            let seen = match ended {
                Ended::Hang => &mut self.hung,
                Ended::Done | Ended::Crash(_) => &mut self.seen,
            };
            let news = seen.add(self.rig.coverage());
            match ended {
                Ended::Done => {
                    if news && !self.flags.blind {
                        self.corpus.inputs.push(input);
                    }
                }
                Ended::Hang => {
                    if news {
                        self.keep_file("hang", &input)?;
                    }
                }
                Ended::Crash(crash) => self.crashed(way, crash, input)?,
            }
            self.spent.judge += judging.elapsed();
        }
        let took = self.began.elapsed();
        let left = exits.map(|exits| exits.by_reason()).transpose()?;
        let hidden = match way {
            Way::Keep => self.hidden()?,
            Way::Rewind | Way::Lazy | Way::Start => 0,
        };
        let again = self.again()?;
        self.report(took, hidden, again, left)
    }

    /// How many of the crashes come again, each input in a machine started for
    /// it that has run no other. The clock of the campaign has stopped.
    fn again(&mut self) -> anyhow::Result<usize> {
        let mut came_again = 0;
        for (place, found) in self.crashes.iter().filter(|(_, found)| found.real) {
            let (ended, _) = self.rig.run(Way::Start, &found.input)?;
            let same = matches!(ended, Ended::Crash(crash) if self::place(&crash) == *place);
            println!("again execution={} same={same}", found.execution);
            came_again += usize::from(same);
        }
        Ok(came_again)
    }

    fn follow(&mut self, ended: &Ended) -> anyhow::Result<()> {
        let end = match ended {
            Ended::Done => 0,
            Ended::Hang => 1,
            Ended::Crash(crash) => crash.rip,
        };
        // How far an input got that did not come to its end is the clock's doing.
        let counters = match ended {
            Ended::Hang => &[],
            Ended::Done | Ended::Crash(_) => self.rig.coverage(),
        };
        let mix = |trail: u64, word: u64| {
            (trail.rotate_left(5) ^ word).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        };
        self.trail = mix(self.trail, end);
        for word in counters.chunks(8) {
            let mut bytes = [0; 8];
            bytes[..word.len()].copy_from_slice(word);
            self.trail = mix(self.trail, u64::from_le_bytes(bytes));
        }
        if self.executions.is_multiple_of(1_000) {
            writeln!(self.trails, "{},{:016x}", self.executions, self.trail)?;
        }
        Ok(())
    }

    fn crashed(&mut self, way: Way, crash: Crash, input: Vec<u8>) -> anyhow::Result<()> {
        let place = place(&crash);
        if self.crashes.get(&place).is_some_and(|found| found.real) {
            return Ok(());
        }
        let after = self.began.elapsed();
        let real = match way {
            Way::Rewind | Way::Lazy | Way::Start => true,
            Way::Keep => {
                let (ended, _) = self.rig.run(Way::Rewind, &input)?;
                self.rewinds += 1;
                // It would go on with what this input left, not as it begins
                // after a crash.
                self.rig.begin_again();
                matches!(ended, Ended::Crash(again) if self::place(&again) == place)
            }
        };
        self.false_crashes += u64::from(!real);
        if !real && self.crashes.contains_key(&place) {
            return Ok(());
        }
        println!(
            "crash real={real} execution={} seconds={:.3} vector={} error={:#x} rip={:#x} address={:#x} trace={:x?} words={:?} input={}",
            self.executions,
            after.as_secs_f64(),
            crash.vector,
            crash.error,
            crash.rip,
            crash.address,
            crash.trace,
            crash.words,
            input
                .iter()
                .take(48)
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        self.keep_file(if real { "crash" } else { "false" }, &input)?;
        let found = Found {
            execution: self.executions,
            after,
            real,
            input,
        };
        self.crashes.insert(place, found);
        Ok(())
    }

    /// How many inputs of the corpus, each of which ran without a crash,
    /// crash the target when it is as it was at the point.
    fn hidden(&mut self) -> anyhow::Result<usize> {
        let mut hidden = 0;
        for input in std::mem::take(&mut self.corpus.inputs) {
            let (ended, _) = self.rig.run(Way::Rewind, &input)?;
            hidden += usize::from(matches!(ended, Ended::Crash(_)));
            self.corpus.inputs.push(input);
        }
        Ok(hidden)
    }

    fn keep_file(&self, kind: &str, input: &[u8]) -> anyhow::Result<()> {
        let name = format!("{kind}-{}", self.executions);
        std::fs::write(self.flags.out.join(name), input)?;
        Ok(())
    }

    fn count(&mut self, took: &Took, ended: &Ended) -> anyhow::Result<()> {
        self.spent.back += took.back;
        self.spent.run += took.run;
        self.spent.read += took.read;
        self.spent.clear += took.clear;
        if *ended == Ended::Hang {
            self.hangs += 1;
            self.spent.hung += took.run;
        } else {
            self.spent.longest = self.spent.longest.max(took.run);
        }
        let elapsed = self.began.elapsed();
        if elapsed >= FIRST && self.first.is_none() {
            self.first = Some(self.far(elapsed));
        }
        if elapsed.as_secs() >= self.seconds {
            self.seconds = elapsed.as_secs() + 1;
            writeln!(
                self.progress,
                "{:.3},{},{},{}",
                elapsed.as_secs_f64(),
                self.executions,
                self.seen.edges(),
                self.corpus.inputs.len()
            )?;
        }
        if self.flags.say && elapsed >= self.said + Duration::from_millis(500) {
            self.said = elapsed;
            println!(
                "{:7.1} s  {:7} inputs  {:4.0} a second  {:4} edges",
                elapsed.as_secs_f64(),
                self.executions,
                self.executions as f64 / elapsed.as_secs_f64(),
                self.seen.edges()
            );
        }
        let none = Default::default();
        let parts = took.rewind.as_ref().unwrap_or(&none);
        self.pages += parts.pages;
        self.copied += parts.copied;
        self.rewinds += u64::from(took.rewind.is_some());
        if self.executions > self.flags.rows {
            return Ok(());
        }
        writeln!(
            self.rows,
            "{},{},{},{},{},{},{},{},{},{},{},{}",
            self.executions,
            took.back.as_nanos(),
            took.run.as_nanos(),
            took.read.as_nanos(),
            took.clear.as_nanos(),
            parts.pause.as_nanos(),
            parts.memory.as_nanos(),
            parts.devices.as_nanos(),
            parts.processors.as_nanos(),
            parts.resume.as_nanos(),
            parts.pages,
            parts.copied
        )?;
        Ok(())
    }

    fn far(&self, took: Duration) -> Far {
        Far {
            executions: self.executions,
            took,
            hangs: self.hangs,
            hung: self.spent.hung,
        }
    }

    /// The parts of the mean input: `choose`, `back`, `run` (`faults` and
    /// `guest` of it), `read`, `clear` and `judge`. The campaign by the number
    /// of its inputs has a clock of its own; `rest` is what it saw beside them.
    fn report(
        &self,
        took: Duration,
        hidden: usize,
        again: usize,
        left: Option<BTreeMap<u32, Sum>>,
    ) -> anyhow::Result<()> {
        let real = self.crashes.values().filter(|found| found.real);
        let crashes = real.clone().count();
        let first = real.min_by_key(|found| found.execution);
        let false_ones = self.crashes.values().filter(|found| !found.real);
        let each = |sum: f64| sum / self.executions.max(1) as f64;
        let mean = |sum: Duration| each(sum.as_secs_f64() * 1e6);
        let spent = &self.spent;
        let parts = spent.choose + spent.back + spent.run + spent.read + spent.clear + spent.judge;
        let whole = self.far(took);
        let begin = self.first.unwrap_or(whole);
        let mut faults = Sum::default();
        let mut exits = 0;
        for (why, sum) in left.iter().flatten() {
            println!(
                "exits why={why:#x} times={:.2} us={:.2}",
                each(sum.times as f64),
                each(sum.ns as f64 / 1e3)
            );
            exits += sum.times;
            if is_fault(*why) {
                faults.times += sum.times;
                faults.ns += sum.ns;
            }
        }
        let counted = |value: f64| match left {
            Some(_) => format!("{value:.1}"),
            None => "none".to_owned(),
        };
        println!(
            "campaign reset={} blind={} seed={} executions={} seconds={:.3} per_second={:.0} found_execution={} found_seconds={} first_seconds={:.1} first_per_second={:.0} false_places={} false_crashes={} hidden={hidden} hangs={} hung_seconds={:.3} ended_per_second={:.0} first_ended_per_second={:.0} crashes={crashes} came_again={again} rewinds={} edges={} of={} corpus={} back_us={:.1} run_us={:.1} faults_us={} guest_us={} read_us={:.1} clear_us={:.1} choose_us={:.1} judge_us={:.1} rest_us={:.1} faults={} exits={} longest_us={:.0} pages={:.1} copied={:.1}",
            self.flags
                .reset
                .to_possible_value()
                .map(|value| value.get_name().to_owned())
                .unwrap_or_default(),
            self.flags.blind,
            self.flags.seed,
            self.executions,
            took.as_secs_f64(),
            whole.per_second(),
            first.map_or_else(|| "none".into(), |found| found.execution.to_string()),
            first.map_or_else(
                || "none".into(),
                |found| format!("{:.3}", found.after.as_secs_f64())
            ),
            begin.took.as_secs_f64(),
            begin.per_second(),
            false_ones.count(),
            self.false_crashes,
            self.hangs,
            spent.hung.as_secs_f64(),
            whole.ended_per_second(),
            begin.ended_per_second(),
            self.rewinds,
            self.seen.edges(),
            self.rig.coverage().len(),
            self.corpus.inputs.len(),
            mean(spent.back),
            mean(spent.run),
            counted(each(faults.ns as f64 / 1e3)),
            counted(mean(spent.run) - each(faults.ns as f64 / 1e3)),
            mean(spent.read),
            mean(spent.clear),
            mean(spent.choose),
            mean(spent.judge),
            each((took.as_secs_f64() - parts.as_secs_f64()) * 1e6),
            counted(each(faults.times as f64)),
            counted(each(exits as f64)),
            spent.longest.as_secs_f64() * 1e6,
            each(self.pages as f64),
            each(self.copied as f64),
        );
        let corpus = self.flags.out.join("corpus");
        std::fs::create_dir_all(&corpus)?;
        for (at, input) in self.corpus.inputs.iter().enumerate() {
            std::fs::write(corpus.join(format!("{at:06}")), input)?;
        }
        let mut places = std::fs::File::create(self.flags.out.join("edges.txt"))?;
        for (place, taken) in self.rig.places()?.iter().zip(self.seen.taken()) {
            writeln!(places, "{} {place:#x}", u8::from(taken))?;
        }
        Ok(())
    }

    fn replay(&mut self, way: Way) -> anyhow::Result<()> {
        let directory = self.flags.seeds.as_deref();
        for path in paths(directory.context("--reset replay needs --seeds")?)? {
            let (ended, _) = self.rig.run(way, &std::fs::read(&path)?)?;
            let name = path.file_name().unwrap_or_default().display();
            match ended {
                Ended::Done => println!("replay file={name} ended=done"),
                Ended::Hang => println!("replay file={name} ended=hang"),
                Ended::Crash(crash) => println!(
                    "replay file={name} ended=crash vector={} rip={:#x} address={:#x} trace={:x?} words={:?}",
                    crash.vector, crash.rip, crash.address, crash.trace, crash.words
                ),
            }
        }
        Ok(())
    }

    fn compare(&mut self, way: Way) -> anyhow::Result<()> {
        let mut rng = Rng::new(self.flags.seed);
        let seeds = self.corpus.inputs.len();
        let (mut different, mut kept) = (0, 0u64);
        while !self.over() {
            let input = self.input(&mut rng, seeds);
            let compared = self.rig.differ(way, &input)?;
            self.executions += 1;
            kept += u64::from(compared.kept);
            if let Some(difference) = compared.difference {
                different += 1;
                println!("execution {}: {difference}", self.executions);
                self.keep_file("differs", &input)?;
            }
            if self.seen.add(self.rig.coverage()) {
                self.corpus.inputs.push(input);
            }
        }
        println!(
            "compared way={way:?} executions={} without_rewind={kept} edges={} different={different}",
            self.executions,
            self.seen.edges()
        );
        ensure!(
            different == 0 || way == Way::Start,
            "{different} inputs did not do the same in a started machine"
        );
        Ok(())
    }
}
