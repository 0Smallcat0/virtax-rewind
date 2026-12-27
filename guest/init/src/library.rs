use std::ffi::c_void;
use std::os::fd::RawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use prost::Message;
use tokio::sync::{Notify, watch};
use tonic::{Code, Request, Response, Status};
use tracing_subscriber::EnvFilter;
use virtax_init_proto::init::root_server::{self, RootServer};
use virtax_init_proto::init::{
    NoSuchLibrary, NotALibrary, ReplaceAnswer, ReplaceRequest, WhichAnswer, WhichRequest,
};

use crate::abi::{self, Bytes, Ended, Loading};
use crate::channel;
use crate::handoff::Handoff;
use crate::machine::Machine;

const GRACE: Duration = Duration::from_secs(2);
const FRAME: u32 = 256 * 1024;

pub struct Root {
    listener: RawFd,
    stop: RawFd,
    library: String,
    handoff: Vec<u8>,
    hooks: Hooks,
}

#[derive(Clone, Copy)]
struct Hooks {
    context: *mut c_void,
    replace: unsafe extern "C" fn(*mut c_void, Bytes) -> std::ffi::c_uint,
    hand_off: unsafe extern "C" fn(*mut c_void, Bytes),
}

// SAFETY: the root's context guards what it holds with locks, so its callbacks may be called from any thread.
unsafe impl Send for Hooks {}
// SAFETY: as above.
unsafe impl Sync for Hooks {}

impl Hooks {
    fn replace(&self, library: &str) -> Loading {
        // SAFETY: the context is the root's, valid while the library runs; the name lives across the call.
        Loading::from_code(unsafe { (self.replace)(self.context, Bytes::of(library.as_bytes())) })
    }

    fn hand_off(&self, handoff: &[u8]) {
        // SAFETY: the context is the root's, valid while the library runs; the bytes live across the call.
        unsafe { (self.hand_off)(self.context, Bytes::of(handoff)) }
    }
}

impl Root {
    /// # Safety
    ///
    /// The bytes `root` points to are readable for the length of this call.
    pub unsafe fn from_abi(root: &abi::Root) -> Self {
        // SAFETY: the caller promises both byte ranges are readable.
        let (library, handoff) = unsafe { (root.library.read(), root.handoff.read()) };
        Self {
            listener: root.listener,
            stop: root.stop,
            library: String::from_utf8_lossy(library).into_owned(),
            handoff: handoff.to_vec(),
            hooks: Hooks {
                context: root.context,
                replace: root.replace,
                hand_off: root.hand_off,
            },
        }
    }
}

pub fn run(root: Root) -> Ended {
    logs();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::error!(%error, "cannot start the library's runtime");
            return Ended::Ended;
        }
    };
    let (ended, handoff) = runtime.block_on(serve(&root));
    root.hooks.hand_off(&handoff.encode_to_vec());
    runtime.shutdown_timeout(GRACE);
    ended
}

fn logs() {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    let _ = tracing_subscriber::registry()
        .with(EnvFilter::try_from_env("VIRTAX_LOG").unwrap_or_else(|_| EnvFilter::new("info")))
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(crate::kmsg::Kmsg)
                .with_ansi(false)
                .without_time()
                .with_target(false),
        )
        .try_init();
}

async fn serve(root: &Root) -> (Ended, Handoff) {
    let handoff = Handoff::decode(root.handoff.as_slice()).unwrap_or_else(|error| {
        tracing::warn!(%error, "the previous library's handoff is unreadable; starting afresh");
        Handoff::default()
    });
    let machine = Machine::resume(handoff);
    match crate::nets::loopback() {
        Ok(()) => tracing::info!("the loopback is up"),
        Err(error) => tracing::warn!(%error, "cannot bring the loopback up"),
    }
    crate::comeback::start();
    let listening = tokio::spawn(crate::comeback::listen());
    let onlining = tokio::spawn(crate::processors::online());
    let fitting = tokio::spawn(Arc::clone(&machine).fit());
    let replacing = Arc::new(Notify::new());
    let next_takes = Arc::new(AtomicBool::new(false));
    let swap = Swap {
        library: root.library.clone(),
        hooks: root.hooks,
        replacing: Arc::clone(&replacing),
        next_takes: Arc::clone(&next_takes),
    };
    let (ending, ended) = watch::channel(None::<Ended>);
    let incoming = match channel::incoming(root.listener) {
        Ok(incoming) => incoming,
        Err(error) => {
            tracing::error!(%error, "cannot take connections");
            return (Ended::Ended, machine.hand_off(true).await);
        }
    };
    let shutdown = {
        let mut ended = ended.clone();
        async move {
            let _ = ended.wait_for(Option::is_some).await;
        }
    };
    let server = tonic::transport::Server::builder()
        .max_frame_size(FRAME)
        .add_service(RootServer::new(swap))
        // A caller's stream it cancelled is not ended (rules/grpc `cut`): a
        // write it cancels leaves the file as it was.
        .add_service(crate::passed::CutIsFailure(machine.service()))
        .add_service(crate::passed::CutIsFailure({
            let machine = Arc::clone(&machine);
            crate::files::Files::new(move || machine.place()).server()
        }))
        .serve_with_incoming_shutdown(incoming, shutdown);
    let told = async {
        let reason = tokio::select! {
            () = stopped(root.stop) => Ended::Ended,
            () = replacing.notified() => Ended::Replace,
        };
        let _ = ending.send(Some(reason));
        tokio::time::sleep(GRACE).await;
    };
    tokio::select! {
        served = server => if let Err(error) = served {
            tracing::error!(%error, "cannot serve");
        },
        () = told => tracing::warn!("calls still open after the grace period; dropping them"),
    }
    listening.abort();
    onlining.abort();
    fitting.abort();
    let reason = ended.borrow().unwrap_or(Ended::Ended);
    // The library itself starts again after any end but a replace; a
    // replace hands the kept commands only to a library that takes them.
    let takes = reason != Ended::Replace || next_takes.load(Ordering::Relaxed);
    (reason, machine.hand_off(takes).await)
}

/// Whether the library of this name, which the root has just loaded into
/// this process, carries [`abi::TAKES_KEPT_EXECS`]: found among the loaded
/// objects by its file's name, and looked up there without loading anything.
fn takes_kept_execs(library: &str) -> bool {
    use libloading::os::unix::{Library, RTLD_NOW};
    let Some(path) = loaded(library) else {
        return false;
    };
    // SAFETY: RTLD_NOLOAD loads nothing: it opens an object loaded already,
    // whose initialisers have run.
    let Ok(next) = (unsafe { Library::open(Some(&path), RTLD_NOW | libc::RTLD_NOLOAD) }) else {
        return false;
    };
    // SAFETY: the mark is a byte, read as nothing but its address here.
    unsafe { next.get::<*const u8>(abi::TAKES_KEPT_EXECS) }.is_ok()
}

/// The path the loaded object whose file is `name` was loaded from.
fn loaded(name: &str) -> Option<std::ffi::OsString> {
    unsafe extern "C" fn each(
        info: *mut libc::dl_phdr_info,
        _: libc::size_t,
        found: *mut c_void,
    ) -> libc::c_int {
        // SAFETY: the loader passes a valid info for the call, and `found`
        // is the pair passed below.
        let (info, found) = unsafe {
            (
                &*info,
                &mut *found.cast::<(&str, Option<std::ffi::OsString>)>(),
            )
        };
        if info.dlpi_name.is_null() {
            return 0;
        }
        // SAFETY: a loaded object's name is a string the loader holds.
        let path = unsafe { std::ffi::CStr::from_ptr(info.dlpi_name) };
        let path = std::path::Path::new(std::ffi::OsStr::from_bytes(path.to_bytes()));
        if path.file_name().is_some_and(|file| file == found.0) {
            found.1 = Some(path.as_os_str().to_owned());
            return 1;
        }
        0
    }
    use std::os::unix::ffi::OsStrExt;
    let mut found: (&str, Option<std::ffi::OsString>) = (name, None);
    // SAFETY: `each` reads only what the loader passes and writes `found`,
    // which outlives the call.
    unsafe { libc::dl_iterate_phdr(Some(each), (&raw mut found).cast()) };
    found.1
}

async fn stopped(stop: RawFd) {
    match channel::watch(stop) {
        Ok(stop) => match stop.readable().await {
            Ok(_) => {}
            Err(error) => {
                tracing::error!(%error, "cannot wait to be stopped");
                std::future::pending::<()>().await;
            }
        },
        Err(error) => {
            tracing::error!(%error, "cannot wait to be stopped");
            std::future::pending::<()>().await;
        }
    }
}

struct Swap {
    library: String,
    hooks: Hooks,
    replacing: Arc<Notify>,
    /// Whether the library the root loaded for the last replace takes the
    /// kept commands.
    next_takes: Arc<AtomicBool>,
}

#[tonic::async_trait]
impl root_server::Root for Swap {
    async fn which(&self, _: Request<WhichRequest>) -> Result<Response<WhichAnswer>, Status> {
        Ok(Response::new(WhichAnswer {
            library: self.library.clone(),
        }))
    }

    async fn replace(
        &self,
        request: Request<ReplaceRequest>,
    ) -> Result<Response<ReplaceAnswer>, Status> {
        let library = request.into_inner().library;
        match tokio::task::block_in_place(|| self.hooks.replace(&library)) {
            Loading::Loaded => {
                let takes = takes_kept_execs(&library);
                if !takes {
                    tracing::warn!(%library, "the next library does not take kept commands: they end with this one");
                }
                self.next_takes.store(takes, Ordering::Relaxed);
                self.replacing.notify_one();
                Ok(Response::new(ReplaceAnswer { library }))
            }
            Loading::NoSuchLibrary => Err(virtax_guest_program::failure(
                Code::NotFound,
                "the machine's assets have no library of this name",
                "virtax.init.NoSuchLibrary",
                &NoSuchLibrary { library },
            )),
            Loading::NotALibrary => Err(virtax_guest_program::failure(
                Code::InvalidArgument,
                "the file of this name is not a library this root can load",
                "virtax.init.NotALibrary",
                &NotALibrary { library },
            )),
        }
    }
}
