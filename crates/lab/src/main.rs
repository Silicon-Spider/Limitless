//! `lab`: strength testing and tuning for Limitless.
//!
//! See `docs/TESTING.md` for how to use it and why it works the way it does.

mod args;
mod book;
mod builder;
mod clock;
mod datagen;
mod engine;
mod game;
mod json;
mod mates;
mod openings;
mod pool;
mod run;
mod stats;
mod tally;
mod texel;
mod tuning;

use args::Args;

const HELP: &str = "\
lab: strength testing and tuning for Limitless

  lab sprt  --base <engine> [--new <engine>]   Is the new engine stronger?
  lab match --base <engine> --max-games <n>    How much stronger?
  lab merge <run>...                           Combine shards of one test
  lab export <run>... --out games.json         Games for infinitechess.org's validator
  lab book  --out <file>                       Make an opening book
  lab datagen --games <n> [--nodes 1500]       Self-play games for tuning
  lab mates [--nodes 10000] [--starts 4]       How well does the engine mate a lone king?
  lab texel <run>... [--apply <weights.rs>]    Fit evaluation weights to games
  lab factor [--params search.*] --pairs <n>   Effect of many parameters at once
  lab spsa   [--params search.*] --pairs <n>   Tune parameters by gradient
  lab apply <result.json>                      Write tuned values into the source
  lab stats <ll> <ld> <dd> <dw> <ww>           Statistics for pair counts
  lab plan  [--bounds 0,10] [--concurrency 4] [--seconds-per-game 12]
                                               Cost of a test before running it

An <engine> is a binary, a git revision (built and cached automatically), or
`worktree` for the current state of the source, which is the default for --new.
book, datagen, mates and texel use the engine that this program was built with.

Options of sprt and match:
  --tc 4+0.04 | nodes=20000 | movetime=0.1 | depth=8     --base-tc for time odds
  --bounds 0,10  --model normalized|logistic  --alpha 0.05  --beta 0.05
  --max-games <n>        give up after this many (sprt: verdict inconclusive)
  --variants core|wide|all|<code>,<code>...    --book <file>   --seed <n>
  --concurrency <n>      games at a time; default: one per physical core
  --pin                  --margin <ms>
  --option name=value    for both engines; --new-option, --base-option for one
  --no-adjudication      --max-plies <n>
  --scale-to-nps <n>     adapt the time control to the speed of this machine
  --node-clock <n>       clocks count nodes, n for a millisecond, instead of time
  --shard <i>/<n>        play only every n-th pair, for use on several machines
  --from <pair>          leave out the pairs before this one, to extend a test
  --name <text>  --out <dir>  --resume  --ledger <file>
  --self-test  --allow-equal  --force

A part of a test (--shard, --from) needs --max-games and has no verdict of its
own; `lab merge` finds it.

Exit codes: 0 pass or complete, 1 fail, 2 inconclusive, 3 void, 4 usage error,
130 interrupted (continue with --resume --out <dir>).
";

fn main() {
    let mut words: Vec<String> = std::env::args().skip(1).collect();
    if words.is_empty() || words.iter().any(|w| w == "--help" || w == "-h") {
        print!("{HELP}");
        return;
    }
    let command = words.remove(0);
    let result = (|| match command.as_str() {
        "sprt" => run::sprt(Args::parse(words, run::SPRT_FLAGS)?, true),
        "match" => run::sprt(Args::parse(words, run::SPRT_FLAGS)?, false),
        "merge" => run::merge(Args::parse(words, &[])?),
        "export" => run::export(Args::parse(words, &[])?),
        "book" => book::make(Args::parse(words, &[])?),
        "datagen" => datagen::generate(Args::parse(words, &[])?),
        "mates" => mates::run(Args::parse(words, &[])?),
        "texel" => texel::tune(Args::parse(words, &[])?),
        "factor" => tuning::factor(Args::parse(words, tuning::FLAGS)?),
        "spsa" => tuning::spsa(Args::parse(words, tuning::FLAGS)?),
        "apply" => tuning::apply(Args::parse(words, &[])?),
        "stats" => statistics(Args::parse(words, &[])?),
        "plan" => plan(Args::parse(words, &[])?),
        other => Err(format!("unknown command {other:?}; see lab --help")),
    })();
    match result {
        Ok(code) => std::process::exit(code),
        Err(message) => {
            eprintln!("lab {command}: {message}");
            std::process::exit(4);
        }
    }
}

fn bounds(args: &mut Args) -> Result<stats::Sprt, String> {
    let text = args.text("bounds").unwrap_or_else(|| "0,10".into());
    let (a, b) = text
        .split_once(',')
        .and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?)))
        .ok_or_else(|| format!("--bounds: cannot understand {text:?}"))?;
    let model = args.text("model").unwrap_or_else(|| "normalized".into());
    let model = stats::Model::parse(&model).ok_or_else(|| format!("unknown model {model:?}"))?;
    stats::Sprt::new(model, a, b, args.or("alpha", 0.05)?, args.or("beta", 0.05)?)
}

/// Statistics for pentanomial counts from any source.
fn statistics(mut args: Args) -> Result<i32, String> {
    let test = bounds(&mut args)?;
    let counts: Vec<u64> = args
        .positional()
        .iter()
        .map(|w| w.trim_matches([',', '[', ']']).parse())
        .collect::<Result<_, _>>()
        .map_err(|_| "expected five pair counts")?;
    args.finish()?;
    let counts: [u64; 5] = counts
        .try_into()
        .map_err(|_| "expected exactly five pair counts")?;
    let p = stats::Penta(counts);
    println!(
        "pairs {}   Elo {}   nElo {}   LOS {:.1}%",
        p.pairs(),
        tally::interval(p.elo(), 2),
        tally::interval(p.nelo(), 2),
        100.0 * p.los()
    );
    println!(
        "LLR {:+.3} for {} [{}, {}], bounds ({:+.2}, {:+.2})",
        test.llr(&p),
        test.model.unit(),
        test.elo0,
        test.elo1,
        test.lower(),
        test.upper()
    );
    Ok(0)
}

/// What a test costs and what it can tell, depending on the truth.
fn plan(mut args: Args) -> Result<i32, String> {
    let test = bounds(&mut args)?;
    let seconds: f64 = args.or("seconds-per-game", 12.0)?;
    let slots: f64 = args.or("concurrency", 4.0)?;
    let variance: f64 = args.or("pair-variance", stats::PAIR_VARIANCE)?;
    args.finish()?;
    println!("Hours are for {slots} games at a time of {seconds} seconds each.\n");
    println!(
        "true {:<5}  chance to pass   games    hours",
        test.model.unit()
    );
    let width = test.elo1 - test.elo0;
    for i in -4..=8 {
        let elo = test.elo0 + width * i as f64 / 4.0;
        let games = test.expected_games(elo, variance);
        println!(
            "{elo:>+10.1}  {:>13.1}%  {games:>6.0}  {:>7.1}",
            100.0 * test.pass_probability(elo, variance),
            games * seconds / slots / 3600.0
        );
    }
    Ok(0)
}
