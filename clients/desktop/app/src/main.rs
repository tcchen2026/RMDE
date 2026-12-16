// SPDX-License-Identifier: Apache-2.0
// No console window beside the client's own; see `attach_console`.
#![cfg_attr(windows, windows_subsystem = "windows")]
mod bbr;
mod cli;
mod connections;
mod control;
mod display;
mod file_transfer;
#[cfg(all(unix, not(target_os = "macos")))]
mod gtk;
mod handshake;
mod input;
mod login;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "macos", test))]
mod macos_input;
#[cfg_attr(windows, path = "termination_windows.rs")]
mod termination;
#[cfg_attr(windows, path = "wake_windows.rs")]
mod wake;
#[cfg(windows)]
mod win32;
#[cfg(any(windows, test))]
mod windows_keys;
#[cfg(windows)]
mod windows_platform;

use rdcore::Session;
use std::sync::{Arc, Mutex};

fn headless(options: cli::Options) -> Result<(), Box<dyn std::error::Error>> {
    let wake = Arc::new(wake::Wake::new()?);
    #[cfg(unix)]
    termination::install(wake.notify_fd())?;
    #[cfg(windows)]
    termination::install(wake.handle())?;
    let path = options.control_file.expect("checked by cli");
    let control = control::Server::create(&path, wake.clone())?;
    let target = options.connection.target(&options.ssh)?;
    let session = Arc::new(Session::connect(target, Arc::new(move || wake.notify()))?);
    control.run(&Mutex::new(session.clone()), true)?;
    session.close();
    Ok(())
}

fn program_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.file_name().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "rmde-client".into())
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args_os().skip(1).eq(["--version"]) {
        #[cfg(windows)]
        windows_platform::attach_console();
        println!("rmde-client {}", rdcore::version());
        return Ok(());
    }
    let Some(mut options) = cli::parse(std::env::args_os().skip(1))? else {
        #[cfg(windows)]
        windows_platform::attach_console();
        println!("{} {}", program_name(), cli::HELP);
        #[cfg(all(unix, not(target_os = "macos")))]
        println!(
            "GTK {}.{}.{}",
            gtk4::major_version(),
            gtk4::minor_version(),
            gtk4::micro_version()
        );
        return Ok(());
    };
    if options.headless {
        #[cfg(windows)]
        {
            windows_platform::attach_console();
            if windows_platform::missing_system_ssh(&options.ssh.ssh_program) {
                return Err(windows_platform::MISSING_SSH.into());
            }
        }
        headless(options)
    } else {
        if !options.connection.computer.is_empty() {
            let logins = login::Logins::load(
                connections::path().as_deref(),
                options.ssh.ssh_config.as_deref(),
                connections::Connection::default(),
            );
            logins.apply_profile(&mut options.connection, options.explicit_profile);
        }
        #[cfg(target_os = "macos")]
        return macos::run(options);
        #[cfg(all(unix, not(target_os = "macos")))]
        return gtk::run(options);
        #[cfg(windows)]
        return win32::run(options);
    }
}

mod secrets;

fn main() {
    // ssh runs this executable as SSH_ASKPASS with the prompt in argv[1].
    if std::env::var_os("RDECLIENT_ASKPASS").is_some_and(|v| v == "1") {
        let prompt = std::env::args_os().nth(1).unwrap_or_default();
        #[cfg(target_os = "macos")]
        let code = macos::askpass(&prompt.to_string_lossy());
        #[cfg(all(unix, not(target_os = "macos")))]
        let code = gtk::askpass(&prompt.to_string_lossy());
        #[cfg(windows)]
        let code = win32::askpass(&prompt.to_string_lossy());
        std::process::exit(code);
    }
    let result = run();
    #[cfg(windows)]
    termination::complete();
    if let Err(error) = result {
        #[cfg(windows)]
        windows_platform::attach_console();
        eprintln!("{}: {error}", program_name());
        std::process::exit(1);
    }
}
