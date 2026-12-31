//! The Limitless engine as a command-line program.
//!
//! Without arguments it speaks the protocol described in
//! [`limitless::protocol`]. `limitless bench [depth]` prints the benchmark
//! signature and exits.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => limitless::protocol::run(),
        Some("bench") => {
            let depth = args
                .get(1)
                .and_then(|d| d.parse().ok())
                .unwrap_or(limitless::bench::DEFAULT_DEPTH);
            let result =
                limitless::bench::run(depth, |v| println!("{:<20} {:>10}", v.code, v.nodes));
            println!("{} nodes {} nps", result.nodes(), result.nps());
        }
        Some("--version" | "-V") => println!("Limitless {}", limitless::protocol::version()),
        Some(other) => {
            eprintln!("unknown argument {other:?}; usage: limitless [bench [depth] | --version]");
            std::process::exit(2);
        }
    }
}
