//! Move generation against known node counts.
//!
//! Orthodox chess is infinite chess with a world border from (1,1) to (8,8), so
//! the well-known perft numbers apply unchanged. The positions are the standard
//! ones from the chess programming literature; between them they exercise
//! castling, en passant, promotion, pins and all kinds of checks.

use limitless::geometry::Square;
use limitless::movegen::perft;
use limitless::piece::{Color, Kind, Piece};
use limitless::position::{Placement, Position, Setup};
use limitless::rules::{Border, Promotion, Rules};

/// Builds a bounded 8x8 position from FEN.
fn from_fen(fen: &str) -> Position {
    let mut fields = fen.split(' ');
    let (board, turn, castling, ep) = (
        fields.next().unwrap(),
        fields.next().unwrap(),
        fields.next().unwrap(),
        fields.next().unwrap(),
    );
    let mut pieces = Vec::new();
    for (row, text) in board.split('/').enumerate() {
        let (mut x, y) = (1, 8 - row as i64);
        for c in text.chars() {
            if let Some(n) = c.to_digit(10) {
                x += n as i64;
                continue;
            }
            let color = if c.is_uppercase() {
                Color::White
            } else {
                Color::Black
            };
            let kind = Kind::from_code(&c.to_string()).unwrap();
            let special = match (kind, color) {
                (Kind::Pawn, Color::White) => y == 2,
                (Kind::Pawn, _) => y == 7,
                (Kind::King, Color::White) => castling.contains(['K', 'Q']),
                (Kind::King, _) => castling.contains(['k', 'q']),
                (Kind::Rook, Color::White) => {
                    y == 1 && (x == 8 && castling.contains('K') || x == 1 && castling.contains('Q'))
                }
                (Kind::Rook, _) => {
                    y == 8 && (x == 8 && castling.contains('k') || x == 1 && castling.contains('q'))
                }
                _ => false,
            };
            pieces.push(Placement {
                piece: Piece::new(kind, color),
                at: Square::new(x, y),
                special,
            });
            x += 1;
        }
    }
    let kinds = vec![Kind::Queen, Kind::Rook, Kind::Bishop, Kind::Knight];
    let en_passant = (ep != "-").then(|| {
        let b = ep.as_bytes();
        Square::new((b[0] - b'a') as i64 + 1, (b[1] - b'0') as i64)
    });
    Position::new(&Setup {
        rules: Rules {
            promotion: [8, 1].map(|r| Promotion {
                ranks: vec![r],
                kinds: kinds.clone(),
            }),
            border: Border {
                left: 1,
                right: 8,
                bottom: 1,
                top: 8,
            },
            ..Rules::default()
        },
        turn: if turn == "w" {
            Color::White
        } else {
            Color::Black
        },
        pieces,
        en_passant,
        clock: 0,
        fullmove: 1,
    })
    .unwrap()
}

fn check(fen: &str, counts: &[u64]) {
    let mut pos = from_fen(fen);
    let key = pos.key();
    for (i, &expected) in counts.iter().enumerate() {
        assert_eq!(
            perft(&mut pos, i as u32 + 1),
            expected,
            "depth {} of {fen}",
            i + 1
        );
    }
    pos.validate().unwrap();
    assert_eq!(pos.key(), key);
}

#[test]
fn start_position() {
    check(
        "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq -",
        &[20, 400, 8902, 197_281, 4_865_609],
    );
}

#[test]
fn castling_and_pins() {
    check(
        "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq -",
        &[48, 2039, 97_862, 4_085_603],
    );
}

#[test]
fn en_passant_endgame() {
    check(
        "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - -",
        &[14, 191, 2812, 43_238, 674_624],
    );
}

#[test]
fn promotions() {
    check(
        "r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq -",
        &[6, 264, 9467, 422_333],
    );
    check(
        "r2q1rk1/pP1p2pp/Q4n2/bbp1p3/Np6/1B3NBn/pPPP1PPP/R3K2R b KQ -",
        &[6, 264, 9467, 422_333],
    );
}

#[test]
fn tactical_middlegames() {
    check(
        "rnbq1k1r/pp1Pbppp/2p5/8/2B5/8/PPP1NnPP/RNBQK2R w KQ -",
        &[44, 1486, 62_379, 2_103_487],
    );
    check(
        "r4rk1/1pp1qppp/p1np1n2/2b1p1B1/2B1P1b1/P1NP1N2/1PP1QPPP/R4RK1 w - -",
        &[46, 2079, 89_890, 3_894_594],
    );
}

/// The start positions of the variants of infinitechess.org.
#[test]
fn variants() {
    let mut variants = 0;
    for line in include_str!("data/variant_perft.txt").lines() {
        if line.starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let (name, counts, icn) = (
            fields.next().unwrap(),
            fields.next().unwrap(),
            fields.next().unwrap(),
        );
        let mut pos = Position::from_icn(icn).unwrap();
        for (i, count) in counts.split(' ').enumerate() {
            let count: u64 = count.parse().unwrap();
            if count > 2_500_000 {
                break;
            }
            assert_eq!(
                perft(&mut pos, i as u32 + 1),
                count,
                "{name} depth {}",
                i + 1
            );
        }
        pos.validate().unwrap();
        variants += 1;
    }
    assert_eq!(variants, 20);
}
