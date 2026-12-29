//! A coverage-guided fuzzer for programs that keep state. Each input meets
//! the guest as it was at the point: the machine is rewound in place between
//! two inputs. The other ways to come back are there to be compared with it.
#[cfg(target_arch = "x86_64")]
mod campaign;
#[cfg(target_arch = "x86_64")]
mod engine;
#[cfg(target_arch = "x86_64")]
mod exits;
#[cfg(target_arch = "x86_64")]
mod frames;

#[cfg(target_arch = "x86_64")]
fn main() -> anyhow::Result<()> {
    campaign::main()
}

#[cfg(not(target_arch = "x86_64"))]
fn main() {
    eprintln!("virtax-fuzz runs on x86-64 only, as the rewind does");
    std::process::exit(1);
}
