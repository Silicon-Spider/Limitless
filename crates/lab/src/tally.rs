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

#[derive(Clone, Debug, Default)]
pub struct Tally {
    pub total: Score,
    pub variants: BTreeMap<&'static str, Score>,
    pub reasons: BTreeMap<String, u64>,
    /// Faults per engine.
    pub faults: [BTreeMap<&'static str, u64>; 2],
    /// Time losses per variant.
    pub time_losses: BTreeMap<&'static str, u64>,
    pub effort: [Effort; 2],
    /// Pairs that do not count.
    pub void_pairs: u64,
    pub first_void: Option<String>,
}

impl Tally {
    pub fn add(&mut self, pair: &Pair) {
        for f in pair.faults() {
            *self.faults[f.engine].entry(f.kind.name()).or_default() += 1;
            if matches!(f.kind, FaultKind::TimeLoss | FaultKind::Silent) {
                *self.time_losses.entry(pair.opening.variant).or_default() += 1;
            }
            if f.kind.voids() && self.first_void.is_none() {
                self.first_void = Some(format!(
                    "pair {}, {}, engine {}: {}: {}",
                    pair.index,
                    pair.opening.variant,
                    ["new", "base"][f.engine],
                    f.kind.name(),
                    f.detail
                ));
            }
        }
        let Some(half_points) = pair.score() else {
            self.void_pairs += 1;
            return;
        };
        self.total.add(pair, half_points);
        self.variants
            .entry(pair.opening.variant)
            .or_default()
            .add(pair, half_points);
        for g in &pair.games {
            *self.reasons.entry(g.reason.clone()).or_default() += 1;
            // After the opening, plies alternate between the engines.
            let first = if pair.opening.moves.len() % 2 == 0 {
                g.white
            } else {
                1 - g.white
            };
            for (i, p) in g.plies.iter().enumerate() {
                let e = &mut self.effort[(first + i) % 2];
                e.moves += 1;
                e.depth += p.depth as u64;
                e.nodes += p.nodes;
                e.ms += p.ms as u64;
            }
        }
    }

    pub fn pairs(&self) -> u64 {
        self.total.penta.pairs()
    }

    /// Why the results cannot be trusted, if they cannot.
    pub fn defect(&self) -> Option<String> {
        if let Some(v) = &self.first_void {
            return Some(format!("{} pairs were ruined, first {v}", self.void_pairs));
        }
        let losses: u64 = self.time_losses.values().sum();
        let games = self.total.games();
        // Small samples may contain a stray hiccup.
        if losses >= 5 && losses * 100 > games {
            return Some(format!("{losses} time losses in {games} games"));
        }
        for (v, &n) in &self.time_losses {
            let games = self.variants.get(v).map_or(0, Score::games);
            if n >= 5 && n * 100 > 3 * games {
                return Some(format!("{n} time losses in {games} games of {v}"));
            }
        }
        None
    }

    /// One line for progress display.
    pub fn line(&self, sprt: Option<&Sprt>) -> String {
        let s = &self.total;
        let (lo, elo, hi) = s.penta.elo();
        let mut out = format!(
            "{:>6} games  +{} ={} -{}  Elo {:+.1} ±{:.1}",
            s.games(),
            s.wdl[0],
            s.wdl[1],
            s.wdl[2],
            elo,
            (hi - lo) / 2.0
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
        out
    }

    /// Full report. All error margins are 95%.
    pub fn report(&self, sprt: Option<&Sprt>) -> String {
        let mut out = String::new();
        let s = &self.total;
        let p = &s.penta;
        let half = |(lo, mid, hi): (f64, f64, f64)| (mid, (hi - lo) / 2.0);
        let (elo, elo_error) = half(p.elo());
        let (nelo, nelo_error) = half(p.nelo());
        let w = &mut out;
        let _ = writeln!(
            w,
            "Elo    {elo:+.2} ± {elo_error:.2}   nElo {nelo:+.2} ± {nelo_error:.2}   (95%)   LOS {:.1}%",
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
        for (name, f) in ["new", "base"].iter().zip(&self.faults) {
            for (kind, n) in f {
                let _ = writeln!(w, "FAULT  {name}: {n} x {kind}");
            }
        }
        if self.variants.len() > 1 {
            let _ = writeln!(
                w,
                "\n{:<20} {:>6} {:>7} {:>7}  {:>16}",
                "variant", "games", "draws", "White", "Elo (95%)"
            );
            for (v, s) in &self.variants {
                let (e, error) = half(s.penta.elo());
                let _ = writeln!(
                    w,
                    "{v:<20} {:>6} {:>6.0}% {:>6.0}%  {e:>+7.1} ± {error:<6.1}",
                    s.games(),
                    s.share(s.wdl[1]),
                    s.share(s.white_wins)
                );
            }
            if let Some(note) = self.heterogeneity() {
                let _ = writeln!(w, "{note}");
            }
        }
        out
    }

    /// Tests whether the variants differ by more than chance. With a dozen
    /// variants, one of them nearly always looks bad; this keeps people from
    /// reading meaning into it.
    pub fn heterogeneity(&self) -> Option<String> {
        let (mean, _) = self.total.penta.mean_var();
        let (mut chi2, mut n) = (0.0, 0);
        for s in self.variants.values() {
            let pairs = s.penta.pairs() as f64;
            let (m, var) = s.penta.mean_var();
            if pairs < 20.0 || var <= 0.0 {
                return None;
            }
            chi2 += (m - mean) * (m - mean) / (var / pairs);
            n += 1;
        }
        if n < 3 {
            return None;
        }
        // Wilson-Hilferty: the cube root of a chi-squared variable is nearly
        // normal.
        let k = (n - 1) as f64;
        let z = ((chi2 / k).cbrt() - (1.0 - 2.0 / (9.0 * k))) / (2.0 / (9.0 * k)).sqrt();
        Some(if z > Z95 {
            format!(
                "Variants differ more than chance explains (z = {z:.1}); look into the outliers with a run of their own."
            )
        } else {
            format!("Differences between variants are within chance (z = {z:.1}).")
        })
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

/// Final judgement of a run.
#[derive(Clone, Debug, PartialEq)]
pub enum Judgement {
    Pass,
    Fail,
    /// The budget ran out before either bound was reached.
    Inconclusive,
    /// Something went wrong; the numbers mean nothing.
    Void(String),
    /// A match without a hypothesis.
    Complete,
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
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Judgement::Pass | Judgement::Complete => 0,
            Judgement::Fail => 1,
            Judgement::Inconclusive => 2,
            Judgement::Void(_) => 3,
        }
    }

    pub fn explain(&self) -> String {
        match self {
            Judgement::Pass => {
                "PASS: the change is an improvement within the bounds of the test.\n\
                 (The Elo estimate of a test that stopped early is biased upwards.)"
                    .into()
            }
            Judgement::Fail => {
                "FAIL: the change is not an improvement within the bounds of the test.".into()
            }
            Judgement::Inconclusive => {
                "INCONCLUSIVE: the budget ran out. This is not a pass. Continue the same run\n\
                 with a larger --max-games, or accept that the effect is small."
                    .into()
            }
            Judgement::Void(why) => format!(
                "VOID: {why}.\nFix the cause and run the test again; these numbers mean nothing."
            ),
            Judgement::Complete => "Match complete.".into(),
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
        assert!(matches!(
            Judgement::of(&late, Some(&sprt)),
            Judgement::Void(_)
        ));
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
        assert!(even.heterogeneity().unwrap().contains("within chance"));
        assert!(skewed.heterogeneity().unwrap().contains("more than chance"));
    }
}
