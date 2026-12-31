//! The Limitless engine as a command-line program.
//!
//! Without arguments it speaks the protocol described in
//! [`limitless::protocol`]. `limitless bench [depth]` prints the benchmark
//! signature and exits.

const HELP: &str = "\
limitless: an engine for infinite chess

  limitless                  speak UCI on standard input and output
  limitless bench [depth]    count the nodes of a fixed set of searches
  limitless --version

Positions are given as `position variant <code> [moves ...]` or
`position icn <text> [moves ...]`, moves as x,y>x,y with =Q for promotions.
";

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
        Some("--help" | "-h") => print!("{HELP}"),
        Some("--version" | "-V") => println!("Limitless {}", limitless::protocol::version()),
        Some(other) => {
            eprintln!("unknown argument {other:?}; see limitless --help");
            std::process::exit(2);
        }
    }
}
