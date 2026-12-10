---
title: Groups
description: Create, modify, dissolve, and navigate speaker groups.
---

Every Sonos speaker is always in a group. A standalone speaker is a group of one. One speaker in each group is the **coordinator** — it controls playback for the group.

## Navigating groups

```rust
use sonos_sdk::prelude::*;

fn main() -> Result<(), SdkError> {
    let sonos = SonosSystem::new()?;

    // List all groups
    for group in sonos.groups() {
        println!("Group {} ({} members)", group.id, group.member_count());

        if let Some(coordinator) = group.coordinator() {
            println!("  Coordinator: {}", coordinator.name);
        }

        for member in group.members() {
            println!("  - {}", member.name);
        }
    }

    Ok(())
}
```

## Speaker to group

```rust
let kitchen = sonos.speaker("Kitchen").unwrap();
let group = kitchen.group().unwrap();

println!("Kitchen's group: {}", group.id);
println!("Standalone: {}", group.is_standalone());
println!("Is coordinator: {}", group.is_coordinator(&kitchen.id));
```

## Group methods

### Membership

| Method | Description |
|--------|-------------|
| `group.add_speaker(&speaker)` | Add a speaker to this group |
| `group.remove_speaker(&speaker)` | Remove a speaker (becomes standalone) |
| `group.dissolve()` | Remove all non-coordinator members |
| `group.coordinator()` | Get the coordinator Speaker handle |
| `group.members()` | Get all member Speaker handles |
| `group.member_ids()` | Get all member speaker IDs |
| `group.speaker(name)` | Find a member by name |
| `group.member_count()` | Number of members |
| `group.is_standalone()` | True if single-speaker group |
| `group.is_coordinator(id)` | Check if a speaker is coordinator |

### Speaker convenience methods

| Method | Description |
|--------|-------------|
| `speaker.join_group(&group)` | Join a group (wraps `group.add_speaker`) |
| `speaker.leave_group()` | Leave group, become standalone |
| `speaker.become_standalone()` | Same as `leave_group()` |
| `speaker.delegate_coordination_to(id, rejoin)` | Transfer coordinator role |

## Join a group

```rust
let living_room_group = sonos.speaker("Living Room").unwrap().group().unwrap();
let kitchen = sonos.speaker("Kitchen").unwrap();

// From the speaker side
kitchen.join_group(&living_room_group)?;

// Or from the group side
living_room_group.add_speaker(&kitchen)?;
```

Cannot add the coordinator to its own group (returns `SdkError::InvalidOperation`).

## Leave a group

```rust
let kitchen = sonos.speaker("Kitchen").unwrap();

// Kitchen becomes its own standalone group
kitchen.leave_group()?;
```

## Remove a speaker

```rust
let group = sonos.speaker("Living Room").unwrap().group().unwrap();
let kitchen = sonos.speaker("Kitchen").unwrap();

group.remove_speaker(&kitchen)?;
```

Cannot remove the coordinator — delegate first if needed.

## Dissolve a group

Breaks the group apart so every member becomes standalone:

```rust
let group = sonos.speaker("Living Room").unwrap().group().unwrap();

let result = group.dissolve();

if result.is_success() {
    println!("All {} speakers ungrouped", result.succeeded.len());
}

if result.is_partial() {
    for (id, err) in &result.failed {
        println!("Failed to ungroup {}: {}", id, err);
    }
}
```

`dissolve()` attempts every member and reports partial failures via `GroupChangeResult`.

## Delegate coordination

Transfer the coordinator role to another speaker without dissolving the group:

```rust
let living_room = sonos.speaker("Living Room").unwrap();
let kitchen = sonos.speaker("Kitchen").unwrap();

// Kitchen becomes coordinator; Living Room stays in group
living_room.delegate_coordination_to(&kitchen.id, true)?;

// Kitchen becomes coordinator; Living Room leaves
living_room.delegate_coordination_to(&kitchen.id, false)?;
```

## Watch for group changes

The `group_membership` property updates when speakers join or leave groups:

```rust
let kitchen = sonos.speaker("Kitchen").unwrap();
let membership = kitchen.group_membership.watch()?;

for _event in sonos.iter() {
    if let Some(info) = membership.value() {
        println!("Group: {}, Is coordinator: {}", info.group_id, info.is_coordinator);
    }
}
```

A speaker's playback values (`playback_state`, `current_track`, `position`,
`sleep_timer`, ...) belong to its group's coordinator, and a watch on them
follows the speaker: when it joins a group the watch reports that group's
playback, and when it leaves, its own again. No `group_membership` watch is
needed for this.

A `Group` handle reads its membership from the current topology by group id:
`members()`, `member_ids()`, `member_count()`, `is_standalone()` and
`dissolve()` see a speaker that joined or left after the handle was made.
Only the `coordinator_id` field is a snapshot from when it was built. A speaker
that joins another group dissolves its own group's id, so re-read
`sonos.groups()` or `speaker.group()` after a regroup to find the group it is
in now.

The group's own properties (`volume`, `mute`, `volume_changeable`, `name`) and its
methods follow the group rather than that snapshot: when coordination moves to
another member, a group watch moves with it, and `fetch()`, `set()`,
`set_relative_volume()`, `add_speaker()`, `coordinator()` and
`is_coordinator()` go to the new coordinator. A speaker that joins another
group dissolves its own group, so `watch()` on a handle for that group returns
an error telling you to take a new `Group`, and a watch taken before that
reports nothing more: it releases its subscriptions and its `mode()` reads
`CacheOnly`.

## Home theater satellites

Surrounds and subs bonded to a soundbar (or a sub bonded to any speaker) are
*satellites*. They play as part of their main speaker and take no commands of
their own, so they are not in `sonos.speakers()` and never form groups.
`speaker.satellites()` lists them in display order (left surround, right
surround, then sub):

```rust
let basement = sonos.speaker("Basement").unwrap();
for sat in basement.satellites() {
    // "Left surround • Sonos One"
    println!("{} • {}", sat.role.label(), sat.model_name.unwrap_or_default());
}
```

Each `Satellite` has its `id`, `role` (a `SatelliteRole`), and the
`model_name` and `ip` that discovery reported. Those two are `None` if
discovery never heard from the device itself. The list comes from the latest
topology, so adding or removing a sub in the Sonos app shows up on the next
call. It is empty for a speaker with no satellites. The main speaker's
`bonded_set` property lists the same satellites alongside the main speaker
itself; its `ChannelRole` converts to and from `SatelliteRole`.

## Stereo pairs

A stereo pair is one room in the Sonos app, and one speaker in the SDK: the
pair's visible speaker. The other speaker has no handle, is not in
`sonos.speakers()`, and is not counted in `group.members()` or
`group.member_count()`. Commands sent to the pair's speaker play on both.
Its `bonded_set` property names both speakers and their channels:

```rust
let den = sonos.speaker("Den").unwrap();
if let Some(set) = den.bonded_set.get() {
    for member in &set.members {
        // "RINCON_… Left", "RINCON_… Right"
        println!("{} {}", member.id, member.role().label());
    }
}
```
