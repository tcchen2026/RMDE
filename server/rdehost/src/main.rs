// SPDX-License-Identifier: Apache-2.0
use rdehost::lifecycle::{self, Identity, Options, Result};
fn run(program: &str) -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--version" {
        println!("rmde-server {}", rdproto::version());
        return Ok(());
    }
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("{program} --version\n{program} --logout [--runtime DIR]\n    End your RMDE desktop and close its applications. Save your work first.\n{program} daemon|start|serve-stdio|status|stop [--runtime DIR] [--config FILE]\n{program} launch [--runtime DIR] ARGV...  (or builtin:terminal|notepad|files [PATH])\n--config is only accepted with --runtime.");
        return Ok(());
    }
    let user = Identity::current()?;
    let options = Options::parse(args, &user)?;
    // Files in an isolated runtime are private too.
    unsafe {
        libc::umask(0o077);
    }
    match options.command.as_str() {
        "daemon" => rdehost::daemon::run(options, user),
        "serve-stdio" => lifecycle::bridge(&options, &user),
        "--logout" => {
            if lifecycle::logout(&options)? {
                println!("Logged out of RMDE.");
            } else {
                println!("No RMDE desktop is running for this user.");
            }
            Ok(())
        }
        action => {
            // Like the client's connection, launching an app starts the desktop.
            if action == "start" || action == "launch" {
                lifecycle::ensure(&options, &user)?;
            }
            let action = if action == "start" { "status" } else { action };
            let reply = lifecycle::query(&options, action).map_err(|e| {
                if lifecycle::absent(e.as_ref()) {
                    format!("no desktop is running for this user; `{program} start` starts one")
                        .into()
                } else {
                    e
                }
            })?;
            println!("{}", serde_json::to_string(&reply)?);
            Ok(())
        }
    }
}
fn main() {
    let program = std::env::current_exe()
        .ok()
        .and_then(|path| path.file_name().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "rmde-server".into());
    if let Err(error) = run(&program) {
        eprintln!("{program}: {error}");
        std::process::exit(1);
    }
}
