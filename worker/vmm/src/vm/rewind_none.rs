//! Going back to a point on an architecture it is not written for: a machine
//! is captured as ever, and refuses to go back.
use std::sync::Arc;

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
}

#[derive(Default, Debug)]
pub struct Times {
    pub pages: u64,
}

impl Vm {
    pub fn keep_point(&self, _: &str, _: &saved::State) {}

    pub fn forget_point(&self) {}

    pub fn check_rewind(&self, _: &str) -> anyhow::Result<()> {
        anyhow::bail!("a machine goes back to a point on x86-64 hosts only")
    }

    pub fn go_back(&self, name: &str, _: &Boot) -> anyhow::Result<Times> {
        self.check_rewind(name).map(|()| Times::default())
    }
}
