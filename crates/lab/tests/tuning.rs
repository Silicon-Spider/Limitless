//! Tuning an engine of which it is known what is good for it.
//!
//! A mistake with a sign here would not show. The tuners would make the engine
//! worse with the same diligence.

#![cfg(unix)]

mod common;

use common::json::Json;
use common::{Room, list, text};
use std::collections::BTreeMap;

/// The first parameter is the share of games that the engine loses on purpose.
/// The second one means nothing.
const TUNABLE: &str = "tunable:lose/40/0/100/20,idle/50/0/100/20";

const GAME: &str =
    "--book book.txt --variants Chess --tc nodes=1 --seed 1 --engine engine --params *";

fn values(room: &Room, run: &str) -> BTreeMap<String, f64> {
    let result = room.json(&format!("{run}/result.json"));
    let values = result.get("values").and_then(Json::as_obj).unwrap();
    let number = |(name, v): &(String, Json)| (name.clone(), v.as_f64().unwrap());
    values.iter().map(number).collect()
}

#[test]
fn a_factor_match_finds_what_is_good() {
    let room = Room::new("factor");
    room.engine("engine", &[TUNABLE, "log:commands"]);
    room.lab(&format!(
        "factor {GAME} --pairs 150 --threshold 3 --out run"
    ))
    .expect(0, &["2 parameters", "150 pairs"]);
    let result = room.json("run/result.json");
    let effects: Vec<&Json> = list(&result, "effects").iter().collect();
    let number = |e: &Json, key: &str| e.get(key).and_then(Json::as_f64).unwrap();
    // To lose more is bad, so the lower value is proposed, and only that.
    assert_eq!(text(effects[0], "name"), "lose");
    assert_eq!(
        (number(effects[0], "low"), number(effects[0], "high")),
        (20.0, 60.0)
    );
    assert!(number(effects[0], "z") < -5.0, "{result:?}");
    assert!(number(effects[1], "z").abs() < 4.0, "{result:?}");
    assert_eq!(values(&room, "run"), [("lose".to_string(), 20.0)].into());
    // Both sides have both values equally often, whatever their colour. One
    // process plays with both, so they have to be told before every game.
    let commands = room.read("commands");
    let told = |option: &str| {
        commands
            .matches(&format!("setoption name {option}\n"))
            .count()
    };
    for (low, high) in [
        ("lose value 20", "lose value 60"),
        ("idle value 30", "idle value 70"),
    ] {
        assert_eq!((told(low), told(high)), (300, 300));
    }
}

#[test]
fn spsa_goes_where_it_is_good() {
    let room = Room::new("spsa");
    room.engine("engine", &[TUNABLE]);
    room.lab(&format!("spsa {GAME} --pairs 300 --r-end 0.05 --out run"))
        .expect(0, &["Apply with"]);
    let values = values(&room, "run");
    assert!(values["lose"] < 25.0, "{values:?}");
}

/// Time losses spoil a tuning run for good. Continuing it does not make them
/// forgotten.
#[test]
fn a_spoiled_run_stays_spoiled() {
    let room = Room::new("spoiled");
    room.engine("engine", &[TUNABLE, "wait:150"]);
    let game = "--book book.txt --variants Chess --tc 0.02+0.001 --margin 0 --force --seed 1 \
                --engine engine --params *";
    let run = format!("spsa {game} --pairs 4 --out run");
    room.lab(&run)
        .expect(3, &["VOID: 8 of 8 games were lost on time"]);
    room.lab(&format!("{run} --resume"))
        .expect(3, &["Resuming after 4 pairs", "VOID: 8 of 8 games"]);
    assert!(!room.path("run/result.json").exists());
}
