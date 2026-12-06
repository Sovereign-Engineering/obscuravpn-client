mod auto_connect;
mod autostart;
mod debug_bundle;
mod error;
mod exit_list_watch;
mod file_manager;
mod fix;
mod gtk_gui;
mod status;
mod status_watch;
mod systemd;
mod tray;
mod webview;
mod webview_cmd;

use camino::Utf8PathBuf;
use clap::{Parser, Subcommand};
use debug_bundle::GuiDebugBundler;
use exit_list_watch::GuiExitListWatch;
use gtk_gui::run_gtk_app;
use nix::fcntl::{Flock, FlockArg};
use obscuravpn_client::linux::ui::{ui_config_dir, ui_log_dir};
use obscuravpn_client::logging::{self, LogPersistence};
use obscuravpn_client::ui_config::UiConfigHandle;
use obscuravpn_client::version::release_version;
use status_watch::GuiStatusWatch;
use std::marker::PhantomData;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::process::ExitCode;
use std::sync::Arc;
use tray::spawn_tray;

#[derive(Parser)]
#[command(name = "obscura-gui", version = release_version())]
struct GuiArgs {
    #[arg(long, help = "Use in autostart entries")]
    xdg_autostart: bool,
    #[arg(hide = true)]
    urls: Vec<String>,
    #[command(subcommand)]
    command: Option<GuiCommand>,
}

#[derive(Subcommand)]
enum GuiCommand {
    #[command(hide = true)]
    Version,
    #[command(hide = true)]
    RunGui,
}

/// Proof of running on the main thread. Neither Send nor Sync, so it cannot leave the thread it was created on.
#[derive(Clone, Copy)]
pub(crate) struct MainThreadToken {
    _not_send_sync: PhantomData<*const ()>,
}

static_assertions::assert_not_impl_any!(MainThreadToken: Send, Sync);

impl MainThreadToken {
    /// Must only be called on the main thread.
    fn assert() -> Self {
        Self { _not_send_sync: PhantomData }
    }
}

pub(crate) enum GtkAppFinished {
    Exit(ExitCode),
    Restart,
}

fn main() -> ExitCode {
    let main_thread = MainThreadToken::assert();
    let runtime = tokio::runtime::Runtime::new().expect("failed to initialize tokio runtime");
    let _runtime_guard = runtime.enter();

    let GuiArgs { xdg_autostart: _, urls, command } = GuiArgs::parse();
    let command = command.unwrap_or(GuiCommand::RunGui);
    let (_log_lock, _log_persistence, log_dir) = command.init_logging();

    match command {
        GuiCommand::Version => {
            println!("{}", release_version());
            ExitCode::SUCCESS
        }
        GuiCommand::RunGui => run_gui(main_thread, log_dir, urls),
    }
}

impl GuiCommand {
    fn init_logging(&self) -> (Option<Flock<std::fs::File>>, Option<LogPersistence>, Option<Utf8PathBuf>) {
        let persistence = match self {
            GuiCommand::RunGui => true,
            GuiCommand::Version => false,
        };
        let mut log_dir = None;
        if persistence && let Some(dir) = ui_log_dir() {
            if let Err(error) = std::fs::create_dir_all(&dir) {
                eprintln!("failed to create log dir {dir}: {error}");
            }
            log_dir = Some(dir);
        }

        let mut log_lock = None;
        if let Some(dir) = &log_dir {
            match std::fs::File::open(dir) {
                // An already held lock means another GUI instance is running. GTK uniqueness handling will activate it and this one exits.
                Ok(file) => match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
                    Ok(lock) => log_lock = Some(lock),
                    Err((_, errno)) => eprintln!("not persisting logs, log dir {dir} is locked: {errno}"),
                },
                Err(error) => eprintln!("failed to open log dir {dir} for locking: {error}"),
            }
        }

        let persist_dir = if log_lock.is_some() { log_dir.as_deref() } else { None };
        let log_persistence = logging::init(tracing_subscriber::fmt::Layer::default().with_writer(std::io::stderr), persist_dir);
        (log_lock, log_persistence, log_dir)
    }
}

fn run_gui(main_thread: MainThreadToken, log_dir: Option<Utf8PathBuf>, urls: Vec<String>) -> ExitCode {
    let debug_bundler = Arc::new(GuiDebugBundler::new(log_dir));
    let ui_config = Arc::new(UiConfigHandle::load(ui_config_dir()));
    let (gui_status, tray_receiver) = tokio::runtime::Handle::current().block_on(async {
        let gui_status = GuiStatusWatch::watch(debug_bundler.subscribe(), ui_config.get().color_scheme).await;
        let exit_list = GuiExitListWatch::watch().await;
        let tray_receiver = spawn_tray(gui_status.clone(), exit_list).await;
        (gui_status, tray_receiver)
    });

    match run_gtk_app(main_thread, gui_status, tray_receiver, debug_bundler, urls, ui_config) {
        GtkAppFinished::Exit(exit_code) => exit_code,
        GtkAppFinished::Restart => restart(),
    }
}

fn restart() -> ExitCode {
    let Some(invocation_path) = argv0() else {
        tracing::error!(message_id = "qL8vBn3W", "cannot restart GUI without argv[0]");
        return ExitCode::FAILURE;
    };
    tracing::info!(message_id = "Vt3mHs8B", ?invocation_path, "restarting GUI");
    let error = Command::new(&invocation_path).exec();
    tracing::error!(message_id = "nK6rYw2P", ?error, "failed to restart GUI: {error}");
    ExitCode::FAILURE
}

pub(crate) fn argv0() -> Option<std::path::PathBuf> {
    std::env::args_os().next().map(std::path::PathBuf::from)
}

pub(crate) async fn current_user_name() -> Option<String> {
    let user = tokio::task::spawn_blocking(|| nix::unistd::User::from_uid(nix::unistd::getuid()))
        .await
        .map_err(|error| tracing::error!(message_id = "bW5nTk8D", %error, "task resolving current user failed"))
        .ok()?
        .map_err(|error| tracing::error!(message_id = "rV2mXs7J", %error, "failed to resolve current user"))
        .ok()?;
    let Some(user) = user else {
        tracing::error!(message_id = "kD9pQf4Y", "current user does not exist");
        return None;
    };
    Some(user.name)
}
