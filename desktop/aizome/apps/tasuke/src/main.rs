//! `aizome-tasuke [--fixture NAME]`: Tasuke's window. `--fixture`
//! shows made-up conversations, machines and notes instead of this
//! computer's, and changes nothing.

use tasuke_window::app::{FIXTURES, Tasuke};

fn help() -> String {
    format!(
        "Usage: aizome-tasuke [--fixture NAME | --hud [--socket PATH]]\n\n\
         Tasuke 助: Sekka's private assistant, running on this computer.\n\n\
         \x20 --fixture NAME   show made-up data instead of this computer's; NAME is one of\n\
         \x20                  {}\n\
         \x20 --hud            run the click-through voice overlay\n\
         \x20 --socket PATH    override tasuke-daemon socket path (with --hud)\n\
         \x20 -h, --help       show this\n",
        FIXTURES.join(", ")
    )
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{}", help());
        return;
    }
    if args.iter().any(|a| a == "--hud") {
        let socket = args.windows(2).find(|w| w[0] == "--socket").map(|w| std::path::PathBuf::from(&w[1]));
        run_hud(socket);
        return;
    }
    let fixture = args.windows(2).find(|w| w[0] == "--fixture").map(|w| w[1].clone());
    let app = match fixture {
        Some(name) => match Tasuke::fixture(&name) {
            Some(app) => app,
            None => {
                eprintln!("aizome-tasuke: no fixture {name:?}\n\n{}", help());
                std::process::exit(2);
            }
        },
        None => live(),
    };
    aizome_kit::run(app);
    #[cfg(feature = "live")]
    tasuke_agent::shutdown_warm_acp();
}

#[cfg(feature = "live")]
fn run_hud(socket: Option<std::path::PathBuf>) {
    let Some(_lock) = tasuke_window::hud::acquire_hud_lock() else {
        eprintln!("The overlay is already on.");
        return;
    };
    aizome_kit::run(tasuke_window::hud::HudApp::new(socket));
}

#[cfg(not(feature = "live"))]
fn run_hud(_socket: Option<std::path::PathBuf>) {
    eprintln!("aizome-tasuke was built without the `live` feature; --hud is unavailable");
    std::process::exit(2);
}

#[cfg(feature = "live")]
fn live() -> Tasuke {
    Tasuke::live()
}

#[cfg(not(feature = "live"))]
fn live() -> Tasuke {
    eprintln!("aizome-tasuke was built without the agent; showing the home fixture");
    Tasuke::fixture("home").expect("the home fixture")
}
