//! `uzu`: an mpc-style command line for Uzumaki. The running app plays the part of mpd; this
//! sends one request, prints the reply and exits. The protocol lives in `lib.rs`.

mod args;
mod boot;
mod cache;
mod cli;
mod config;
mod fmt;
mod last;
mod list;
mod run;
mod tui;
#[cfg(windows)]
mod winterm;
#[cfg(test)]
mod config_tests;
#[cfg(test)]
mod tests;

use std::io::{IsTerminal, Write};
use std::path::Path;
use std::time::Duration;
use std::sync::atomic::{AtomicBool, Ordering};

use uzumaki_ctl::{Client, Reply, Request};

use cli::{Command, Invocation};
use run::{Env, Fail, Offline, Term, Timing};

static STOP: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_sigint(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

#[cfg(unix)]
fn install_sigint() {
    // Plain signal(): the handler only sets a flag that `uzu watch` checks every few ms, so it
    // can show the cursor again. SIGTERM too (`kill`), or the terminal keeps a hidden cursor.
    for sig in [libc::SIGINT, libc::SIGTERM] {
        unsafe {
            libc::signal(sig, on_sigint as extern "C" fn(libc::c_int) as libc::sighandler_t);
        }
    }
}

/// Windows: Ctrl+C, Ctrl+Break and the console closing set the same flag.
#[cfg(windows)]
unsafe extern "system" fn on_console_ctrl(_kind: u32) -> windows_sys::Win32::Foundation::BOOL {
    STOP.store(true, Ordering::Relaxed);
    1
}

#[cfg(windows)]
fn install_sigint() {
    // SAFETY: the handler is a plain function that only stores a flag.
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(on_console_ctrl), 1) };
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(real_main(&args));
}

fn real_main(args: &[String]) -> i32 {
    let mut inv = match cli::parse(args) {
        Ok(inv) => inv,
        Err(msg) => return report(Fail::usage(msg)),
    };
    // No command at all, typed in a terminal: the interactive queue screen.
    if args.iter().all(|a| a == "-q" || a == "--quiet") && std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        inv.cmd = Command::Screen;
    }
    // `uzu watch` in a terminal is the same screen; piped, it stays the live status block.
    if inv.cmd == Command::Watch && std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        inv.cmd = Command::Screen;
    }
    match execute(&inv) {
        Ok(()) => 0,
        Err(fail) => report(fail),
    }
}

fn report(fail: Fail) -> i32 {
    if !fail.msg.is_empty() {
        eprintln!("{}", fail.msg);
    }
    fail.code
}

fn execute(inv: &Invocation) -> Result<(), Fail> {
    if inv.cmd == Command::Help {
        println!("{}", cli::HELP);
        return Ok(());
    }
    if inv.cmd == Command::Version {
        println!("uzu {}", uzumaki_ctl::version_line());
        return Ok(());
    }
    if inv.cmd == Command::CoverInfo {
        println!("{}", tui::cover_info()?);
        return Ok(());
    }
    if let Command::Stats(period) = inv.cmd {
        use uzumaki_ctl::listening as l;
        let (records, _) = l::read(&l::dir());
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let sum = l::summarize(&records, period, now, &l::local);
        print!("{}", l::report(&sum, &l::local(now), 10));
        return Ok(());
    }
    if let Command::Config(show) = inv.cmd {
        return show_config(show);
    }
    let env = Env { term: Term::detect(), timing: Timing::default(), stop: &STOP, last: Some(uzumaki_ctl::last_path()) };
    // Not locked for the whole run: the screens' worker threads may write too (a held lock
    // made the cover's terminal query wait until uzu quit).
    let mut out = std::io::stdout();
    match inv.cmd {
        Command::Start => return start(inv, &env, &mut out),
        Command::Quit => return quit(&uzumaki_ctl::socket_path(), boot::QUIT_WAIT, &mut out).map(|_| ()),
        Command::Restart => return restart(inv, &env, &mut out),
        _ => {}
    }
    if matches!(inv.cmd, Command::Watch | Command::Screen) {
        install_sigint();
    }
    // `status --line` takes its text from uzu.toml unless the command line gave one.
    let resolved;
    let inv = if matches!(inv.cmd, Command::Line { .. }) {
        let cfg = config::Config::load();
        if !inv.quiet {
            for w in &cfg.warnings {
                eprintln!("uzu: uzu.toml {w}");
            }
        }
        resolved = Invocation { cmd: line_with(&inv.cmd, &cfg), quiet: inv.quiet };
        &resolved
    } else {
        inv
    };
    let result = match Client::connect() {
        Ok(client) => dispatch(inv, client, &env, &mut out),
        // A status bar polls this: with no app running it shows its idle text, it doesn't start one.
        Err(_) if matches!(inv.cmd, Command::Line { .. }) => {
            let idle = if let Command::Line { idle, .. } = &inv.cmd { idle.clone().unwrap_or_default() } else { String::new() };
            writeln!(out, "{idle}").map_err(Fail::err)
        }
        Err(_) => start_then_run(inv, &env, &mut out),
    };
    let _ = out.flush();
    result
}

/// A `Line` command with the format and idle text of the config where the command line gave none.
fn line_with(cmd: &Command, cfg: &config::Config) -> Command {
    match cmd {
        Command::Line { format, idle } => Command::Line { format: Some(format.clone().unwrap_or_else(|| cfg.line_format().to_string())), idle: Some(idle.clone().unwrap_or_else(|| cfg.status_idle.clone())) },
        other => unreachable!("not a line command: {other:?}"),
    }
}

/// `uzu config`: no app needed. With problems in the file it exits 1, so it can be used as a check.
fn show_config(show: cli::ConfigShow) -> Result<(), Fail> {
    let Some(path) = config::default_path() else {
        return Err(Fail::err("can't tell where the config file is (no HOME)"));
    };
    match show {
        cli::ConfigShow::Path => println!("{}", path.display()),
        cli::ConfigShow::Default => print!("{}", config::default_file()),
        cli::ConfigShow::Check => {
            let cfg = config::Config::load_from(&path);
            println!("{}", path.display());
            if !cfg.found {
                println!("No file there, so uzu uses its built-in settings. 'uzu config --default' prints a commented file to start from.");
            } else if cfg.warnings.is_empty() {
                println!("No problems.");
            } else {
                for w in &cfg.warnings {
                    println!("  {w}");
                }
                return Err(Fail { code: 1, msg: String::new() });
            }
        }
    }
    Ok(())
}

fn dispatch(inv: &Invocation, mut client: Client, env: &Env, out: &mut dyn Write) -> Result<(), Fail> {
    if inv.cmd == Command::Screen { tui::run(client, env) } else { run::run(inv, &mut client, env, out) }
}

/// The app isn't running: start it hidden, then run the command as `boot::plan` says.
fn start_then_run(inv: &Invocation, env: &Env, out: &mut dyn Write) -> Result<(), Fail> {
    let cache = cache::default_dir().filter(|d| d.is_dir());
    let plan = boot::plan(&inv.cmd, cache.is_some());
    if plan == boot::Plan::Idle {
        let _ = writeln!(out, "Uzumaki isn't running.");
        return Ok(());
    }
    match boot::boot(plan, inv.quiet)? {
        Some(client) => dispatch(inv, client, env, out),
        None => match cache {
            Some(dir) => run::run(inv, &mut Offline { dir, settings: cache::default_settings() }, env, out),
            None => Err(Fail::verbatim(run::NOT_RUNNING)),
        },
    }
}

// ------------------------------------------------------------------------------------------ start

/// Starts the app detached (its own session, no stdio) and waits for its socket.
fn start(inv: &Invocation, env: &Env, out: &mut dyn Write) -> Result<(), Fail> {
    if let Ok(mut client) = Client::connect() {
        let _ = writeln!(out, "Uzumaki is already running.");
        return run::run(&status_only(inv), &mut client, env, out);
    }
    boot::spawn_app()?;
    let _ = writeln!(out, "Starting Uzumaki…");
    let mut client = boot::wait_socket(boot::SOCKET_WAIT)?;
    run::run(&status_only(inv), &mut client, env, out)
}

/// Quits the app at `socket` and waits for it to stop accepting connections. Never starts it.
/// Returns whether it was running.
fn quit(socket: &Path, wait: Duration, out: &mut dyn Write) -> Result<bool, Fail> {
    let Ok(mut client) = Client::connect_to(socket) else {
        let _ = writeln!(out, "Uzumaki isn't running.");
        return Ok(false);
    };
    match client.request(&Request::Quit) {
        Ok(Reply::Error { message }) => return Err(Fail::err(message)),
        Ok(_) => {}
        Err(e) => return Err(Fail::err(format!("lost the connection to Uzumaki ({e})"))),
    }
    drop(client);
    if !boot::wait_gone(socket, wait) {
        return Err(Fail::err(format!("Uzumaki is still running {} seconds after quit was asked", wait.as_secs())));
    }
    let _ = writeln!(out, "Uzumaki quit.");
    Ok(true)
}

/// Quits if running, then starts hidden and prints the status (just `uzu start` when not running).
fn restart(inv: &Invocation, env: &Env, out: &mut dyn Write) -> Result<(), Fail> {
    if !inv.quiet {
        eprintln!("Restarting Uzumaki…");
    }
    quit(&uzumaki_ctl::socket_path(), boot::QUIT_WAIT, &mut std::io::sink())?;
    boot::spawn_app()?;
    let mut client = boot::wait_socket(boot::SOCKET_WAIT)?;
    boot::wait_connected(&mut client, boot::BRIDGE_WAIT);
    run::run(&status_only(inv), &mut client, env, out)
}

fn status_only(inv: &Invocation) -> Invocation {
    Invocation { cmd: Command::Status, quiet: inv.quiet }
}
