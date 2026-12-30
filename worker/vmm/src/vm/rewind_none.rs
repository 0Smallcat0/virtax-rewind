//! Going back to a point on an architecture it is not written for: a machine
//! is captured as ever, and refuses to go back.
use std::sync::Arc;

use virtax_machine::Machine;

use super::{Vm, memory, saved, serial};
use crate::fitting::Boot;

pub struct Back;

impl Back {
    pub(super) fn of(_: Arc<memory::Giver>, _: serial::Output) -> Self {
        Self
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Disks {
    Here,
    Served,
    ServedOnTheWay,
}

#[derive(Default, Debug)]
pub struct Times {
    pub pages: u64,
}

pub struct Other {
    pub state: saved::State,
    pub memory: virtax_host_module::MemoryName,
    pub runs: Vec<(u64, u64)>,
}

impl Vm {
    pub fn keep_point(&self, _: &str, _: &saved::State, _: &Machine) {}

    pub fn keep_points(&self, _: &[String]) {}

    pub fn check_rewind(
        &self,
        _: &str,
        _: &[String],
        _: Option<&Other>,
        _: &Machine,
        _: bool,
    ) -> anyhow::Result<()> {
        anyhow::bail!("a machine goes back to a point on x86-64 hosts only")
    }

    pub fn go_back(
        &self,
        _: &str,
        _: &[String],
        _: Option<&Other>,
        _: &Boot,
    ) -> anyhow::Result<Times> {
        anyhow::bail!("a machine goes back to a point on x86-64 hosts only")
    }
}
