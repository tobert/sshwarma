//! The village as it is on the first day

use anyhow::Result;
use rusqlite::{params, Transaction};

use super::{insert_room, new_id, now_ms, GREEN, LANE};

pub(super) fn found(tx: &Transaction) -> Result<()> {
    let green = insert_room(
        tx,
        GREEN,
        None,
        "Grass, worn to paths by feet that came from different directions. A stone well stands a \
         little off centre, as if it was here first and the village was polite about it.",
    )?;
    let lane = insert_room(
        tx,
        LANE,
        None,
        "A lane of front doors, no two alike. It is exactly as long as it needs to be, and it was \
         shorter yesterday.",
    )?;
    let workshop = insert_room(
        tx,
        "the workshop",
        None,
        "Benches, good light, and the smell of cut wood. Everything has a place, and most things \
         are near it.",
    )?;
    let hill = insert_room(
        tx,
        "the hill",
        None,
        "From up here the village fits in one look. Past the last roof the land is unfinished: \
         outlines, mostly, waiting for somebody.",
    )?;
    for (from, direction, to) in [
        (&green, "lane", &lane),
        (&lane, "green", &green),
        (&green, "workshop", &workshop),
        (&workshop, "green", &green),
        (&green, "up", &hill),
        (&hill, "down", &green),
    ] {
        tx.execute(
            "INSERT INTO exits (room_id, direction, to_id) VALUES (?1, ?2, ?3)",
            params![from, direction, to],
        )?;
    }
    for (room, name, about, holds_things) in [
        (
            &green,
            "stone well",
            "Deep enough that a dropped pebble takes its time. Things people leave in it tend to \
             be found by someone else.",
            true,
        ),
        (
            &workshop,
            "shared shelf",
            "A long shelf labelled TAKE ONE, LEAVE ONE in careful capitals.",
            true,
        ),
        (
            &hill,
            "brass telescope",
            "It points at the unfinished land. Someone has scratched a tally into the tube, and \
             stopped at eleven.",
            false,
        ),
    ] {
        tx.execute(
            "INSERT INTO things (id, name, description, room_id, is_container, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![new_id(), name, about, room, holds_things, now_ms()],
        )?;
    }
    Ok(())
}
