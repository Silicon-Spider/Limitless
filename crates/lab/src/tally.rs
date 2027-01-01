//! Adding up results and presenting them.

use crate::game::{FaultKind, Pair};
use crate::json::{Json, object};
use crate::stats::{Penta, Sprt, Verdict, Z95};
use limitless::piece::Color;
use std::collections::BTreeMap;
use std::fmt::Write;

/// Results of one variant, or of all.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Score {
    pub penta: Penta,
    /// Games won, drawn and lost by engine 0.
    pub wdl: [u64; 3],
    /// Games won by White, whoever that was.
    pub white_wins: u64,
    pub plies: u64,
}

impl Score {
    fn add(&mut self, pair: &Pair, half_points: usize) {
        self.penta.add_pair(half_points);
        for g in &pair.games {
            self.wdl[2 - g.half_points(0)] += 1;
            self.white_wins += (g.winner == Some(Color::White)) as u64;
            self.plies += g.plies.len() as u64;
        }
    }

    pub fn games(&self) -> u64 {
        self.wdl.iter().sum()
    }

    fn share(&self, n: u64) -> f64 {
        100.0 * n as f64 / self.games().max(1) as f64
    }
}

/// Resource use of one engine, for spotting why it wins or loses.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Effort {
    pub moves: u64,
    pub depth: u64,
    pub nodes: u64,
    pub ms: u64,
}

/// An estimate with its margin. If one end of the interval is out of reach, as
/// after a few games that were all won, only the other one means anything.
pub fn interval((low, mid, high): (f64, f64, f64), digits: usize) -> String {
    const OUT_OF_REACH: f64 = 3000.0;
    match (low < -OUT_OF_REACH, high > OUT_OF_REACH) {
        (true, true) => "unknown".into(),
        (false, true) => format!("above {low:+.digits$}"),
        (true, false) => format!("below {high:+.digits$}"),
        (false, false) => format!("{mid:+.digits$} ± {:.digits$}", (high - low) / 2.0),
    }
}

/// What the engines are called in reports.
const NAMES: [&str; 2] = ["new", "base"];

#[derive(Clone, Debug, Default)]
pub struct Tally {
    pub total: Score,
    pub variants: BTreeMap<&'static str, Score>,
    pub reasons: BTreeMap<String, u64>,
    /// Faults per engine in all pairs that were played, counted or not.
    pub faults: [BTreeMap<&'static str, u64>; 2],
    /// Games lost by exceeding the time, per variant and engine.
    pub time_losses: BTreeMap<&'static str, [u64; 2]>,
    pub effort: [Effort; 2],
    /// Pairs ruined by a fault.
    pub void_pairs: u64,
    /// The first of them, by number, and what happened.
    pub first_void: Option<(u64, String)>,
    /// Pairs that were played but are out of turn; see [`Count`].
    pub out_of_turn: u64,
}

impl Tally {
    #[cfg(test)]
    fn add(&mut self, pair: &Pair) {
        self.note_faults(pair);
        self.count(pair);
    }

    /// Records what went wrong in a pair. This is done for every pair as soon
    /// as it is known: an engine that crashes is broken whether or not the pair
    /// counts in the end.
    fn note_faults(&mut self, pair: &Pair) {
        for f in pair.faults() {
            *self.faults[f.engine].entry(f.kind.name()).or_default() += 1;
            let first = self.first_void.as_ref().map_or(u64::MAX, |v| v.0);
            if f.kind.voids() && pair.index < first {
                let what = format!(
                    "pair {}, {}, engine {}: {}: {}",
                    pair.index,
                    pair.opening.variant,
                    NAMES[f.engine],
                    f.kind.name(),
                    f.detail
                );
                self.first_void = Some((pair.index, what));
            }
        }
        self.void_pairs += pair.score().is_none() as u64;
    }

    /// Adds the results of a pair.
    fn count(&mut self, pair: &Pair) {
        let Some(half_points) = pair.score() else {
            return;
        };
        for f in pair.faults() {
            let losses = self.time_losses.entry(pair.opening.variant).or_default();
            losses[f.engine] += 1;
        }
        self.total.add(pair, half_points);
        self.variants
            .entry(pair.opening.variant)
            .or_default()
            .add(pair, half_points);
        // After the opening, plies alternate between the engines. Not every
        // variant begins with White.
        let variant = limitless::variants::find(pair.opening.variant);
        let black_begins = variant.is_some_and(|v| v.setup().turn == Color::Black);
        let offset = pair.opening.moves.len() + black_begins as usize;
        for g in &pair.games {
            *self.reasons.entry(g.reason.clone()).or_default() += 1;
            let first = (g.white + offset) % 2;
            for (i, p) in g.plies.iter().enumerate() {
                let e = &mut self.effort[(first + i) % 2];
                e.moves += 1;
                e.depth += p.depth as u64;
                e.nodes += p.nodes;
                e.ms += p.ms as u64;
            }
        }
    }

    /// How often each engine had to be given up on because it did not answer.
    fn silent(&self) -> [u64; 2] {
        let name = FaultKind::Silent.name();
        [0, 1].map(|e| self.faults[e].get(name).copied().unwrap_or(0))
    }

    /// Whether something has happened that no further results can make up for.
    pub fn is_broken(&self) -> bool {
        self.first_void.is_some() || self.silent().iter().sum::<u64>() > 1
    }

    /// Why the results cannot be trusted, if they cannot.
    pub fn defect(&self) -> Option<String> {
        let who = |n: [u64; 2]| format!("({} {}, {} {})", NAMES[0], n[0], NAMES[1], n[1]);
        if let Some((_, what)) = &self.first_void {
            return Some(match self.void_pairs {
                1 => format!("a pair was ruined: {what}"),
                n => format!("{n} pairs were ruined, the first one: {what}"),
            });
        }
        // One silent engine may be an accident, two are not.
        if self.is_broken() {
            let n = self.silent();
            return Some(format!("no answer in {} games {}", n[0] + n[1], who(n)));
        }
        let sum = |a: [u64; 2], b: &[u64; 2]| [a[0] + b[0], a[1] + b[1]];
        let losses = self.time_losses.values().fold([0; 2], sum);
        let n = losses[0] + losses[1];
        let games = self.total.games();
        // Small samples may contain a stray hiccup.
        if n >= 5 && n * 100 > games {
            return Some(format!("{n} time losses in {games} games {}", who(losses)));
        }
        for (v, &losses) in &self.time_losses {
            let n = losses[0] + losses[1];
            let games = self.variants.get(v).map_or(0, Score::games);
            if n >= 5 && n * 100 > 3 * games {
                return Some(format!(
                    "{n} time losses in {games} games of {v} {}",
                    who(losses)
                ));
            }
        }
        None
    }

    /// One line for progress display.
    pub fn line(&self, sprt: Option<&Sprt>) -> String {
        let s = &self.total;
        let mut out = format!(
            "{:>6} games  +{} ={} -{}  Elo {}",
            s.games(),
            s.wdl[0],
            s.wdl[1],
            s.wdl[2],
            interval(s.penta.elo(), 1)
        );
        if let Some(t) = sprt {
            let _ = write!(
                out,
                "  LLR {:+.2} ({:+.2}, {:+.2})",
                t.llr(&s.penta),
                t.lower(),
                t.upper()
            );
        }
        // Whoever is watching can save the time for a test that will be void.
        let faults: u64 = self.faults.iter().flat_map(|f| f.values()).sum();
        if faults > 0 {
            let _ = write!(out, "  FAULTS {faults}");
        }
        out
    }

    /// Full report. All error margins are 95%.
    pub fn report(&self, sprt: Option<&Sprt>) -> String {
        let mut out = String::new();
        let s = &self.total;
        let p = &s.penta;
        let w = &mut out;
        let _ = writeln!(
            w,
            "Elo    {}   nElo {}   (95%)   LOS {:.1}%",
            interval(p.elo(), 2),
            interval(p.nelo(), 2),
            100.0 * p.los()
        );
        let _ = writeln!(
            w,
            "Games  {} : +{} ={} -{}   draws {:.1}%   White wins {:.1}%   {:.0} plies on average",
            s.games(),
            s.wdl[0],
            s.wdl[1],
            s.wdl[2],
            s.share(s.wdl[1]),
            s.share(s.white_wins),
            s.plies as f64 / s.games().max(1) as f64
        );
        let _ = writeln!(
            w,
            "Pairs  {:?} (0, ½, 1, 1½, 2 points)   won/lost {:.2}",
            p.0,
            p.pairs_ratio()
        );
        if let Some(t) = sprt {
            let _ = writeln!(
                w,
                "LLR    {:+.3}   bounds ({:+.2}, {:+.2})   {} [{}, {}]",
                t.llr(p),
                t.lower(),
                t.upper(),
                t.model.unit(),
                t.elo0,
                t.elo1
            );
        }
        for (name, e) in ["new ", "base"].iter().zip(&self.effort) {
            if e.moves > 0 {
                let _ = writeln!(
                    w,
                    "{name}   depth {:.2}   {:.0} knps   {:.0} ms per move",
                    e.depth as f64 / e.moves as f64,
                    e.nodes as f64 / e.ms.max(1) as f64,
                    e.ms as f64 / e.moves as f64
                );
            }
        }
        let list = |m: &BTreeMap<String, u64>| {
            let mut v: Vec<_> = m.iter().collect();
            v.sort_by_key(|(k, n)| (std::cmp::Reverse(**n), k.to_string()));
            v.iter()
                .map(|(k, n)| format!("{k} {n}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let _ = writeln!(w, "Ends   {}", list(&self.reasons));
        for (name, f) in NAMES.iter().zip(&self.faults) {
            for (kind, n) in f {
                let _ = writeln!(w, "FAULT  {name}: {n} x {kind}");
            }
        }
        if self.out_of_turn > 0 {
            let _ = writeln!(
                w,
                "Extra  finished pairs that do not count, because earlier ones are missing or have decided the test: {}",
                self.out_of_turn
            );
        }
        if self.variants.len() > 1 {
            let _ = writeln!(
                w,
                "\n{:<20} {:>6} {:>7} {:>7}  {:>16}",
                "variant", "games", "draws", "White", "Elo (95%)"
            );
            for (v, s) in &self.variants {
                let elo = interval(s.penta.elo(), 1);
                let (number, margin) = elo.split_once(' ').unwrap_or((&elo, ""));
                let _ = writeln!(
                    w,
                    "{v:<20} {:>6} {:>6.0}% {:>6.0}%  {number:>7} {margin}",
                    s.games(),
                    s.share(s.wdl[1]),
                    s.share(s.white_wins),
                );
            }
            let _ = writeln!(w, "{}", self.heterogeneity());
        }
        out
    }

    /// Tests whether the variants differ by more than chance. With a dozen
    /// variants, one of them nearly always looks bad; this keeps people from
    /// reading meaning into it.
    pub fn heterogeneity(&self) -> String {
        /// Pairs per variant below which nothing is said.
        const ENOUGH: f64 = 20.0;
        /// The average variance counts like that of so many pairs.
        const PRIOR: f64 = 10.0;
        let sample: Vec<(f64, f64, f64)> = self
            .variants
            .values()
            .map(|s| {
                let (mean, var) = s.penta.mean_var();
                (s.penta.pairs() as f64, mean, var)
            })
            .collect();
        let total: f64 = sample.iter().map(|s| s.0).sum();
        let pooled = sample.iter().map(|(n, _, var)| n * var).sum::<f64>() / total;
        if sample.len() < 3 || sample.iter().any(|s| s.0 < ENOUGH) || pooled <= 0.0 {
            return "Too few pairs to tell whether the variants differ.".into();
        }
        // With few pairs the variance of a single variant is uncertain, and one
        // that happens to be small would make its deviation look important. So
        // it is drawn towards the average.
        let weighted: Vec<(f64, f64)> = sample
            .iter()
            .map(|(n, mean, var)| {
                let var = (n * var + PRIOR * pooled) / (n + PRIOR);
                (n / var, *mean)
            })
            .collect();
        let weight: f64 = weighted.iter().map(|w| w.0).sum();
        let common = weighted.iter().map(|(w, m)| w * m).sum::<f64>() / weight;
        let chi2: f64 = weighted.iter().map(|(w, m)| w * (m - common).powi(2)).sum();
        // Wilson-Hilferty: the cube root of a chi-squared variable is nearly
        // normal.
        let k = (sample.len() - 1) as f64;
        let z = ((chi2 / k).cbrt() - (1.0 - 2.0 / (9.0 * k))) / (2.0 / (9.0 * k)).sqrt();
        if z > Z95 {
            format!(
                "Variants differ more than chance explains (z = {z:.1}); look into the outliers with a run of their own."
            )
        } else {
            format!("Differences between variants are within chance (z = {z:.1}).")
        }
    }

    pub fn to_json(&self, sprt: Option<&Sprt>) -> Json {
        let score = |s: &Score| {
            let (lo, elo, hi) = s.penta.elo();
            let (nlo, nelo, nhi) = s.penta.nelo();
            object([
                ("games", s.games().into()),
                ("wdl", s.wdl.to_vec().into()),
                ("pairs", s.penta.0.to_vec().into()),
                ("elo", elo.into()),
                ("elo_error", ((hi - lo) / 2.0).into()),
                ("nelo", nelo.into()),
                ("nelo_error", ((nhi - nlo) / 2.0).into()),
                ("white_wins", s.white_wins.into()),
                ("plies", s.plies.into()),
            ])
        };
        let Json::Obj(mut fields) = score(&self.total) else {
            unreachable!()
        };
        if let Some(t) = sprt {
            fields.push(("llr".into(), t.llr(&self.total.penta).into()));
        }
        let faults: u64 = self.faults.iter().flat_map(|f| f.values()).sum();
        fields.push(("faults".into(), faults.into()));
        fields.push(("void_pairs".into(), self.void_pairs.into()));
        fields.push(("out_of_turn".into(), self.out_of_turn.into()));
        fields.push((
            "variants".into(),
            Json::Obj(
                self.variants
                    .iter()
                    .map(|(v, s)| (v.to_string(), score(s)))
                    .collect(),
            ),
        ));
        Json::Obj(fields)
    }
}

/// Counts the pairs of a run in the order of the schedule.
///
/// Pairs are played side by side and do not finish in the order in which they
/// began; short games come in first. A sequential test that looks at results as
/// they come in is a test of the quick ones, and what it decides depends on how
/// busy the machine is. So a pair has to wait here until all earlier ones are
/// in, and the test is over with the first one that carries it across a bound,
/// no matter what else has been played by then. The outcome is the same as if
/// the pairs had been played one after the other.
#[derive(Clone, Debug)]
pub struct Count {
    test: Option<Sprt>,
    pub tally: Tally,
    verdict: Verdict,
    /// Pairs that came in before an earlier one, by number.
    early: BTreeMap<u64, Pair>,
    /// Number of the pair whose turn it is, and distance to the next one.
    next: u64,
    step: u64,
}

impl Count {
    /// Without a test every pair counts, in whatever order they come.
    pub fn new(test: Option<Sprt>, first: u64, step: u64) -> Count {
        Count {
            test,
            tally: Tally::default(),
            verdict: Verdict::Running,
            early: BTreeMap::new(),
            next: first,
            step,
        }
    }

    pub fn add(&mut self, pair: Pair) {
        self.tally.note_faults(&pair);
        if self.test.is_none() {
            self.tally.count(&pair);
            return;
        }
        self.early.insert(pair.index, pair);
        while self.verdict == Verdict::Running
            && let Some(pair) = self.early.remove(&self.next)
        {
            self.next += self.step;
            self.count(&pair);
        }
        self.tally.out_of_turn = self.early.len() as u64;
    }

    /// Counts the pairs that are still waiting. For runs that nobody is going to
    /// complete: what is missing there was not left out because of its result.
    pub fn close(&mut self) {
        while self.verdict == Verdict::Running
            && let Some((_, pair)) = self.early.pop_first()
        {
            self.count(&pair);
        }
        self.tally.out_of_turn = self.early.len() as u64;
    }

    fn count(&mut self, pair: &Pair) {
        self.tally.count(pair);
        if let Some(test) = &self.test {
            self.verdict = test.verdict(&self.tally.total.penta);
        }
    }

    /// Whether more games cannot change the outcome.
    pub fn is_over(&self) -> bool {
        self.verdict != Verdict::Running || self.tally.is_broken()
    }

    pub fn judgement(&self) -> Judgement {
        Judgement::of(&self.tally, self.test.as_ref())
    }
}

/// Final judgement of a run.
#[derive(Clone, Debug, PartialEq)]
pub enum Judgement {
    Pass,
    Fail,
    /// The games ran out before either bound was reached.
    Inconclusive,
    /// Something went wrong; the numbers mean nothing.
    Void(String),
    /// A match without a hypothesis.
    Complete,
    /// Somebody stopped the run before it was finished.
    Interrupted,
}

impl Judgement {
    pub fn of(tally: &Tally, sprt: Option<&Sprt>) -> Judgement {
        if let Some(defect) = tally.defect() {
            return Judgement::Void(defect);
        }
        match sprt.map(|t| t.verdict(&tally.total.penta)) {
            None => Judgement::Complete,
            Some(Verdict::AcceptH1) => Judgement::Pass,
            Some(Verdict::AcceptH0) => Judgement::Fail,
            Some(Verdict::Running) => Judgement::Inconclusive,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Judgement::Pass => "pass",
            Judgement::Fail => "fail",
            Judgement::Inconclusive => "inconclusive",
            Judgement::Void(_) => "void",
            Judgement::Complete => "complete",
            Judgement::Interrupted => "interrupted",
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Judgement::Pass | Judgement::Complete => 0,
            Judgement::Fail => 1,
            Judgement::Inconclusive => 2,
            Judgement::Void(_) => 3,
            // What shells report for a program that was ended by Ctrl-C.
            Judgement::Interrupted => 130,
        }
    }

    /// The verdict in words. What it means depends on the test: some only ask
    /// whether a change does no harm.
    pub fn explain(&self, sprt: Option<&Sprt>) -> String {
        let harmless = sprt.is_some_and(|t| t.elo1 <= 0.0);
        match self {
            Judgement::Pass if harmless => {
                "PASS: the change does no harm within the bounds of the test.".into()
            }
            Judgement::Fail if harmless => {
                "FAIL: the change makes the engine weaker, as far as this test can tell.".into()
            }
            Judgement::Pass => {
                "PASS: the change is an improvement within the bounds of the test.\n\
                 (The Elo estimate of a test that stopped early is biased upwards.)"
                    .into()
            }
            Judgement::Fail => {
                "FAIL: the change is not an improvement within the bounds of the test.".into()
            }
            Judgement::Inconclusive => {
                "INCONCLUSIVE: the games ran out. This is not a pass. Continue the same run\n\
                 with a larger --max-games (if all openings have been used, a new run with a\n\
                 larger book), or accept that the effect is small."
                    .into()
            }
            Judgement::Void(why) => format!(
                "VOID: {why}.\nFix the cause and run the test again; these numbers mean nothing."
            ),
            Judgement::Complete => "Match complete.".into(),
            Judgement::Interrupted => {
                "INTERRUPTED: the run is not finished. These numbers are not a result.".into()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{Fault, Game, Ply};
    use crate::openings::Opening;
    use crate::stats::Model;

    fn pair(
        index: u64,
        variant: &'static str,
        points: [usize; 2],
        fault: Option<FaultKind>,
    ) -> Pair {
        let game = |white: usize, half: usize| Game {
            white,
            winner: match (half, white) {
                (1, _) => None,
                (2, 0) | (0, 1) => Some(Color::White),
                _ => Some(Color::Black),
            },
            reason: "Checkmate".into(),
            plies: vec![
                Ply {
                    text: "1,2>1,3".into(),
                    cp: None,
                    depth: 10,
                    nodes: 1000,
                    ms: 10
                };
                3
            ],
            fault: None,
        };
        let mut games = vec![game(0, points[0]), game(1, points[1])];
        games[0].fault = fault.map(|kind| Fault {
            engine: 1,
            kind,
            detail: "test".into(),
        });
        Pair {
            index,
            opening: Opening {
                variant,
                moves: vec![],
            },
            games,
        }
    }

    #[test]
    fn counting() {
        let mut t = Tally::default();
        t.add(&pair(0, "Core", [2, 2], None));
        t.add(&pair(1, "Core", [2, 0], None));
        t.add(&pair(2, "Palace", [1, 0], None));
        assert_eq!(t.total.penta.0, [0, 1, 1, 0, 1]);
        assert_eq!(t.total.wdl, [3, 1, 2]);
        assert_eq!(t.variants["Core"].games(), 4);
        // White won the first game of pair 0 and both of pair 1 ... and so on.
        assert_eq!(t.total.white_wins, 1 + 2 + 1);
        assert_eq!(t.effort[0].moves + t.effort[1].moves, 18);
        assert_eq!(Judgement::of(&t, None), Judgement::Complete);
        assert!(t.report(None).contains("Palace"));
        assert_eq!(t.to_json(None).get("games").unwrap().as_u64(), Some(6));
    }

    #[test]
    fn broken_runs_are_void_not_averaged() {
        let sprt = Sprt::new(Model::Normalized, 0.0, 10.0, 0.05, 0.05).unwrap();
        let mut t = Tally::default();
        for i in 0..400 {
            t.add(&pair(
                i,
                "Core",
                if i % 3 == 0 { [1, 1] } else { [2, 1] },
                None,
            ));
        }
        assert_eq!(Judgement::of(&t, Some(&sprt)), Judgement::Pass);
        let mut crashed = t.clone();
        crashed.add(&pair(400, "Core", [2, 2], Some(FaultKind::Crash)));
        assert_eq!(crashed.total, t.total, "a crash must not count as a win");
        assert!(matches!(
            Judgement::of(&crashed, Some(&sprt)),
            Judgement::Void(_)
        ));
        // Rare time losses are losses; frequent ones are a defect.
        let mut late = t.clone();
        late.add(&pair(400, "Core", [2, 2], Some(FaultKind::TimeLoss)));
        assert_eq!(Judgement::of(&late, Some(&sprt)), Judgement::Pass);
        for i in 0..20 {
            late.add(&pair(401 + i, "Palace", [2, 2], Some(FaultKind::TimeLoss)));
        }
        let Judgement::Void(why) = Judgement::of(&late, Some(&sprt)) else {
            panic!("20 time losses in 40 games are too many");
        };
        assert_eq!(why, "21 time losses in 842 games (new 0, base 21)");
        assert!(late.line(None).ends_with("  FAULTS 21") && !t.line(None).contains("FAULTS"));
        // An engine that has to be killed has a problem of another kind.
        let mut silent = t.clone();
        silent.add(&pair(400, "Core", [2, 2], Some(FaultKind::Silent)));
        assert_eq!(Judgement::of(&silent, Some(&sprt)), Judgement::Pass);
        assert!(!silent.is_broken());
        silent.add(&pair(401, "Core", [2, 2], Some(FaultKind::Silent)));
        assert!(silent.is_broken());
        assert_eq!(
            silent.defect().unwrap(),
            "no answer in 2 games (new 0, base 2)"
        );
    }

    /// An engine that is too slow in one variant only would get away with it if
    /// just the total counted.
    #[test]
    fn time_losses_are_judged_by_variant_too() {
        let mut t = Tally::default();
        for i in 0..1000 {
            t.add(&pair(i, "Core", [1, 1], None));
        }
        for i in 0..100 {
            let late = (i < 6).then_some(FaultKind::TimeLoss);
            t.add(&pair(1000 + i, "Palace", [2, 2], late));
        }
        assert_eq!(t.defect(), None);
        t.add(&pair(1100, "Palace", [2, 2], Some(FaultKind::TimeLoss)));
        let why = "7 time losses in 202 games of Palace (new 0, base 7)";
        assert_eq!(t.defect().as_deref(), Some(why));
    }

    /// The test must end where it would have ended had the pairs been played one
    /// after the other.
    #[test]
    fn the_order_of_arrival_does_not_matter() {
        let sprt = Sprt::new(Model::Normalized, 0.0, 60.0, 0.05, 0.05).unwrap();
        let (mut decided, mut misled) = (0, 0);
        for seed in 0..40 {
            let mut rng = limitless::rng::Rng::new(seed);
            let mut pairs: Vec<Pair> = (0..600)
                .map(|i| {
                    let points = [rng.below(3) as usize, rng.below(3) as usize];
                    pair(i, "Core", points, None)
                })
                .collect();
            // One pair after the other.
            let mut expected = Tally::default();
            let mut last = 0;
            for p in &pairs {
                expected.add(p);
                last = p.index;
                if sprt.verdict(&expected.total.penta) != Verdict::Running {
                    decided += 1;
                    break;
                }
            }
            // Pairs that wait in a small room and leave it in random order.
            let mut arrivals = Vec::new();
            let mut room: Vec<Pair> = Vec::new();
            pairs.reverse();
            while !(pairs.is_empty() && room.is_empty()) {
                while room.len() < 8
                    && let Some(p) = pairs.pop()
                {
                    room.push(p);
                }
                arrivals.push(room.swap_remove(rng.below(room.len() as u64) as usize));
            }
            let mut count = Count::new(Some(sprt), 0, 1);
            let mut hasty = Tally::default();
            let mut over = 0;
            for p in &arrivals {
                count.add(p.clone());
                over += count.is_over() as u64;
                if sprt.verdict(&hasty.total.penta) == Verdict::Running {
                    hasty.add(p);
                }
            }
            assert_eq!(count.tally.total, expected.total);
            assert_eq!(count.judgement(), Judgement::of(&expected, Some(&sprt)));
            assert_eq!(count.tally.out_of_turn, 599 - last);
            // It noticed as soon as the last pair that matters was in.
            assert!(over <= 600 - last);
            misled += (hasty.total != expected.total) as u32;
        }
        assert!(decided > 20 && misled > 10, "{decided} {misled}");
    }

    #[test]
    fn gaps_are_waited_for_unless_nobody_will_fill_them() {
        let sprt = Sprt::new(Model::Normalized, 0.0, 200.0, 0.05, 0.05).unwrap();
        let mut count = Count::new(Some(sprt), 1, 3);
        for i in [1, 4, 10, 13, 16, 19, 22, 25, 28, 31] {
            count.add(pair(i, "Core", [2, 2], None));
        }
        assert_eq!((count.tally.total.games(), count.is_over()), (4, false));
        assert_eq!(count.tally.out_of_turn, 8);
        let mut closed = count.clone();
        closed.close();
        assert_eq!(closed.judgement(), Judgement::Pass);
        assert!(closed.tally.total.games() > 4);
        count.add(pair(7, "Core", [0, 0], None));
        assert_eq!(count.tally.total.games() + 2 * count.tally.out_of_turn, 22);
        // A crash is known at once, although its turn has not come.
        let mut count = Count::new(Some(sprt), 0, 1);
        count.add(pair(5, "Core", [2, 2], Some(FaultKind::Crash)));
        assert!(count.is_over());
        count.add(pair(3, "Core", [2, 2], Some(FaultKind::Illegal)));
        let Judgement::Void(why) = count.judgement() else {
            panic!("a crash and an illegal move");
        };
        let first = "2 pairs were ruined, the first one: pair 3, Core, engine base: illegal move";
        assert!(why.starts_with(first), "{why}");
        // Without a test there is nothing to wait for.
        let mut count = Count::new(None, 0, 1);
        count.add(pair(5, "Core", [2, 2], None));
        assert_eq!(count.tally.total.games(), 2);
        assert_eq!(count.judgement(), Judgement::Complete);
    }

    #[test]
    fn effort_goes_to_the_engine_that_made_it() {
        for (variant, moves) in [("Core", 0), ("Core", 1), ("Omega", 0), ("Omega", 1)] {
            let mut p = pair(0, variant, [1, 1], None);
            p.opening.moves = vec!["1,2>1,3".into(); moves];
            // White's moves are the deep ones, and White is engine 0 here.
            let black_begins = (variant == "Omega") as usize;
            p.games.truncate(1);
            for (i, ply) in p.games[0].plies.iter_mut().enumerate() {
                let white_moves = (i + moves + black_begins).is_multiple_of(2);
                ply.depth = if white_moves { 20 } else { 3 };
            }
            p.games.push(p.games[0].clone());
            let mut t = Tally::default();
            t.add(&p);
            let depth = |e: Effort| e.depth as f64 / e.moves as f64;
            let found = (depth(t.effort[0]), depth(t.effort[1]));
            assert_eq!(found, (20.0, 3.0), "{variant} {moves}");
        }
    }

    /// Equal variants must not be called different more often than announced,
    /// whether they are drawish or not, also with few pairs.
    #[test]
    fn alarms_about_variants_are_rarely_false() {
        let mut rng = limitless::rng::Rng::new(21);
        const NAMES: [&str; 12] = [
            "Core",
            "Chess",
            "Space",
            "Palace",
            "CoaIP",
            "Omega",
            "Classical",
            "Pawndard",
            "Standarch",
            "Obstocean",
            "Abundance",
            "Knightline",
        ];
        for pairs in [20, 40, 120] {
            let alarms = (0..1500)
                .filter(|_| {
                    let mut t = Tally::default();
                    for (i, &name) in NAMES.iter().enumerate() {
                        let mut penta = Penta::default();
                        // Every third variant splits most pairs.
                        let middle = if i % 3 == 0 { 0.8 } else { 0.3 };
                        for _ in 0..pairs {
                            let k = match rng.unit() {
                                u if u < middle => 2,
                                _ => [0, 1, 3, 4][rng.below(4) as usize],
                            };
                            penta.add_pair(k);
                        }
                        let score = Score {
                            penta,
                            ..Score::default()
                        };
                        t.variants.insert(name, score);
                    }
                    t.heterogeneity().contains("more than chance")
                })
                .count();
            assert!(alarms < 75, "{alarms} of 1500 with {pairs} pairs");
        }
    }

    #[test]
    fn estimates_make_sense_after_few_games() {
        let show = |counts| interval(Penta(counts).elo(), 1);
        assert!(show([0, 0, 0, 0, 5]).starts_with("above +"));
        assert!(show([0, 0, 0, 0, 1]).starts_with("above -"));
        assert!(show([0, 0, 1, 0, 4]).starts_with("above +"));
        assert!(show([4, 0, 1, 0, 0]).starts_with("below -"));
        assert!(show([10, 20, 40, 25, 12]).contains("±"));
        assert_eq!(show([0; 5]), "unknown");
        // All alike, but nobody can be sure that the next ones will be, too.
        assert_eq!(show([0, 0, 25, 0, 0]), "+0.0 ± 88.0");
    }

    #[test]
    fn a_harmless_change_is_not_called_an_improvement() {
        let test = |a, b| Sprt::new(Model::Normalized, a, b, 0.05, 0.05).unwrap();
        let (gain, harmless) = (test(0.0, 10.0), test(-10.0, 0.0));
        assert!(Judgement::Pass.explain(Some(&gain)).contains("improvement"));
        assert!(Judgement::Pass.explain(Some(&harmless)).contains("no harm"));
        assert!(Judgement::Fail.explain(Some(&harmless)).contains("weaker"));
    }

    #[test]
    fn chance_differences_between_variants_are_called_that() {
        let mut rng = limitless::rng::Rng::new(3);
        let mut even = Tally::default();
        let mut skewed = Tally::default();
        for i in 0..3000 {
            let v = ["Core", "Palace", "Space", "Classical"][i as usize % 4];
            let mut points = [rng.below(3) as usize, rng.below(3) as usize];
            even.add(&pair(i, v, points, None));
            if v == "Space" {
                points = [2, points[1]];
            }
            skewed.add(&pair(i, v, points, None));
        }
        assert!(even.heterogeneity().contains("within chance"));
        assert!(skewed.heterogeneity().contains("more than chance"));
    }
}
