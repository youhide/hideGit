//! Looks for grammars that never finish a line.
//!
//! ```sh
//! cargo test --release -p hidegit-app every_grammar_finishes -- --ignored --nocapture
//! ```
//!
//! `SECONDS=20` in front gives each grammar twenty seconds rather than five, on
//! each processor there is. The lines are different each time: this is a search,
//! and finding nothing is not a proof.

use std::process::{Command, Stdio, exit};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use std::{env, thread};

use super::*;

/// Set in the processes that try one grammar each, to its place in the set.
const GRAMMAR: &str = "HIDEGIT_GRAMMAR";

/// A line that takes longer than this is never going to end.
const STUCK: Duration = Duration::from_secs(4);

/// What the lines are made of: what opens and closes things in most languages.
const FRAGMENTS: &str = r##"/* */ // # -- --- <!-- --> <% %> <%= <?php ?> {{ }} {% %} ${ #{ { } ( ) [ ] < > </ />
<script> </script> <style> </style> " ' ` """ ''' \ \n @ @- $ % & | ~ ^ ! ? : :: ; , . .. = => -> == := + - * /
if end function class def fn let var import from begin do return case <<EOF EOF ``` ```js ```html ```sh ```ruby ~~~
key: key = -h --help Usage: SELECT \begin{a} %{ q( =begin =end r#" diff http://a.b/c 2024-01-01 [a] a x1 0 1.5 A é"##;

#[test]
#[ignore = "takes minutes; run it when syntect, fancy-regex or two-face changes"]
fn every_grammar_finishes() {
    let seconds = env::var("SECONDS").map_or(5, |seconds| seconds.parse().expect("a number"));
    if let Ok(grammar) = env::var(GRAMMAR) {
        return search(
            grammar.parse().expect("a number"),
            Duration::from_secs(seconds),
        );
    }

    let grammars = SYNTAXES.syntaxes();
    let next = AtomicUsize::new(0);
    let stuck = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for _ in 0..thread::available_parallelism().map_or(1, usize::from) {
            scope.spawn(|| {
                while let Some(grammar) = grammars.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let at = grammars.iter().position(|each| std::ptr::eq(each, grammar));
                    let done = Command::new(env::current_exe().expect("this test"))
                        .args(["every_grammar_finishes", "--ignored", "--nocapture"])
                        .env(GRAMMAR, at.expect("one of them").to_string())
                        .stderr(Stdio::piped())
                        .output()
                        .expect("a process of its own");
                    if !done.status.success() {
                        let lines = String::from_utf8_lossy(&done.stderr);
                        println!("{} did not finish:\n{lines}", grammar.name);
                        stuck.lock().expect("no panic").push(grammar.name.as_str());
                    }
                }
            });
        }
    });

    let stuck = stuck.into_inner().expect("no panic");
    for name in ENDLESS.iter().filter(|name| !stuck.contains(name)) {
        println!("{name} is refused, and finished every line this time");
    }
    let new: Vec<_> = stuck
        .iter()
        .filter(|name| !ENDLESS.contains(name))
        .collect();
    assert!(new.is_empty(), "never finished a line: {new:?}");
}

/// Parses made-up files with one grammar until the time is over. A thread beside
/// it ends the process when a line does not, since nothing else can.
fn search(grammar: usize, time: Duration) {
    let now = Arc::new(Mutex::new((Instant::now(), String::new())));
    thread::spawn({
        let now = Arc::clone(&now);
        move || loop {
            thread::sleep(Duration::from_millis(100));
            let (since, file) = &*now.lock().expect("no panic");
            if since.elapsed() > STUCK {
                eprintln!("{file:?}");
                exit(1);
            }
        }
    });

    let clock = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let mut seed = clock.map_or(1, |since| since.as_nanos() as u64) | 1;
    let mut below = |most: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % most as u64) as usize
    };
    let fragments: Vec<_> = FRAGMENTS.split_whitespace().collect();
    let start = Instant::now();
    while start.elapsed() < time {
        let mut parser = ParseState::new(&SYNTAXES.syntaxes()[grammar]);
        let mut file = String::new();
        for _ in 0..=below(8) {
            let between = ["", " "][below(2)];
            let line = (0..below(7)).map(|_| fragments[below(fragments.len())]);
            let line = line.collect::<Vec<_>>().join(between);
            file = file + &line + "\n";
            *now.lock().expect("no panic") = (Instant::now(), file.clone());
            let _ = parser.parse_line(&line, &SYNTAXES);
        }
    }
}
