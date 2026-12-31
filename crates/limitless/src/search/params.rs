//! Tunable constants of the search.

use crate::parameters;

parameters! {
    /// Search parameters. Depths are in plies, reductions in 1/1024 ply, scores
    /// in centipawns.
    pub mod sp in "search" {
        /// First aspiration window.
        window = 24, 8..=80, step 5;
        /// Growth of the window after a miss, in percent.
        window_growth = 90, 20..=300, step 25;

        // Whole-node pruning.
        /// Reverse futility: static surplus per ply that ends the node.
        rfp_margin = 78, 30..=160, step 9;
        rfp_improving = 62, 0..=160, step 10;
        rfp_depth = 8, 4..=12, step 1;
        razor_base = 260, 80..=600, step 35;
        razor_slope = 210, 60..=500, step 30;
        razor_depth = 4, 1..=8, step 1;
        nmp_base = 3, 2..=5, step 1;
        nmp_divisor = 4, 2..=8, step 1;
        /// Surplus over beta that buys one more ply of reduction.
        nmp_surplus = 190, 80..=500, step 25;
        /// Static surplus required per ply below the null move threshold.
        nmp_margin = 18, 0..=60, step 5;
        /// How much less is required when things have been getting better.
        nmp_improving = 0, 0..=120, step 20;
        probcut_margin = 190, 80..=400, step 25;
        probcut_depth = 5, 4..=9, step 1;
        /// Depth from which nodes without a table move are searched one ply
        /// less deep: nodes that matter, and others.
        iir_depth = 3, 2..=8, step 1;
        iir_depth_all = 5, 2..=10, step 1;

        // Move pruning.
        lmp_base = 4, 1..=12, step 1;
        /// Quiet moves allowed per squared depth, in percent.
        lmp_scale = 90, 30..=250, step 14;
        futility_base = 110, 20..=300, step 18;
        futility_slope = 95, 30..=220, step 12;
        see_quiet = 32, 8..=100, step 6;
        see_capture = 105, 30..=250, step 14;
        /// Captures are skipped near the leaves if even the captured piece and
        /// this much more would not reach alpha. Zero turns it off.
        capture_futility = 0, 0..=500, step 120;
        capture_futility_slope = 160, 60..=400, step 30;
        /// Loss up to which a capture still counts as good.
        good_capture = 30, 0..=150, step 15;
        /// Depth from which quiet slider moves are generated more generously.
        wide_depth = 6, 2..=12, step 1;
        /// History below which a quiet move is skipped, per ply.
        history_prune = 2900, 800..=8000, step 400;

        // Reductions.
        lmr_base = 760, 0..=2000, step 90;
        /// Multiplies ln(depth) * ln(move number).
        lmr_slope = 440, 200..=900, step 32;
        lmr_cut_node = 1050, 0..=2500, step 130;
        lmr_not_improving = 620, 0..=1600, step 100;
        lmr_pv = 900, 0..=2000, step 110;
        lmr_check = 900, 0..=2000, step 110;
        lmr_killer = 900, 0..=2000, step 110;
        lmr_tt_capture = 700, 0..=2000, step 110;
        /// For positions that were once part of a principal variation.
        lmr_was_pv = 0, 0..=2000, step 200;
        /// For nodes whose siblings' children were cut off quickly.
        lmr_cutoffs = 700, 0..=2000, step 110;
        lmr_root = 1024, 0..=2500, step 150;
        /// A reduced move that beats alpha by this much is searched one ply
        /// deeper than it would have been. Zero turns it off.
        deeper_margin = 0, 0..=200, step 40;
        /// History units per ply of reduction.
        lmr_history = 9500, 3000..=30000, step 1200;

        // Extensions.
        singular_depth = 7, 4..=12, step 1;
        singular_margin = 22, 6..=60, step 4;
        double_margin = 18, 0..=80, step 6;
        /// Checks are extended up to this remaining depth.
        check_depth = 3, 0..=8, step 1;

        // Histories.
        bonus_slope = 165, 50..=400, step 20;
        bonus_max = 1700, 500..=4000, step 170;
        malus_slope = 190, 50..=500, step 24;
        malus_max = 1500, 400..=4000, step 170;
        /// Penalty for the opponent's last quiet move when the table already
        /// refutes it, in percent of the usual one.
        table_malus = 0, 0..=200, step 50;

        // Ordering of quiet moves, in history units per centipawn.
        merit_weight = 14, 0..=60, step 3;
        /// What giving check is worth, in centipawns of attacked material.
        check_merit = 300, 0..=1200, step 90;
        escape_weight = 9, 0..=40, step 2;
        pawn_reach_weight = 12, 0..=50, step 3;

        // Quiescence.
        delta_margin = 170, 60..=400, step 22;
        /// Loss up to which captures are still tried.
        qs_loss = 25, 0..=150, step 15;
        /// Gain that captures need far down in quiescence.
        qs_gain = 60, 0..=250, step 25;
        qs_far = 5, 2..=10, step 1;

        /// How far a score above beta is pulled back towards it, in percent.
        soften = 0, 0..=70, step 20;

        // Drawing tendencies.
        /// How much of a lead fades per check in a row that the side behind has
        /// given, in percent.
        perpetual = 0, 0..=30, step 3;

        // Correction history, weights in 1/128.
        corr_pawn = 72, 0..=200, step 12;
        corr_pieces = 64, 0..=200, step 12;
    }
}

parameters! {
    /// Time management, in percent unless noted.
    pub mod tp in "time" {
        /// Number of moves the remaining time is spread over.
        horizon = 44, 15..=100, step 5;
        /// Share of the increment that is counted on.
        increment = 80, 30..=100, step 7;
        /// Most of the remaining time one move may take.
        max_share = 30, 10..=70, step 5;
        /// Hard limit as a multiple of the planned time.
        hard_ratio = 420, 150..=900, step 45;
        /// Share of the planned time after which no new iteration is begun, since
        /// it would take too long.
        last_start = 100, 25..=150, step 10;
        /// Planned time when the best move has been stable for long.
        stable = 62, 30..=100, step 6;
        /// Planned time when the best move has just changed.
        unstable = 150, 100..=300, step 14;
        /// Extra time per pawn by which the score has dropped.
        falling = 45, 0..=150, step 9;
        /// Planned time if all effort went into the best move.
        focused = 60, 20..=100, step 6;
        /// Planned time if hardly any effort went into it.
        scattered = 165, 100..=300, step 14;
    }
}
