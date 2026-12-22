//! A stand-in command for the tests: does what its arguments say, in order.
//! Never installed, only built by `cargo test`.

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut args = args.iter().map(String::as_str);
    while let Some(action) = args.next() {
        let mut value = || args.next().expect("a value for the action");
        match action {
            "out" => print(io::stdout(), value()),
            "err" => print(io::stderr(), value()),
            // Numbered lines: "line 1", "line 2"...
            "count" => (1..=value().parse().expect("a number"))
                .for_each(|n: usize| print(io::stdout(), &format!("line {n}\n"))),
            "stdin" => {
                let mut text = String::new();
                io::stdin().read_to_string(&mut text).expect("read stdin");
                print(io::stdout(), &text);
            }
            "args" => {
                args.by_ref()
                    .for_each(|a| print(io::stdout(), &format!("<{a}>\n")));
            }
            "exit" => std::process::exit(value().parse().expect("a number")),
            "abort" => std::process::abort(),
            // Leaves a process running that has our stdout and stderr.
            #[allow(clippy::zombie_processes)]
            "background" => {
                let me = std::env::current_exe().expect("own path");
                Command::new(me)
                    .args(["linger", value()])
                    .stdin(Stdio::null())
                    .spawn()
                    .expect("spawn background");
            }
            // Waits to be told to stop, and leaves a note if it never was.
            "linger" => {
                let stop = value();
                for _ in 0..300 {
                    if Path::new(stop).exists() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                std::fs::write(format!("{stop}.gave-up"), "").expect("write note");
            }
            other => panic!("unknown action {other}"),
        }
    }
}

fn print(mut to: impl Write, text: &str) {
    to.write_all(text.as_bytes()).expect("write");
    to.flush().expect("flush");
}
