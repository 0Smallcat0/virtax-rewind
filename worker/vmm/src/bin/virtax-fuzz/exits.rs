//! How often the guests left for KVM, why, and how long each time, as the
//! kernel's own tracing counts it: from every exit to the entry after it.
//! A guest that is brought back pays for it afterwards too, with a fault on
//! each page it no longer has, and that is not to be taken for its own work.
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Context;

const TRACING: &str = "/sys/kernel/tracing";
const NAME: &str = "virtax_fuzz_exit";
/// By processor, for there are as many threads as machines started.
const TRIGGERS: [(&str, &str); 3] = [
    (
        "synthetic/virtax_fuzz_exit",
        "hist:keys=why:vals=hitcount,ns:size=2048",
    ),
    (
        "kvm/kvm_exit",
        "hist:keys=common_cpu:left=common_timestamp:why=exit_reason",
    ),
    (
        "kvm/kvm_entry",
        "hist:keys=common_cpu:ns=common_timestamp-$left:onmatch(kvm.kvm_exit).virtax_fuzz_exit($ns,$why)",
    ),
];

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Sum {
    pub times: u64,
    pub ns: u64,
}

pub struct Exits(());

impl Exits {
    /// Counts from now on.
    pub fn watch() -> anyhow::Result<Self> {
        tell("synthetic_events", &format!("{NAME} u64 ns; u32 why"))?;
        let exits = Self(());
        for (event, trigger) in TRIGGERS {
            tell(&format!("events/{event}/trigger"), trigger)?;
        }
        Ok(exits)
    }

    /// By the processor's number for the reason.
    pub fn by_reason(&self) -> anyhow::Result<BTreeMap<u32, Sum>> {
        let file = path(&format!("events/synthetic/{NAME}/hist"));
        let table = std::fs::read_to_string(&file)
            .with_context(|| format!("cannot read {}", file.display()))?;
        table
            .lines()
            .filter(|line| line.starts_with('{'))
            .map(|line| row(line).with_context(|| format!("not a row: {line}")))
            .collect()
    }
}

impl Drop for Exits {
    fn drop(&mut self) {
        // The other way around: each needs the one before it.
        for (event, trigger) in TRIGGERS.iter().rev() {
            let _ = tell(&format!("events/{event}/trigger"), &format!("!{trigger}"));
        }
        let _ = tell("synthetic_events", &format!("!{NAME}"));
    }
}

/// Whether the guest left for a page it did not have: an EPT violation of
/// Intel's, a nested page fault of AMD's.
pub fn is_fault(why: u32) -> bool {
    matches!(why, 48 | 0x400)
}

fn path(file: &str) -> PathBuf {
    Path::new(TRACING).join(file)
}

fn tell(file: &str, words: &str) -> anyhow::Result<()> {
    let file = path(file);
    std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .and_then(|mut open| open.write_all(format!("{words}\n").as_bytes()))
        .with_context(|| format!("{} does not take {words}", file.display()))
}

/// One row, as in `{ why:         48 } hitcount:       1201  ns:    9000321`.
fn row(line: &str) -> Option<(u32, Sum)> {
    let mut words = line
        .split(|letter: char| letter.is_whitespace() || "{}:".contains(letter))
        .filter(|word| !word.is_empty());
    let mut next = |name: &str| {
        words.find(|word| *word == name)?;
        words.next()?.parse::<u64>().ok()
    };
    let why = u32::try_from(next("why")?).ok()?;
    let sum = Sum {
        times: next("hitcount")?,
        ns: next("ns")?,
    };
    Some((why, sum))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_of_the_kernels_table_is_read() {
        let line = "{ why:         48 } hitcount:       1201  ns:    9000321";
        let sum = Sum {
            times: 1201,
            ns: 9_000_321,
        };
        assert_eq!(row(line), Some((48, sum)));
        assert_eq!(row("{ why: 48 } hitcount: many ns: 1"), None);
    }
}
