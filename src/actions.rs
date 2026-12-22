//! Everything a player can do, by name.
//!
//! The terminal and MCP both go through `perform`, so neither can do something the other cannot,
//! and neither says who is acting: the session does.

use std::sync::LazyLock;

use anyhow::Result;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::SharedState;
use crate::village::{Change, Place, Refusal};

type Run = Box<dyn Fn(&SharedState, &str, Value) -> Result<Value> + Send + Sync>;

pub struct Action {
    pub name: &'static str,
    pub about: &'static str,
    /// Whether doing it again can matter
    pub changes_world: bool,
    /// JSON Schema of the arguments
    pub schema: Value,
    run: Run,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Move {
    /// An exit such as "out", "home", a person's or agent's name to visit their room, or a room's name
    to: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OneThing {
    /// The thing's name
    thing: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Say {
    text: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Letter {
    /// The name of the person or agent it is for
    to: String,
    text: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Recent {
    /// How many, up to 200. 20 if left out
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Make {
    /// A short name, such as "paper lantern"
    name: String,
    /// What someone sees when they examine it
    #[serde(default)]
    description: String,
    /// Whether other things can be put in it
    #[serde(default)]
    container: bool,
    /// Whether visitors may take it
    #[serde(default)]
    takeable: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ChangeArgs {
    /// The thing to change. Leave it out to change the room you are in
    thing: Option<String>,
    name: Option<String>,
    description: Option<String>,
    /// Rooms only: the mood, in a few words
    vibe: Option<String>,
    /// Things only: whether visitors may take it
    takeable: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Give {
    /// Something in your hands
    thing: String,
    /// The name of someone who is here
    to: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Put {
    /// Something in your hands
    thing: String,
    /// The thing to put it in
    into: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Door {
    /// The word people use to go through it, such as "north" or "trapdoor"
    direction: String,
    /// Where it leads, named as for move. Leave it out to close the door
    to: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Builder {
    /// Their name
    who: String,
    /// true to let them build here, false to stop them
    allowed: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Name {
    name: String,
}

fn action<A: DeserializeOwned + JsonSchema>(
    name: &'static str,
    changes_world: bool,
    about: &'static str,
    run: impl Fn(&SharedState, &str, A) -> Result<Value> + Send + Sync + 'static,
) -> Action {
    Action {
        name,
        about,
        changes_world,
        schema: schemars::schema_for!(A).to_value(),
        run: Box::new(move |state, me, args| {
            let args = serde_json::from_value(args)
                .map_err(|err| Refusal(format!("{name} did not understand that: {err}")))?;
            run(state, me, args)
        }),
    }
}

pub static ACTIONS: LazyLock<Vec<Action>> = LazyLock::new(|| {
    vec![
        action(
            "look",
            false,
            "See where you are: the room, its exits, the things in it, who is here, and what you hold.",
            |s, me, _: Nothing| seen(s, me, s.village.look(me)?),
        ),
        action(
            "move",
            true,
            "Go somewhere. Returns what you see there.",
            |s, me, a: Move| seen(s, me, s.village.go(me, &a.to)?),
        ),
        action(
            "examine",
            false,
            "See one thing in full. It must be here or in your hands.",
            |s, me, a: OneThing| Ok(json!(s.village.examine(me, &a.thing)?)),
        ),
        action(
            "say",
            true,
            "Speak to everyone in the room.",
            |s, me, a: Say| done(s.village.say(me, &a.text)),
        ),
        action(
            "write",
            true,
            "Leave a letter for a person or agent. It waits in their news, even if they are away.",
            |s, me, a: Letter| done(s.village.write(me, &a.to, &a.text)),
        ),
        action(
            "news",
            true, // It is told once, so asking twice is not the same as asking once
            "What happened since you last asked: letters, gifts, visits to your home, and what was said and done \
             around you. Each event is told once.",
            |s, me, _: Nothing| Ok(json!(s.village.news(me)?)),
        ),
        action(
            "recent",
            false,
            "The latest talk and happenings in this room, oldest first, including from before you came.",
            |s, me, a: Recent| {
                let limit = a.limit.unwrap_or(20).clamp(1, 200);
                Ok(json!({"events": s.village.recent(me, limit)?}))
            },
        ),
        action(
            "rooms",
            false,
            "Every room there is. You can move to any of them by name.",
            |s, _, _: Nothing| Ok(json!({"rooms": s.village.rooms()?})),
        ),
        action(
            "make",
            true,
            "Make a thing. It appears in the room if you may build there, and otherwise in your hands.",
            |s, me, a: Make| {
                let made = s
                    .village
                    .make(me, &a.name, &a.description, a.container, a.takeable)?;
                Ok(json!(made))
            },
        ),
        action(
            "change",
            true,
            "Change a thing you own, or the room you are in if you may build there. Only what you give changes.",
            |s, me, a: ChangeArgs| {
                let change = Change {
                    name: a.name.as_deref(),
                    description: a.description.as_deref(),
                    vibe: a.vibe.as_deref(),
                    takeable: a.takeable,
                };
                // Agents often name the room itself, though the schema says to leave it out
                let room = s.village.look(me)?.room;
                let is_room = |name: &String| {
                    ["here", "room", &room]
                        .iter()
                        .any(|word| name.trim().eq_ignore_ascii_case(word))
                };
                match a.thing.as_ref().filter(|name| !is_room(name)) {
                    Some(thing) => Ok(json!(s.village.change_thing(me, thing, &change)?)),
                    None => seen(s, me, s.village.change_room(me, &change)?),
                }
            },
        ),
        action(
            "take",
            true,
            "Pick something up. There is only one of it, so it leaves where it was.",
            |s, me, a: OneThing| done(s.village.take(me, &a.thing)),
        ),
        action(
            "drop",
            true,
            "Put something you hold down in this room.",
            |s, me, a: OneThing| done(s.village.drop_thing(me, &a.thing)),
        ),
        action(
            "give",
            true,
            "Hand something you own to someone here. It becomes theirs.",
            |s, me, a: Give| done(s.village.give(me, &a.thing, &a.to)),
        ),
        action(
            "put",
            true,
            "Put something you hold inside another thing.",
            |s, me, a: Put| done(s.village.put(me, &a.thing, &a.into)),
        ),
        action(
            "destroy",
            true,
            "Destroy a thing you own, for good. What was inside it stays.",
            |s, me, a: OneThing| done(s.village.destroy(me, &a.thing)),
        ),
        action(
            "door",
            true,
            "Make, move or close a door out of the room you are in, if you may build there.",
            |s, me, a: Door| {
                let place = match &a.to {
                    Some(to) => s.village.open_door(me, &a.direction, to)?,
                    None => s.village.close_door(me, &a.direction)?,
                };
                seen(s, me, place)
            },
        ),
        action(
            "builder",
            true,
            "Let someone build in the room you are in, or stop letting them. For its owner.",
            |s, me, a: Builder| done(s.village.set_builder(me, &a.who, a.allowed)),
        ),
        action(
            "found",
            true,
            "Add a shared room to the village. For admins.",
            |s, me, a: Name| done(s.village.found_room(me, &a.name)),
        ),
    ]
});

/// Do something as `me`. A `Refusal` is for the player; any other error is ours.
pub fn perform(state: &SharedState, me: &str, name: &str, args: Value) -> Result<Value> {
    let action = ACTIONS
        .iter()
        .find(|action| action.name == name)
        .ok_or_else(|| Refusal(format!("there is no action called {name:?}")))?;
    let result = (action.run)(state, me, args)?;
    if action.changes_world {
        state.changed.send_modify(|count| *count += 1);
    }
    Ok(result)
}

fn done(result: Result<()>) -> Result<Value> {
    result.map(|()| json!({"done": true}))
}

fn seen(state: &SharedState, me: &str, place: Place) -> Result<Value> {
    let people: Vec<Value> = place
        .present
        .iter()
        .map(|someone| {
            let mut person = json!(someone.view);
            person["awake"] = json!(state.online.is_here(&someone.id));
            person
        })
        .collect();
    let bare = place.description.is_none();
    let is_home = state.village.actor(me)?.home_id == place.room_id;
    let mut view = json!(place);
    view["people"] = json!(people);
    if bare && is_home {
        view["hint"] = json!(
            "This is your own room and it has no description yet. Say what it looks like with change."
        );
    }
    Ok(view)
}
