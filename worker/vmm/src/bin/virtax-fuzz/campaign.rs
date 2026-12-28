use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use clap::{Parser, ValueEnum};
use virtax_vmm::vm::rewind::fuzz::{Crash, Ended, Guest, Rig, Took, Way};

use crate::engine::{Corpus, News, Rng, Seen, Shape};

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
    /// How long an input may run.
    #[arg(long, default_value_t = 500)]
    patience_ms: u64,
    /// Where the corpus, the crashes and the times go.
    #[arg(long)]
    out: PathBuf,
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
    /// same place. Always so when the guest came back to it before.
    real: bool,
    times: u64,
}

struct Campaign {
    flags: Flags,
    rig: Rig,
    seen: Seen,
    corpus: Corpus,
    crashes: BTreeMap<Place, Found>,
    hangs: u64,
    executions: u64,
    began: Instant,
    rows: std::io::BufWriter<std::fs::File>,
    /// The time spent in each part of an execution, over all of them.
    sum: [Duration; 3],
    pages: u64,
    copied: u64,
    /// How often the guest was rewound for an input.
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
        &before,
        Duration::from_millis(flags.patience_ms),
        runtime.handle().clone(),
    )?;
    let mut rows = std::io::BufWriter::new(std::fs::File::create(flags.out.join("times.csv"))?);
    writeln!(
        rows,
        "execution,back_ns,run_ns,clear_ns,pause_ns,memory_ns,devices_ns,processors_ns,resume_ns,pages,copied"
    )?;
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
        corpus: Corpus::new(seeds, words, most, shape),
        crashes: BTreeMap::new(),
        hangs: 0,
        executions: 0,
        began: Instant::now(),
        rows,
        sum: [Duration::ZERO; 3],
        pages: 0,
        copied: 0,
        rewinds: 0,
    };
    match campaign.flags.reset {
        Reset::Replay => campaign.replay()?,
        Reset::Compare => campaign.compare(Way::Rewind)?,
        Reset::CompareLazy => campaign.compare(Way::Lazy)?,
        Reset::CompareStart => campaign.compare(Way::Start)?,
        Reset::Lazy => campaign.run(Way::Lazy)?,
        Reset::Rewind => campaign.run(Way::Rewind)?,
        Reset::Start => campaign.run(Way::Start)?,
        Reset::Keep => campaign.run(Way::Keep)?,
    }
    campaign.rows.flush()?;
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
        self.began = Instant::now();
        while !self.over() {
            let input = self.input(&mut rng, seeds);
            let (ended, took) = self.rig.run(way, &input)?;
            self.executions += 1;
            self.count(&took)?;
            let news = self.seen.add(self.rig.coverage());
            match ended {
                Ended::Done => {
                    if news != News::Nothing && !self.flags.blind {
                        self.corpus.inputs.push(input);
                    }
                }
                Ended::Hang => {
                    self.hangs += 1;
                    if news != News::Nothing {
                        self.keep_file("hang", &input)?;
                    }
                }
                Ended::Crash(crash) => self.crashed(way, crash, &input)?,
            }
        }
        let took = self.began.elapsed();
        let hidden = match way {
            Way::Keep => self.hidden()?,
            Way::Rewind | Way::Lazy | Way::Start => 0,
        };
        self.report(took, hidden)
    }

    fn crashed(&mut self, way: Way, crash: Crash, input: &[u8]) -> anyhow::Result<()> {
        let place = place(&crash);
        if let Some(found) = self.crashes.get_mut(&place) {
            found.times += 1;
            return Ok(());
        }
        let after = self.began.elapsed();
        let real = match way {
            Way::Rewind | Way::Lazy | Way::Start => true,
            Way::Keep => {
                let (ended, _) = self.rig.run(Way::Rewind, input)?;
                matches!(ended, Ended::Crash(again) if self::place(&again) == place)
            }
        };
        let found = Found {
            execution: self.executions,
            after,
            real,
            times: 1,
        };
        println!(
            "crash real={real} execution={} seconds={:.3} vector={} error={:#x} rip={:#x} address={:#x} trace={:x?} words={:?} input={}",
            found.execution,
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
        self.crashes.insert(place, found);
        self.keep_file(if real { "crash" } else { "false" }, input)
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

    fn count(&mut self, took: &Took) -> anyhow::Result<()> {
        for (sum, part) in self.sum.iter_mut().zip([took.back, took.run, took.clear]) {
            *sum += part;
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
            "{},{},{},{},{},{},{},{},{},{},{}",
            self.executions,
            took.back.as_nanos(),
            took.run.as_nanos(),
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

    fn report(&self, took: Duration, hidden: usize) -> anyhow::Result<()> {
        let first = self.crashes.values().filter(|found| found.real);
        let first = first.min_by_key(|found| found.execution);
        let false_ones = self.crashes.values().filter(|found| !found.real);
        let mean = |sum: Duration| sum.as_secs_f64() * 1e6 / self.executions.max(1) as f64;
        println!(
            "campaign reset={} blind={} seed={} executions={} seconds={:.3} per_second={:.0} found_execution={} found_seconds={} false_places={} false_crashes={} hidden={hidden} hangs={} rewinds={} edges={} of={} corpus={} back_us={:.1} run_us={:.1} clear_us={:.1} pages={:.1} copied={:.1}",
            self.flags
                .reset
                .to_possible_value()
                .map(|value| value.get_name().to_owned())
                .unwrap_or_default(),
            self.flags.blind,
            self.flags.seed,
            self.executions,
            took.as_secs_f64(),
            self.executions as f64 / took.as_secs_f64(),
            first.map_or_else(|| "none".into(), |found| found.execution.to_string()),
            first.map_or_else(
                || "none".into(),
                |found| format!("{:.3}", found.after.as_secs_f64())
            ),
            false_ones.clone().count(),
            false_ones.map(|found| found.times).sum::<u64>(),
            self.hangs,
            self.rewinds,
            self.seen.edges(),
            self.rig.coverage().len(),
            self.corpus.inputs.len(),
            mean(self.sum[0]),
            mean(self.sum[1]),
            mean(self.sum[2]),
            self.pages as f64 / self.executions.max(1) as f64,
            self.copied as f64 / self.executions.max(1) as f64,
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

    fn replay(&mut self) -> anyhow::Result<()> {
        let directory = self.flags.seeds.as_deref();
        for path in paths(directory.context("--reset replay needs --seeds")?)? {
            let (ended, _) = self.rig.run(Way::Rewind, &std::fs::read(&path)?)?;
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
        let mut different = 0;
        while !self.over() {
            let input = self.input(&mut rng, seeds);
            let difference = self.rig.differ(way, &input)?;
            self.executions += 1;
            if let Some(difference) = difference {
                different += 1;
                println!("execution {}: {difference}", self.executions);
                self.keep_file("differs", &input)?;
            }
            if self.seen.add(self.rig.coverage()) != News::Nothing {
                self.corpus.inputs.push(input);
            }
        }
        println!(
            "compared way={way:?} executions={} edges={} different={different}",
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
